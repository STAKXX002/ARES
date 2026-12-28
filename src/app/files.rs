use super::{load_config, resolve_roots, Env};
use crate::cli::{DuplicatesArgs, Global, ReposArgs, SearchArgs};
use crate::config;
use crate::index::{self, IndexOptions};
use crate::render;
use crate::store::Store;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

pub(super) fn cmd_index(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (cfg, _voice, roots) = match resolve_roots(global, &args.roots, env, err) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let db = match config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(err, "ares: cannot record the index: HOME is not set.");
            return 1;
        }
    };

    let mut excludes = cfg.scan.exclude_dirs.clone();
    excludes.extend(cfg.index.exclude_dirs.iter().cloned());
    let opts = IndexOptions {
        exclude_dirs: excludes,
        max_hash_bytes: cfg.index.max_hash_bytes,
        max_files: cfg.index.max_files,
        timeout: Duration::from_secs(cfg.index.timeout_secs),
        now_secs: env.now_secs,
    };

    let result =
        Store::open(&db).and_then(|mut store| index::index_roots(&mut store, &roots, &opts));
    match result {
        Ok(report) => {
            let _ = write!(out, "{}", render::index(&report));
            0
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not index files: {e}");
            1
        }
    }
}

fn open_existing_index(
    global: &Global,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Option<Store>, i32> {
    if let Err(e) = load_config(global, env) {
        let _ = writeln!(err, "ares: {e}");
        return Err(1);
    }
    let db = match config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(err, "ares: cannot find the file index: HOME is not set.");
            return Err(1);
        }
    };
    let store = match Store::open_existing(&db) {
        Ok(Some(s)) => s,
        Ok(None) => {
            let _ = writeln!(out, "No file index yet. Run `ares index` first.");
            return Ok(None);
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not read the file index: {e}");
            return Err(1);
        }
    };
    match store.has_file_index() {
        Ok(true) => Ok(Some(store)),
        Ok(false) => {
            let _ = writeln!(out, "No file index yet. Run `ares index` first.");
            Ok(None)
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not read the file index: {e}");
            Err(1)
        }
    }
}

pub(super) fn cmd_files_search(
    global: &Global,
    args: &SearchArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let store = match open_existing_index(global, env, out, err) {
        Ok(Some(s)) => s,
        Ok(None) => return 0,
        Err(code) => return code,
    };
    match store.search_files(&args.query, args.ext.as_deref(), args.limit) {
        Ok(hits) => {
            let _ = write!(out, "{}", render::file_search(&args.query, &hits));
            0
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not search the file index: {e}");
            1
        }
    }
}

pub(super) fn cmd_files_duplicates(
    global: &Global,
    args: &DuplicatesArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let store = match open_existing_index(global, env, out, err) {
        Ok(Some(s)) => s,
        Ok(None) => return 0,
        Err(code) => return code,
    };
    match index::find_duplicates(&store, args.min_size) {
        Ok(report) => {
            let _ = write!(out, "{}", render::file_duplicates(&report));
            0
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not check duplicates: {e}");
            1
        }
    }
}
