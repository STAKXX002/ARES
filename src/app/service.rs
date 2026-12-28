use super::{abs, load_config, warn_ignored_watch_online, Env};
use crate::cli::{Global, ServiceAction, ServiceArgs};
use crate::service;
use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};

pub(super) fn cmd_service(
    global: &Global,
    args: &ServiceArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let unit_path = match service::unit_path_from(
        env.xdg_config_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None if args.action != ServiceAction::PrintUnit => {
            let _ = writeln!(
                err,
                "ares: cannot locate systemd user unit path: HOME is not set."
            );
            return 1;
        }
        None => PathBuf::new(),
    };

    if args.action == ServiceAction::Uninstall {
        return match service::uninstall_unit(&unit_path, args.yes, out) {
            Ok(true) => 0,
            Ok(false) => 2,
            Err(e) => {
                let _ = writeln!(err, "ares: {e}");
                1
            }
        };
    }

    let (cfg, _, _) = match load_config(global, env) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return 1;
        }
    };
    let data_dir = match service::data_dir_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(
                err,
                "ares: cannot locate ARES data directory: HOME is not set."
            );
            return 1;
        }
    };
    warn_ignored_watch_online(&cfg, err);
    let spec = service::UnitSpec {
        exe_path: env::current_exe().unwrap_or_else(|_| PathBuf::from("ares")),
        config_path: global.config_path.as_ref().map(|p| abs(p, &env.cwd)),
        data_dir,
    };
    let unit = match service::render_unit(&spec) {
        Ok(u) => u,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return 1;
        }
    };

    match args.action {
        ServiceAction::PrintUnit => {
            let _ = write!(out, "{unit}");
            0
        }
        ServiceAction::Install => match service::install_unit(&unit_path, &unit, args.yes, out) {
            Ok(true) => 0,
            Ok(false) => 2,
            Err(e) => {
                let _ = writeln!(err, "ares: {e}");
                1
            }
        },
        ServiceAction::Uninstall => 1,
    }
}
