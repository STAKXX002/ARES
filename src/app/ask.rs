use super::github::online_activity;
use super::{
    load_note_for_repo, load_parked_set, prepare, shell_quote, Env, Prepared, StderrProgress,
    GH_TIMEOUT,
};
use crate::ai::ask as ai_ask;
use crate::ai::groq;
use crate::ai::intent::{self, Intent, RankDirection, RankMetric};
use crate::ai::ollama::{Ollama, Settings as OllamaSettings};
use crate::ai::payload;
use crate::attention;
use crate::cli::{AskArgs, Global, ReposArgs};
use crate::config;
use crate::discovery::{self, RepoMatchError};
use crate::facts::{self, Fact, Facts, Kind};
use crate::gh;
use crate::history;
use crate::redact::clean_terminal;
use crate::render::{self, RankRow, RenderOptions, SingleRepoReport};
use crate::repo::{self, Remote};
use crate::secret;
use crate::stale;
use crate::store::{canonical_repo_key, Store};
use crate::timefmt;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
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

    // `--explain` always stays on local Ollama using `[ai] model` when `--groq` is set.
    let explain_model = if args.groq {
        p.cfg.ai.model.clone()
    } else {
        args.model.clone().unwrap_or_else(|| p.cfg.ai.model.clone())
    };
    let router_model = if args.groq {
        args.model
            .clone()
            .unwrap_or_else(|| p.cfg.ai.groq_model.clone())
    } else {
        explain_model.clone()
    };
    let question = args.question.as_deref().unwrap_or("");
    let started = Instant::now();

    // 1. Explicit `--repo <selector>`: print that repository's status from code
    //    with no model call (unless `--explain` is passed).
    if let Some(selector) = args.repo.as_deref() {
        return handle_repo_flag(selector, &p, args, &explain_model, env, out, err, started);
    }

    // 2. Existing instant shortcuts (`attention` and `neglected`).
    let is_attn = attention::is_attention_question(question);
    let is_neglected = stale::is_neglected_question(question);
    if is_attn || is_neglected {
        return handle_list_intent(
            if is_attn {
                Intent::Attention
            } else {
                Intent::Neglected
            },
            question,
            &p,
            args,
            &explain_model,
            env,
            out,
            err,
            started,
        );
    }

    // 3. All other questions go through the JSON-schema intent router.
    let repo_names: Vec<String> = p
        .found
        .repos
        .iter()
        .map(|path| {
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string())
        })
        .collect();
    // Groq always aliases discovered repository names (`R1`, `R2`, ...).
    let router_alias = args.groq || args.alias;
    let router_prompt = intent::build_prompt(question, &repo_names, router_alias);
    if args.dry_run {
        if args.groq {
            let body = groq::request_body(&router_model, &router_prompt);
            print_groq_dry_run(&body, &repo_names, out);
        } else {
            print_router_dry_run(args, &router_prompt, &repo_names, out);
        }
        return 0;
    }

    let raw_reply = if args.groq {
        let file_path = secret::key_file_path(
            env.xdg_config_home.as_deref(),
            env.home.as_deref().and_then(Path::to_str),
        );
        let (api_key, _) = match secret::resolve_groq_key(
            env.groq_api_key.as_deref(),
            &env.secret_tool_program,
            file_path.as_deref(),
        ) {
            Ok(v) => v,
            Err(e) => {
                let _ = writeln!(err, "ares: {e}");
                return 1;
            }
        };
        match groq::route(
            &env.curl_program,
            &api_key,
            &router_model,
            &router_prompt,
            Duration::from_secs(p.cfg.ai.timeout_secs),
        ) {
            Ok(content) => Some(content),
            Err(e) => {
                let _ = writeln!(err, "ares: {e}");
                return 1;
            }
        }
    } else {
        let ollama = match build_ollama(&router_model, &p, err) {
            Ok(o) => o,
            Err(code) => return code,
        };
        match ollama.complete_with_schema(&router_prompt, intent::schema(), &mut |_| {}) {
            Ok(reply) if !reply.truncated => Some(reply.text),
            Ok(_) => None,
            Err(crate::ai::ollama::BackendError::BadResponse(_)) => None,
            Err(e) => {
                let _ = writeln!(err, "ares: {e}");
                return 1;
            }
        }
    };

    let routed = match raw_reply {
        Some(text) => {
            let mut parsed = intent::parse(&text);
            if router_alias {
                if let Intent::RepoStatus { name } = &parsed {
                    parsed = match intent::de_alias_name(name, &repo_names) {
                        Some(real) => Intent::RepoStatus { name: real },
                        None => Intent::Unsupported,
                    };
                }
            }
            // If the question contains the exact name of one discovered repo
            // and the model did not say unsupported/ci_status/open_prs (and is
            // not a comparison using "than"), treat it as repo_status.
            let is_comparison = question
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|w| w.eq_ignore_ascii_case("than"));
            if !matches!(
                parsed,
                Intent::Unsupported | Intent::CiStatus | Intent::OpenPrs
            ) && !is_comparison
            {
                if let Some(name) = intent::find_exact_repo_mention(question, &repo_names) {
                    parsed = Intent::RepoStatus { name };
                }
            }
            parsed
        }
        None => Intent::Unsupported,
    };
    let model = explain_model;

    match routed {
        Intent::RepoStatus { name } => {
            match discovery::resolve_repo_by_name(&name, &p.found.repos, &env.cwd) {
                Ok(path) => handle_single_repo(&path, &p, args, &model, env, out, err, started),
                Err(RepoMatchError::Ambiguous(paths)) => {
                    let clean_name = clean_terminal(&name, '?');
                    let _ = writeln!(out, "Read as: status of {clean_name} (ambiguous)");
                    print_ambiguity(&name, &paths, &p.found.repos, &env.cwd, err);
                    1
                }
                Err(RepoMatchError::NotFound { suggestions }) => {
                    let clean_name = clean_terminal(&name, '?');
                    let _ = writeln!(out, "{}", intent::render_read_as(&Intent::Unsupported));
                    let _ = writeln!(out, "No discovered repository matched '{clean_name}'.");
                    if !suggestions.is_empty() {
                        let clean_s: Vec<String> =
                            suggestions.iter().map(|s| clean_terminal(s, '?')).collect();
                        let _ = writeln!(out, "Did you mean: {}?", clean_s.join(", "));
                    }
                    0
                }
            }
        }
        Intent::Rank { metric, direction } => {
            handle_rank(metric, direction, &p, args, &model, env, out, err, started)
        }
        Intent::Neglected => handle_list_intent(
            Intent::Neglected,
            question,
            &p,
            args,
            &model,
            env,
            out,
            err,
            started,
        ),
        Intent::Attention => handle_list_intent(
            Intent::Attention,
            question,
            &p,
            args,
            &model,
            env,
            out,
            err,
            started,
        ),
        Intent::CiStatus | Intent::OpenPrs => {
            handle_github_intent(routed, question, &p, args, &model, env, out, err, started)
        }
        Intent::Unsupported => {
            let _ = writeln!(out, "{}", intent::render_read_as(&Intent::Unsupported));
            let _ = writeln!(
                out,
                "ARES cannot answer this question from the measured facts."
            );
            0
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_repo_flag(
    selector: &str,
    p: &Prepared,
    args: &AskArgs,
    model: &str,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
    started: Instant,
) -> i32 {
    if p.found.repos.is_empty() {
        let _ = writeln!(
            err,
            "ares: no scan roots configured or no repositories found."
        );
        return 1;
    }
    match discovery::resolve_repo_by_name(selector, &p.found.repos, &env.cwd) {
        Ok(path) => handle_single_repo(&path, p, args, model, env, out, err, started),
        Err(RepoMatchError::Ambiguous(paths)) => {
            print_ambiguity(selector, &paths, &p.found.repos, &env.cwd, err);
            1
        }
        Err(RepoMatchError::NotFound { suggestions }) => {
            let clean_q = clean_terminal(selector, '?');
            let _ = writeln!(err, "ares: no repository matching '{clean_q}'.");
            if !suggestions.is_empty() {
                let clean_s: Vec<String> =
                    suggestions.iter().map(|s| clean_terminal(s, '?')).collect();
                let _ = writeln!(err, "Did you mean: {}?", clean_s.join(", "));
            }
            1
        }
    }
}

fn print_ambiguity(
    query: &str,
    paths: &[PathBuf],
    all_repos: &[PathBuf],
    cwd: &Path,
    err: &mut dyn Write,
) {
    let clean_q = clean_terminal(query, '?');
    let _ = writeln!(err, "ares: '{clean_q}' matches multiple repositories:");
    for path in paths {
        let clean_p = clean_terminal(&path.display().to_string(), '?');
        let sel = discovery::unique_selector(path, all_repos, cwd);
        let clean_sel = clean_terminal(&sel, '?');
        let _ = writeln!(err, "  {clean_p}");
        let _ = writeln!(err, "    try: ares ask --repo {}", shell_quote(&clean_sel));
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_single_repo(
    path: &Path,
    p: &Prepared,
    args: &AskArgs,
    model: &str,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
    started: Instant,
) -> i32 {
    let timeout = p.cfg.git_timeout();
    let rep = repo::inspect(path, timeout);
    let last = repo::last_commit_time(path, timeout);
    let commits = repo::commit_count(path, timeout);
    let remote = repo::remote_report(path, timeout);
    let parked_keys = load_parked_set(env, err);
    let is_parked = parked_keys.contains(&canonical_repo_key(&rep.path));
    let note = load_note_for_repo(env, &rep.path, err);
    let scanned = started.elapsed();

    let single = SingleRepoReport {
        report: &rep,
        last_commit: &last,
        commit_count: &commits,
        parked: is_parked,
        note: note.as_ref(),
    };

    if args.dry_run || args.explain {
        let origin = repo::origin_of(&remote.remote, &p.cfg.github.accounts);
        let parked_paths: HashSet<&Path> = if is_parked {
            [rep.path.as_path()].into_iter().collect()
        } else {
            HashSet::new()
        };
        let other_paths: HashSet<&Path> = if origin == repo::Origin::Other {
            [rep.path.as_path()].into_iter().collect()
        } else {
            HashSet::new()
        };
        let stale_report = stale::classify_with_exclusions(
            &[(rep.clone(), last.clone())],
            env.now_secs,
            p.cfg.stale.days,
            &parked_paths,
            &other_paths,
        );
        let online = if args.online {
            let sem = gh::fetch::Semaphore::new(
                p.cfg.git.max_parallel.min(gh::fetch::MAX_NETWORK_WORKERS),
            );
            let act = online_activity(
                p,
                &[remote],
                env,
                &|_| origin != repo::Origin::Other,
                &sem,
                None,
            );
            Some(act)
        } else {
            None
        };
        let github = started.elapsed() - scanned;
        // Notes are intentionally never passed to facts or model payloads.
        let mut f = facts::build_with_parked(
            std::slice::from_ref(&rep),
            &stale_report,
            online.as_deref(),
            Some(&[origin]),
            None,
            None,
            Some(&[is_parked]),
        );
        if let Ok(n) = commits {
            let id = f.facts.len() + 1;
            f.facts.push(Fact {
                id,
                kind: Kind::CommitCount,
                subject: Some(0),
                predicate: format!(
                    "has {} on local branches.",
                    if n == 1 {
                        "1 commit".to_string()
                    } else {
                        format!("{n} commits")
                    }
                ),
            });
        }
        let q = args
            .question
            .clone()
            .unwrap_or_else(|| format!("Status of {}", rep.name));
        let payload = payload::build(&q, &f, &payload::Options { alias: args.alias });
        if args.dry_run {
            print_dry_run(args, &f, &payload, out);
            return 0;
        }
        let _ = writeln!(
            out,
            "{}",
            intent::render_read_as(&Intent::RepoStatus {
                name: rep.name.clone()
            })
        );
        let _ = write!(
            out,
            "{}",
            render::single_repo(&single, env.now_secs, env.style())
        );
        let _ = out.flush();
        return run_explain(
            &f,
            &payload,
            "single repository status",
            model,
            p,
            args,
            env,
            out,
            err,
            started,
            scanned,
            github,
        );
    }

    let _ = writeln!(
        out,
        "{}",
        intent::render_read_as(&Intent::RepoStatus {
            name: rep.name.clone()
        })
    );
    let _ = write!(
        out,
        "{}",
        render::single_repo(&single, env.now_secs, env.style())
    );
    let _ = out.flush();
    0
}

#[allow(clippy::too_many_arguments)]
fn handle_rank(
    metric: RankMetric,
    direction: RankDirection,
    p: &Prepared,
    args: &AskArgs,
    model: &str,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
    started: Instant,
) -> i32 {
    let timeout = p.cfg.git_timeout();
    let workers = p.cfg.git.max_parallel;
    let check_accounts = !p.cfg.github.accounts.is_empty();

    let fused = {
        let progress = StderrProgress::new("Scanning repositories", env.stderr_is_tty);
        let cb = |d: usize, t: usize| progress.update(d, t);
        let res = repo::par_map_progress(
            &p.found.repos,
            workers,
            |path| {
                let rep = repo::inspect(path, timeout);
                let origin = if check_accounts {
                    let remote = repo::remote_report(path, timeout);
                    repo::origin_of(&remote.remote, &p.cfg.github.accounts)
                } else {
                    repo::Origin::Unknown
                };
                let extra = match metric {
                    RankMetric::Commits => repo::commit_count(path, timeout).map(Some),
                    RankMetric::LastCommit => repo::last_commit_time(path, timeout),
                    RankMetric::Uncommitted => Ok(None),
                };
                (rep, origin, extra)
            },
            Some(&cb),
        );
        progress.finish();
        res
    };
    let scanned = started.elapsed();

    let mut rows: Vec<RankRow> = Vec::new();
    let mut other_account_count = 0usize;
    let mut no_commits_count = 0usize;
    let mut clean_omitted = 0usize;
    let mut unreadable: Vec<String> = Vec::new();

    for (rep, origin, extra) in fused {
        if origin == repo::Origin::Other {
            other_account_count += 1;
            continue;
        }
        match metric {
            RankMetric::Commits => match extra {
                Ok(Some(n)) => rows.push(RankRow {
                    name: rep.name,
                    path: rep.path,
                    value: n,
                }),
                _ => unreadable.push(rep.name),
            },
            RankMetric::LastCommit => match extra {
                Ok(Some(ts)) => rows.push(RankRow {
                    name: rep.name,
                    path: rep.path,
                    value: ts,
                }),
                Ok(None) => no_commits_count += 1,
                Err(_) => unreadable.push(rep.name),
            },
            RankMetric::Uncommitted => match rep.state {
                Ok(s) => {
                    // Omit zero rows only for highest uncommitted; keep them for lowest.
                    if direction == RankDirection::Highest && s.changed_files == 0 {
                        clean_omitted += 1;
                    } else {
                        rows.push(RankRow {
                            name: rep.name,
                            path: rep.path,
                            value: s.changed_files as u64,
                        });
                    }
                }
                Err(_) => unreadable.push(rep.name),
            },
        }
    }

    rows.sort_by(|a, b| {
        let ord = match direction {
            RankDirection::Highest => b.value.cmp(&a.value),
            RankDirection::Lowest => a.value.cmp(&b.value),
        };
        ord.then_with(|| a.path.cmp(&b.path))
    });
    unreadable.sort();

    let _ = writeln!(
        out,
        "{}",
        intent::render_read_as(&Intent::Rank { metric, direction })
    );
    let q_text = args.question.as_deref().unwrap_or("");
    if metric == RankMetric::LastCommit
        && q_text.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| {
            let l = w.to_ascii_lowercase();
            matches!(l.as_str(), "push" | "pushed" | "pushes" | "pushing")
        })
    {
        let _ = writeln!(
            out,
            "Note: push times are not stored locally; ranked by last local commit time instead."
        );
    }
    let _ = write!(
        out,
        "{}",
        render::rank_report(
            metric,
            direction,
            &rows,
            other_account_count,
            no_commits_count,
            clean_omitted,
            &unreadable,
            env.now_secs,
            &p.found.errors,
        )
    );
    let _ = out.flush();

    if !args.explain {
        return 0;
    }

    // Build ranking facts (note-free) for optional `--explain` wording.
    let mut names = Vec::new();
    let mut facts_vec = Vec::new();
    for (i, r) in rows.iter().take(10).enumerate() {
        names.push(clean_terminal(&r.name, '?'));
        let (kind, pred) = match metric {
            RankMetric::Commits => (
                Kind::CommitCount,
                format!(
                    "has {} on local branches.",
                    if r.value == 1 {
                        "1 commit".to_string()
                    } else {
                        format!("{} commits", r.value)
                    }
                ),
            ),
            RankMetric::LastCommit => (
                Kind::Summary,
                format!(
                    "last committed on {}.",
                    timefmt::format_utc(r.value)
                        .chars()
                        .take(10)
                        .collect::<String>()
                ),
            ),
            RankMetric::Uncommitted => (
                Kind::Uncommitted,
                format!(
                    "has {} uncommitted.",
                    if r.value == 1 {
                        "1 file".to_string()
                    } else {
                        format!("{} files", r.value)
                    }
                ),
            ),
        };
        facts_vec.push(Fact {
            id: i + 1,
            kind,
            subject: Some(i),
            predicate: pred,
        });
    }
    let f = Facts {
        names,
        facts: facts_vec,
        omitted: 0,
    };
    let q = args.question.as_deref().unwrap_or("");
    let payload = payload::build(q, &f, &payload::Options { alias: args.alias });
    run_explain(
        &f,
        &payload,
        "ranking",
        model,
        p,
        args,
        env,
        out,
        err,
        started,
        scanned,
        Duration::ZERO,
    )
}

#[allow(clippy::too_many_arguments)]
fn handle_github_intent(
    intent: Intent,
    question: &str,
    p: &Prepared,
    args: &AskArgs,
    model: &str,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
    started: Instant,
) -> i32 {
    let _ = writeln!(out, "{}", intent::render_read_as(&intent));
    if !args.online {
        let _ = writeln!(
            out,
            "This question needs --online to check GitHub (via your gh login). Re-run with --online."
        );
        return 1;
    }

    let remotes = repo::remote_reports(&p.found.repos, p.cfg.git_timeout(), p.cfg.git.max_parallel);
    let origins: Vec<repo::Origin> = remotes
        .iter()
        .map(|r| repo::origin_of(&r.remote, &p.cfg.github.accounts))
        .collect();
    let scanned = started.elapsed();

    let online = {
        let progress = StderrProgress::new("Checking GitHub", env.stderr_is_tty);
        let cb = |d: usize, t: usize| progress.update(d, t);
        let sem =
            gh::fetch::Semaphore::new(p.cfg.git.max_parallel.min(gh::fetch::MAX_NETWORK_WORKERS));
        let res = online_activity(
            p,
            &remotes,
            env,
            &|i| origins[i] != repo::Origin::Other,
            &sem,
            Some(&cb),
        );
        progress.finish();
        res
    };
    let github = started.elapsed() - scanned;

    let style = env.style();
    let rendered = match intent {
        Intent::CiStatus => render::ci_status(&remotes, &online, &origins, &p.found.errors, style),
        Intent::OpenPrs => render::open_prs(&remotes, &online, &origins, &p.found.errors, style),
        _ => unreachable!(),
    };
    let _ = write!(out, "{rendered}");
    let _ = out.flush();

    let mut attempted = 0usize;
    let mut failed = 0usize;
    for res in online.iter().flatten() {
        attempted += 1;
        if res.is_err() {
            failed += 1;
        }
    }

    if args.explain {
        let reports =
            repo::inspect_all(&p.found.repos, p.cfg.git_timeout(), p.cfg.git.max_parallel);
        let stale_report = stale::StaleReport {
            days: p.cfg.stale.days,
            total: reports.len(),
            ..stale::StaleReport::default()
        };
        let f = facts::build_with_parked(
            &reports,
            &stale_report,
            Some(&online),
            Some(&origins),
            None,
            None,
            None,
        );
        let payload = payload::build(question, &f, &payload::Options { alias: args.alias });
        let label = if matches!(intent, Intent::CiStatus) {
            "CI status"
        } else {
            "open pull requests"
        };
        let code = run_explain(
            &f, &payload, label, model, p, args, env, out, err, started, scanned, github,
        );
        if attempted > 0 && failed == attempted {
            return 1;
        }
        return code;
    }

    if attempted > 0 && failed == attempted {
        1
    } else {
        0
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_list_intent(
    intent: Intent,
    question: &str,
    p: &Prepared,
    args: &AskArgs,
    model: &str,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
    started: Instant,
) -> i32 {
    let is_attn = matches!(intent, Intent::Attention);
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
                p,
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
    let _ = writeln!(out, "{}", intent::render_read_as(&intent));
    if is_attn {
        let _ = write!(out, "{}", attention::render_styled(&attn_report, style));
    } else {
        let stale_opts = RenderOptions {
            voice: p.voice,
            day: env.now_secs / 86_400,
            dirty_only: false,
        };
        let _ = write!(
            out,
            "{}",
            render::stale(&stale_report, &p.found.errors, &stale_opts)
        );
    }
    let _ = out.flush();
    if !args.explain {
        return 0;
    }

    let label = if is_attn {
        "ranked attention"
    } else {
        "neglected"
    };
    run_explain(
        &facts, &payload, label, model, p, args, env, out, err, started, scanned, github,
    )
}

fn build_ollama(model: &str, p: &Prepared, err: &mut dyn Write) -> Result<Ollama, i32> {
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
        return Err(1);
    }
    Ollama::new(OllamaSettings {
        model: model.to_string(),
        port: p.cfg.ai.ollama_port,
        timeout: Duration::from_secs(p.cfg.ai.timeout_secs),
        unload_after: p.cfg.ai.unload_after,
    })
    .map_err(|e| {
        let _ = writeln!(err, "ares: {e}");
        1
    })
}

#[allow(clippy::too_many_arguments)]
fn run_explain(
    facts: &Facts,
    payload: &payload::Payload,
    list_label: &str,
    model: &str,
    p: &Prepared,
    args: &AskArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
    started: Instant,
    scanned: Duration,
    github: Duration,
) -> i32 {
    let ollama = match build_ollama(model, p, err) {
        Ok(o) => o,
        Err(code) => return code,
    };
    let style = env.style();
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
                "AI summary ({} via local Ollama; ids, numbers, and claim words matched, meaning not verified):",
                ollama.model()
            ),
            crate::style::Role::Dim
        )
    );
    let asked = Instant::now();
    let result = ai_ask::ask_with(
        &payload.text,
        facts,
        args.alias,
        args.show_rejected,
        &ollama,
        &mut |c| {
            if let Some(line) = ai_ask::render_statement(c, facts, args.alias) {
                if !header_printed {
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
            if !header_printed {
                let _ = out.write_all(summary_header.as_bytes());
            }
            let tail = ai_ask::render_tail(
                &shown,
                streamed,
                &rejected,
                facts,
                args.alias,
                ollama.model(),
            );
            type_out(out, &tail, typing);
            0
        }
        Ok(ai_ask::Asked {
            outcome: ai_ask::Outcome::CannotAnswer,
            ..
        }) => {
            let _ = writeln!(out, "\nThe measured facts do not answer this question.");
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
                    ai_ask::render_rejections(&rejected, facts, args.alias)
                );
            }
            let _ = writeln!(err, "ares: {list_label} output was shown above.");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            let _ = writeln!(
                err,
                "Without a model, `ares status` and `ares stale` show the same measured facts."
            );
            1
        }
    }
}

/// Delay between characters of a typed answer.
const TYPING_DELAY: Duration = Duration::from_millis(6);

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

fn print_groq_dry_run(body_json: &str, repo_names: &[String], out: &mut dyn Write) {
    let _ = writeln!(
        out,
        "Dry run: nothing was sent anywhere and no key was read. Below is the exact request Groq would receive."
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "Method:            POST");
    let _ = writeln!(out, "URL:               {}", groq::GROQ_ENDPOINT);
    let _ = writeln!(out, "Header:            Content-Type: application/json");
    let _ = writeln!(out, "Header:            Authorization: Bearer [redacted]");
    let _ = writeln!(out, "Size:              {} bytes", body_json.len());
    let _ = writeln!(out, "Repository names:  replaced with R1, R2, ...");
    let _ = writeln!(out);
    let _ = writeln!(out, "----- body begins -----");
    let _ = writeln!(out, "{body_json}");
    let _ = writeln!(out, "----- body ends -----");

    if !repo_names.is_empty() {
        const SHOWN: usize = 50;
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Alias key (this stays on your machine and is never part of the request):"
        );
        for (i, name) in repo_names.iter().take(SHOWN).enumerate() {
            let _ = writeln!(out, "  R{} = {}", i + 1, clean_terminal(name, '?'));
        }
        if repo_names.len() > SHOWN {
            let _ = writeln!(out, "  ... and {} more", repo_names.len() - SHOWN);
        }
    }
}

fn print_router_dry_run(args: &AskArgs, prompt: &str, repo_names: &[String], out: &mut dyn Write) {
    let _ = writeln!(
        out,
        "Dry run: nothing was sent anywhere. Below is exactly what the intent router would receive."
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Size:              {} bytes, about {} tokens (an estimate)",
        prompt.len(),
        prompt.len().div_ceil(4)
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
    let _ = writeln!(out);
    let _ = writeln!(out, "----- prompt begins -----");
    let _ = write!(out, "{prompt}");
    let _ = writeln!(out, "----- prompt ends -----");

    if args.alias && !repo_names.is_empty() {
        const SHOWN: usize = 50;
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Alias key (this stays on your machine and is never part of the prompt):"
        );
        for (i, name) in repo_names.iter().take(SHOWN).enumerate() {
            let _ = writeln!(out, "  R{} = {}", i + 1, clean_terminal(name, '?'));
        }
        if repo_names.len() > SHOWN {
            let _ = writeln!(out, "  ... and {} more", repo_names.len() - SHOWN);
        }
    }
}

fn print_dry_run(args: &AskArgs, facts: &Facts, payload: &payload::Payload, out: &mut dyn Write) {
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
