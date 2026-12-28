//! Offline desktop alerts for `ares watch` and `ares alerts test`.
//!
//! Pure evaluation and formatting paired with a shell-free, timeout-bounded
//! `notify-send` runner. Notes are never passed into this module and therefore
//! cannot enter desktop notifications.

use crate::discovery;
use crate::proc::{self, ProcError};
use crate::redact::clean_terminal;
use crate::repo::RepoReport;
use crate::store::{canonical_repo_key, AlertRow};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Timeout for one `notify-send` invocation.
pub const NOTIFY_TIMEOUT: Duration = Duration::from_secs(5);

/// Cap on captured output from `notify-send`.
const MAX_NOTIFY_OUTPUT: usize = 4 * 1024;

/// Maximum alert lines listed directly in one notification body.
pub const MAX_BODY_LINES: usize = 8;

/// Kind of persistent alert episode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AlertKind {
    Conflict,
    Unpushed,
}

impl AlertKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AlertKind::Conflict => "conflict",
            AlertKind::Unpushed => "unpushed",
        }
    }

    pub fn from_db(s: &str) -> Option<AlertKind> {
        match s {
            "conflict" => Some(AlertKind::Conflict),
            "unpushed" => Some(AlertKind::Unpushed),
            _ => None,
        }
    }
}

/// One alert waiting to be delivered in a combined notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAlert {
    pub key: String,
    pub path: PathBuf,
    pub name: String,
    pub kind: AlertKind,
    pub count: usize,
    pub age_days: u64,
}

/// Outcome of comparing the latest scan with stored alert state.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Evaluation {
    /// New episodes to insert (`alerted_at = NULL`).
    pub upserts: Vec<(String, AlertKind, u64)>,
    /// Resolved episodes to remove so future occurrences alert again.
    pub deletes: Vec<(String, AlertKind)>,
    /// Unalerted episodes ready to notify now.
    pub pending: Vec<PendingAlert>,
}

/// Evaluate readable repositories against persisted `alert_state` rows.
///
/// Unreadable repositories and repositories absent from `reports` are left
/// untouched so transient read errors or scoped scans never clear episodes.
pub fn evaluate(
    reports: &[RepoReport],
    existing: &[AlertRow],
    at: u64,
    unpushed_days: u64,
) -> Evaluation {
    let mut state_map: HashMap<(String, AlertKind), AlertRow> = HashMap::new();
    for row in existing {
        if let Some(kind) = AlertKind::from_db(&row.kind) {
            state_map.insert((row.path.clone(), kind), row.clone());
        }
    }

    let threshold_secs = unpushed_days.saturating_mul(86_400);
    let mut out = Evaluation::default();

    for r in reports {
        let Ok(state) = &r.state else {
            continue;
        };
        let key = canonical_repo_key(&r.path);

        // Merge conflict alert: immediate on new episode.
        if state.conflicted > 0 {
            match state_map.get(&(key.clone(), AlertKind::Conflict)) {
                None => {
                    out.upserts.push((key.clone(), AlertKind::Conflict, at));
                    out.pending.push(PendingAlert {
                        key: key.clone(),
                        path: r.path.clone(),
                        name: r.name.clone(),
                        kind: AlertKind::Conflict,
                        count: state.conflicted,
                        age_days: 0,
                    });
                }
                Some(row) if row.alerted_at.is_none() => {
                    out.pending.push(PendingAlert {
                        key: key.clone(),
                        path: r.path.clone(),
                        name: r.name.clone(),
                        kind: AlertKind::Conflict,
                        count: state.conflicted,
                        age_days: 0,
                    });
                }
                Some(_) => {}
            }
        } else if state_map.contains_key(&(key.clone(), AlertKind::Conflict)) {
            out.deletes.push((key.clone(), AlertKind::Conflict));
        }

        // Unpushed work alert: fires once observed continuously for `unpushed_days`.
        if state.has_unpushed() {
            let commits = state.ahead.unwrap_or(0) as usize;
            match state_map.get(&(key.clone(), AlertKind::Unpushed)) {
                None => {
                    out.upserts.push((key.clone(), AlertKind::Unpushed, at));
                }
                Some(row) if row.alerted_at.is_none() => {
                    let age = at.saturating_sub(row.first_seen);
                    if age >= threshold_secs {
                        out.pending.push(PendingAlert {
                            key: key.clone(),
                            path: r.path.clone(),
                            name: r.name.clone(),
                            kind: AlertKind::Unpushed,
                            count: commits,
                            age_days: age / 86_400,
                        });
                    }
                }
                Some(_) => {}
            }
        } else if state_map.contains_key(&(key.clone(), AlertKind::Unpushed)) {
            out.deletes.push((key, AlertKind::Unpushed));
        }
    }

    out.pending.sort_by(|a, b| {
        a.kind
            .cmp(&b.kind)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.path.cmp(&b.path))
    });
    out
}

/// Escape characters that Pango/XML notification daemons interpret as markup.
pub fn escape_markup(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
    out
}

fn sanitize_label(raw: &str) -> String {
    let cleaned = clean_terminal(raw, '?')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    escape_markup(&cleaned)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Format all pending alerts into a single `(summary, body)` notification pair.
///
/// When two pending alerts share the same repository name (case-insensitive),
/// enough of each path is shown to tell them apart via `discovery::unique_selector`.
pub fn format_notification(pending: &[PendingAlert]) -> (String, String) {
    let mut name_counts: HashMap<String, HashSet<&Path>> = HashMap::new();
    let all_paths: Vec<PathBuf> = pending.iter().map(|a| a.path.clone()).collect();
    for a in pending {
        name_counts
            .entry(a.name.to_lowercase())
            .or_default()
            .insert(a.path.as_path());
    }

    let summary = if pending.len() == 1 {
        "ARES: 1 alert".to_string()
    } else {
        format!("ARES: {} alerts", pending.len())
    };

    let mut lines: Vec<String> = Vec::new();
    for a in pending.iter().take(MAX_BODY_LINES) {
        let dup_name = name_counts
            .get(&a.name.to_lowercase())
            .is_some_and(|set| set.len() > 1);
        let raw_label = if dup_name {
            discovery::unique_selector(&a.path, &all_paths, Path::new("/"))
        } else {
            a.name.clone()
        };
        let label = sanitize_label(&raw_label);
        let detail = match a.kind {
            AlertKind::Conflict => format!("merge conflict ({})", plural(a.count, "file", "files")),
            AlertKind::Unpushed => format!(
                "unpushed for {} ({})",
                plural(a.age_days as usize, "day", "days"),
                plural(a.count, "commit", "commits")
            ),
        };
        lines.push(format!("{label}: {detail}"));
    }
    if pending.len() > MAX_BODY_LINES {
        lines.push(format!("...and {} more", pending.len() - MAX_BODY_LINES));
    }

    (summary, lines.join("\n"))
}

/// Send a desktop notification by executing `program` directly (no shell),
/// with `--` before positional arguments and a strict timeout.
pub fn send(program: &Path, summary: &str, body: &str, timeout: Duration) -> Result<(), String> {
    let mut cmd = Command::new(program);
    cmd.args(["--app-name=ARES", "--urgency=normal", "--"])
        .arg(summary)
        .arg(body);

    match proc::run_capture(cmd, timeout, MAX_NOTIFY_OUTPUT) {
        Ok(cap) if cap.status.success() => Ok(()),
        Ok(cap) => {
            let stderr = clean_terminal(&String::from_utf8_lossy(&cap.stderr), ' ')
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let code = cap
                .status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "signal".to_string());
            if stderr.is_empty() {
                Err(format!("notify-send exited with status {code}"))
            } else {
                Err(format!("notify-send exited with status {code}: {stderr}"))
            }
        }
        Err(ProcError::Spawn(e)) => Err(format!("could not run notify-send: {e}")),
        Err(ProcError::Timeout(d)) => Err(format!("notify-send timed out after {}s", d.as_secs())),
        Err(ProcError::OutputTooLarge { .. }) => {
            Err("notify-send produced too much output".to_string())
        }
        Err(ProcError::Io(e)) => Err(format!("i/o error while running notify-send: {e}")),
    }
}
