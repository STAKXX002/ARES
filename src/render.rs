//! Turns repository reports into text. Pure: no I/O, no clock.
//!
//! Layout is always: headline, repository lines, optional footer, warnings.
//! The repository lines are facts and are identical for every voice. A
//! voice may add a headline, a footer, and short notes under notable
//! repositories, but it cannot alter the fact lines.

use crate::attention::{self, AttentionReport};
use crate::changes::{Change, Changes};
use crate::gh::activity::{Activity, CiState, SyncState};
use crate::gh::notifications::{Notification, NotificationList};
use crate::history::HistoryReport;
use crate::index::{DuplicateReport, IndexReport};
use crate::repo::{RecentReport, Remote, RemoteReport, RepoReport, RepoState};
use crate::stale::StaleReport;
use crate::store::{FileSearchHit, RepoNote, ScanRecord};
use crate::style::{pad_right, wrap_lines, Role, Style, Symbol};
use crate::timefmt;
use crate::voice::{seed_from, Summary, Voice};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    pub voice: Voice,
    /// Days since the Unix epoch. Varies wording from day to day.
    pub day: u64,
    /// Show only repositories with uncommitted changes (and any that could
    /// not be read, since their state is unknown).
    pub dirty_only: bool,
}

const MAX_NAME_WIDTH: usize = 30;
const MAX_BRANCH_WIDTH: usize = 20;
const MAX_FULL_NAME_WIDTH: usize = 40;

/// The factual description of a repository's state.
#[cfg(test)]
pub fn facts(s: &RepoState) -> String {
    let mut parts: Vec<String> = Vec::new();
    if s.changed_files == 0 {
        parts.push("clean".to_string());
    } else {
        parts.push(format!(
            "{} changed ({} staged, {} unstaged, {} untracked)",
            s.changed_files, s.staged, s.unstaged, s.untracked
        ));
    }
    if s.conflicted > 0 {
        parts.push(format!("{} conflicted", s.conflicted));
    }
    if s.unborn {
        parts.push("no commits yet".to_string());
    } else if s.upstream.is_none() {
        parts.push("no upstream".to_string());
    } else {
        if s.ahead.unwrap_or(0) > 0 {
            parts.push(format!("{} ahead", s.ahead.unwrap_or(0)));
        }
        if s.behind.unwrap_or(0) > 0 {
            parts.push(format!("{} behind", s.behind.unwrap_or(0)));
        }
    }
    parts.join(", ")
}

fn single_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Replace control characters (such as ESC) with `?`.
///
/// Directory names and git error text come from the filesystem and from
/// repositories, which may be attacker-controlled. Printing them raw would
/// let a crafted name inject terminal escape sequences into the output.
fn clean(s: &str) -> String {
    crate::redact::clean_terminal(s, '?')
}

/// Render the full `repos` report in plain ASCII (for tests).
#[cfg(test)]
pub fn repos(
    reports: &[RepoReport],
    scan_errors: &[(PathBuf, String)],
    opts: &RenderOptions,
) -> String {
    repos_styled(reports, scan_errors, opts, Style::plain())
}

fn styled_facts(s: &RepoState, style: Style) -> String {
    let mut parts: Vec<String> = Vec::new();
    if s.conflicted > 0 {
        parts.push(style.badge(Symbol::Conflict, &format!("{} conflicted", s.conflicted)));
    }
    if s.changed_files == 0 {
        parts.push(style.badge(Symbol::Clean, "clean"));
    } else {
        parts.push(style.badge(
            Symbol::Uncommitted,
            &format!(
                "{} changed ({} staged, {} unstaged, {} untracked)",
                s.changed_files, s.staged, s.unstaged, s.untracked
            ),
        ));
    }
    if s.unborn {
        parts.push("no commits yet".to_string());
    } else if s.upstream.is_none() {
        parts.push("no upstream".to_string());
    } else {
        if s.ahead.unwrap_or(0) > 0 {
            parts.push(style.badge(Symbol::Unpushed, &format!("{} ahead", s.ahead.unwrap_or(0))));
        }
        if s.behind.unwrap_or(0) > 0 {
            parts.push(style.badge(Symbol::Behind, &format!("{} behind", s.behind.unwrap_or(0))));
        }
    }
    parts.join(", ")
}

/// Render the full `repos` report with shared column alignment and optional
/// color/Unicode symbols. Untrusted text is sanitized before coloring.
pub fn repos_styled(
    reports: &[RepoReport],
    scan_errors: &[(PathBuf, String)],
    opts: &RenderOptions,
    style: Style,
) -> String {
    let summary = Summary::from_reports(reports);
    let mut out: Vec<String> = Vec::new();
    out.push(
        opts.voice
            .headline(&summary, seed_from("headline", opts.day)),
    );

    let shown: Vec<&RepoReport> = reports
        .iter()
        .filter(|r| !opts.dirty_only || r.is_dirty() || r.is_error())
        .collect();

    if opts.dirty_only && summary.total > 0 {
        out.push("Showing only repositories with uncommitted changes.".to_string());
    }

    if !shown.is_empty() {
        let name_w = shown
            .iter()
            .map(|r| clean(&r.name).chars().count())
            .max()
            .unwrap_or(0)
            .clamp(4, MAX_NAME_WIDTH);
        let branch_w = shown
            .iter()
            .filter_map(|r| r.state.as_ref().ok())
            .map(|s| clean(&s.branch_label()).chars().count())
            .max()
            .unwrap_or(0)
            .clamp(6, MAX_BRANCH_WIDTH);

        out.push(String::new());
        out.push(style.paint(
            &format!(
                "  {}  {}  STATE",
                pad_right("REPO", name_w),
                pad_right("BRANCH", branch_w)
            ),
            Role::Dim,
        ));
        for r in &shown {
            let name_cell = pad_right(&clean(&r.name), name_w);
            match &r.state {
                Ok(s) => {
                    let branch_cell = pad_right(&clean(&s.branch_label()), branch_w);
                    out.push(format!(
                        "  {name_cell}  {branch_cell}  {}",
                        styled_facts(s, style)
                    ));
                    if let Some(note) = opts.voice.repo_note(r, seed_from(&r.name, opts.day)) {
                        out.push(format!("    {note}"));
                    }
                }
                Err(e) => {
                    let msg = clean(&single_line(e));
                    let dash = pad_right("-", branch_w);
                    out.push(format!(
                        "  {name_cell}  {dash}  {}",
                        style.badge(Symbol::Error, &msg)
                    ));
                }
            }
        }
    }

    finish(out, &summary, scan_errors, opts)
}

/// One repository's GitHub details as a comma-separated phrase.
fn activity_details(a: &Activity, now: u64, style: Style) -> String {
    styled_activity_details(a, now, style)
}

/// Render `github --online` in plain ASCII (for tests).
#[cfg(test)]
pub fn github_online(
    reports: &[RemoteReport],
    online: &[Option<Result<Activity, String>>],
    scan_errors: &[(PathBuf, String)],
    now: u64,
) -> String {
    github_online_styled(reports, online, scan_errors, now, Style::plain())
}

/// Render `github --online` with shared column alignment and optional
/// color/Unicode symbols. Untrusted text is sanitized before coloring.
pub fn github_online_styled(
    reports: &[RemoteReport],
    online: &[Option<Result<Activity, String>>],
    scan_errors: &[(PathBuf, String)],
    now: u64,
    style: Style,
) -> String {
    debug_assert_eq!(reports.len(), online.len());
    let mut out: Vec<String> = vec![remote_headline(reports)];

    let results: Vec<&Result<Activity, String>> = online.iter().flatten().collect();
    let checked = results.len();
    let errors: Vec<&String> = results.iter().filter_map(|r| r.as_ref().err()).collect();
    let uniform_error = match errors.first() {
        Some(first) if errors.len() == checked && errors.iter().all(|e| e == first) => Some(*first),
        _ => None,
    };

    if let Some(msg) = uniform_error {
        out.push(format!(
            "GitHub could not be queried: {}",
            clean(&single_line(msg))
        ));
    } else if checked > 0 {
        let ok: Vec<&Activity> = results.iter().filter_map(|r| r.as_ref().ok()).collect();
        let failing = ok.iter().filter(|a| a.has_failing_ci()).count();
        let with_prs = ok.iter().filter(|a| a.open_prs > 0).count();
        let stale = ok
            .iter()
            .filter(|a| a.sync.as_ref().is_some_and(SyncState::needs_fetch))
            .count();
        let mut line = format!(
            "Checked {checked} on GitHub: {failing} with failing CI, {with_prs} with open pull requests"
        );
        if stale > 0 {
            line.push_str(&format!(", {stale} needing a fetch"));
        }
        if !errors.is_empty() {
            line.push_str(&format!(", {} could not be checked", errors.len()));
        }
        line.push('.');
        out.push(line);
    }

    if !reports.is_empty() {
        let name_w = reports
            .iter()
            .map(|r| clean(&r.name).chars().count())
            .max()
            .unwrap_or(0)
            .clamp(4, MAX_NAME_WIDTH);
        let full_w = reports
            .iter()
            .filter_map(|r| match &r.remote {
                Ok(Remote::GitHub(g)) => Some(clean(&g.full_name()).chars().count()),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            .clamp(6, MAX_FULL_NAME_WIDTH);
        out.push(String::new());
        out.push(style.paint(
            &format!(
                "  {}  {}  DETAILS",
                pad_right("REPO", name_w),
                pad_right("REMOTE", full_w)
            ),
            Role::Dim,
        ));
        for (r, result) in reports.iter().zip(online) {
            let name_cell = pad_right(&clean(&r.name), name_w);
            let line = match (&r.remote, result) {
                (Ok(Remote::GitHub(g)), Some(Ok(a))) => {
                    let remote_cell = pad_right(&clean(&g.full_name()), full_w);
                    format!(
                        "  {name_cell}  {remote_cell}  {}",
                        activity_details(a, now, style)
                    )
                }
                (Ok(Remote::GitHub(g)), Some(Err(e))) if uniform_error.is_none() => {
                    let remote_cell = pad_right(&clean(&g.full_name()), full_w);
                    let msg = clean(&single_line(e));
                    format!(
                        "  {name_cell}  {remote_cell}  {}",
                        style.badge(Symbol::Error, &msg)
                    )
                }
                _ => format!("  {name_cell}  {}", remote_text_styled(r, style)),
            };
            out.push(line);
        }
    }

    push_scan_warnings(&mut out, scan_errors);
    join_lines(out)
}

fn styled_activity_details(a: &Activity, now: u64, style: Style) -> String {
    let mut p: Vec<String> = Vec::new();
    if a.private {
        p.push("private".to_string());
    }
    if a.archived {
        p.push("archived".to_string());
    }
    if a.fork {
        p.push("fork".to_string());
    }
    p.push(if a.prs_capped {
        format!("{}+ open PRs", a.open_prs)
    } else {
        format!(
            "{} open {}",
            a.open_prs,
            if a.open_prs == 1 { "PR" } else { "PRs" }
        )
    });
    p.push(match a.open_issues {
        Some(n) => format!("{} open {}", n, if n == 1 { "issue" } else { "issues" }),
        None => "open issues unknown".to_string(),
    });
    p.push(match (&a.ci, &a.ci_error) {
        (Some(c), _) => {
            let on = c
                .branch
                .as_deref()
                .map(|b| format!(" on {}", clean(b)))
                .unwrap_or_default();
            match c.state() {
                CiState::Passing => style.badge(Symbol::Clean, &format!("CI passing{on}")),
                CiState::Failing => {
                    let wf = c
                        .workflow
                        .as_deref()
                        .filter(|w| !w.is_empty())
                        .map(|w| format!(" ({})", clean(w)))
                        .unwrap_or_default();
                    style.badge(Symbol::FailingCi, &format!("CI failing{on}{wf}"))
                }
                CiState::Running => format!("CI running{on}"),
                CiState::Other(s) => format!("CI {}{on}", clean(&s)),
            }
        }
        (None, Some(_)) => "CI unavailable".to_string(),
        (None, None) => "no CI runs".to_string(),
    });
    if !a.other_branch_failures.is_empty() {
        let items: Vec<String> = a
            .other_branch_failures
            .iter()
            .map(|fb| {
                let wfs = fb
                    .workflows
                    .iter()
                    .map(|w| clean(w))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{} ({wfs})", clean(&fb.branch))
            })
            .collect();
        p.push(style.badge(
            Symbol::FailingCi,
            &format!("failing CI on other branches: {}", items.join(", ")),
        ));
    }
    if let Some(sync) = &a.sync {
        let b = a
            .default_branch
            .as_deref()
            .map(clean)
            .unwrap_or_else(|| "the default branch".to_string());
        p.push(match sync {
            SyncState::Current => style.badge(Symbol::Clean, &format!("origin/{b} in sync")),
            SyncState::FetchNeeded { new_commits } => style.badge(
                Symbol::Behind,
                &format!(
                    "GitHub has {} new {}, fetch needed",
                    new_commits,
                    if *new_commits == 1 { "commit" } else { "commits" }
                ),
            ),
            SyncState::Diverged {
                ahead_by,
                behind_by,
            } => style.badge(
                Symbol::Conflict,
                &format!(
                    "diverged from GitHub (it has {ahead_by} new, your last fetch has {behind_by} it lacks)"
                ),
            ),
            SyncState::RemoteBehind { by } => {
                format!("GitHub is {by} behind your last fetch (history rewritten?)")
            }
            SyncState::NotOnGitHub => format!("your last fetch of {b} is not on GitHub"),
            SyncState::NoLocalCopy => format!("{b} never fetched"),
            SyncState::Unavailable => "sync with GitHub unknown".to_string(),
        });
    }
    if let Some(t) = a.pushed_at {
        p.push(format!("pushed {}", timefmt::ago(now, t)));
    }
    p.join(", ")
}

fn count(n: u64, one: &str, many: &str) -> String {
    format!("{} {}", n, if n == 1 { one } else { many })
}

/// Render the `stale` report: repositories whose newest commit is old.
pub fn stale(
    report: &StaleReport,
    scan_errors: &[(PathBuf, String)],
    opts: &RenderOptions,
) -> String {
    let mut out: Vec<String> = Vec::new();
    if report.total == 0 {
        out.push("No repositories found.".to_string());
    } else {
        let mut head = format!(
            "{}: {} active, {} with no commit in {}+ days",
            if report.total == 1 {
                "1 repository".to_string()
            } else {
                format!("{} repositories", report.total)
            },
            report.active(),
            report.inactive.len(),
            report.days
        );
        if !report.parked.is_empty() {
            head.push_str(&format!(", {} parked", report.parked.len()));
        }
        if !report.other_account.is_empty() {
            head.push_str(&format!(
                ", {} from other accounts",
                report.other_account.len()
            ));
        }
        if !report.no_commits.is_empty() {
            head.push_str(&format!(
                ", {} without any commits",
                report.no_commits.len()
            ));
        }
        if !report.unreadable.is_empty() {
            head.push_str(&format!(", {} could not be read", report.unreadable.len()));
        }
        head.push('.');
        out.push(head);
    }

    if !report.inactive.is_empty() {
        let name_w = report
            .inactive
            .iter()
            .map(|i| clean(&i.name).chars().count())
            .max()
            .unwrap_or(0)
            .min(MAX_NAME_WIDTH);
        out.push(String::new());
        for i in &report.inactive {
            let mut line = format!(
                "{:<nw$}  last commit {} ago",
                clean(&i.name),
                count(i.age_days, "day", "days"),
                nw = name_w
            );
            if i.dirty_files > 0 {
                line.push_str(&format!(
                    ", {} uncommitted {}",
                    i.dirty_files,
                    if i.dirty_files == 1 { "file" } else { "files" }
                ));
            }
            if i.unpushed > 0 {
                line.push_str(&format!(
                    ", {} unpushed {}",
                    i.unpushed,
                    if i.unpushed == 1 { "commit" } else { "commits" }
                ));
            }
            out.push(line);
        }
    }

    let extra = [
        ("parked:", &report.parked),
        ("other accounts:", &report.other_account),
        ("no commits yet:", &report.no_commits),
        ("unreadable:", &report.unreadable),
    ];
    if extra.iter().any(|(_, v)| !v.is_empty()) {
        out.push(String::new());
        for (label, names) in extra {
            if !names.is_empty() {
                let cleaned: Vec<String> = names.iter().map(|n| clean(n)).collect();
                out.push(format!("{:<17}{}", label, list_names(&cleaned)));
            }
        }
    }

    if report.total > 0 {
        if let Some(remark) = opts
            .voice
            .stale_remark(report.inactive.len(), seed_from("remark", opts.day))
        {
            out.push(String::new());
            out.push(remark);
        }
    }

    push_scan_warnings(&mut out, scan_errors);
    join_lines(out)
}

/// Maximum number of additional repositories shown under "Needs you".
const TODAY_MAX_NEEDS_YOU: usize = 5;
const TODAY_MAX_COLS: usize = 80;
const TODAY_MAX_REPO_COL: usize = 18;
const TODAY_MAX_BRANCH_COL: usize = 16;
const TODAY_MIN_DETAILS_COL: usize = 20;

fn pick_up_details(s: &RepoState, style: Style) -> String {
    let mut parts: Vec<String> = Vec::new();
    // Always list conflicts first so a conflicted repo never reads as ordinary uncommitted work.
    if s.conflicted > 0 {
        parts.push(style.badge(
            Symbol::Conflict,
            &format!(
                "{} conflicted {}",
                s.conflicted,
                if s.conflicted == 1 { "file" } else { "files" }
            ),
        ));
    }
    if s.has_unpushed() {
        let n = s.ahead.unwrap_or(0) as u64;
        parts.push(style.badge(
            Symbol::Unpushed,
            &format!(
                "{} unpushed {}",
                n,
                if n == 1 { "commit" } else { "commits" }
            ),
        ));
    }
    if let Some(counts) = attention::format_uncommitted_counts(s) {
        parts.push(counts);
    }
    parts.join(", ")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ActivityKind {
    Commit,
    File,
    Note,
}

impl ActivityKind {
    fn label(self) -> &'static str {
        match self {
            ActivityKind::Note => "noted",
            ActivityKind::File => "edited",
            ActivityKind::Commit => "committed",
        }
    }
}

fn latest_activity(
    note: Option<&RepoNote>,
    file_mtime: Option<u64>,
    commit_ts: Option<u64>,
    now: u64,
) -> Option<(u64, ActivityKind)> {
    let mut best: Option<(u64, ActivityKind)> = None;
    for candidate in [
        commit_ts.map(|t| (t, ActivityKind::Commit)),
        file_mtime.map(|t| (t.min(now), ActivityKind::File)),
        note.map(|n| (n.updated_at, ActivityKind::Note)),
    ]
    .into_iter()
    .flatten()
    {
        if best.is_none_or(|b| candidate >= b) {
            best = Some(candidate);
        }
    }
    best
}

type PickUp<'a> = (
    usize,
    &'a RepoReport,
    &'a RepoState,
    Option<(u64, ActivityKind)>,
);

fn select_pick_up<'a>(
    reports: &'a [RepoReport],
    file_mtimes: &[Option<u64>],
    last_commits: &[Result<Option<u64>, String>],
    notes: &HashMap<PathBuf, RepoNote>,
    now: u64,
) -> Option<PickUp<'a>> {
    let mut best: Option<PickUp<'a>> = None;
    for (i, r) in reports.iter().enumerate() {
        let Ok(s) = &r.state else { continue };
        let note = notes.get(&r.path);
        if s.conflicted == 0 && !s.is_dirty() && !s.has_unpushed() && note.is_none() {
            continue;
        }
        let commit_ts = last_commits
            .get(i)
            .and_then(|res| res.as_ref().ok().copied().flatten());
        let file_mtime = file_mtimes.get(i).copied().flatten();
        let activity = latest_activity(note, file_mtime, commit_ts, now);
        let better = match best {
            None => true,
            Some((_, br, _, bact)) => (
                activity.is_some(),
                activity.map(|(t, _)| t).unwrap_or(0),
                activity.map(|(_, k)| k),
            )
                .cmp(&(
                    bact.is_some(),
                    bact.map(|(t, _)| t).unwrap_or(0),
                    bact.map(|(_, k)| k),
                ))
                .then_with(|| br.name.cmp(&r.name))
                .then_with(|| br.path.cmp(&r.path))
                .is_gt(),
        };
        if better {
            best = Some((i, r, s, activity));
        }
    }
    best
}

fn repo_word(n: usize) -> &'static str {
    if n == 1 {
        "repository"
    } else {
        "repositories"
    }
}

fn sanitize_note(raw: &str) -> String {
    let flat = crate::redact::clean_terminal(raw, ' ');
    let joined = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.chars().take(crate::store::MAX_NOTE_CHARS).collect()
}

fn push_note_lines(out: &mut Vec<String>, raw_note: &str, indent_w: usize, style: Style) {
    let note = sanitize_note(raw_note);
    if note.is_empty() {
        return;
    }
    let label = "note: ";
    let indent = " ".repeat(indent_w);
    let cont_indent = " ".repeat(indent_w + label.len());
    let wrap_w = TODAY_MAX_COLS
        .saturating_sub(indent_w + label.len())
        .max(TODAY_MIN_DETAILS_COL);
    let wrapped = wrap_lines(&note, wrap_w);
    out.push(format!(
        "{indent}{}{}",
        style.paint(label, Role::Dim),
        wrapped[0]
    ));
    for line in &wrapped[1..] {
        out.push(format!("{cont_indent}{line}"));
    }
}

/// Render the offline no-args `today` view:
/// 1. "Pick up": the repo with the latest note, changed/untracked file edit,
///    or commit activity (conflicts listed first), with its note if any.
/// 2. "Needs you": up to 5 other repos in `attention::build` order, with notes.
/// 3. "Noted": any other repo with a saved note (including clean/pushed repos
///    and noted repos ranked below the top 5).
/// 4. One summary line counting the remaining repositories.
#[allow(clippy::too_many_arguments)]
pub fn today_styled(
    reports: &[RepoReport],
    file_mtimes: &[Option<u64>],
    last_commits: &[Result<Option<u64>, String>],
    attn: &AttentionReport,
    notes: &HashMap<PathBuf, RepoNote>,
    scan_errors: &[(PathBuf, String)],
    now: u64,
    style: Style,
) -> String {
    let mut out: Vec<String> = Vec::new();
    let has_problems = !attn.unreadable.is_empty() || !scan_errors.is_empty();

    let pick = select_pick_up(reports, file_mtimes, last_commits, notes, now);
    if let Some((_, r, s, activity)) = pick {
        out.push("Pick up".to_string());
        let raw_name = clean(&r.name);
        let raw_branch = clean(&s.branch_label());
        let when = activity
            .map(|(t, kind)| format!("{} {}", kind.label(), timefmt::ago(now, t)))
            .unwrap_or_default();
        let name_str = attention::truncate_plain(&raw_name, TODAY_MAX_REPO_COL, style.unicode);
        let branch_str =
            attention::truncate_plain(&raw_branch, TODAY_MAX_BRANCH_COL, style.unicode);
        let prefix = if when.is_empty() {
            format!("  {name_str}  {branch_str}  ")
        } else {
            format!("  {name_str}  {branch_str}  {when}  ")
        };
        let prefix_w = prefix.chars().count();
        let safe_name = style.paint_untrusted(&name_str, Role::Cyan);
        let styled_prefix = if when.is_empty() {
            format!("  {safe_name}  {branch_str}  ")
        } else {
            format!("  {safe_name}  {branch_str}  {when}  ")
        };
        let raw_details = pick_up_details(s, style);
        let styled_details = if raw_details.is_empty() {
            style.paint("(clean)", Role::Dim)
        } else {
            raw_details
        };
        if prefix_w + strip_ansi_len(&styled_details) <= TODAY_MAX_COLS {
            out.push(format!("{styled_prefix}{styled_details}"));
        } else {
            let wrap_w = TODAY_MAX_COLS.saturating_sub(4).max(TODAY_MIN_DETAILS_COL);
            let indent = "    ";
            out.push(styled_prefix.trim_end().to_string());
            let plain_details = pick_up_details(
                s,
                Style {
                    color: false,
                    unicode: style.unicode,
                },
            );
            for (li, line) in wrap_lines(&plain_details, wrap_w).into_iter().enumerate() {
                if li == 0 && s.conflicted > 0 && style.color {
                    let g = Symbol::Conflict.as_str(style.unicode);
                    if let Some(rest) = line.strip_prefix(g) {
                        out.push(format!("{indent}{}{rest}", style.paint(g, Role::RedBold)));
                        continue;
                    }
                }
                out.push(format!("{indent}{line}"));
            }
        }
        if let Some(note) = notes.get(&r.path) {
            push_note_lines(&mut out, &note.text, 4, style);
        }
    } else if has_problems {
        out.push("Pick up: none among readable repositories.".to_string());
    } else {
        out.push("Pick up: none (all repositories are clean and pushed).".to_string());
    }

    let pick_path = pick.map(|(_, r, _, _)| r.path.as_path());
    let others: Vec<_> = attn
        .items
        .iter()
        .filter(|item| pick_path != Some(item.path.as_path()))
        .collect();
    let needs_you: Vec<_> = others.iter().take(TODAY_MAX_NEEDS_YOU).copied().collect();

    out.push(String::new());
    if needs_you.is_empty() {
        if has_problems {
            out.push("Needs you: none among other readable repositories.".to_string());
        } else {
            out.push("Needs you: nothing else.".to_string());
        }
    } else {
        out.push("Needs you".to_string());
        let num_w = needs_you.len().to_string().len().max(1);
        let type_w = needs_you
            .iter()
            .map(|i| {
                let g = i.priority.symbol().as_str(style.unicode);
                format!("{g} {}", i.priority.short_label()).chars().count()
            })
            .max()
            .unwrap_or(0)
            .max(4);
        let fixed_w = 2 + num_w + 2 + 2 + type_w + 2;
        let avail = TODAY_MAX_COLS.saturating_sub(fixed_w);
        let needed_repo = needs_you
            .iter()
            .map(|i| clean(&i.name).chars().count())
            .max()
            .unwrap_or(0)
            .max(4);
        let needed_details = needs_you
            .iter()
            .map(|i| clean(&i.local_summary).chars().count())
            .max()
            .unwrap_or(0)
            .max(7);
        let repo_w = if needed_repo + needed_details <= avail {
            needed_repo
        } else {
            let max_with_min = avail
                .saturating_sub(TODAY_MIN_DETAILS_COL)
                .max(TODAY_MAX_REPO_COL);
            needed_repo
                .min(max_with_min)
                .min(avail.saturating_sub(7))
                .max(4)
        };
        let prefix_w = fixed_w + repo_w;
        let details_w = TODAY_MAX_COLS.saturating_sub(prefix_w).max(7);
        let cont_indent = " ".repeat(prefix_w);

        for (idx, item) in needs_you.iter().enumerate() {
            let num = pad_right(&(idx + 1).to_string(), num_w);
            let safe_name = attention::truncate_plain(&clean(&item.name), repo_w, style.unicode);
            let repo_cell = pad_right(&safe_name, repo_w);
            let type_cell =
                style.badge_padded(item.priority.symbol(), item.priority.short_label(), type_w);
            let wrapped = wrap_lines(&item.local_summary, details_w);
            out.push(format!("  {num}  {repo_cell}  {type_cell}  {}", wrapped[0]));
            for line in &wrapped[1..] {
                out.push(format!("{cont_indent}{line}"));
            }
            if let Some(note) = notes.get(&item.path) {
                push_note_lines(&mut out, &note.text, 2 + num_w + 2, style);
            }
        }
    }

    let needs_paths: HashSet<&std::path::Path> =
        needs_you.iter().map(|i| i.path.as_path()).collect();
    let attn_by_path: HashMap<&std::path::Path, &crate::attention::AttentionItem> =
        attn.items.iter().map(|i| (i.path.as_path(), i)).collect();
    let noted: Vec<(&RepoReport, &str)> = reports
        .iter()
        .filter_map(|r| {
            let p = r.path.as_path();
            if pick_path == Some(p) || needs_paths.contains(p) {
                return None;
            }
            notes.get(&r.path).map(|n| (r, n.text.as_str()))
        })
        .collect();
    let noted_paths: HashSet<&std::path::Path> =
        noted.iter().map(|(r, _)| r.path.as_path()).collect();

    if !noted.is_empty() {
        out.push(String::new());
        out.push("Noted".to_string());
        let name_w = noted
            .iter()
            .map(|(r, _)| clean(&r.name).chars().count())
            .max()
            .unwrap_or(0)
            .clamp(4, TODAY_MAX_REPO_COL);
        for (r, note) in &noted {
            let safe_name = attention::truncate_plain(&clean(&r.name), name_w, style.unicode);
            let name_cell = pad_right(&safe_name, name_w);
            let status_part = match &r.state {
                Err(_) => style.badge(Symbol::Error, "unreadable"),
                Ok(s) => {
                    let branch = attention::truncate_plain(
                        &clean(&s.branch_label()),
                        TODAY_MAX_BRANCH_COL,
                        style.unicode,
                    );
                    let tag = match attn_by_path.get(r.path.as_path()) {
                        Some(item) => {
                            style.badge(item.priority.symbol(), item.priority.short_label())
                        }
                        None => style.paint("(clean)", Role::Dim),
                    };
                    format!("{branch}  {tag}")
                }
            };
            out.push(format!("  {name_cell}  {status_part}"));
            push_note_lines(&mut out, note, 4, style);
        }
    }

    let shown = usize::from(pick.is_some()) + needs_you.len() + noted.len();
    let remaining = reports.len().saturating_sub(shown);
    let more_attn = others
        .iter()
        .skip(needs_you.len())
        .filter(|i| !noted_paths.contains(i.path.as_path()))
        .count();
    let unreadable = reports
        .iter()
        .filter(|r| r.is_error() && !noted_paths.contains(r.path.as_path()))
        .count();
    let clean_other = remaining.saturating_sub(more_attn + unreadable);

    out.push(String::new());
    if remaining == 0 {
        out.push("No other repositories.".to_string());
    } else {
        let mut breakdown = Vec::new();
        if more_attn > 0 {
            breakdown.push(format!("{more_attn} needing attention"));
        }
        if unreadable > 0 {
            breakdown.push(format!("{unreadable} unreadable"));
        }
        if clean_other > 0 {
            breakdown.push(format!("{clean_other} clean"));
        }
        if breakdown.is_empty() {
            out.push(format!("{remaining} more {}.", repo_word(remaining)));
        } else {
            out.push(format!(
                "{remaining} more {} ({}).",
                repo_word(remaining),
                breakdown.join(", ")
            ));
        }
    }

    push_scan_warnings(&mut out, scan_errors);
    join_lines(out)
}

fn strip_ansi_len(s: &str) -> usize {
    let mut len = 0usize;
    let mut in_esc = false;
    for ch in s.chars() {
        if in_esc {
            if ch == 'm' {
                in_esc = false;
            }
        } else if ch == '\x1b' {
            in_esc = true;
        } else {
            len += 1;
        }
    }
    len
}
/// How many repository names to list per attention group.
const MAX_LISTED: usize = 8;

fn list_names(items: &[String]) -> String {
    if items.len() <= MAX_LISTED {
        items.join(", ")
    } else {
        format!(
            "{}, +{} more",
            items[..MAX_LISTED].join(", "),
            items.len() - MAX_LISTED
        )
    }
}

/// Render the `status` overview: the headline, then which repositories need
/// attention, grouped by reason. Groups are fixed and factual.
pub fn status(
    reports: &[RepoReport],
    scan_errors: &[(PathBuf, String)],
    opts: &RenderOptions,
) -> String {
    let summary = Summary::from_reports(reports);
    let mut out: Vec<String> = vec![opts
        .voice
        .headline(&summary, seed_from("headline", opts.day))];

    let mut conflicted = Vec::new();
    let mut uncommitted = Vec::new();
    let mut unpushed = Vec::new();
    let mut behind = Vec::new();
    let mut unreadable = Vec::new();
    for r in reports {
        let name = clean(&r.name);
        match &r.state {
            Err(_) => unreadable.push(name),
            Ok(s) => {
                if s.conflicted > 0 {
                    conflicted.push(name.clone());
                }
                if s.is_dirty() {
                    uncommitted.push(format!("{} ({})", name, s.changed_files));
                }
                if s.has_unpushed() {
                    unpushed.push(format!("{} ({})", name, s.ahead.unwrap_or(0)));
                }
                if s.behind.unwrap_or(0) > 0 {
                    behind.push(format!("{} ({})", name, s.behind.unwrap_or(0)));
                }
            }
        }
    }

    let groups = [
        ("conflicted", conflicted),
        ("uncommitted", uncommitted),
        ("unpushed", unpushed),
        ("behind", behind),
        ("unreadable", unreadable),
    ];
    if groups.iter().any(|(_, v)| !v.is_empty()) {
        out.push(String::new());
        for (label, items) in &groups {
            if !items.is_empty() {
                out.push(format!("{:<13}{}", format!("{label}:"), list_names(items)));
            }
        }
    }

    finish(out, &summary, scan_errors, opts)
}

fn scan_label(s: &ScanRecord, now: u64) -> String {
    format!(
        "scan #{} ({}, {})",
        s.id,
        timefmt::ago(now, s.started_at),
        timefmt::format_utc(s.started_at)
    )
}

/// Render the `changes` report comparing two recorded scans.
pub fn changes(
    previous: &ScanRecord,
    current: &ScanRecord,
    found: &Changes,
    now: u64,
    opts: &RenderOptions,
) -> String {
    let mut out: Vec<String> = vec![
        format!(
            "Comparing {} with {}.",
            scan_label(previous, now),
            scan_label(current, now)
        ),
        String::new(),
    ];

    if found.is_empty() {
        out.push("No changes between these scans.".to_string());
    } else {
        let names = |v: &[String]| v.iter().map(|n| clean(n)).collect::<Vec<_>>();
        let mut groups: Vec<(&str, Vec<String>)> = vec![
            ("new:", names(&found.added)),
            ("gone:", names(&found.removed)),
        ];
        let mut pick_kind = |label: &'static str, f: &dyn Fn(&Change) -> Option<String>| {
            let items: Vec<String> = found
                .changes
                .iter()
                .filter_map(|c| f(&c.change).map(|d| format!("{}{}", clean(&c.name), d)))
                .collect();
            groups.push((label, items));
        };
        pick_kind("became dirty:", &|c| match c {
            Change::BecameDirty { files } => {
                Some(format!(" ({})", count(*files as u64, "file", "files")))
            }
            _ => None,
        });
        pick_kind("became clean:", &|c| match c {
            Change::BecameClean { was } => Some(format!(" (was {was})")),
            _ => None,
        });
        pick_kind("files changed:", &|c| match c {
            Change::FilesChanged { from, to } => Some(format!(" ({from} -> {to})")),
            _ => None,
        });
        pick_kind("newly unpushed:", &|c| match c {
            Change::NewlyUnpushed { commits } => Some(format!(
                " ({})",
                count(*commits as u64, "commit", "commits")
            )),
            _ => None,
        });
        pick_kind("pushed:", &|c| match c {
            Change::Pushed { was } => Some(format!(" (was {was})")),
            _ => None,
        });
        pick_kind("unpushed changed:", &|c| match c {
            Change::UnpushedChanged { from, to } => Some(format!(" ({from} -> {to})")),
            _ => None,
        });
        pick_kind("branch changed:", &|c| match c {
            Change::BranchChanged { from, to } => {
                Some(format!(" ({} -> {})", clean(from), clean(to)))
            }
            _ => None,
        });
        pick_kind("unreadable now:", &|c| match c {
            Change::BecameUnreadable => Some(String::new()),
            _ => None,
        });
        pick_kind("readable again:", &|c| match c {
            Change::ReadableAgain => Some(String::new()),
            _ => None,
        });

        for (label, items) in &groups {
            if !items.is_empty() {
                out.push(format!("{:<19}{}", label, list_names(items)));
            }
        }
    }

    let total = found.added.len() + found.removed.len() + found.changes.len();
    if let Some(remark) = opts
        .voice
        .changes_remark(total, seed_from("remark", opts.day))
    {
        out.push(String::new());
        out.push(remark);
    }

    let mut text = out.join("\n");
    text.push('\n');
    text
}

/// "17 repositories: 16 on GitHub, 0 with another remote, 1 with no remote."
fn remote_headline(reports: &[RemoteReport]) -> String {
    let (mut github, mut other, mut none, mut errors) = (0, 0, 0, 0);
    for r in reports {
        match &r.remote {
            Ok(Remote::GitHub(_)) => github += 1,
            Ok(Remote::Other) => other += 1,
            Ok(Remote::None) => none += 1,
            Err(_) => errors += 1,
        }
    }
    if reports.is_empty() {
        return "No repositories found.".to_string();
    }
    let mut head = format!(
        "{}: {} on GitHub, {} with another remote, {} with no remote.",
        if reports.len() == 1 {
            "1 repository".to_string()
        } else {
            format!("{} repositories", reports.len())
        },
        github,
        other,
        none
    );
    if errors > 0 {
        head.push_str(&format!(" {errors} could not be read."));
    }
    head
}

fn push_scan_warnings(out: &mut Vec<String>, scan_errors: &[(PathBuf, String)]) {
    if !scan_errors.is_empty() {
        out.push(String::new());
        for (path, msg) in scan_errors {
            out.push(format!(
                "warning: could not read {}: {}",
                clean(&path.display().to_string()),
                clean(&single_line(msg))
            ));
        }
    }
}

fn join_lines(out: Vec<String>) -> String {
    let mut text = out.join("\n");
    text.push('\n');
    text
}

/// What the offline `github` report shows for a repository.
fn remote_text_styled(r: &RemoteReport, style: Style) -> String {
    match &r.remote {
        Ok(Remote::GitHub(g)) => clean(&g.full_name()),
        Ok(Remote::Other) => "(another remote)".to_string(),
        Ok(Remote::None) => "(no remote)".to_string(),
        Err(e) => style.badge(Symbol::Error, &clean(&single_line(e))),
    }
}

/// Render the `github` report in plain ASCII (for tests).
#[cfg(test)]
pub fn github(reports: &[RemoteReport], scan_errors: &[(PathBuf, String)]) -> String {
    github_styled(reports, scan_errors, Style::plain())
}

/// Render the `github` report with shared column alignment and optional
/// color/Unicode symbols. Untrusted text is sanitized before coloring.
pub fn github_styled(
    reports: &[RemoteReport],
    scan_errors: &[(PathBuf, String)],
    style: Style,
) -> String {
    let mut out: Vec<String> = vec![remote_headline(reports)];
    if !reports.is_empty() {
        let name_w = reports
            .iter()
            .map(|r| clean(&r.name).chars().count())
            .max()
            .unwrap_or(0)
            .clamp(4, MAX_NAME_WIDTH);
        out.push(String::new());
        out.push(style.paint(
            &format!("  {}  REMOTE", pad_right("REPO", name_w)),
            Role::Dim,
        ));
        for r in reports {
            out.push(format!(
                "  {}  {}",
                pad_right(&clean(&r.name), name_w),
                remote_text_styled(r, style)
            ));
        }
    }
    push_scan_warnings(&mut out, scan_errors);
    join_lines(out)
}

/// Append the optional footer and any scan warnings, then join the lines.
fn finish(
    mut out: Vec<String>,
    summary: &Summary,
    scan_errors: &[(PathBuf, String)],
    opts: &RenderOptions,
) -> String {
    if let Some(footer) = opts.voice.footer(summary, seed_from("footer", opts.day)) {
        out.push(String::new());
        out.push(footer);
    }

    push_scan_warnings(&mut out, scan_errors);
    join_lines(out)
}

/// Render the `index` summary and any read warnings.
pub fn index(report: &IndexReport) -> String {
    let mut out = vec![format!(
        "Indexed {} ({} updated, {} unchanged, {} sensitive metadata-only, {}, {} hashed, {} removed).",
        count(report.files_visited as u64, "file", "files"),
        report.files_updated,
        report.files_unchanged,
        report.sensitive_files,
        count(report.excerpts_stored as u64, "excerpt", "excerpts"),
        report.hashes_computed,
        report.pruned,
    )];
    if report.truncated {
        out.push(
            "Stopped early after reaching [index] max_files; rerun `ares index` to resume."
                .to_string(),
        );
    }
    if report.timed_out {
        out.push(
            "Stopped early after reaching [index] timeout_secs; rerun `ares index` to resume."
                .to_string(),
        );
    }
    push_scan_warnings(&mut out, &report.errors);
    join_lines(out)
}

const MAX_SNIPPET_CHARS: usize = 160;

/// Render `files search` results with all untrusted strings cleaned.
pub fn file_search(query: &str, hits: &[FileSearchHit]) -> String {
    let clean_query = clean(&single_line(query));
    if hits.is_empty() {
        return format!("No indexed files matched {:?}.\n", clean_query);
    }
    let mut out = vec![format!(
        "Found {} matching {:?}:",
        count(hits.len() as u64, "file", "files"),
        clean_query
    )];
    out.push(String::new());
    for h in hits {
        let full = PathBuf::from(&h.root).join(&h.rel_path);
        let path_text = clean(&full.display().to_string());
        out.push(format!("{path_text} ({} bytes)", h.size));
        if let Some(snip) = &h.snippet {
            let trimmed: String = clean(&single_line(snip))
                .chars()
                .take(MAX_SNIPPET_CHARS)
                .collect();
            if !trimmed.is_empty() {
                out.push(format!("  {trimmed}"));
            }
        }
    }
    join_lines(out)
}

/// Render confirmed byte-identical duplicate file groups.
pub fn file_duplicates(report: &DuplicateReport) -> String {
    if report.groups.is_empty() {
        return "No duplicate files found.\n".to_string();
    }
    let total_files: usize = report.groups.iter().map(|g| g.files.len()).sum();
    let mut out = vec![format!(
        "Found {} ({total_files} files):",
        count(
            report.groups.len() as u64,
            "duplicate group",
            "duplicate groups"
        )
    )];
    for g in &report.groups {
        out.push(String::new());
        out.push(format!("{} bytes ({} copies):", g.size, g.files.len()));
        for p in &g.files {
            out.push(format!("  {}", clean(&p.display().to_string())));
        }
    }
    if report.skipped_unreadable > 0 {
        out.push(String::new());
        out.push(format!(
            "Skipped {} unreadable or missing candidate files.",
            report.skipped_unreadable
        ));
    }
    join_lines(out)
}

/// Render the `recent` report: newest local commits per repository.
pub fn recent(reports: &[RecentReport], scan_errors: &[(PathBuf, String)], now: u64) -> String {
    if reports.is_empty() {
        let mut out = vec!["No repositories found.".to_string()];
        push_scan_warnings(&mut out, scan_errors);
        return join_lines(out);
    }

    let with_commits = reports
        .iter()
        .filter(|r| matches!(&r.commits, Ok(c) if !c.is_empty()))
        .count();
    let empty = reports
        .iter()
        .filter(|r| matches!(&r.commits, Ok(c) if c.is_empty()))
        .count();
    let errors = reports.iter().filter(|r| r.commits.is_err()).count();

    let mut head = format!(
        "{}: {} with recent commits, {} without commits",
        count(reports.len() as u64, "repository", "repositories"),
        with_commits,
        empty
    );
    if errors > 0 {
        head.push_str(&format!(", {errors} could not be read"));
    }
    head.push('.');

    let mut out = vec![head, String::new()];
    for r in reports {
        let name = clean(&r.name);
        match &r.commits {
            Ok(list) if list.is_empty() => out.push(format!("{name}  (no commits yet)")),
            Ok(list) => {
                out.push(name);
                for c in list {
                    out.push(format!(
                        "  {}  {:<14}  {}",
                        clean(&c.id),
                        timefmt::ago(now, c.timestamp),
                        clean(&single_line(&c.subject))
                    ));
                }
            }
            Err(e) => out.push(format!("{name}  ERROR: {}", clean(&single_line(e)))),
        }
    }

    push_scan_warnings(&mut out, scan_errors);
    join_lines(out)
}

/// Render GitHub notifications grouped by repository, counts first.
pub fn notifications(list: &NotificationList, all: bool, now: u64) -> String {
    if list.items.is_empty() {
        return if all {
            "No notifications.\n".to_string()
        } else {
            "No unread notifications.\n".to_string()
        };
    }

    let mut by_repo: std::collections::BTreeMap<&str, Vec<&Notification>> =
        std::collections::BTreeMap::new();
    for item in &list.items {
        by_repo.entry(item.repo.as_str()).or_default().push(item);
    }

    let mut groups: Vec<(&str, usize, Vec<&Notification>)> = by_repo
        .into_iter()
        .map(|(repo, mut items)| {
            items.sort_by_key(|item| std::cmp::Reverse(item.updated_at));
            let unread = items.iter().filter(|n| n.unread).count();
            (repo, unread, items)
        })
        .collect();
    groups.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.len().cmp(&a.2.len()))
            .then_with(|| a.0.cmp(b.0))
    });

    let total = list.items.len();
    let total_unread = list.items.iter().filter(|n| n.unread).count();
    let suffix = if list.capped { "+" } else { "" };
    let mut out = vec![format!(
        "{total}{suffix} {} ({total_unread}{suffix} unread) across {}.",
        if total == 1 {
            "notification"
        } else {
            "notifications"
        },
        count(groups.len() as u64, "repository", "repositories")
    )];

    for (repo, unread, items) in groups {
        out.push(String::new());
        out.push(format!(
            "{}  ({} total, {unread} unread)",
            clean(&single_line(repo)),
            items.len()
        ));
        for n in items {
            let state = if n.unread { "unread" } else { "read" };
            let when = n
                .updated_at
                .map(|t| timefmt::ago(now, t))
                .unwrap_or_else(|| "unknown time".to_string());
            let subj_type = clean(&single_line(&n.subject_type));
            let reason = clean(&single_line(&n.reason));
            let title = clean(&single_line(&n.title));
            if title.is_empty() {
                out.push(format!("  [{state}] {subj_type} ({reason}) {when}"));
            } else {
                out.push(format!(
                    "  [{state}] {subj_type} ({reason}) {when}: {title}"
                ));
            }
        }
    }

    join_lines(out)
}

/// Render stored per-repository scan history over a window.
pub fn history(
    report: &HistoryReport,
    filter: Option<&str>,
    now: u64,
    opts: &RenderOptions,
) -> String {
    let mut dup_names: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for r in &report.repos {
        *dup_names.entry(r.name.as_str()).or_insert(0) += 1;
    }

    let shown: Vec<&crate::history::RepoHistory> = report
        .repos
        .iter()
        .filter(|r| filter.is_none_or(|f| r.name == f))
        .collect();

    if shown.is_empty() {
        return match filter {
            Some(f) => format!(
                "No recorded history for '{}' in the last {}.\n",
                clean(f),
                count(report.days, "day", "days")
            ),
            None => format!(
                "No repository history recorded in the last {}.\n",
                count(report.days, "day", "days")
            ),
        };
    }

    let persisting_dirty = shown
        .iter()
        .filter(|r| r.consecutive_dirty_scans >= 2)
        .count();
    let persisting_unpushed = shown.iter().filter(|r| r.unpushed_persisted).count();
    let mut head = format!(
        "History over last {} ({}, {}): {} continuously dirty (2+ scans), {} with persisting unpushed commits.",
        count(report.days, "day", "days"),
        count(report.scan_count as u64, "scan", "scans"),
        count(shown.len() as u64, "repository", "repositories"),
        persisting_dirty,
        persisting_unpushed
    );
    if let (Some(old), Some(new)) = (report.oldest_scan_at, report.newest_scan_at) {
        head.push_str(&format!(
            " Window: {} to {}.",
            timefmt::format_utc(old),
            timefmt::format_utc(new)
        ));
    }

    let labels: Vec<String> = shown
        .iter()
        .map(|r| {
            let base = clean(&r.name);
            if dup_names.get(r.name.as_str()).copied().unwrap_or(0) > 1 {
                format!("{base} ({})", clean(&r.path.display().to_string()))
            } else {
                base
            }
        })
        .collect();
    let width = labels
        .iter()
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(0)
        .min(50);

    let mut out = vec![head, String::new()];
    for (r, label) in shown.iter().zip(labels) {
        let mut details: Vec<String> = Vec::new();
        if !r.still_present {
            details.push(format!(
                "absent from latest scan (last seen {})",
                timefmt::ago(now, r.last_seen)
            ));
        } else if r.latest_error {
            details.push("unreadable at latest scan".to_string());
        } else if let Some(since) = r.dirty_since {
            let days_dirty = now.saturating_sub(since) / 86_400;
            details.push(format!(
                "dirty for {} ({}, since {}, {} d / {})",
                count(r.consecutive_dirty_scans as u64, "scan", "scans"),
                count(r.latest_dirty_files as u64, "file", "files"),
                timefmt::ago(now, since),
                days_dirty,
                timefmt::format_utc(since)
            ));
        } else {
            details.push(format!(
                "clean at latest scan (seen in {})",
                count(r.scans_seen as u64, "scan", "scans")
            ));
        }

        if r.unpushed_persisted {
            if let Some(since) = r.unpushed_since {
                details.push(format!(
                    "unpushed persisted for {} ({}, since {})",
                    count(r.consecutive_unpushed_scans as u64, "scan", "scans"),
                    count(r.latest_unpushed as u64, "commit", "commits"),
                    timefmt::ago(now, since)
                ));
            }
        } else if r.latest_unpushed > 0 && r.still_present {
            details.push(format!("{} unpushed (latest scan only)", r.latest_unpushed));
        }

        if !r.branch_changes.is_empty() {
            let hops: Vec<String> = r
                .branch_changes
                .iter()
                .map(|bc| {
                    format!(
                        "{} -> {} ({})",
                        clean(&bc.from),
                        clean(&bc.to),
                        timefmt::ago(now, bc.at)
                    )
                })
                .collect();
            details.push(format!("branches: {}", hops.join(", ")));
        }

        out.push(format!("{label:<width$}  {}", details.join("; ")));
    }

    if let Some(remark) = opts
        .voice
        .history_remark(persisting_dirty, seed_from("history", opts.day))
    {
        out.push(String::new());
        out.push(remark);
    }

    join_lines(out)
}

/// Data for rendering a single repository's status report from code.
pub struct SingleRepoReport<'a> {
    pub report: &'a RepoReport,
    pub last_commit: &'a Result<Option<u64>, String>,
    pub commit_count: &'a Result<u64, String>,
    pub parked: bool,
    pub note: Option<&'a RepoNote>,
}

/// Render a deterministic, sanitized single-repository status report.
pub fn single_repo(r: &SingleRepoReport<'_>, now: u64, style: Style) -> String {
    let mut out: Vec<String> = Vec::new();
    let name = clean(&r.report.name);
    let header = if r.parked {
        format!("{name} (parked)")
    } else {
        name
    };
    out.push(header);

    match &r.report.state {
        Err(e) => {
            out.push(format!("  state:       ERR {}", clean(&single_line(e))));
        }
        Ok(s) => {
            let branch = if s.unborn {
                "no commits yet".to_string()
            } else if s.detached {
                "detached HEAD".to_string()
            } else {
                clean(s.branch.as_deref().unwrap_or("(unknown)"))
            };
            out.push(format!("  branch:      {branch}"));
            if s.conflicted > 0 {
                out.push(format!(
                    "  conflicts:   {}",
                    style.badge(
                        Symbol::Conflict,
                        &format!(
                            "{} conflicted {}",
                            s.conflicted,
                            if s.conflicted == 1 { "file" } else { "files" }
                        )
                    )
                ));
            }
            let uncomm = if s.changed_files == 0 {
                style.badge(Symbol::Clean, "clean")
            } else {
                style.badge(
                    Symbol::Uncommitted,
                    &format!(
                        "{} changed ({} staged, {} unstaged, {} untracked)",
                        s.changed_files, s.staged, s.unstaged, s.untracked
                    ),
                )
            };
            out.push(format!("  uncommitted: {uncomm}"));
            if s.unborn {
                out.push("  unpushed:    no commits yet".to_string());
            } else if s.upstream.is_none() {
                out.push("  unpushed:    no upstream".to_string());
            } else {
                let ahead = s.ahead.unwrap_or(0);
                let behind = s.behind.unwrap_or(0);
                if ahead > 0 {
                    out.push(format!(
                        "  unpushed:    {}",
                        style.badge(Symbol::Unpushed, &format!("{ahead} ahead"))
                    ));
                } else {
                    out.push("  unpushed:    0".to_string());
                }
                if behind > 0 {
                    out.push(format!(
                        "  behind:      {}",
                        style.badge(Symbol::Behind, &format!("{behind} behind"))
                    ));
                } else {
                    out.push("  behind:      0".to_string());
                }
            }
        }
    }

    let last = match r.last_commit {
        Ok(Some(ts)) => format!(
            "{} ({})",
            timefmt::ago(now, *ts),
            timefmt::format_utc(*ts)
                .chars()
                .take(10)
                .collect::<String>()
        ),
        Ok(None) => "no commits yet".to_string(),
        Err(_) => "unavailable".to_string(),
    };
    out.push(format!("  last commit: {last}"));

    let commits = match r.commit_count {
        Ok(n) => format!("{n} on local branches"),
        Err(_) => "unavailable".to_string(),
    };
    out.push(format!("  commits:     {commits}"));
    out.push(format!(
        "  parked:      {}",
        if r.parked {
            "yes (deliberately on hold)"
        } else {
            "no"
        }
    ));
    if let Some(n) = r.note {
        out.push(format!("  note:        {}", clean(&single_line(&n.text))));
    }

    join_lines(out)
}

/// One ranked repository entry computed from code.
pub struct RankRow {
    pub name: String,
    pub path: PathBuf,
    pub value: u64,
}

/// Render a deterministic top-5 ranking report computed from code.
#[allow(clippy::too_many_arguments)]
pub fn rank_report(
    metric: crate::ai::intent::RankMetric,
    direction: crate::ai::intent::RankDirection,
    rows: &[RankRow],
    other_account_count: usize,
    no_commits_count: usize,
    clean_omitted: usize,
    unreadable: &[String],
    now: u64,
    scan_errors: &[(PathBuf, String)],
) -> String {
    use crate::ai::intent::{RankDirection, RankMetric};
    let mut out: Vec<String> = Vec::new();
    let format_val = |v: u64| match metric {
        RankMetric::Commits => format!("{} {}", v, if v == 1 { "commit" } else { "commits" }),
        RankMetric::LastCommit => format!(
            "{} ({})",
            timefmt::ago(now, v),
            timefmt::format_utc(v).chars().take(10).collect::<String>()
        ),
        RankMetric::Uncommitted => format!(
            "{} uncommitted {}",
            v,
            if v == 1 { "file" } else { "files" }
        ),
    };

    if rows.is_empty() {
        if metric == RankMetric::Uncommitted && clean_omitted > 0 {
            out.push(format!(
                "All {} clean (0 uncommitted files).",
                count(
                    clean_omitted as u64,
                    "eligible repository is",
                    "eligible repositories are"
                )
            ));
        } else {
            out.push(format!(
                "No eligible repositories to rank by {}.",
                metric.label()
            ));
        }
    } else {
        let top_val = rows[0].value;
        let tied: Vec<String> = rows
            .iter()
            .take_while(|r| r.value == top_val)
            .map(|r| clean(&r.name))
            .collect();
        let val_text = format_val(top_val);
        let scope = match metric {
            RankMetric::Commits => " on local branches",
            _ => "",
        };
        let (single_verb, tie_label) = match (metric, direction) {
            (RankMetric::LastCommit, RankDirection::Highest) => ("is most recent", "most recent"),
            (RankMetric::LastCommit, RankDirection::Lowest) => ("is oldest", "oldest"),
            (RankMetric::Uncommitted, RankDirection::Lowest) if top_val == 0 => {
                ("is cleanest", "cleanest")
            }
            (_, RankDirection::Highest) => ("is highest", "highest"),
            (_, RankDirection::Lowest) => ("is lowest", "lowest"),
        };
        if tied.len() == 1 {
            out.push(format!("{} {single_verb} with {val_text}{scope}.", tied[0]));
        } else {
            out.push(format!(
                "{} tie for {tie_label} with {val_text}{scope}.",
                list_names(&tied)
            ));
        }

        let shown = &rows[..rows.len().min(5)];
        let name_w = shown
            .iter()
            .map(|r| clean(&r.name).chars().count())
            .max()
            .unwrap_or(0)
            .min(MAX_NAME_WIDTH);
        out.push(String::new());
        for (idx, r) in shown.iter().enumerate() {
            out.push(format!(
                "  {}. {:<nw$}  {}",
                idx + 1,
                clean(&r.name),
                format_val(r.value),
                nw = name_w
            ));
        }
        if rows.len() > shown.len() {
            out.push(format!("  ... and {} more.", rows.len() - shown.len()));
        }
    }

    let mut notes: Vec<String> = Vec::new();
    if other_account_count > 0 {
        notes.push(format!(
            "{} from other accounts excluded",
            count(other_account_count as u64, "clone", "clones")
        ));
    }
    if matches!((metric, direction), (RankMetric::LastCommit, _)) && no_commits_count > 0 {
        notes.push(format!(
            "{} without commits excluded",
            count(no_commits_count as u64, "repository", "repositories")
        ));
    }
    if metric == RankMetric::Uncommitted && !rows.is_empty() && clean_omitted > 0 {
        notes.push(format!(
            "{} clean {} omitted",
            clean_omitted,
            if clean_omitted == 1 {
                "repository"
            } else {
                "repositories"
            }
        ));
    }
    if !notes.is_empty() {
        out.push(String::new());
        out.push(format!("Note: {}.", notes.join("; ")));
    }
    if !unreadable.is_empty() {
        let cleaned: Vec<String> = unreadable.iter().map(|n| clean(n)).collect();
        out.push(format!("unreadable: {}", list_names(&cleaned)));
    }

    push_scan_warnings(&mut out, scan_errors);
    join_lines(out)
}

/// Render GitHub CI status across eligible repositories.
/// Failed checks and `ci_error` entries are always listed as unknown, never green.
pub fn ci_status(
    remotes: &[RemoteReport],
    online: &[Option<Result<Activity, String>>],
    origins: &[crate::repo::Origin],
    scan_errors: &[(PathBuf, String)],
    style: Style,
) -> String {
    let mut failing: Vec<String> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut running: Vec<String> = Vec::new();
    let mut other: Vec<String> = Vec::new();
    let mut passing: Vec<String> = Vec::new();
    let mut no_ci: Vec<String> = Vec::new();
    let mut other_account = 0usize;
    let mut non_github = 0usize;

    for (i, r) in remotes.iter().enumerate() {
        if origins.get(i).copied() == Some(crate::repo::Origin::Other) {
            other_account += 1;
            continue;
        }
        let name = clean(&r.name);
        match (&r.remote, online.get(i)) {
            (Err(e), _) => {
                unknown.push(format!(
                    "{name}: {}",
                    style.badge(
                        Symbol::Error,
                        &format!("unknown ({})", clean(&single_line(e)))
                    )
                ));
            }
            (Ok(Remote::GitHub(_)), Some(Some(Err(e)))) => {
                unknown.push(format!(
                    "{name}: {}",
                    style.badge(
                        Symbol::Error,
                        &format!("unknown ({})", clean(&single_line(e)))
                    )
                ));
            }
            (Ok(Remote::GitHub(_)), Some(Some(Ok(a)))) => {
                let mut parts: Vec<String> = Vec::new();
                let mut default_failing = false;
                let mut default_running = false;
                let mut default_other = false;
                let mut default_passing = false;
                let mut default_unknown = false;

                match (&a.ci, &a.ci_error) {
                    (Some(c), _) => {
                        let on = c
                            .branch
                            .as_deref()
                            .map(|b| format!(" on {}", clean(b)))
                            .unwrap_or_default();
                        match c.state() {
                            CiState::Failing => {
                                default_failing = true;
                                let wf = c
                                    .workflow
                                    .as_deref()
                                    .filter(|w| !w.is_empty())
                                    .map(|w| format!(" ({})", clean(w)))
                                    .unwrap_or_default();
                                parts.push(
                                    style.badge(Symbol::FailingCi, &format!("CI failing{on}{wf}")),
                                );
                            }
                            CiState::Running => {
                                default_running = true;
                                parts.push(format!("CI running{on}"));
                            }
                            CiState::Passing => {
                                default_passing = true;
                                if a.other_branch_failures.is_empty() {
                                    parts.push(
                                        style.badge(Symbol::Clean, &format!("CI passing{on}")),
                                    );
                                } else {
                                    parts.push(format!("CI passing{on}"));
                                }
                            }
                            CiState::Other(s) => {
                                default_other = true;
                                parts.push(format!("CI {}{on}", clean(&s)));
                            }
                        }
                    }
                    (None, Some(e)) => {
                        default_unknown = true;
                        parts.push(style.badge(
                            Symbol::Error,
                            &format!("unknown ({})", clean(&single_line(e))),
                        ));
                    }
                    (None, None) => {}
                }

                if !a.other_branch_failures.is_empty() {
                    let items: Vec<String> = a
                        .other_branch_failures
                        .iter()
                        .map(|fb| {
                            let wfs = fb
                                .workflows
                                .iter()
                                .map(|w| clean(w))
                                .collect::<Vec<_>>()
                                .join(", ");
                            format!("{} ({wfs})", clean(&fb.branch))
                        })
                        .collect();
                    parts.push(style.badge(
                        Symbol::FailingCi,
                        &format!("failing on {}", items.join(", ")),
                    ));
                }

                if default_failing || !a.other_branch_failures.is_empty() {
                    failing.push(format!("{name}: {}", parts.join("; ")));
                } else if default_unknown {
                    unknown.push(format!("{name}: {}", parts.join("; ")));
                } else if default_running {
                    running.push(format!("{name}: {}", parts.join("; ")));
                } else if default_other {
                    other.push(format!("{name}: {}", parts.join("; ")));
                } else if default_passing {
                    passing.push(format!("{name}: {}", parts.join("; ")));
                } else {
                    no_ci.push(name);
                }
            }
            (Ok(Remote::GitHub(_)), _) => {
                unknown.push(format!(
                    "{name}: {}",
                    style.badge(Symbol::Error, "unknown (not checked)")
                ));
            }
            _ => {
                non_github += 1;
            }
        }
    }

    let mut out: Vec<String> = Vec::new();
    let checked_total =
        failing.len() + unknown.len() + running.len() + other.len() + passing.len() + no_ci.len();
    if checked_total == 0 {
        out.push("No eligible GitHub repositories found.".to_string());
    } else {
        let mut head: Vec<String> = Vec::new();
        if !failing.is_empty() {
            head.push(format!("{} failing", failing.len()));
        }
        if !unknown.is_empty() {
            head.push(format!("{} unknown", unknown.len()));
        }
        if !running.is_empty() {
            head.push(format!("{} running", running.len()));
        }
        if !other.is_empty() {
            head.push(format!("{} other", other.len()));
        }
        if !passing.is_empty() {
            head.push(format!("{} passing", passing.len()));
        }
        if !no_ci.is_empty() {
            head.push(format!("{} with no CI runs", no_ci.len()));
        }
        out.push(format!(
            "{}: {}.",
            count(
                checked_total as u64,
                "GitHub repository",
                "GitHub repositories"
            ),
            head.join(", ")
        ));
    }

    let sections = [
        ("Failing", &failing),
        ("Unknown (check failed)", &unknown),
        ("Running", &running),
        ("Other", &other),
        ("Passing", &passing),
    ];
    for (title, lines) in sections {
        if !lines.is_empty() {
            out.push(String::new());
            out.push(format!("{title}:"));
            for line in lines {
                out.push(format!("  {line}"));
            }
        }
    }
    if !no_ci.is_empty() {
        out.push(String::new());
        out.push(format!("No CI runs: {}", list_names(&no_ci)));
    }

    let mut notes: Vec<String> = Vec::new();
    if other_account > 0 {
        notes.push(format!(
            "{} from other accounts skipped",
            count(other_account as u64, "clone", "clones")
        ));
    }
    if non_github > 0 {
        notes.push(format!(
            "{} non-GitHub {} skipped",
            non_github,
            if non_github == 1 {
                "repository"
            } else {
                "repositories"
            }
        ));
    }
    if !notes.is_empty() {
        out.push(String::new());
        out.push(format!("Note: {}.", notes.join("; ")));
    }

    push_scan_warnings(&mut out, scan_errors);
    join_lines(out)
}

/// Render open pull request counts across eligible GitHub repositories.
/// Failed checks are always listed under `unknown:`, never as zero/green.
pub fn open_prs(
    remotes: &[RemoteReport],
    online: &[Option<Result<Activity, String>>],
    origins: &[crate::repo::Origin],
    scan_errors: &[(PathBuf, String)],
    style: Style,
) -> String {
    let mut with_prs: Vec<(String, PathBuf, u64, bool)> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    let mut other_account = 0usize;
    let mut non_github = 0usize;
    let mut checked_ok = 0usize;

    for (i, r) in remotes.iter().enumerate() {
        if origins.get(i).copied() == Some(crate::repo::Origin::Other) {
            other_account += 1;
            continue;
        }
        let name = clean(&r.name);
        match (&r.remote, online.get(i)) {
            (Err(e), _) => {
                unknown.push(format!(
                    "{name}: {}",
                    style.badge(
                        Symbol::Error,
                        &format!("unknown ({})", clean(&single_line(e)))
                    )
                ));
            }
            (Ok(Remote::GitHub(_)), Some(Some(Err(e)))) => {
                unknown.push(format!(
                    "{name}: {}",
                    style.badge(
                        Symbol::Error,
                        &format!("unknown ({})", clean(&single_line(e)))
                    )
                ));
            }
            (Ok(Remote::GitHub(_)), Some(Some(Ok(a)))) => {
                checked_ok += 1;
                if a.open_prs > 0 {
                    with_prs.push((name, r.path.clone(), a.open_prs as u64, a.prs_capped));
                }
            }
            (Ok(Remote::GitHub(_)), _) => {
                unknown.push(format!(
                    "{name}: {}",
                    style.badge(Symbol::Error, "unknown (not checked)")
                ));
            }
            _ => {
                non_github += 1;
            }
        }
    }

    with_prs.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.cmp(&b.1)));

    let mut out: Vec<String> = Vec::new();
    if checked_ok == 0 && unknown.is_empty() {
        out.push("No eligible GitHub repositories found.".to_string());
    } else if with_prs.is_empty() {
        if unknown.is_empty() {
            out.push("No open pull requests found.".to_string());
        } else {
            out.push(
                "No open pull requests found in the repositories that could be checked."
                    .to_string(),
            );
        }
    } else {
        let total_prs: u64 = with_prs.iter().map(|r| r.2).sum();
        let any_capped = with_prs.iter().any(|r| r.3);
        let suffix = if any_capped { "+" } else { "" };
        out.push(format!(
            "{total_prs}{suffix} open {} across {}.",
            if total_prs == 1 && !any_capped {
                "pull request"
            } else {
                "pull requests"
            },
            count(with_prs.len() as u64, "repository", "repositories")
        ));
        let name_w = with_prs
            .iter()
            .map(|(n, _, _, _)| n.chars().count())
            .max()
            .unwrap_or(0)
            .min(MAX_NAME_WIDTH);
        out.push(String::new());
        for (name, _, n, capped) in &with_prs {
            let text = if *capped {
                format!("{n}+ open PRs")
            } else {
                format!("{n} open {}", if *n == 1 { "PR" } else { "PRs" })
            };
            out.push(format!("  {name:<name_w$}  {text}"));
        }
    }

    if !unknown.is_empty() {
        out.push(String::new());
        out.push("Unknown (check failed):".to_string());
        for line in &unknown {
            out.push(format!("  {line}"));
        }
    }

    let mut notes: Vec<String> = Vec::new();
    if other_account > 0 {
        notes.push(format!(
            "{} from other accounts skipped",
            count(other_account as u64, "clone", "clones")
        ));
    }
    if non_github > 0 {
        notes.push(format!(
            "{} non-GitHub {} skipped",
            non_github,
            if non_github == 1 {
                "repository"
            } else {
                "repositories"
            }
        ));
    }
    if !notes.is_empty() {
        out.push(String::new());
        out.push(format!("Note: {}.", notes.join("; ")));
    }

    push_scan_warnings(&mut out, scan_errors);
    join_lines(out)
}
