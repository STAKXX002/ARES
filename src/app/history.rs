use super::{load_config, resolve_voice, Env};
use crate::changes;
use crate::cli::{ChangesArgs, Global, HistoryArgs};
use crate::config;
use crate::history;
use crate::render::{self, RenderOptions};
use crate::store::Store;
use crate::voice::Voice;
use std::io::Write;
use std::path::Path;

fn open_existing_history_store(
    global: &Global,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Option<(Voice, Store)>, i32> {
    let (cfg, _, _) = match load_config(global, env) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return Err(1);
        }
    };
    let voice = match resolve_voice(global, &cfg) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return Err(2);
        }
    };
    let db = match config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(err, "ares: cannot find the scan history: HOME is not set.");
            return Err(1);
        }
    };

    // Read-only: looking at history must never create a database.
    match Store::open_existing(&db) {
        Ok(Some(s)) => Ok(Some((voice, s))),
        Ok(None) => {
            let _ = writeln!(out, "No scan history yet. Run `ares scan` first.");
            Ok(None)
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not read the scan history: {e}");
            Err(1)
        }
    }
}

pub(super) fn cmd_changes(
    global: &Global,
    args: &ChangesArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (voice, store) = match open_existing_history_store(global, env, out, err) {
        Ok(Some(v)) => v,
        Ok(None) => return 0,
        Err(code) => return code,
    };

    let pair = match args.since_days {
        None => store.recent_scans(2).map(|scans| {
            if scans.len() < 2 {
                None
            } else {
                Some((scans[1].clone(), scans[0].clone()))
            }
        }),
        Some(days) => {
            let cutoff = env.now_secs.saturating_sub(days.saturating_mul(86_400));
            store.scans_since(cutoff).map(|scans| {
                if scans.len() < 2 {
                    None
                } else {
                    Some((scans[scans.len() - 1].clone(), scans[0].clone()))
                }
            })
        }
    };

    let loaded = pair.and_then(|opt| match opt {
        None => Ok(None),
        Some((older, newer)) => {
            let previous = store.scan_reports(older.id)?;
            let current = store.scan_reports(newer.id)?;
            Ok(Some((older, newer, previous, current)))
        }
    });

    match loaded {
        Err(e) => {
            let _ = writeln!(err, "ares: could not read the scan history: {e}");
            1
        }
        Ok(None) => {
            match args.since_days {
                None => {
                    let _ = writeln!(
                        out,
                        "Only one scan is recorded so far. Run `ares scan` again later to compare."
                    );
                }
                Some(days) => {
                    let _ = writeln!(
                        out,
                        "Fewer than two scans recorded in the last {days} {}. Run `ares scan` again later to compare.",
                        if days == 1 { "day" } else { "days" }
                    );
                }
            }
            0
        }
        Ok(Some((older, newer, previous, current))) => {
            let found = changes::diff(&previous, &current);
            let opts = RenderOptions {
                voice,
                day: env.now_secs / 86_400,
                dirty_only: false,
            };
            let _ = write!(
                out,
                "{}",
                render::changes(&older, &newer, &found, env.now_secs, &opts)
            );
            0
        }
    }
}

pub(super) fn cmd_history(
    global: &Global,
    args: &HistoryArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (voice, store) = match open_existing_history_store(global, env, out, err) {
        Ok(Some(v)) => v,
        Ok(None) => return 0,
        Err(code) => return code,
    };

    let cutoff = env
        .now_secs
        .saturating_sub(args.days.saturating_mul(86_400));
    let scans = match store.snapshots_since(cutoff) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(err, "ares: could not read the scan history: {e}");
            return 1;
        }
    };
    if scans.len() < 2 {
        let _ = writeln!(
            out,
            "Fewer than two scans recorded in the last {} {}. Run `ares scan` again later to build history.",
            args.days,
            if args.days == 1 { "day" } else { "days" }
        );
        return 0;
    }

    let report = history::summarize(&scans, args.days, env.now_secs);
    let opts = RenderOptions {
        voice,
        day: env.now_secs / 86_400,
        dirty_only: false,
    };
    let _ = write!(
        out,
        "{}",
        render::history(&report, args.name.as_deref(), env.now_secs, &opts)
    );
    0
}
