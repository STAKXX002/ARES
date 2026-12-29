//! Finding repositories that have gone quiet. Pure: takes already-gathered
//! facts and returns a classification.
//!
//! "Quiet" means the newest commit on any local branch is at least `days`
//! old. That is a fact about git history, not a guess about intent: a repo
//! can be quiet because it is finished or parked.

use crate::redact::clean_terminal;
use crate::repo::RepoReport;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleItem {
    pub name: String,
    pub path: PathBuf,
    /// Whole days since the newest commit.
    pub age_days: u64,
    /// Files with uncommitted changes. Non-zero on a quiet repo suggests
    /// unfinished work.
    pub dirty_files: usize,
    /// Commits not yet pushed to the upstream.
    pub unpushed: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StaleReport {
    pub days: u64,
    pub total: usize,
    /// Quiet repositories, longest-quiet first.
    pub inactive: Vec<StaleItem>,
    /// Repositories deliberately parked on hold (excluded from quiet/neglected).
    pub parked: Vec<String>,
    /// Clones belonging to other GitHub accounts (excluded when `[github] accounts` is set).
    pub other_account: Vec<String>,
    /// Repositories that have no commits yet.
    pub no_commits: Vec<String>,
    /// Repositories whose state or history could not be read.
    pub unreadable: Vec<String>,
}

impl StaleReport {
    /// Repositories with recent commits.
    pub fn active(&self) -> usize {
        self.total
            - self.inactive.len()
            - self.parked.len()
            - self.other_account.len()
            - self.no_commits.len()
            - self.unreadable.len()
    }
}

const DAY: u64 = 86_400;

/// True for common phrasings asking which repositories are neglected, stale,
/// quiet, inactive, abandoned, or old, without matching attention or unrelated
/// questions.
pub fn is_neglected_question(raw: &str) -> bool {
    let cleaned = clean_terminal(raw, ' ')
        .trim()
        .trim_end_matches(['?', '.', '!'])
        .to_ascii_lowercase();
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    if words.is_empty() {
        return false;
    }

    let mut w = words.as_slice();
    if let Some(rest) = w.strip_suffix(&["right", "now"]) {
        w = rest;
    } else if let Some(rest) = w.strip_suffix(&["now"]) {
        w = rest;
    } else if let Some(rest) = w.strip_suffix(&["today"]) {
        w = rest;
    }

    let rest = match w {
        ["which" | "what", noun, rest @ ..]
            if matches!(
                *noun,
                "repo" | "repos" | "repository" | "repositories" | "project" | "projects"
            ) =>
        {
            rest
        }
        ["which" | "what", rest @ ..] => rest,
        other => other,
    };

    matches!(
        rest,
        [
            "is" | "are",
            "neglected" | "stale" | "quiet" | "inactive" | "abandoned" | "old"
        ] | [
            "has" | "have",
            "been",
            "neglected" | "stale" | "quiet" | "inactive" | "abandoned"
        ] | [
            "look" | "looks" | "seem" | "seems",
            "neglected" | "stale" | "quiet" | "inactive" | "abandoned"
        ]
    )
}

/// Classify repositories by the age of their newest commit.
#[cfg(test)]
pub fn classify(
    repos: &[(RepoReport, Result<Option<u64>, String>)],
    now: u64,
    days: u64,
) -> StaleReport {
    let empty: HashSet<&Path> = HashSet::new();
    classify_with_exclusions(repos, now, days, &empty, &empty)
}

/// Classify repositories while excluding parked repositories and clones of
/// other GitHub accounts from `inactive` and `no_commits`.
pub fn classify_with_exclusions(
    repos: &[(RepoReport, Result<Option<u64>, String>)],
    now: u64,
    days: u64,
    parked: &HashSet<&Path>,
    other_account: &HashSet<&Path>,
) -> StaleReport {
    let mut out = StaleReport {
        days,
        total: repos.len(),
        ..StaleReport::default()
    };

    for (report, last) in repos {
        let (state, time) = match (&report.state, last) {
            (Ok(s), Ok(t)) => (s, *t),
            _ => {
                out.unreadable.push(report.name.clone());
                continue;
            }
        };
        if parked.contains(report.path.as_path()) {
            out.parked.push(report.name.clone());
            continue;
        }
        if other_account.contains(report.path.as_path()) {
            out.other_account.push(report.name.clone());
            continue;
        }
        match time {
            None => out.no_commits.push(report.name.clone()),
            Some(t) => {
                // A commit dated in the future counts as brand new.
                let age_days = now.saturating_sub(t) / DAY;
                if age_days >= days {
                    out.inactive.push(StaleItem {
                        name: report.name.clone(),
                        path: report.path.clone(),
                        age_days,
                        dirty_files: state.changed_files,
                        unpushed: state.ahead.unwrap_or(0),
                    });
                }
            }
        }
    }

    out.inactive.sort_by(|a, b| {
        b.age_days
            .cmp(&a.age_days)
            .then_with(|| a.path.cmp(&b.path))
    });
    out.parked.sort();
    out.other_account.sort();
    out
}
