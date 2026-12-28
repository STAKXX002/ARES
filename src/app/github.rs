use super::{load_config, prepare, Env, Prepared, StderrProgress, GH_TIMEOUT};
use crate::cli::{Global, NotificationsArgs, ReposArgs};
use crate::gh;
use crate::gh::activity::Activity;
use crate::github::RepoRef;
use crate::render;
use crate::repo::{self, Remote};
use std::io::Write;
use std::path::PathBuf;

/// Ask GitHub about every repository whose `origin` is on github.com.
///
/// The result lines up with `reports`: `None` for repositories that are not
/// on GitHub.
/// Look up GitHub activity for the repositories whose origin is on github.com
/// and for which `include(index)` is true. Others get `None`.
pub(super) fn online_activity(
    p: &Prepared,
    reports: &[repo::RemoteReport],
    env: &Env,
    include: &dyn Fn(usize) -> bool,
    sem: &gh::fetch::Semaphore,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
) -> Vec<Option<Result<Activity, String>>> {
    let wanted =
        |i: usize, r: &repo::RemoteReport| matches!(&r.remote, Ok(Remote::GitHub(_))) && include(i);
    let on_github: Vec<(PathBuf, RepoRef)> = reports
        .iter()
        .enumerate()
        .filter_map(|(i, r)| match &r.remote {
            Ok(Remote::GitHub(g)) if wanted(i, r) => Some((r.path.clone(), g.clone())),
            _ => None,
        })
        .collect();
    // What the local clones last saw of origin, so GitHub's tip can be
    // compared with it. Local only: nothing here touches the network.
    let timeout = p.cfg.git_timeout();
    let local = repo::par_map(&on_github, p.cfg.git.max_parallel, |(path, _)| {
        repo::origin_refs(path, timeout).ok()
    });
    let targets: Vec<gh::fetch::Target> = on_github
        .into_iter()
        .zip(local)
        .map(|((_, repo), origin_refs)| gh::fetch::Target { repo, origin_refs })
        .collect();
    let mut fetched = gh::fetch::fetch_all_with_progress(
        sem,
        &env.gh_program,
        &targets,
        GH_TIMEOUT,
        p.cfg.git.max_parallel,
        env.now_secs,
        progress,
    )
    .into_iter();
    reports
        .iter()
        .enumerate()
        .map(|(i, r)| if wanted(i, r) { fetched.next() } else { None })
        .collect()
}

pub(super) fn cmd_github(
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
    let reports = repo::remote_reports(&p.found.repos, p.cfg.git_timeout(), p.cfg.git.max_parallel);

    if !args.online {
        let _ = write!(
            out,
            "{}",
            render::github_styled(&reports, &p.found.errors, env.style())
        );
        return 0;
    }

    let online = {
        let progress = StderrProgress::new("Checking GitHub", env.stderr_is_tty);
        let cb = |d: usize, t: usize| progress.update(d, t);
        let sem =
            gh::fetch::Semaphore::new(p.cfg.git.max_parallel.min(gh::fetch::MAX_NETWORK_WORKERS));
        let res = online_activity(&p, &reports, env, &|_| true, &sem, Some(&cb));
        progress.finish();
        res
    };
    let _ = write!(
        out,
        "{}",
        render::github_online_styled(
            &reports,
            &online,
            &p.found.errors,
            env.now_secs,
            env.style()
        )
    );
    let mut attempted = 0usize;
    let mut failed = 0usize;
    for res in online.iter().flatten() {
        attempted += 1;
        if res.is_err() {
            failed += 1;
        }
    }
    if attempted > 0 && failed == attempted {
        1
    } else {
        0
    }
}

pub(super) fn cmd_notifications(
    global: &Global,
    args: &NotificationsArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    if let Err(e) = load_config(global, env) {
        let _ = writeln!(err, "ares: {e}");
        return 1;
    }
    match gh::notifications::fetch_notifications(&env.gh_program, args.all, GH_TIMEOUT) {
        Ok(list) => {
            let _ = write!(
                out,
                "{}",
                render::notifications(&list, args.all, env.now_secs)
            );
            0
        }
        Err(e) => {
            let clean_err = crate::redact::clean_terminal(&e, ' ');
            let _ = writeln!(
                err,
                "ares: {}",
                clean_err.split_whitespace().collect::<Vec<_>>().join(" ")
            );
            1
        }
    }
}
