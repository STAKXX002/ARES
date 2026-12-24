//! Turning GitHub API responses into plain facts.
//!
//! Responses come from the network, so nothing is trusted: types are
//! checked, strings are length-limited, and anything unexpected becomes an
//! error value instead of a panic. Parsing is pure (text in, data out).

use crate::timefmt::parse_rfc3339_utc;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

/// Longest string kept from a response.
const MAX_STR: usize = 200;

/// Page size requested from `GET repos/{owner}/{name}/actions/runs`.
pub const RECENT_RUNS_PAGE: usize = 30;

/// Non-default-branch CI failures older than this are ignored (30 days).
pub const OTHER_BRANCH_CI_MAX_AGE_SECS: u64 = 30 * 86_400;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoInfo {
    pub private: bool,
    pub archived: bool,
    pub fork: bool,
    pub default_branch: Option<String>,
    /// Seconds since the Unix epoch.
    pub pushed_at: Option<u64>,
    /// GitHub counts open pull requests as issues, so this includes both.
    pub open_issues_and_prs: u64,
}

/// The latest workflow run on a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ci {
    pub status: String,
    pub conclusion: Option<String>,
    pub branch: Option<String>,
    pub workflow: Option<String>,
    pub updated_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CiState {
    Passing,
    Failing,
    Running,
    /// Anything else, such as `cancelled` or `skipped`.
    Other(String),
}

impl Ci {
    pub fn state(&self) -> CiState {
        match self.status.as_str() {
            "completed" => match self.conclusion.as_deref() {
                Some("success") => CiState::Passing,
                Some("failure") | Some("timed_out") | Some("startup_failure") => CiState::Failing,
                Some(other) => CiState::Other(other.to_string()),
                None => CiState::Other("completed".to_string()),
            },
            "in_progress" | "queued" | "waiting" | "pending" | "requested" => CiState::Running,
            other => CiState::Other(other.to_string()),
        }
    }
}

/// How the last-fetched copy of a branch relates to the branch on GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncState {
    /// Your last fetch is exactly GitHub's current tip.
    Current,
    /// GitHub has commits your last fetch does not.
    FetchNeeded { new_commits: u64 },
    /// Each side has commits the other lacks.
    Diverged { ahead_by: u64, behind_by: u64 },
    /// Your last fetch contains commits GitHub no longer has (the branch
    /// was rewound or force-pushed).
    RemoteBehind { by: u64 },
    /// Your last-fetched commit is unknown to GitHub.
    NotOnGitHub,
    /// There is no fetched copy of the branch locally.
    NoLocalCopy,
    /// The comparison could not be made.
    Unavailable,
}

impl SyncState {
    /// True when a `git fetch` would bring in something new.
    pub fn needs_fetch(&self) -> bool {
        matches!(
            self,
            SyncState::FetchNeeded { .. } | SyncState::Diverged { .. }
        )
    }
}

/// One non-default branch with at least one failing latest workflow run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailingBranch {
    pub branch: String,
    /// Failing workflow names (sorted and deduplicated).
    pub workflows: Vec<String>,
}

/// Summary of recent workflow runs across branches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CiSummary {
    pub default_branch_ci: Option<Ci>,
    /// True when at least one non-PR run for the default branch was present.
    pub default_branch_seen: bool,
    /// Raw count of `workflow_runs` returned (including skipped PR events).
    pub total_runs_seen: usize,
    /// Non-default branches with at least one failing latest workflow run
    /// within [`OTHER_BRANCH_CI_MAX_AGE_SECS`], one entry per branch.
    pub other_branch_failures: Vec<FailingBranch>,
}

/// Everything ARES reports about one GitHub repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    pub private: bool,
    pub archived: bool,
    pub fork: bool,
    pub default_branch: Option<String>,
    pub pushed_at: Option<u64>,
    pub open_prs: usize,
    /// True when there were as many open PRs as one page holds, so the real
    /// number may be higher.
    pub prs_capped: bool,
    /// Open issues excluding PRs. `None` when the PR count was capped, since
    /// the subtraction would then be unreliable.
    pub open_issues: Option<u64>,
    pub ci: Option<Ci>,
    /// Why CI information is missing, when it could not be fetched.
    pub ci_error: Option<String>,
    /// Non-default branches with failing latest workflow runs within 30 days.
    pub other_branch_failures: Vec<FailingBranch>,
    /// How the default branch compares with your last fetch. `None` when the
    /// comparison was not attempted.
    pub sync: Option<SyncState>,
}

impl Activity {
    /// True when the default branch or any recent non-default branch has a
    /// failing latest CI workflow.
    pub fn has_failing_ci(&self) -> bool {
        self.ci.as_ref().map(Ci::state) == Some(CiState::Failing)
            || !self.other_branch_failures.is_empty()
    }
}

/// One page of the pull request list holds at most this many.
pub const PULLS_PAGE: usize = 100;

fn parse_json(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|e| format!("unexpected response: not valid JSON ({e})"))
}

fn bounded(s: &str) -> String {
    s.chars().take(MAX_STR).collect()
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(bounded)
}

pub fn parse_repo(text: &str) -> Result<RepoInfo, String> {
    let v = parse_json(text)?;
    if !v.is_object() {
        return Err("unexpected response: repository is not an object".to_string());
    }
    let open = v
        .get("open_issues_count")
        .and_then(Value::as_u64)
        .ok_or_else(|| "unexpected response: missing open_issues_count".to_string())?;
    let flag = |k: &str| v.get(k).and_then(Value::as_bool).unwrap_or(false);
    Ok(RepoInfo {
        private: flag("private"),
        archived: flag("archived"),
        fork: flag("fork"),
        default_branch: opt_str(&v, "default_branch"),
        pushed_at: v
            .get("pushed_at")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_utc),
        open_issues_and_prs: open,
    })
}

/// Number of open pull requests on the first page.
pub fn parse_pulls(text: &str) -> Result<usize, String> {
    match parse_json(text)? {
        Value::Array(items) => Ok(items.len()),
        _ => Err("unexpected response: pull requests are not a list".to_string()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum WorkflowKey {
    Id(u64),
    Name(String),
}

fn is_newer_ci(candidate: &Ci, existing: &Ci) -> bool {
    match (candidate.updated_at, existing.updated_at) {
        (Some(new_ts), Some(old_ts)) => new_ts > old_ts,
        (Some(_), None) => true,
        _ => false,
    }
}

/// Parse recent workflow runs, skipping `event == "pull_request"`, keeping the
/// latest run per `(branch, workflow_id)` (falling back to workflow name if
/// `workflow_id` is absent), counting each failing non-default branch once, and
/// ignoring non-default-branch failures older than 30 days.
pub fn parse_recent_runs(
    text: &str,
    default_branch: Option<&str>,
    now_secs: u64,
) -> Result<CiSummary, String> {
    let v = parse_json(text)?;
    let runs = v
        .get("workflow_runs")
        .and_then(Value::as_array)
        .ok_or_else(|| "unexpected response: missing workflow_runs".to_string())?;

    let total_runs_seen = runs.len();
    let mut latest: HashMap<(String, WorkflowKey), Ci> = HashMap::new();

    for run in runs {
        if !run.is_object() {
            return Err("unexpected response: workflow run is not an object".to_string());
        }
        // Explicitly check event instead of relying on exclude_pull_requests.
        if run.get("event").and_then(Value::as_str) == Some("pull_request") {
            continue;
        }
        let status = opt_str(run, "status")
            .ok_or_else(|| "unexpected response: workflow run has no status".to_string())?;
        let branch = opt_str(run, "head_branch");
        let workflow = opt_str(run, "name");
        let workflow_key = match run.get("workflow_id").and_then(Value::as_u64) {
            Some(id) => WorkflowKey::Id(id),
            None => WorkflowKey::Name(workflow.clone().unwrap_or_default()),
        };
        let ci = Ci {
            status,
            conclusion: opt_str(run, "conclusion"),
            branch: branch.clone(),
            workflow,
            updated_at: run
                .get("updated_at")
                .and_then(Value::as_str)
                .and_then(parse_rfc3339_utc),
        };
        let map_key = (branch.unwrap_or_default(), workflow_key);
        match latest.get(&map_key) {
            Some(existing) if !is_newer_ci(&ci, existing) => {}
            _ => {
                latest.insert(map_key, ci);
            }
        }
    }

    let mut default_runs: Vec<Ci> = Vec::new();
    let mut other_failing: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for ((branch, _), ci) in latest {
        let is_default = match default_branch {
            Some(db) => branch == db,
            None => true,
        };
        if is_default {
            default_runs.push(ci);
            continue;
        }
        if branch.is_empty() || ci.state() != CiState::Failing {
            continue;
        }
        let Some(ts) = ci.updated_at else {
            continue;
        };
        if now_secs.saturating_sub(ts) > OTHER_BRANCH_CI_MAX_AGE_SECS {
            continue;
        }
        let wf = ci.workflow.unwrap_or_else(|| "workflow".to_string());
        other_failing.entry(branch).or_default().push(wf);
    }

    let default_branch_seen = !default_runs.is_empty();
    let sort_ci = |runs: &mut [Ci]| {
        runs.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.workflow.cmp(&b.workflow))
        });
    };
    let mut def_failing: Vec<Ci> = default_runs
        .iter()
        .filter(|c| c.state() == CiState::Failing)
        .cloned()
        .collect();
    let default_branch_ci = if !def_failing.is_empty() {
        sort_ci(&mut def_failing);
        def_failing.into_iter().next()
    } else {
        sort_ci(&mut default_runs);
        default_runs.into_iter().next()
    };

    let other_branch_failures = other_failing
        .into_iter()
        .map(|(branch, mut workflows)| {
            workflows.sort();
            workflows.dedup();
            FailingBranch { branch, workflows }
        })
        .collect();

    Ok(CiSummary {
        default_branch_ci,
        default_branch_seen,
        total_runs_seen,
        other_branch_failures,
    })
}

/// The most recent workflow run, or `None` when there are no runs.
#[cfg(test)]
pub fn parse_latest_run(text: &str) -> Result<Option<Ci>, String> {
    parse_recent_runs(text, None, 0).map(|s| s.default_branch_ci)
}

/// Interpret a compare response, where `base` was the last-fetched commit
/// and `head` was GitHub's branch.
pub fn parse_compare(text: &str) -> Result<SyncState, String> {
    let v = parse_json(text)?;
    let status = v
        .get("status")
        .and_then(Value::as_str)
        .ok_or_else(|| "unexpected response: compare has no status".to_string())?;
    let count = |k: &str| {
        v.get(k)
            .and_then(Value::as_u64)
            .ok_or_else(|| format!("unexpected response: compare has no {k}"))
    };
    let (ahead_by, behind_by) = (count("ahead_by")?, count("behind_by")?);
    match status {
        "identical" => Ok(SyncState::Current),
        "ahead" => Ok(SyncState::FetchNeeded {
            new_commits: ahead_by,
        }),
        "behind" => Ok(SyncState::RemoteBehind { by: behind_by }),
        "diverged" => Ok(SyncState::Diverged {
            ahead_by,
            behind_by,
        }),
        other => Err(format!(
            "unexpected response: compare status {:?}",
            bounded(other)
        )),
    }
}

/// Combine the responses into one [`Activity`].
#[cfg(test)]
pub fn combine(
    info: &RepoInfo,
    open_prs: usize,
    ci: Result<Option<Ci>, String>,
    sync: Option<SyncState>,
) -> Activity {
    combine_with_other(info, open_prs, ci, Vec::new(), sync)
}

/// Combine the responses including non-default-branch failing CI summaries.
pub fn combine_with_other(
    info: &RepoInfo,
    open_prs: usize,
    ci: Result<Option<Ci>, String>,
    other_branch_failures: Vec<FailingBranch>,
    sync: Option<SyncState>,
) -> Activity {
    let prs_capped = open_prs >= PULLS_PAGE;
    let open_issues = if prs_capped {
        None
    } else {
        Some(info.open_issues_and_prs.saturating_sub(open_prs as u64))
    };
    let (ci, ci_error) = match ci {
        Ok(c) => (c, None),
        Err(e) => (None, Some(e)),
    };
    Activity {
        private: info.private,
        archived: info.archived,
        fork: info.fork,
        default_branch: info.default_branch.clone(),
        pushed_at: info.pushed_at,
        open_prs,
        prs_capped,
        open_issues,
        ci,
        ci_error,
        other_branch_failures,
        sync,
    }
}
