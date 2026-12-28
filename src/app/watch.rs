use super::{load_config, plural_repos, resolve_roots, warn_ignored_watch_online, Env};
use crate::alerts;
use crate::cli::{AlertsAction, Global, ReposArgs};
use crate::config::{self, Config};
use crate::discovery;
use crate::repo;
use crate::store::Store;
use crate::watch::{self, Clock};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

struct WatchCtx<'a> {
    cfg: &'a Config,
    roots: &'a [PathBuf],
    db: &'a Path,
    notify_program: &'a Path,
    alert_error_logged: bool,
}

fn watch_cycle(
    ctx: &mut WatchCtx<'_>,
    cycle: usize,
    at: u64,
    err: &mut dyn Write,
) -> Result<String, String> {
    let found = discovery::discover(ctx.roots, &ctx.cfg.scan_options());
    for (path, e) in &found.errors {
        let _ = writeln!(
            err,
            "ares: watch warning: {}: {}",
            watch::sanitize_line(&path.display().to_string()),
            watch::sanitize_line(e)
        );
    }
    let reports = repo::inspect_all(
        &found.repos,
        ctx.cfg.git_timeout(),
        ctx.cfg.git.max_parallel,
    );
    let (record, pending_alerts) = Store::open(ctx.db)
        .and_then(|mut store| {
            let record = store.record_scan(at, &reports)?;
            let pending = if ctx.cfg.alerts.enabled {
                let existing = store.load_alert_state()?;
                let eval = alerts::evaluate(&reports, &existing, at, ctx.cfg.alerts.unpushed_days);
                let upserts: Vec<(String, &str, u64)> = eval
                    .upserts
                    .iter()
                    .map(|(p, k, t)| (p.clone(), k.as_str(), *t))
                    .collect();
                let deletes: Vec<(String, &str)> = eval
                    .deletes
                    .iter()
                    .map(|(p, k)| (p.clone(), k.as_str()))
                    .collect();
                if !upserts.is_empty() || !deletes.is_empty() {
                    store.apply_alert_updates(&upserts, &deletes)?;
                }
                eval.pending
            } else {
                Vec::new()
            };
            Ok((record, pending))
        })
        .map_err(|e| format!("could not record scan: {e}"))?;

    let mut summary = format!(
        "cycle {cycle}: recorded scan #{} ({})",
        record.id,
        plural_repos(record.repo_count)
    );

    if ctx.cfg.alerts.enabled && !pending_alerts.is_empty() {
        let (title, body) = alerts::format_notification(&pending_alerts);
        match alerts::send(ctx.notify_program, &title, &body, alerts::NOTIFY_TIMEOUT) {
            Ok(()) => {
                ctx.alert_error_logged = false;
                let sent_keys: Vec<(String, &str)> = pending_alerts
                    .iter()
                    .map(|a| (a.key.clone(), a.kind.as_str()))
                    .collect();
                if let Err(e) =
                    Store::open(ctx.db).and_then(|mut s| s.mark_alerts_sent(&sent_keys, at))
                {
                    let _ = writeln!(
                        err,
                        "ares: watch warning: could not persist alert state: {}",
                        watch::sanitize_line(&e.to_string())
                    );
                }
                let n = pending_alerts.len();
                summary.push_str(&format!(
                    "; sent desktop alert ({n} {})",
                    if n == 1 { "issue" } else { "issues" }
                ));
            }
            Err(e) => {
                if !ctx.alert_error_logged {
                    ctx.alert_error_logged = true;
                    let _ = writeln!(
                        err,
                        "ares: watch warning: desktop alert failed: {}",
                        watch::sanitize_line(&e)
                    );
                }
            }
        }
    }

    Ok(summary)
}

pub(super) fn cmd_alerts(
    global: &Global,
    action: AlertsAction,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    if let Err(e) = load_config(global, env) {
        let _ = writeln!(err, "ares: {e}");
        return 1;
    }
    match action {
        AlertsAction::Test => {
            let summary = "ARES: test alert";
            let body = "Desktop notifications are working for ARES.";
            match alerts::send(&env.notify_program, summary, body, alerts::NOTIFY_TIMEOUT) {
                Ok(()) => {
                    let _ = writeln!(out, "Sent test notification.");
                    0
                }
                Err(e) => {
                    let _ = writeln!(err, "ares: {}", watch::sanitize_line(&e));
                    1
                }
            }
        }
    }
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
    let mut ctx = WatchCtx {
        cfg: &cfg,
        roots: &roots,
        db: &db,
        notify_program: &env.notify_program,
        alert_error_logged: false,
    };
    watch::run_loop(clock, interval, out, err, |cycle, at, cycle_err| {
        watch_cycle(&mut ctx, cycle, at, cycle_err)
    });
    0
}
