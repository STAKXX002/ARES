//! Fetching a repository's GitHub activity through `gh`.

use super::activity::{self, Activity, SyncState};
use super::runner::{branch_ok, run, GhError, Query};
use crate::github::RepoRef;
use crate::repo::par_map;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// GitHub throttles bursts of requests, so network work uses fewer workers
/// than local git work does. Each repository needs a few sequential `gh`
/// calls, so 8 at a time keeps a typical scan of a dozen or two repositories
/// to a few seconds without anything close to a burst.
pub const MAX_NETWORK_WORKERS: usize = 8;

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

fn compare(program: &Path, repo: &RepoRef, base: &str, head: &str, timeout: Duration) -> SyncState {
    match run(program, &Query::Compare { repo, base, head }, timeout) {
        Ok(t) => activity::parse_compare(&t).unwrap_or(SyncState::Unavailable),
        // GitHub does not know the commit we last fetched.
        Err(e) if is_missing(&e) => SyncState::NotOnGitHub,
        Err(_) => SyncState::Unavailable,
    }
}

/// Fetch one repository's activity: its details, open pull requests, and
/// recent workflow runs across branches (skipping `pull_request` events).
///
/// Problems with the workflow lookup alone do not discard the rest; they are
/// recorded in `ci_error`. Anything else is an error.
pub fn fetch_activity(
    program: &Path,
    repo: &RepoRef,
    origin_refs: Option<&HashMap<String, String>>,
    timeout: Duration,
    now_secs: u64,
) -> Result<Activity, String> {
    let info = run(program, &Query::Repo(repo), timeout)
        .map_err(|e| e.to_string())
        .and_then(|t| activity::parse_repo(&t))?;

    let open_prs = run(program, &Query::OpenPulls(repo), timeout)
        .map_err(|e| e.to_string())
        .and_then(|t| activity::parse_pulls(&t))?;

    let (ci, other_failures) = if info.archived {
        (Ok(None), Vec::new())
    } else {
        let default_branch = info.default_branch.as_deref().filter(|b| branch_ok(b));
        match run(program, &Query::RecentRuns { repo, branch: None }, timeout) {
            Ok(t) => {
                match activity::parse_recent_runs(&t, info.default_branch.as_deref(), now_secs) {
                    Ok(mut summary) => {
                        // Only query default branch separately when the top page was full
                        // and didn't include the default branch.
                        if !summary.default_branch_seen
                            && summary.total_runs_seen >= activity::RECENT_RUNS_PAGE
                        {
                            if let Some(branch) = default_branch {
                                if let Ok(t2) = run(
                                    program,
                                    &Query::RecentRuns {
                                        repo,
                                        branch: Some(branch),
                                    },
                                    timeout,
                                ) {
                                    if let Ok(s2) =
                                        activity::parse_recent_runs(&t2, Some(branch), now_secs)
                                    {
                                        summary.default_branch_ci = s2.default_branch_ci;
                                    }
                                }
                            }
                        }
                        (Ok(summary.default_branch_ci), summary.other_branch_failures)
                    }
                    Err(e) => (Err(e), Vec::new()),
                }
            }
            // No access to Actions, or Actions never enabled.
            Err(e) if is_missing(&e) => (Ok(None), Vec::new()),
            Err(e) => (Err(e.to_string()), Vec::new()),
        }
    };

    // Compare GitHub's default branch with the copy from your last fetch.
    let sync = match (
        info.default_branch.as_deref().filter(|b| branch_ok(b)),
        origin_refs,
    ) {
        (Some(branch), Some(refs)) => Some(match refs.get(branch) {
            None => SyncState::NoLocalCopy,
            Some(base) => compare(program, repo, base, branch, timeout),
        }),
        _ => None,
    };

    Ok(activity::combine_with_other(
        &info,
        open_prs,
        ci,
        other_failures,
        sync,
    ))
}

/// Fetch many repositories in parallel (at most [`MAX_NETWORK_WORKERS`]),
/// keeping input order. One repository failing does not affect the others.
pub fn fetch_all(
    program: &Path,
    targets: &[Target],
    timeout: Duration,
    max_parallel: usize,
    now_secs: u64,
) -> Vec<Result<Activity, String>> {
    par_map(targets, max_parallel.min(MAX_NETWORK_WORKERS), |t| {
        fetch_activity(program, &t.repo, t.origin_refs.as_ref(), timeout, now_secs)
    })
}
