use super::github::online_activity;
use super::{load_parked_set, prepare, Env, StderrProgress, GH_TIMEOUT};
use crate::ai::ask as ai_ask;
use crate::ai::ollama::{Ollama, Settings as OllamaSettings};
use crate::ai::payload;
use crate::attention;
use crate::cli::{AskArgs, Global, ReposArgs};
use crate::config;
use crate::facts;
use crate::gh;
use crate::history;
use crate::repo::{self, Remote};
use crate::stale;
use crate::store::{canonical_repo_key, Store};
use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) fn cmd_ask(
    global: &Global,
    args: &AskArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let scan_args = ReposArgs {
        roots: args.roots.clone(),
        ..ReposArgs::default()
    };
    let p = match prepare(global, &scan_args, env, err) {
        Ok(p) => p,
        Err(code) => return code,
    };

    let model = args.model.clone().unwrap_or_else(|| p.cfg.ai.model.clone());
    let question = args.question.as_deref().unwrap_or("");
    let is_attn = attention::is_attention_question(question);
    let is_neglected = stale::is_neglected_question(question);
    let is_instant = is_attn || is_neglected;

    let started = Instant::now();
    let timeout = p.cfg.git_timeout();
    let workers = p.cfg.git.max_parallel;

    // Fused single pass per repository; skip `last_commit_time` for attention questions.
    let fused = {
        let progress = StderrProgress::new("Scanning repositories", env.stderr_is_tty);
        let cb = |d: usize, t: usize| progress.update(d, t);
        let res = repo::par_map_progress(
            &p.found.repos,
            workers,
            |path| {
                let rep = repo::inspect(path, timeout);
                let last = if is_attn {
                    Ok(None)
                } else {
                    repo::last_commit_time(path, timeout)
                };
                let remote = repo::remote_report(path, timeout);
                (rep, last, remote)
            },
            Some(&cb),
        );
        progress.finish();
        res
    };
    let mut reports = Vec::with_capacity(fused.len());
    let mut paired = Vec::with_capacity(fused.len());
    let mut remotes = Vec::with_capacity(fused.len());
    for (rep, last, remote) in fused {
        paired.push((rep.clone(), last));
        reports.push(rep);
        remotes.push(remote);
    }
    let scanned = started.elapsed();

    let origins: Vec<repo::Origin> = remotes
        .iter()
        .map(|r| repo::origin_of(&r.remote, &p.cfg.github.accounts))
        .collect();
    let parked_keys = load_parked_set(env, err);
    let parked_flags: Vec<bool> = reports
        .iter()
        .map(|r| parked_keys.contains(&canonical_repo_key(&r.path)))
        .collect();
    let parked_paths: HashSet<&Path> = reports
        .iter()
        .zip(&parked_flags)
        .filter(|(_, &parked)| parked)
        .map(|(r, _)| r.path.as_path())
        .collect();
    let other_paths: HashSet<&Path> = reports
        .iter()
        .zip(&origins)
        .filter(|(_, &origin)| origin == repo::Origin::Other)
        .map(|(r, _)| r.path.as_path())
        .collect();
    let stale_report = stale::classify_with_exclusions(
        &paired,
        env.now_secs,
        p.cfg.stale.days,
        &parked_paths,
        &other_paths,
    );
    if p.cfg.github.accounts.is_empty()
        && remotes
            .iter()
            .any(|r| matches!(&r.remote, Ok(Remote::GitHub(_))))
    {
        let _ = writeln!(
            err,
            "ares: tip: list your GitHub accounts under [github] accounts in the config file, so clones of other people's projects are not reported as neglected."
        );
    }

    // Run GitHub activity and notifications concurrently under a shared network cap.
    let (online, unread_notifications) = if args.online {
        let progress = StderrProgress::new("Checking GitHub", env.stderr_is_tty);
        let cb = |d: usize, t: usize| progress.update(d, t);
        let sem =
            gh::fetch::Semaphore::new(p.cfg.git.max_parallel.min(gh::fetch::MAX_NETWORK_WORKERS));
        let (act, notif) = std::thread::scope(|scope| {
            let notif_handle = scope.spawn(|| {
                let _permit = sem.acquire();
                gh::notifications::fetch_notifications(&env.gh_program, false, GH_TIMEOUT)
                    .ok()
                    .map(|l| l.items.iter().filter(|n| n.unread).count())
            });
            let act = online_activity(
                &p,
                &remotes,
                env,
                &|i| origins[i] != repo::Origin::Other,
                &sem,
                Some(&cb),
            );
            let notif = notif_handle.join().expect("notifications worker panicked");
            (act, notif)
        });
        progress.finish();
        (Some(act), notif)
    } else {
        (None, None)
    };

    let github = started.elapsed() - scanned;

    let attn_report = attention::build(&reports, online.as_deref(), Some(&origins));
    let opts = payload::Options { alias: args.alias };
    let (facts, payload) = if is_attn {
        let f = attn_report.to_facts(reports.len(), unread_notifications);
        let p = payload::build_attention(question, &f, &opts);
        (f, p)
    } else {
        let dirty_days = config::data_path_from(
            env.xdg_data_home.as_deref(),
            env.home.as_deref().and_then(Path::to_str),
        )
        .and_then(|db| Store::open_existing(&db).ok().flatten())
        .and_then(|store| store.snapshots_since(0).ok())
        .map(|scans| history::dirty_days_for(&reports, &scans, env.now_secs));

        let f = facts::build_with_parked(
            &reports,
            &stale_report,
            online.as_deref(),
            Some(&origins),
            unread_notifications,
            dirty_days.as_deref(),
            Some(&parked_flags),
        );
        let p = payload::build(question, &f, &opts);
        (f, p)
    };

    if args.dry_run {
        print_dry_run(args, &facts, &payload, out);
        return 0;
    }

    let style = env.style();
    if is_instant {
        // Print and flush the instant answer immediately (before waiting on Ollama if --explain).
        if is_attn {
            let _ = write!(out, "{}", attention::render_styled(&attn_report, style));
        } else {
            let stale_opts = crate::render::RenderOptions {
                voice: p.voice,
                day: env.now_secs / 86_400,
                dirty_only: false,
            };
            let _ = write!(
                out,
                "{}",
                crate::render::stale(&stale_report, &p.found.errors, &stale_opts)
            );
        }
        let _ = out.flush();
        if !args.explain {
            return 0;
        }
    }

    if model.is_empty() {
        let _ = writeln!(err, "ares: no model is chosen.");
        let _ = writeln!(
            err,
            "Set `model` under [ai] in the config file, or pass --model NAME."
        );
        let _ = writeln!(
            err,
            "`ollama list` shows the models installed on this machine."
        );
        if !is_instant {
            let _ = write!(out, "{}", ai_ask::render_facts(&facts));
        }
        return 1;
    }

    let ollama = match Ollama::new(OllamaSettings {
        model,
        port: p.cfg.ai.ollama_port,
        timeout: Duration::from_secs(p.cfg.ai.timeout_secs),
        unload_after: p.cfg.ai.unload_after,
    }) {
        Ok(o) => o,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            if !is_attn {
                let _ = write!(out, "{}", ai_ask::render_facts(&facts));
            }
            return 1;
        }
    };
    let _ = writeln!(
        err,
        "ares: facts ready in {:.1}s (local scan {:.1}s, GitHub {:.1}s)",
        started.elapsed().as_secs_f64(),
        scanned.as_secs_f64(),
        github.as_secs_f64()
    );
    let _ = writeln!(
        err,
        "ares: asking {} on this machine (waits up to {} seconds)...",
        ollama.model(),
        p.cfg.ai.timeout_secs
    );
    // Each statement is shown the moment it has been verified, while the
    // model is still writing the rest.
    let typing = if env.stdout_is_tty && p.cfg.ui.animate {
        Some(TYPING_DELAY)
    } else {
        None
    };
    let mut header_printed = false;
    let summary_header = format!(
        "\n{}\n",
        style.paint(
            &format!(
                "AI summary ({} via local Ollama; checked against measured facts):",
                ollama.model()
            ),
            crate::style::Role::Dim
        )
    );
    let asked = Instant::now();
    let result = ai_ask::ask_with(
        &payload.text,
        &facts,
        args.alias,
        args.show_rejected,
        &ollama,
        &mut |c| {
            if let Some(line) = ai_ask::render_statement(c, &facts, args.alias) {
                if is_instant && !header_printed {
                    let _ = out.write_all(summary_header.as_bytes());
                    header_printed = true;
                }
                type_out(out, &line, typing);
            }
        },
    );
    let _ = writeln!(
        err,
        "ares: the model took {:.1}s.",
        asked.elapsed().as_secs_f64()
    );
    match result {
        Ok(ai_ask::Asked {
            outcome: ai_ask::Outcome::Answered { shown, rejected },
            streamed,
            cut_off,
        }) => {
            if cut_off {
                let _ = writeln!(
                    err,
                    "ares: the model's answer was cut off; only its finished statements are shown."
                );
            }
            if is_instant && !header_printed {
                let _ = out.write_all(summary_header.as_bytes());
            }
            let tail = ai_ask::render_tail(
                &shown,
                streamed,
                &rejected,
                &facts,
                args.alias,
                ollama.model(),
            );
            type_out(out, &tail, typing);
            0
        }
        Ok(ai_ask::Asked {
            outcome: ai_ask::Outcome::Unusable { reason, rejected },
            ..
        }) => {
            let _ = writeln!(err, "ares: the model's answer could not be used: {reason}.");
            if !rejected.is_empty() {
                let _ = write!(
                    err,
                    "{}",
                    ai_ask::render_rejections(&rejected, &facts, args.alias)
                );
            }
            if is_instant {
                let label = if is_attn {
                    "ranked attention"
                } else {
                    "neglected"
                };
                let _ = writeln!(err, "ares: {label} list was shown above.");
            } else {
                let _ = writeln!(err, "ares: showing the measured facts instead.");
                let _ = write!(out, "{}", ai_ask::render_facts(&facts));
            }
            0
        }
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            let _ = writeln!(
                err,
                "Without a model, `ares status` and `ares stale` show the same measured facts."
            );
            if !is_attn {
                let _ = write!(out, "{}", ai_ask::render_facts(&facts));
            }
            1
        }
    }
}

/// Delay between characters of a typed answer.
const TYPING_DELAY: Duration = Duration::from_millis(6);

/// Write `text`, one character at a time with a short pause when `delay` is
/// set, so an answer looks like it is being written. Flushes as it goes so
/// each piece appears at once.
fn type_out(out: &mut dyn Write, text: &str, delay: Option<Duration>) {
    match delay {
        None => {
            let _ = out.write_all(text.as_bytes());
        }
        Some(d) => {
            let mut buf = [0u8; 4];
            for ch in text.chars() {
                let _ = out.write_all(ch.encode_utf8(&mut buf).as_bytes());
                let _ = out.flush();
                std::thread::sleep(d);
            }
        }
    }
    let _ = out.flush();
}

fn print_dry_run(
    args: &AskArgs,
    facts: &facts::Facts,
    payload: &payload::Payload,
    out: &mut dyn Write,
) {
    let _ = writeln!(
        out,
        "Dry run: nothing was sent anywhere. Below is exactly what a model would receive."
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Facts:             {} included, {} left out",
        payload.included, payload.omitted
    );
    let _ = writeln!(
        out,
        "Size:              {} bytes, about {} tokens (an estimate)",
        payload.bytes(),
        payload.estimated_tokens()
    );
    let _ = writeln!(
        out,
        "Repository names:  {}",
        if args.alias {
            "replaced with R1, R2, ..."
        } else {
            "real names"
        }
    );
    let _ = writeln!(
        out,
        "GitHub data:       {}",
        if args.online {
            "included (fetched through gh)"
        } else {
            "not included (add --online to include it)"
        }
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "----- payload begins -----");
    let _ = write!(out, "{}", payload.text);
    let _ = writeln!(out, "----- payload ends -----");

    if args.alias && !facts.names.is_empty() {
        const SHOWN: usize = 50;
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Alias key (this stays on your machine and is never part of the payload):"
        );
        for (i, name) in facts.names.iter().take(SHOWN).enumerate() {
            let _ = writeln!(out, "  R{} = {}", i + 1, name);
        }
        if facts.names.len() > SHOWN {
            let _ = writeln!(out, "  ... and {} more", facts.names.len() - SHOWN);
        }
    }
}
