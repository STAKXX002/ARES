use super::{load_config, load_parked_set, plural_repos, prepare, scan, Env, StderrProgress};
use crate::cli::{Global, ReposArgs};
use crate::config;
use crate::render::{self, RenderOptions};
use crate::repo;
use crate::stale;
use crate::store::Store;
use crate::timefmt;
use std::io::Write;
use std::path::Path;

pub(super) fn cmd_config(
    global: &Global,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (cfg, path, exists) = match load_config(global, env) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return 1;
        }
    };
    let file = match (&path, exists) {
        (Some(p), true) => p.display().to_string(),
        (Some(p), false) => format!("{} (not found, using defaults)", p.display()),
        (None, _) => "(none, HOME is not set; using defaults)".to_string(),
    };
    let roots = if cfg.scan.roots.is_empty() {
        "(none)".to_string()
    } else {
        cfg.scan
            .roots
            .iter()
            .map(|r| r.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(out, "config file:        {file}");
    let _ = writeln!(out, "ui.voice:           {}", cfg.ui.voice);
    let _ = writeln!(out, "ui.animate:         {}", cfg.ui.animate);
    let _ = writeln!(out, "scan.roots:         {roots}");
    let _ = writeln!(out, "scan.max_depth:     {}", cfg.scan.max_depth);
    let _ = writeln!(
        out,
        "scan.exclude_dirs:  {}",
        cfg.scan.exclude_dirs.join(", ")
    );
    let _ = writeln!(out, "git.timeout_secs:   {}", cfg.git.timeout_secs);
    let _ = writeln!(out, "git.max_parallel:   {}", cfg.git.max_parallel);
    let _ = writeln!(out, "stale.days:         {}", cfg.stale.days);
    let accounts = if cfg.github.accounts.is_empty() {
        "(none set)".to_string()
    } else {
        cfg.github.accounts.join(", ")
    };
    let _ = writeln!(out, "github.accounts:    {accounts}");
    let model = if cfg.ai.model.is_empty() {
        "(none chosen)"
    } else {
        cfg.ai.model.as_str()
    };
    let _ = writeln!(out, "ai.model:           {model}");
    let _ = writeln!(out, "ai.groq_model:      {}", cfg.ai.groq_model);
    let _ = writeln!(out, "ai.ollama_port:     {}", cfg.ai.ollama_port);
    let _ = writeln!(out, "ai.timeout_secs:    {}", cfg.ai.timeout_secs);
    let _ = writeln!(out, "ai.unload_after:    {}", cfg.ai.unload_after);
    let idx_excludes = if cfg.index.exclude_dirs.is_empty() {
        "(none)".to_string()
    } else {
        cfg.index.exclude_dirs.join(", ")
    };
    let _ = writeln!(out, "index.exclude_dirs: {idx_excludes}");
    let _ = writeln!(out, "index.max_hash_bytes: {}", cfg.index.max_hash_bytes);
    let _ = writeln!(out, "index.max_files:    {}", cfg.index.max_files);
    let _ = writeln!(out, "index.timeout_secs: {}", cfg.index.timeout_secs);
    let _ = writeln!(
        out,
        "watch.interval_minutes: {}",
        cfg.watch.interval_minutes
    );
    if cfg.watch.online_every_ignored {
        let _ = writeln!(
            out,
            "watch.online_every: (ignored; ares watch is offline only)"
        );
    }
    let _ = writeln!(out, "alerts.enabled:     {}", cfg.alerts.enabled);
    let _ = writeln!(out, "alerts.unpushed_days: {}", cfg.alerts.unpushed_days);
    0
}

pub(super) fn cmd_repos(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let scan = match scan(global, args, env, err) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let opts = RenderOptions {
        voice: scan.voice,
        day: env.now_secs / 86_400,
        dirty_only: args.dirty_only,
    };
    let _ = write!(
        out,
        "{}",
        render::repos_styled(&scan.reports, &scan.errors, &opts, env.style())
    );
    0
}

pub(super) fn cmd_status(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let scan = match scan(global, args, env, err) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let opts = RenderOptions {
        voice: scan.voice,
        day: env.now_secs / 86_400,
        dirty_only: false,
    };
    let _ = write!(
        out,
        "{}",
        render::status(&scan.reports, &scan.errors, &opts)
    );
    0
}

pub(super) fn cmd_scan(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let scan = match scan(global, args, env, err) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let opts = RenderOptions {
        voice: scan.voice,
        day: env.now_secs / 86_400,
        dirty_only: false,
    };
    let _ = write!(
        out,
        "{}",
        render::status(&scan.reports, &scan.errors, &opts)
    );

    let db = match config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(err, "ares: cannot record the scan: HOME is not set.");
            return 1;
        }
    };

    let recorded = Store::open(&db).and_then(|mut store| {
        let previous = store.latest_scan()?;
        let record = store.record_scan(env.now_secs, &scan.reports)?;
        Ok((previous, record))
    });
    match recorded {
        Ok((previous, record)) => {
            let _ = writeln!(out);
            let _ = writeln!(
                out,
                "Recorded scan #{} ({}) in {}",
                record.id,
                plural_repos(record.repo_count),
                db.display()
            );
            match previous {
                Some(p) => {
                    let _ = writeln!(
                        out,
                        "Previous scan: {}, {} ({})",
                        plural_repos(p.repo_count),
                        timefmt::ago(env.now_secs, p.started_at),
                        timefmt::format_utc(p.started_at)
                    );
                }
                None => {
                    let _ = writeln!(out, "This is the first recorded scan.");
                }
            }
            0
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not record the scan: {e}");
            1
        }
    }
}

pub(super) fn cmd_stale(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let p = match prepare(global, args, env, err) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let days = args.days.unwrap_or(p.cfg.stale.days);
    let timeout = p.cfg.git_timeout();
    // Fused single pass per repository instead of two sequential barriers.
    let paired = {
        let progress = StderrProgress::new("Scanning repositories", env.stderr_is_tty);
        let cb = |d: usize, t: usize| progress.update(d, t);
        let res = repo::par_map_progress(
            &p.found.repos,
            p.cfg.git.max_parallel,
            |path| {
                (
                    repo::inspect(path, timeout),
                    repo::last_commit_time(path, timeout),
                )
            },
            Some(&cb),
        );
        progress.finish();
        res
    };
    let parked_keys = load_parked_set(env, err);
    let parked_paths: std::collections::HashSet<&Path> = paired
        .iter()
        .filter(|(r, _)| parked_keys.contains(&crate::store::canonical_repo_key(&r.path)))
        .map(|(r, _)| r.path.as_path())
        .collect();
    let empty_other = std::collections::HashSet::new();
    let report =
        stale::classify_with_exclusions(&paired, env.now_secs, days, &parked_paths, &empty_other);
    let opts = RenderOptions {
        voice: p.voice,
        day: env.now_secs / 86_400,
        dirty_only: false,
    };
    let _ = write!(out, "{}", render::stale(&report, &p.found.errors, &opts));
    0
}

const DEFAULT_RECENT_LIMIT: usize = 3;

pub(super) fn cmd_recent(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let p = match prepare(global, args, env, err) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let limit = args.limit.unwrap_or(DEFAULT_RECENT_LIMIT);
    let reports = repo::recent_reports(
        &p.found.repos,
        p.cfg.git_timeout(),
        p.cfg.git.max_parallel,
        limit,
    );
    let _ = write!(
        out,
        "{}",
        render::recent(&reports, &p.found.errors, env.now_secs)
    );
    0
}
