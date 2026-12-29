use super::{load_config, resolve_voice, Env, StderrProgress};
use crate::attention;
use crate::cli::{Global, NoteArgs, ParkArgs};
use crate::config;
use crate::discovery;
use crate::render;
use crate::repo;
use crate::store::Store;
use std::io::Write;
use std::path::Path;

pub(super) fn cmd_today(
    global: &Global,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (cfg, path, _) = match load_config(global, env) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return 1;
        }
    };
    if let Err(e) = resolve_voice(global, &cfg) {
        let _ = writeln!(err, "ares: {e}");
        return 2;
    }
    if cfg.scan.roots.is_empty() {
        let where_ = path
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "your config file".to_string());
        let _ = writeln!(out, "No scan roots configured yet.");
        let _ = writeln!(out, "Add roots to {where_}:");
        let _ = writeln!(out);
        let _ = writeln!(out, "  [scan]");
        let _ = writeln!(out, "  roots = [\"~/code\"]");
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Or run `ares repos ~/code`. Use `ares help` for all commands."
        );
        return 0;
    }

    let found = discovery::discover(&cfg.scan.roots, &cfg.scan_options());
    let timeout = cfg.git_timeout();
    let workers = cfg.git.max_parallel;
    let check_accounts = !cfg.github.accounts.is_empty();

    let fused = {
        let progress = StderrProgress::new("Scanning repositories", env.stderr_is_tty);
        let cb = |d: usize, t: usize| progress.update(d, t);
        let res = repo::par_map_progress(
            &found.repos,
            workers,
            |path| {
                let (rep, mtime) =
                    repo::inspect_with_mtime(path, timeout, repo::MAX_STAT_FILES_PER_REPO);
                let last = repo::last_commit_time(path, timeout);
                let origin = if check_accounts {
                    let remote = repo::remote_report(path, timeout);
                    repo::origin_of(&remote.remote, &cfg.github.accounts)
                } else {
                    repo::Origin::Unknown
                };
                (rep, mtime, last, origin)
            },
            Some(&cb),
        );
        progress.finish();
        res
    };

    let mut reports = Vec::with_capacity(fused.len());
    let mut file_mtimes = Vec::with_capacity(fused.len());
    let mut last_commits = Vec::with_capacity(fused.len());
    let mut origins = Vec::with_capacity(fused.len());
    for (rep, mtime, last, origin) in fused {
        reports.push(rep);
        file_mtimes.push(mtime);
        last_commits.push(last);
        origins.push(origin);
    }
    let origin_slice = check_accounts.then_some(origins.as_slice());
    let attn = attention::build(&reports, None, origin_slice);

    let mut repo_notes = std::collections::HashMap::new();
    if let Some(db) = config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        match Store::open_read_only(&db) {
            Ok(Some((store, ver))) if ver >= 3 => match store.load_notes() {
                Ok(all_notes) => {
                    for r in &reports {
                        let key = crate::store::canonical_repo_key(&r.path);
                        if let Some(n) = all_notes.get(&key) {
                            repo_notes.insert(r.path.clone(), n.clone());
                        }
                    }
                }
                Err(e) => {
                    let msg = crate::redact::clean_terminal(&e.to_string(), ' ');
                    let _ = writeln!(err, "ares: warning: could not read notes: {msg}");
                }
            },
            Ok(Some(_)) | Ok(None) => {}
            Err(e) => {
                let msg = crate::redact::clean_terminal(&e.to_string(), ' ');
                let _ = writeln!(err, "ares: warning: could not read notes: {msg}");
            }
        }
    }

    let _ = write!(
        out,
        "{}",
        render::today_styled(
            &reports,
            &file_mtimes,
            &last_commits,
            &attn,
            &repo_notes,
            &found.errors,
            env.now_secs,
            env.style(),
        )
    );
    0
}

fn sanitize_note_input(raw: &str) -> Result<String, String> {
    let cleaned = crate::redact::clean_terminal(raw, ' ')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        return Err("note text cannot be empty (use `ares note --clear` to remove it)".to_string());
    }
    let count = cleaned.chars().count();
    if count > crate::store::MAX_NOTE_CHARS {
        return Err(format!(
            "note is too long ({count} characters; maximum is {})",
            crate::store::MAX_NOTE_CHARS
        ));
    }
    Ok(cleaned)
}

fn shell_quote(s: &str) -> String {
    let safe = !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./=:@+".contains(&b));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn warn_if_hidden_from_discovery(
    cfg: &config::Config,
    repo_root: &Path,
    verb: &str,
    err: &mut dyn Write,
) {
    if cfg.scan.roots.is_empty() {
        let _ = writeln!(
            err,
            "ares: {verb}, but no scan roots are configured so bare `ares` and `stale` won't see it yet."
        );
    } else {
        let target_key = crate::store::canonical_repo_key(repo_root);
        let found = discovery::discover(&cfg.scan.roots, &cfg.scan_options());
        let visible = found
            .repos
            .iter()
            .any(|p| crate::store::canonical_repo_key(p) == target_key);
        if !visible {
            let _ = writeln!(
                err,
                "ares: {verb}, but bare `ares` won't show it (repository is outside configured scan roots or skipped by discovery)."
            );
        }
    }
}

fn resolve_target_repo(
    cfg: &config::Config,
    repo_flag: Option<&str>,
    cmd_name: &str,
    tail: &str,
    env: &Env,
    err: &mut dyn Write,
) -> Option<(std::path::PathBuf, bool)> {
    if let Some(query) = repo_flag {
        if cfg.scan.roots.is_empty() {
            let _ = writeln!(
                err,
                "ares: no scan roots configured; add [scan] roots to look up repositories by --repo."
            );
            return None;
        }
        let found = discovery::discover(&cfg.scan.roots, &cfg.scan_options());
        match discovery::resolve_repo_by_name(query, &found.repos, &env.cwd) {
            Ok(path) => Some((path, true)),
            Err(discovery::RepoMatchError::Ambiguous(paths)) => {
                let clean_q = crate::redact::clean_terminal(query, '?');
                let _ = writeln!(err, "ares: '{clean_q}' matches multiple repositories:");
                for p in paths {
                    let clean_p = crate::redact::clean_terminal(&p.display().to_string(), '?');
                    let sel = discovery::unique_selector(&p, &found.repos, &env.cwd);
                    let clean_sel = crate::redact::clean_terminal(&sel, '?');
                    let _ = writeln!(err, "  {clean_p}");
                    let _ = writeln!(
                        err,
                        "    try: ares {cmd_name} --repo {}{tail}",
                        shell_quote(&clean_sel)
                    );
                }
                None
            }
            Err(discovery::RepoMatchError::NotFound { suggestions }) => {
                let clean_q = crate::redact::clean_terminal(query, '?');
                let _ = writeln!(err, "ares: no repository matching '{clean_q}'.");
                if !suggestions.is_empty() {
                    let clean_s: Vec<String> = suggestions
                        .iter()
                        .map(|s| crate::redact::clean_terminal(s, '?'))
                        .collect();
                    let _ = writeln!(err, "Did you mean: {}?", clean_s.join(", "));
                }
                None
            }
        }
    } else {
        match discovery::find_repo_root(&env.cwd) {
            Some(p) => Some((p, false)),
            None => {
                let _ = writeln!(
                    err,
                    "ares: current directory is not inside a git repository."
                );
                None
            }
        }
    }
}

pub(super) fn cmd_park(
    global: &Global,
    args: &ParkArgs,
    park: bool,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let cmd_name = if park { "park" } else { "unpark" };
    let (cfg, _, _) = match load_config(global, env) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return 1;
        }
    };
    let Some((repo_root, via_repo_flag)) =
        resolve_target_repo(&cfg, args.repo.as_deref(), cmd_name, "", env, err)
    else {
        return 1;
    };
    let repo_name = crate::redact::clean_terminal(
        &repo_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| repo_root.display().to_string()),
        '?',
    );
    let db = match config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(err, "ares: cannot locate database: HOME is not set.");
            return 1;
        }
    };

    if !park {
        match Store::open_read_only(&db) {
            Ok(Some((store, ver))) if ver >= 5 => match store.is_parked(&repo_root) {
                Ok(false) => {
                    let _ = writeln!(out, "{repo_name} is not parked.");
                    return 0;
                }
                Ok(true) => {}
                Err(e) => {
                    let _ = writeln!(err, "ares: could not read parked state: {e}");
                    return 1;
                }
            },
            Ok(Some(_)) | Ok(None) => {
                let _ = writeln!(out, "{repo_name} is not parked.");
                return 0;
            }
            Err(e) => {
                let _ = writeln!(err, "ares: could not read parked state: {e}");
                return 1;
            }
        }
        return match Store::open(&db).and_then(|mut s| s.unpark_repo(&repo_root)) {
            Ok(true) => {
                let _ = writeln!(out, "Unparked {repo_name}.");
                0
            }
            Ok(false) => {
                let _ = writeln!(out, "{repo_name} is not parked.");
                0
            }
            Err(e) => {
                let _ = writeln!(err, "ares: could not unpark repository: {e}");
                1
            }
        };
    }

    match Store::open(&db).and_then(|mut s| s.park_repo(&repo_root, env.now_secs)) {
        Ok(true) => {
            let _ = writeln!(out, "Parked {repo_name}.");
        }
        Ok(false) => {
            let _ = writeln!(out, "{repo_name} is already parked.");
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not park repository: {e}");
            return 1;
        }
    }
    if !via_repo_flag {
        warn_if_hidden_from_discovery(&cfg, &repo_root, "parked", err);
    }
    0
}

pub(super) fn cmd_note(
    global: &Global,
    args: &NoteArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (cfg, _, _) = match load_config(global, env) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return 1;
        }
    };
    let validated_note = match &args.text {
        Some(raw) => match sanitize_note_input(raw) {
            Ok(n) => Some(n),
            Err(e) => {
                let _ = writeln!(err, "ares: {e}");
                return 2;
            }
        },
        None => None,
    };
    let tail = if args.clear {
        " --clear".to_string()
    } else if let Some(note_text) = &validated_note {
        format!(" {}", shell_quote(note_text))
    } else {
        String::new()
    };
    let Some((repo_root, via_repo_flag)) =
        resolve_target_repo(&cfg, args.repo.as_deref(), "note", &tail, env, err)
    else {
        return 1;
    };
    let repo_name = crate::redact::clean_terminal(
        &repo_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| repo_root.display().to_string()),
        '?',
    );
    let db = match config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(err, "ares: cannot locate database: HOME is not set.");
            return 1;
        }
    };

    if args.clear {
        match Store::open_read_only(&db) {
            Ok(Some((store, ver))) if ver >= 3 => match store.get_note(&repo_root) {
                Ok(None) => {
                    let _ = writeln!(out, "No note saved for {repo_name}.");
                    return 0;
                }
                Ok(Some(_)) => {}
                Err(e) => {
                    let _ = writeln!(err, "ares: could not read note: {e}");
                    return 1;
                }
            },
            Ok(Some(_)) | Ok(None) => {
                let _ = writeln!(out, "No note saved for {repo_name}.");
                return 0;
            }
            Err(e) => {
                let _ = writeln!(err, "ares: could not read note: {e}");
                return 1;
            }
        }
        return match Store::open(&db).and_then(|mut s| s.clear_note(&repo_root)) {
            Ok(true) => {
                let _ = writeln!(out, "Cleared note for {repo_name}.");
                0
            }
            Ok(false) => {
                let _ = writeln!(out, "No note saved for {repo_name}.");
                0
            }
            Err(e) => {
                let _ = writeln!(err, "ares: could not clear note: {e}");
                1
            }
        };
    }

    if let Some(note) = validated_note {
        if let Err(e) =
            Store::open(&db).and_then(|mut s| s.set_note(&repo_root, &note, env.now_secs))
        {
            let _ = writeln!(err, "ares: could not save note: {e}");
            return 1;
        }
        let _ = writeln!(out, "Saved note for {repo_name}.");
        if !via_repo_flag {
            warn_if_hidden_from_discovery(&cfg, &repo_root, "note saved", err);
        }
        return 0;
    }

    // Show note (strictly read-only, never creates or migrates DB).
    match Store::open_read_only(&db) {
        Ok(Some((store, ver))) if ver >= 3 => match store.get_note(&repo_root) {
            Ok(Some(note)) => {
                let clean = crate::redact::clean_terminal(&note, ' ')
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(crate::store::MAX_NOTE_CHARS)
                    .collect::<String>();
                let _ = writeln!(out, "{clean}");
                0
            }
            Ok(None) => {
                let _ = writeln!(out, "No note saved for {repo_name}.");
                0
            }
            Err(e) => {
                let _ = writeln!(err, "ares: could not read note: {e}");
                1
            }
        },
        Ok(Some(_)) | Ok(None) => {
            let _ = writeln!(out, "No note saved for {repo_name}.");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not read note: {e}");
            1
        }
    }
}
