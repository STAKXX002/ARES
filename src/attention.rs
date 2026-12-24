//! Deterministic priority ranking for "what needs attention?" questions.
//!
//! Pure: no I/O, no clock, no AI, and no network.
//!
//! Ranking order:
//! 1. Conflicted repositories
//! 2. Failing CI (default branch or recent non-default branch, excluding clones of other accounts)
//! 3. Unpushed commits
//! 4. Uncommitted changes
//! 5. Behind upstream
//!
//! Quiet (stale) repositories are intentionally not attention items.
//! Unreadable repositories are reported separately.

use crate::facts::{Fact, Facts, Kind, MAX_FACTS};
use crate::gh::activity::{Activity, CiState};
use crate::redact::clean_terminal;
use crate::repo::{Origin, RepoReport};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// Maximum repository name length kept.
const MAX_NAME: usize = 60;

/// Priority tiers for attention items, ordered from most to least urgent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Priority {
    Conflicted,
    FailingCi,
    Unpushed,
    Uncommitted,
    Behind,
}

impl Priority {
    pub fn label(self) -> &'static str {
        match self {
            Priority::Conflicted => "conflicted",
            Priority::FailingCi => "failing CI",
            Priority::Unpushed => "unpushed",
            Priority::Uncommitted => "uncommitted",
            Priority::Behind => "behind",
        }
    }

    pub fn fact_kind(self) -> Kind {
        match self {
            Priority::Conflicted => Kind::Conflicted,
            Priority::FailingCi => Kind::FailingCi,
            Priority::Unpushed => Kind::Unpushed,
            Priority::Uncommitted => Kind::Uncommitted,
            Priority::Behind => Kind::Behind,
        }
    }
}

/// One repository needing attention, ranked by its highest-priority issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttentionItem {
    pub name: String,
    pub path: PathBuf,
    pub priority: Priority,
    /// Primary count within `priority`, used as a descending tie-breaker.
    pub severity: usize,
    /// Human-readable local summary (may include sanitized branch/workflow names;
    /// never sent to AI models).
    pub local_summary: String,
    /// Safe structured summary sent to AI models (counts only; no branch names,
    /// workflow names, commit subjects, paths, or notification titles).
    pub payload_text: String,
}

/// Ranked attention items plus any unreadable repositories shown separately.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct AttentionReport {
    pub items: Vec<AttentionItem>,
    pub unreadable: Vec<String>,
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn clean_name(s: &str) -> String {
    clean_terminal(s, '?').chars().take(MAX_NAME).collect()
}

fn unique_names(reports: &[RepoReport]) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut taken: HashSet<String> = HashSet::new();
    reports
        .iter()
        .map(|r| {
            let base = clean_name(&r.name);
            let n = seen.entry(base.clone()).or_insert(0);
            *n += 1;
            let mut name = if *n == 1 {
                base.clone()
            } else {
                format!("{base} #{n}")
            };
            while !taken.insert(name.clone()) {
                name.push('_');
            }
            name
        })
        .collect()
}

/// True for the default empty question or explicit "what needs attention" queries.
pub fn is_attention_question(raw: &str) -> bool {
    let q = clean_terminal(raw, ' ')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    q.is_empty() || q.contains("needs attention") || q.contains("needs my attention")
}

/// Build the deterministically ranked attention report.
///
/// Quiet/stale repositories are never included as attention items.
pub fn build(
    reports: &[RepoReport],
    online: Option<&[Option<Result<Activity, String>>]>,
    origins: Option<&[Origin]>,
) -> AttentionReport {
    let names = unique_names(reports);
    let mut items = Vec::new();
    let mut unreadable = Vec::new();

    for (i, r) in reports.iter().enumerate() {
        let state = match &r.state {
            Err(_) => {
                unreadable.push(names[i].clone());
                continue;
            }
            Ok(s) => s,
        };

        let is_other_account = origins.and_then(|o| o.get(i)).copied() == Some(Origin::Other);
        let activity = if is_other_account {
            None
        } else {
            online
                .and_then(|o| o.get(i))
                .and_then(|opt| opt.as_ref())
                .and_then(|res| res.as_ref().ok())
        };

        let conflicted = state.conflicted;
        let default_ci_failing = activity
            .and_then(|a| a.ci.as_ref())
            .is_some_and(|c| c.state() == CiState::Failing);
        let other_ci_failures = activity
            .map(|a| a.other_branch_failures.as_slice())
            .unwrap_or(&[]);
        let failing_ci_count = usize::from(default_ci_failing) + other_ci_failures.len();
        let unpushed = state.ahead.unwrap_or(0) as usize;
        let uncommitted = state.changed_files;
        let behind = state.behind.unwrap_or(0) as usize;

        let (priority, severity) = if conflicted > 0 {
            (Priority::Conflicted, conflicted)
        } else if failing_ci_count > 0 {
            (Priority::FailingCi, failing_ci_count)
        } else if unpushed > 0 {
            (Priority::Unpushed, unpushed)
        } else if uncommitted > 0 {
            (Priority::Uncommitted, uncommitted)
        } else if behind > 0 {
            (Priority::Behind, behind)
        } else {
            continue;
        };

        let mut local_parts: Vec<String> = Vec::new();
        let mut safe_parts: Vec<String> = Vec::new();

        if conflicted > 0 {
            let txt = format!("has {} conflicted", plural(conflicted, "file", "files"));
            local_parts.push(plural(conflicted, "conflicted file", "conflicted files"));
            safe_parts.push(txt);
        }
        if default_ci_failing {
            let ci = activity.and_then(|a| a.ci.as_ref()).expect("checked above");
            let on = ci
                .branch
                .as_deref()
                .filter(|b| !b.is_empty())
                .map(|b| format!(" on {}", clean_terminal(b, '?')))
                .unwrap_or_default();
            let wf = ci
                .workflow
                .as_deref()
                .filter(|w| !w.is_empty())
                .map(|w| format!(" ({})", clean_terminal(w, '?')))
                .unwrap_or_default();
            local_parts.push(format!("CI failing{on}{wf}"));
            safe_parts.push("latest CI run on the default branch is failing".to_string());
        }
        if !other_ci_failures.is_empty() {
            let detail: Vec<String> = other_ci_failures
                .iter()
                .map(|fb| {
                    let wfs = fb
                        .workflows
                        .iter()
                        .map(|w| clean_terminal(w, '?'))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!("{} ({wfs})", clean_terminal(&fb.branch, '?'))
                })
                .collect();
            local_parts.push(format!("failing CI on {}", detail.join(", ")));
            safe_parts.push(format!(
                "has {} with failing latest CI",
                plural(
                    other_ci_failures.len(),
                    "non-default branch",
                    "non-default branches"
                )
            ));
        }
        if unpushed > 0 {
            local_parts.push(plural(unpushed, "unpushed commit", "unpushed commits"));
            safe_parts.push(format!(
                "has {} not yet pushed",
                plural(unpushed, "commit", "commits")
            ));
        }
        if uncommitted > 0 {
            local_parts.push(format!(
                "{} ({} staged, {} unstaged, {} untracked)",
                plural(uncommitted, "uncommitted file", "uncommitted files"),
                state.staged,
                state.unstaged,
                state.untracked
            ));
            safe_parts.push(format!(
                "has {} uncommitted ({} staged, {} unstaged, {} untracked)",
                plural(uncommitted, "file", "files"),
                state.staged,
                state.unstaged,
                state.untracked
            ));
        }
        if behind > 0 {
            local_parts.push(plural(behind, "commit behind", "commits behind"));
            safe_parts.push(format!(
                "is {} behind upstream",
                plural(behind, "commit", "commits")
            ));
        }

        items.push(AttentionItem {
            name: names[i].clone(),
            path: r.path.clone(),
            priority,
            severity,
            local_summary: local_parts.join("; "),
            payload_text: format!("{}.", safe_parts.join("; ")),
        });
    }

    items.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| Reverse(a.severity).cmp(&Reverse(b.severity)))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
    });
    unreadable.sort();

    AttentionReport { items, unreadable }
}

impl AttentionReport {
    /// Convert the pre-ranked list into ordered [`Facts`] for the AI payload.
    ///
    /// Fact order strictly matches the code-computed rank. Only structured
    /// counts enter the payload: never branch names, workflow names, commit
    /// subjects, notification titles, or quiet repositories.
    pub fn to_facts(&self, total_repos: usize, unread_notifications: Option<usize>) -> Facts {
        let mut names = Vec::new();
        let mut facts = Vec::new();
        let omitted = self.items.len().saturating_sub(MAX_FACTS);

        if self.items.is_empty() {
            facts.push(Fact {
                id: 1,
                kind: Kind::Summary,
                subject: None,
                predicate: format!(
                    "{} scanned; 0 repositories need attention.",
                    plural(total_repos, "repository was", "repositories were")
                ),
            });
        } else {
            for (i, item) in self.items.iter().take(MAX_FACTS).enumerate() {
                names.push(item.name.clone());
                facts.push(Fact {
                    id: i + 1,
                    kind: item.priority.fact_kind(),
                    subject: Some(i),
                    predicate: item.payload_text.clone(),
                });
            }
        }

        if let Some(n) = unread_notifications.filter(|&n| n > 0) {
            if facts.len() < MAX_FACTS {
                let id = facts.len() + 1;
                facts.push(Fact {
                    id,
                    kind: Kind::UnreadNotifications,
                    subject: None,
                    predicate: format!(
                        "{} unread on GitHub.",
                        plural(n, "notification is", "notifications are")
                    ),
                });
            }
        }

        Facts {
            names,
            facts,
            omitted,
        }
    }
}

/// Render the ranked attention list for direct terminal output (including when
/// Ollama is unavailable or no model is configured).
pub fn render(report: &AttentionReport) -> String {
    if report.items.is_empty() && report.unreadable.is_empty() {
        return "Nothing needs attention right now.\n".to_string();
    }

    let mut out = String::new();
    if report.items.is_empty() {
        out.push_str("No readable repositories need attention.\n");
    } else {
        out.push_str("Needs attention (ranked):\n");
        for (i, item) in report.items.iter().enumerate() {
            out.push_str(&format!(
                "  {}. {} [{}] - {}\n",
                i + 1,
                clean_terminal(&item.name, '?'),
                item.priority.label(),
                clean_terminal(&item.local_summary, '?')
            ));
        }
    }
    if !report.unreadable.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("Unreadable:\n");
        for name in &report.unreadable {
            out.push_str(&format!("  {}\n", clean_terminal(name, '?')));
        }
    }
    out
}
