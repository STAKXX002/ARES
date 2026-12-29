//! Per-repository report: the verified facts ARES prints about a repo.
//!
//! Everything here comes from git output, never from inference.

use crate::git::runner::{self, Query, RunError};
use crate::git::status::{self, Status};
use crate::github::{self, RepoRef};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoState {
    pub branch: Option<String>,
    pub detached: bool,
    /// True on a branch with no commits yet.
    pub unborn: bool,
    pub upstream: Option<String>,
    /// Commits not yet pushed. `None` when there is no upstream to compare to.
    pub ahead: Option<u32>,
    /// Commits on the upstream not yet integrated, as of the last fetch.
    pub behind: Option<u32>,
    pub staged: usize,
    pub unstaged: usize,
    pub untracked: usize,
    pub conflicted: usize,
    /// Distinct paths with changes, counting untracked files.
    pub changed_files: usize,
}

impl RepoState {
    pub fn from_status(s: &Status) -> RepoState {
        let changed_files = s.entries.len() + s.untracked.len();
        debug_assert_eq!(s.is_dirty(), changed_files > 0);
        RepoState {
            branch: s.branch.head.clone(),
            detached: s.branch.detached,
            unborn: s.branch.oid.is_none(),
            upstream: s.branch.upstream.clone(),
            ahead: s.branch.ahead_behind.map(|(a, _)| a),
            behind: s.branch.ahead_behind.map(|(_, b)| b),
            staged: s.staged(),
            unstaged: s.unstaged(),
            untracked: s.untracked_count(),
            conflicted: s.conflicted(),
            changed_files,
        }
    }

    /// How the current branch is shown: its name, or `(detached)`.
    pub fn branch_label(&self) -> String {
        if self.detached {
            "(detached)".to_string()
        } else {
            self.branch.clone().unwrap_or_else(|| "?".to_string())
        }
    }

    /// Uncommitted work of any kind.
    pub fn is_dirty(&self) -> bool {
        self.changed_files > 0
    }

    pub fn has_unpushed(&self) -> bool {
        self.ahead.unwrap_or(0) > 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoReport {
    pub path: PathBuf,
    pub name: String,
    /// The state, or the reason it could not be read.
    pub state: Result<RepoState, String>,
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

impl RepoReport {
    pub fn new(path: &Path, state: Result<RepoState, String>) -> RepoReport {
        RepoReport {
            path: path.to_path_buf(),
            name: name_of(path),
            state,
        }
    }

    pub fn is_dirty(&self) -> bool {
        matches!(&self.state, Ok(s) if s.is_dirty())
    }

    pub fn is_error(&self) -> bool {
        self.state.is_err()
    }
}

/// Maximum number of changed/untracked paths statted per repository in `today`.
pub const MAX_STAT_FILES_PER_REPO: usize = 200;

/// Return the newest modification time (Unix epoch seconds) among at most
/// `max_files` changed or untracked paths from `status`.
/// Never follows symlinks, rejects absolute or `..` paths, and skips deleted files.
pub fn latest_changed_mtime(repo_path: &Path, status: &Status, max_files: usize) -> Option<u64> {
    let mut latest: Option<u64> = None;
    let paths = status
        .entries
        .iter()
        .map(|e| e.path.as_str())
        .chain(status.untracked.iter().map(String::as_str))
        .take(max_files);
    for rel in paths {
        let rel_path = Path::new(rel);
        if rel_path.is_absolute()
            || !rel_path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(repo_path.join(rel_path)) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let Ok(secs) = modified
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
        else {
            continue;
        };
        latest = Some(latest.map_or(secs, |prev| prev.max(secs)));
    }
    latest
}

/// Inspect one repository by running read-only git and parsing the result.
/// Failures are captured in the report rather than aborting the whole scan.
pub fn inspect(path: &Path, timeout: Duration) -> RepoReport {
    let state = runner::run(path, Query::Status, timeout)
        .map_err(|e| e.to_string())
        .and_then(|raw| status::parse(&raw).map_err(|e| format!("could not parse git output: {e}")))
        .map(|s| RepoState::from_status(&s));
    RepoReport::new(path, state)
}

/// Like [`inspect`], also returning the latest modification time across at most
/// `max_stat_files` changed or untracked entries (without following symlinks).
pub fn inspect_with_mtime(
    path: &Path,
    timeout: Duration,
    max_stat_files: usize,
) -> (RepoReport, Option<u64>) {
    let mut latest_mtime = None;
    let state = runner::run(path, Query::Status, timeout)
        .map_err(|e| e.to_string())
        .and_then(|raw| status::parse(&raw).map_err(|e| format!("could not parse git output: {e}")))
        .map(|s| {
            latest_mtime = latest_changed_mtime(path, &s, max_stat_files);
            RepoState::from_status(&s)
        });
    (RepoReport::new(path, state), latest_mtime)
}

/// Upper bound on worker threads, whatever the caller asks for.
pub const MAX_WORKERS: usize = 16;

/// Apply `f` to every item using a bounded number of worker threads,
/// returning results in the same order as `items`.
pub fn par_map<T, R, F>(items: &[T], max_parallel: usize, f: F) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> R + Sync,
{
    par_map_progress(
        items,
        max_parallel,
        f,
        None::<&(dyn Fn(usize, usize) + Sync)>,
    )
}

/// Like [`par_map`], optionally notifying `on_progress(done, total)` as each
/// item finishes while still returning results in input order.
pub fn par_map_progress<T, R, F, P>(
    items: &[T],
    max_parallel: usize,
    f: F,
    on_progress: Option<&P>,
) -> Vec<R>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> R + Sync,
    P: Fn(usize, usize) + Sync + ?Sized,
{
    let total = items.len();
    let workers = max_parallel.clamp(1, MAX_WORKERS).min(total.max(1));
    if workers == 1 {
        let mut out = Vec::with_capacity(total);
        for (idx, item) in items.iter().enumerate() {
            out.push(f(item));
            if let Some(cb) = on_progress {
                cb(idx + 1, total);
            }
        }
        return out;
    }

    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let mut indexed: Vec<(usize, R)> = thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut local = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= total {
                            break;
                        }
                        let val = f(&items[i]);
                        let completed = done.fetch_add(1, Ordering::Relaxed) + 1;
                        if let Some(cb) = on_progress {
                            cb(completed, total);
                        }
                        local.push((i, val));
                    }
                    local
                })
            })
            .collect();
        handles
            .into_iter()
            // Callers report failures as values, so a panic here is a bug.
            .flat_map(|h| h.join().expect("worker panicked"))
            .collect()
    });
    indexed.sort_by_key(|(i, _)| *i);
    indexed.into_iter().map(|(_, r)| r).collect()
}

/// Inspect many repositories with a bounded number of worker threads.
/// Results are in the same order as `paths`.
pub fn inspect_all(paths: &[PathBuf], timeout: Duration, max_parallel: usize) -> Vec<RepoReport> {
    par_map(paths, max_parallel, |p| inspect(p, timeout))
}

/// Where a repository's `origin` points.
///
/// Only the GitHub owner and name are kept. Other remotes are reported as
/// `Other` without their URL, since URLs can embed credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remote {
    GitHub(RepoRef),
    /// An `origin` that is not a recognizable github.com repository.
    Other,
    /// No `origin` remote is configured.
    None,
}

/// Look up a repository's `origin`. Never contacts the network.
pub fn inspect_remote(path: &Path, timeout: Duration) -> Result<Remote, String> {
    match runner::run(path, Query::RemoteUrl, timeout) {
        Ok(out) => {
            let url = out.trim();
            Ok(match github::parse_remote(url) {
                Some(r) => Remote::GitHub(r),
                None if url.is_empty() => Remote::None,
                None => Remote::Other,
            })
        }
        // `git remote get-url` fails this way when there is no origin.
        Err(RunError::Failed { stderr, .. }) if stderr.contains("No such remote") => {
            Ok(Remote::None)
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Look up the remotes of many repositories in parallel, in input order.
pub fn inspect_remotes(
    paths: &[PathBuf],
    timeout: Duration,
    max_parallel: usize,
) -> Vec<Result<Remote, String>> {
    par_map(paths, max_parallel, |p| inspect_remote(p, timeout))
}

/// Whose GitHub account a repository's `origin` belongs to. Judged only from
/// the remote URL and the accounts listed in `[github] accounts`, so it never
/// touches the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The origin belongs to one of your accounts.
    Yours,
    /// The origin is on GitHub and belongs to someone else: a clone or fork
    /// of another account's project.
    Other,
    /// Not known: no accounts are configured, or the origin is missing,
    /// unreadable, or not on github.com.
    Unknown,
}

/// Classify a repository's origin against your accounts (compared without
/// regard to case, as GitHub does).
pub fn origin_of(remote: &Result<Remote, String>, accounts: &[String]) -> Origin {
    match remote {
        Ok(Remote::GitHub(r)) if !accounts.is_empty() => {
            if accounts.iter().any(|a| a.eq_ignore_ascii_case(&r.owner)) {
                Origin::Yours
            } else {
                Origin::Other
            }
        }
        _ => Origin::Unknown,
    }
}

/// A repository paired with where its `origin` points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteReport {
    pub path: PathBuf,
    pub name: String,
    pub remote: Result<Remote, String>,
}

/// Look up the remote of one repository. Never contacts the network.
pub fn remote_report(path: &Path, timeout: Duration) -> RemoteReport {
    RemoteReport {
        path: path.to_path_buf(),
        name: name_of(path),
        remote: inspect_remote(path, timeout),
    }
}

/// Look up the remote of every repository, in input order.
pub fn remote_reports(
    paths: &[PathBuf],
    timeout: Duration,
    max_parallel: usize,
) -> Vec<RemoteReport> {
    inspect_remotes(paths, timeout, max_parallel)
        .into_iter()
        .zip(paths)
        .map(|(remote, path)| RemoteReport {
            path: path.clone(),
            name: name_of(path),
            remote,
        })
        .collect()
}

/// Parse the output of the `OriginRefs` query into branch name -> object id.
/// Lines that do not look right, and the symbolic `HEAD`, are skipped.
pub fn parse_origin_refs(text: &str) -> HashMap<String, String> {
    let mut refs = HashMap::new();
    for line in text.lines() {
        if let Some((name, id)) = line.rsplit_once(' ') {
            if name != "HEAD" && !name.is_empty() && crate::git::is_object_id(id) {
                refs.insert(name.to_string(), id.to_string());
            }
        }
    }
    refs
}

/// Where each of origin's branches was at the last fetch. Never contacts the
/// network.
pub fn origin_refs(path: &Path, timeout: Duration) -> Result<HashMap<String, String>, String> {
    runner::run(path, Query::OriginRefs, timeout)
        .map(|t| parse_origin_refs(&t))
        .map_err(|e| e.to_string())
}

/// When the newest commit on any local branch was made, in seconds since the
/// Unix epoch. `None` for a repository with no commits yet.
pub fn last_commit_time(path: &Path, timeout: Duration) -> Result<Option<u64>, String> {
    match runner::run(path, Query::LastCommitTime, timeout) {
        Ok(out) => {
            let text = out.trim();
            if text.is_empty() {
                Ok(None)
            } else {
                text.parse::<u64>()
                    .map(Some)
                    .map_err(|_| "unexpected output from git log".to_string())
            }
        }
        // A fresh `git init` fails this way instead of printing nothing.
        Err(RunError::Failed { stderr, .. }) if stderr.contains("does not have any commits") => {
            Ok(None)
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Number of unique commits reachable from any local branch (`0` for an empty
/// repository with no commits yet).
pub fn commit_count(path: &Path, timeout: Duration) -> Result<u64, String> {
    match runner::run(path, Query::CommitCount, timeout) {
        Ok(out) => {
            let text = out.trim();
            if text.is_empty() {
                Ok(0)
            } else {
                text.parse::<u64>()
                    .map_err(|_| "unexpected output from git rev-list".to_string())
            }
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Upper bound matching the fixed `Query::RecentCommits` `-n50` flag.
pub const MAX_RECENT_COMMITS: usize = 50;

/// Longest commit subject retained for display.
pub const MAX_SUBJECT_CHARS: usize = 120;

/// One commit summary from `git log`. Subject text is untrusted and sanitized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitSummary {
    pub id: String,
    pub timestamp: u64,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentReport {
    pub path: PathBuf,
    pub name: String,
    pub commits: Result<Vec<CommitSummary>, String>,
}

fn clean_subject(raw: &str) -> String {
    let flat = crate::redact::clean_terminal(raw, ' ');
    flat.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_SUBJECT_CHARS)
        .collect()
}

/// Parse NUL-delimited `%h\x1f%ct\x1f%s` records from `git log`.
pub fn parse_recent_commits(raw: &str, limit: usize) -> Vec<CommitSummary> {
    let cap = limit.min(MAX_RECENT_COMMITS);
    let mut out = Vec::new();
    for rec in raw.split('\0') {
        if out.len() >= cap {
            break;
        }
        if rec.is_empty() {
            continue;
        }
        let mut parts = rec.splitn(3, '\x1f');
        let (Some(id), Some(ts), Some(subj)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        let id = id.trim();
        if id.is_empty() || id.len() > 20 || !id.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let Ok(timestamp) = ts.trim().parse::<u64>() else {
            continue;
        };
        out.push(CommitSummary {
            id: id.to_string(),
            timestamp,
            subject: clean_subject(subj),
        });
    }
    out
}

/// Read up to `limit` newest commits across local branches. Offline and read-only.
pub fn recent_commits(
    path: &Path,
    timeout: Duration,
    limit: usize,
) -> Result<Vec<CommitSummary>, String> {
    match runner::run(path, Query::RecentCommits, timeout) {
        Ok(out) => Ok(parse_recent_commits(&out, limit)),
        Err(RunError::Failed { stderr, .. }) if stderr.contains("does not have any commits") => {
            Ok(Vec::new())
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Inspect recent commits across many repositories in parallel, preserving order.
pub fn recent_reports(
    paths: &[PathBuf],
    timeout: Duration,
    max_parallel: usize,
    limit: usize,
) -> Vec<RecentReport> {
    par_map(paths, max_parallel, |p| RecentReport {
        path: p.clone(),
        name: name_of(p),
        commits: recent_commits(p, timeout, limit),
    })
}
