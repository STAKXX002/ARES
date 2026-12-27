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
use crate::style::{pad_right, wrap_lines, Role, Style, Symbol};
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
    pub fn symbol(self) -> Symbol {
        match self {
            Priority::Conflicted => Symbol::Conflict,
            Priority::FailingCi => Symbol::FailingCi,
            Priority::Unpushed => Symbol::Unpushed,
            Priority::Uncommitted => Symbol::Uncommitted,
            Priority::Behind => Symbol::Behind,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Priority::Conflicted => "conflict",
            Priority::FailingCi => "failing",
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

/// Format non-zero uncommitted counts (`staged`, `modified`, `untracked`).
/// Falls back to total `changed_files` only when the repository is not conflicted,
/// so a conflicted repo never reads as ordinary uncommitted work.
pub(crate) fn format_uncommitted_counts(s: &crate::repo::RepoState) -> Option<String> {
    if s.changed_files == 0 {
        return None;
    }
    let mut counts: Vec<String> = Vec::new();
    if s.staged > 0 {
        counts.push(format!("{} staged", s.staged));
    }
    if s.unstaged > 0 {
        counts.push(format!("{} modified", s.unstaged));
    }
    if s.untracked > 0 {
        counts.push(format!("{} untracked", s.untracked));
    }
    if !counts.is_empty() {
        Some(counts.join(", "))
    } else if s.conflicted == 0 {
        Some(plural(
            s.changed_files,
            "uncommitted file",
            "uncommitted files",
        ))
    } else {
        None
    }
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

/// True for the default empty question or common "what needs attention" phrasings
/// (e.g. `which/what [repo/repos/repository/repositories/project/projects] need/needs [my] attention [right now/now/today][?]`),
/// without matching unrelated questions such as `"which repos are neglected?"`.
pub fn is_attention_question(raw: &str) -> bool {
    let cleaned = clean_terminal(raw, ' ')
        .trim()
        .trim_end_matches(['?', '.', '!'])
        .to_ascii_lowercase();
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    if words.is_empty() {
        return true;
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
        ["need" | "needs", "attention"] | ["need" | "needs", "my", "attention"]
    )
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
        let behind = if is_other_account {
            0
        } else {
            state.behind.unwrap_or(0) as usize
        };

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
        if let Some(desc) = format_uncommitted_counts(state) {
            local_parts.push(desc);
        }
        if uncommitted > 0 {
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

const ATTENTION_MAX_COLS: usize = 80;
const MAX_REPO_COL: usize = 18;
const MIN_DETAILS_COL: usize = 20;

pub(crate) fn truncate_plain(s: &str, max_chars: usize, unicode: bool) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        return s.to_string();
    }
    let ellipsis = if unicode { "…" } else { "..." };
    let elen = ellipsis.chars().count();
    if max_chars <= elen {
        return chars.into_iter().take(max_chars).collect();
    }
    let mut out: String = chars.into_iter().take(max_chars - elen).collect();
    out.push_str(ellipsis);
    out
}

/// Render the ranked attention list as an aligned table fitting in 80 columns,
/// wrapping long details onto indented continuation lines.
pub fn render_styled(report: &AttentionReport, style: Style) -> String {
    if report.items.is_empty() && report.unreadable.is_empty() {
        return "Nothing needs attention right now.\n".to_string();
    }

    let mut out = String::new();
    if report.items.is_empty() {
        out.push_str("No readable repositories need attention.\n");
    } else {
        let num_w = report.items.len().to_string().len().max(1);
        let type_w = report
            .items
            .iter()
            .map(|i| {
                let g = i.priority.symbol().as_str(style.unicode);
                format!("{g} {}", i.priority.short_label()).chars().count()
            })
            .max()
            .unwrap_or(0)
            .max(4);
        // Layout: "  " + # + "  " + REPO + "  " + TYPE + "  " + DETAILS
        let fixed_w = 2 + num_w + 2 + 2 + type_w + 2;
        let avail = ATTENTION_MAX_COLS.saturating_sub(fixed_w);
        let needed_repo = report
            .items
            .iter()
            .map(|i| clean_terminal(&i.name, '?').chars().count())
            .max()
            .unwrap_or(0)
            .max(4);
        let needed_details = report
            .items
            .iter()
            .map(|i| clean_terminal(&i.local_summary, '?').chars().count())
            .max()
            .unwrap_or(0)
            .max("DETAILS".len());
        let repo_w = if needed_repo + needed_details <= avail {
            needed_repo
        } else {
            let max_with_min_details = avail.saturating_sub(MIN_DETAILS_COL).max(MAX_REPO_COL);
            needed_repo
                .min(max_with_min_details)
                .min(avail.saturating_sub("DETAILS".len()))
                .max(4)
        };
        let prefix_w = fixed_w + repo_w;
        let details_w = ATTENTION_MAX_COLS.saturating_sub(prefix_w).max(7);
        let cont_indent = " ".repeat(prefix_w);

        out.push_str("Needs attention (ranked):\n\n");
        let header = format!(
            "  {}  {}  {}  DETAILS\n",
            pad_right("#", num_w),
            pad_right("REPO", repo_w),
            pad_right("TYPE", type_w),
        );
        out.push_str(&style.paint(&header, Role::Dim));

        for (i, item) in report.items.iter().enumerate() {
            let num = pad_right(&(i + 1).to_string(), num_w);
            let safe_name = truncate_plain(&clean_terminal(&item.name, '?'), repo_w, style.unicode);
            let repo_cell = pad_right(&safe_name, repo_w);
            let type_cell =
                style.badge_padded(item.priority.symbol(), item.priority.short_label(), type_w);
            let wrapped = wrap_lines(&item.local_summary, details_w);
            out.push_str(&format!(
                "  {num}  {repo_cell}  {type_cell}  {}\n",
                wrapped[0]
            ));
            for line in &wrapped[1..] {
                out.push_str(&format!("{cont_indent}{line}\n"));
            }
        }
    }
    if !report.unreadable.is_empty() {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("Unreadable:\n");
        for name in &report.unreadable {
            let safe = style.paint_untrusted(name, Role::RedBold);
            let glyph = style.badge(Symbol::Error, "");
            out.push_str(&format!("  {glyph} {safe}\n"));
        }
    }
    out
}

/// Render the ranked attention list using plain ASCII (convenience for tests).
#[cfg(test)]
pub fn render(report: &AttentionReport) -> String {
    render_styled(report, Style::plain())
}
