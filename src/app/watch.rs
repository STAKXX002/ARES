use super::{plural_repos, resolve_roots, warn_ignored_watch_online, Env};
use crate::cli::{Global, ReposArgs};
use crate::config::{self, Config};
use crate::discovery;
use crate::repo;
use crate::store::Store;
use crate::watch::{self, Clock};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn watch_cycle(
    cfg: &Config,
    roots: &[PathBuf],
    db: &Path,
    cycle: usize,
    at: u64,
    err: &mut dyn Write,
) -> Result<String, String> {
    let found = discovery::discover(roots, &cfg.scan_options());
    for (path, e) in &found.errors {
        let _ = writeln!(
            err,
            "ares: watch warning: {}: {}",
            watch::sanitize_line(&path.display().to_string()),
            watch::sanitize_line(e)
        );
    }
    let reports = repo::inspect_all(&found.repos, cfg.git_timeout(), cfg.git.max_parallel);
    let record = Store::open(db)
        .and_then(|mut store| store.record_scan(at, &reports))
        .map_err(|e| format!("could not record scan: {e}"))?;

    Ok(format!(
        "cycle {cycle}: recorded scan #{} ({})",
        record.id,
        plural_repos(record.repo_count)
    ))
}

pub(super) fn cmd_watch(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    watch_with_clock(global, args, env, &mut watch::SystemClock, out, err)
}

pub(crate) fn watch_with_clock<C: Clock>(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    clock: &mut C,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (cfg, _, roots) = match resolve_roots(global, &args.roots, env, err) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let db = match config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(err, "ares: cannot record scans: HOME is not set.");
            return 1;
        }
    };
    warn_ignored_watch_online(&cfg, err);
    let mins = args.interval.unwrap_or(cfg.watch.interval_minutes);
    let interval = Duration::from_secs(mins * 60);
    watch::run_loop(clock, interval, out, err, |cycle, at, cycle_err| {
        watch_cycle(&cfg, &roots, &db, cycle, at, cycle_err)
    });
    0
}
