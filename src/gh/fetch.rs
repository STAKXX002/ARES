//! Fetching a repository's GitHub activity through `gh`.

use super::activity::{self, Activity, FailingBranch, SyncState};
use super::runner::{branch_ok, run, GhError, Query};
use crate::github::RepoRef;
use crate::repo::par_map_progress;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::Duration;

/// GitHub throttles bursts of requests, so network work uses a shared cap of
/// at most 8 concurrent `gh` subprocesses across all repositories and requests.
pub const MAX_NETWORK_WORKERS: usize = 8;

/// Small stdlib counting semaphore bounding concurrent `gh` subprocesses.
pub struct Semaphore {
    state: Mutex<usize>,
    cvar: Condvar,
}

pub struct Permit<'a>(&'a Semaphore);

impl Semaphore {
    pub fn new(permits: usize) -> Semaphore {
        Semaphore {
            state: Mutex::new(permits.clamp(1, MAX_NETWORK_WORKERS)),
            cvar: Condvar::new(),
        }
    }

    pub fn acquire(&self) -> Permit<'_> {
        let mut avail = self.state.lock().expect("semaphore lock poisoned");
        while *avail == 0 {
            avail = self.cvar.wait(avail).expect("semaphore lock poisoned");
        }
        *avail -= 1;
        Permit(self)
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut avail = self.0.state.lock().expect("semaphore lock poisoned");
        *avail += 1;
        self.0.cvar.notify_one();
    }
}

fn run_gated(
    sem: &Semaphore,
    program: &Path,
    query: &Query<'_>,
    timeout: Duration,
) -> Result<String, GhError> {
    let _permit = sem.acquire();
    run(program, query, timeout)
}

fn is_missing(e: &GhError) -> bool {
    matches!(e, GhError::Failed { message, .. } if message.contains("HTTP 404"))
}

/// One repository to look up, with what the local clone knows about origin.
#[derive(Debug, Clone)]
pub struct Target {
    pub repo: RepoRef,
    /// Branch -> commit id as of the last fetch (see `repo::origin_refs`).
    /// `None` when that could not be read, in which case no comparison is
    /// attempted.
    pub origin_refs: Option<HashMap<String, String>>,
}

fn compare(
    sem: &Semaphore,
    program: &Path,
    repo: &RepoRef,
    base: &str,
    head: &str,
    timeout: Duration,
) -> SyncState {
    match run_gated(sem, program, &Query::Compare { repo, base, head }, timeout) {
        Ok(t) => activity::parse_compare(&t).unwrap_or(SyncState::Unavailable),
        // GitHub does not know the commit we last fetched.
        Err(e) if is_missing(&e) => SyncState::NotOnGitHub,
        Err(_) => SyncState::Unavailable,
    }
}

fn fetch_runs(
    sem: &Semaphore,
    program: &Path,
    repo: &RepoRef,
    default_branch: Option<&str>,
    safe_default_branch: Option<&str>,
    timeout: Duration,
    now_secs: u64,
) -> (Result<Option<activity::Ci>, String>, Vec<FailingBranch>) {
    match run_gated(
        sem,
        program,
        &Query::RecentRuns { repo, branch: None },
        timeout,
    ) {
        Ok(t) => match activity::parse_recent_runs(&t, default_branch, now_secs) {
            Ok(mut summary) => {
                // Only query default branch separately when the top page was full
                // and didn't include the default branch.
                if !summary.default_branch_seen
                    && summary.total_runs_seen >= activity::RECENT_RUNS_PAGE
                {
                    if let Some(branch) = safe_default_branch {
                        if let Ok(t2) = run_gated(
                            sem,
                            program,
                            &Query::RecentRuns {
                                repo,
                                branch: Some(branch),
                            },
                            timeout,
                        ) {
                            if let Ok(s2) = activity::parse_recent_runs(&t2, Some(branch), now_secs)
                            {
                                summary.default_branch_ci = s2.default_branch_ci;
                            }
                        }
                    }
                }
                (Ok(summary.default_branch_ci), summary.other_branch_failures)
            }
            Err(e) => (Err(e), Vec::new()),
        },
        // No access to Actions, or Actions never enabled.
        Err(e) if is_missing(&e) => (Ok(None), Vec::new()),
        Err(e) => (Err(e.to_string()), Vec::new()),
    }
}

/// Fetch one repository's activity using a shared concurrency semaphore:
/// fetches `Repo` first, then runs `OpenPulls`, `RecentRuns`, and `Compare`
/// concurrently under `sem`.
pub fn fetch_activity_with_sem(
    sem: &Semaphore,
    program: &Path,
    repo: &RepoRef,
    origin_refs: Option<&HashMap<String, String>>,
    timeout: Duration,
    now_secs: u64,
) -> Result<Activity, String> {
    let info = run_gated(sem, program, &Query::Repo(repo), timeout)
        .map_err(|e| e.to_string())
        .and_then(|t| activity::parse_repo(&t))?;

    let safe_default = info.default_branch.as_deref().filter(|b| branch_ok(b));
    let compare_base = match (safe_default, origin_refs) {
        (Some(branch), Some(refs)) => Some((branch, refs.get(branch).map(String::as_str))),
        _ => None,
    };

    let (pulls_res, runs_res, sync) = thread::scope(|scope| {
        let pulls_handle = scope.spawn(|| {
            run_gated(sem, program, &Query::OpenPulls(repo), timeout)
                .map_err(|e| e.to_string())
                .and_then(|t| activity::parse_pulls(&t))
        });
        let runs_handle = scope.spawn(|| {
            if info.archived {
                (Ok(None), Vec::new())
            } else {
                fetch_runs(
                    sem,
                    program,
                    repo,
                    info.default_branch.as_deref(),
                    safe_default,
                    timeout,
                    now_secs,
                )
            }
        });
        let sync_handle = scope.spawn(|| match compare_base {
            Some((_, None)) => Some(SyncState::NoLocalCopy),
            Some((branch, Some(base))) => Some(compare(sem, program, repo, base, branch, timeout)),
            None => None,
        });
        (
            pulls_handle.join().expect("pulls worker panicked"),
            runs_handle.join().expect("runs worker panicked"),
            sync_handle.join().expect("compare worker panicked"),
        )
    });

    let open_prs = pulls_res?;
    let (ci, other_failures) = runs_res;
    Ok(activity::combine_with_other(
        &info,
        open_prs,
        ci,
        other_failures,
        sync,
    ))
}

/// Fetch one repository's activity: its details, open pull requests, and
/// recent workflow runs across branches (skipping `pull_request` events).
#[cfg(test)]
pub fn fetch_activity(
    program: &Path,
    repo: &RepoRef,
    origin_refs: Option<&HashMap<String, String>>,
    timeout: Duration,
    now_secs: u64,
) -> Result<Activity, String> {
    let sem = Semaphore::new(MAX_NETWORK_WORKERS);
    fetch_activity_with_sem(&sem, program, repo, origin_refs, timeout, now_secs)
}

/// Fetch many repositories in parallel under a shared [`MAX_NETWORK_WORKERS`]
/// semaphore, keeping input order and optionally reporting progress.
pub fn fetch_all_with_progress(
    sem: &Semaphore,
    program: &Path,
    targets: &[Target],
    timeout: Duration,
    max_parallel: usize,
    now_secs: u64,
    on_progress: Option<&(dyn Fn(usize, usize) + Sync)>,
) -> Vec<Result<Activity, String>> {
    par_map_progress(
        targets,
        max_parallel.min(MAX_NETWORK_WORKERS),
        |t| {
            fetch_activity_with_sem(
                sem,
                program,
                &t.repo,
                t.origin_refs.as_ref(),
                timeout,
                now_secs,
            )
        },
        on_progress,
    )
}

/// Fetch many repositories in parallel (at most [`MAX_NETWORK_WORKERS`]),
/// keeping input order. One repository failing does not affect the others.
#[cfg(test)]
pub fn fetch_all(
    program: &Path,
    targets: &[Target],
    timeout: Duration,
    max_parallel: usize,
    now_secs: u64,
) -> Vec<Result<Activity, String>> {
    let sem = Semaphore::new(max_parallel.min(MAX_NETWORK_WORKERS));
    fetch_all_with_progress(
        &sem,
        program,
        targets,
        timeout,
        max_parallel,
        now_secs,
        None,
    )
}
