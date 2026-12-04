//! Pure scan-history analysis across recorded scans.
//!
//! No I/O and no clock reads: callers pass `ScanWithReports` rows and `now`.

use crate::repo::RepoReport;
use crate::store::ScanWithReports;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Default history window when `--days` is not specified.
pub const DEFAULT_HISTORY_DAYS: u64 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchTransition {
    pub from: String,
    pub to: String,
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoHistory {
    pub path: PathBuf,
    pub name: String,
    pub scans_seen: usize,
    pub first_seen: u64,
    pub last_seen: u64,
    pub still_present: bool,
    pub consecutive_dirty_scans: usize,
    pub dirty_since: Option<u64>,
    pub consecutive_unpushed_scans: usize,
    pub unpushed_since: Option<u64>,
    pub unpushed_persisted: bool,
    pub branch_changes: Vec<BranchTransition>,
    pub latest_branch: Option<String>,
    pub latest_dirty_files: usize,
    pub latest_unpushed: u32,
    pub latest_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HistoryReport {
    pub days: u64,
    pub scan_count: usize,
    pub oldest_scan_at: Option<u64>,
    pub newest_scan_at: Option<u64>,
    pub repos: Vec<RepoHistory>,
}

/// Summarize per-repository history across scans (any input order accepted).
///
/// Groups strictly by repository `path` so repositories with identical
/// directory names in separate folders never merge.
pub fn summarize(scans: &[ScanWithReports], days: u64, _now: u64) -> HistoryReport {
    if scans.is_empty() {
        return HistoryReport {
            days,
            ..HistoryReport::default()
        };
    }

    // Order newest first consistently by (started_at DESC, id DESC).
    let mut ordered: Vec<&ScanWithReports> = scans.iter().collect();
    ordered.sort_by(|a, b| {
        b.scan
            .started_at
            .cmp(&a.scan.started_at)
            .then_with(|| b.scan.id.cmp(&a.scan.id))
    });

    let newest_scan_at = Some(ordered[0].scan.started_at);
    let oldest_scan_at = ordered.last().map(|s| s.scan.started_at);

    // Per path, collect `(scan_idx, timestamp, report)` in newest-first order.
    let mut by_path: BTreeMap<&Path, Vec<(usize, u64, &RepoReport)>> = BTreeMap::new();
    for (scan_idx, entry) in ordered.iter().enumerate() {
        for r in &entry.reports {
            by_path
                .entry(r.path.as_path())
                .or_default()
                .push((scan_idx, entry.scan.started_at, r));
        }
    }

    let newest_present_paths: std::collections::HashSet<&Path> = ordered[0]
        .reports
        .iter()
        .map(|r| r.path.as_path())
        .collect();

    let mut repos: Vec<RepoHistory> = by_path
        .into_iter()
        .map(|(path, obs)| summarize_one(path, &obs, newest_present_paths.contains(path)))
        .collect();

    // Sort longest persisting dirty first, then unpushed, then by name and path.
    repos.sort_by(|a, b| {
        b.consecutive_dirty_scans
            .cmp(&a.consecutive_dirty_scans)
            .then_with(|| b.still_present.cmp(&a.still_present))
            .then_with(|| b.unpushed_persisted.cmp(&a.unpushed_persisted))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
    });

    HistoryReport {
        days,
        scan_count: ordered.len(),
        oldest_scan_at,
        newest_scan_at,
        repos,
    }
}

fn summarize_one(
    path: &Path,
    obs_newest_first: &[(usize, u64, &RepoReport)],
    still_present: bool,
) -> RepoHistory {
    let newest_obs = obs_newest_first[0];
    let oldest_obs = obs_newest_first[obs_newest_first.len() - 1];
    let name = newest_obs.2.name.clone();

    // Consecutive dirty & unpushed streaks only count when present in consecutive
    // scans starting from the newest scan (scan_idx == 0, 1, 2, ...).
    let mut consecutive_dirty_scans = 0usize;
    let mut dirty_since = None;
    if still_present {
        for (expected_idx, (scan_idx, at, rep)) in obs_newest_first.iter().enumerate() {
            if *scan_idx != expected_idx {
                break;
            }
            match &rep.state {
                Ok(st) if st.is_dirty() => {
                    consecutive_dirty_scans += 1;
                    dirty_since = Some(*at);
                }
                _ => break,
            }
        }
    }

    let mut consecutive_unpushed_scans = 0usize;
    let mut unpushed_since = None;
    if still_present {
        for (expected_idx, (scan_idx, at, rep)) in obs_newest_first.iter().enumerate() {
            if *scan_idx != expected_idx {
                break;
            }
            match &rep.state {
                Ok(st) if st.has_unpushed() => {
                    consecutive_unpushed_scans += 1;
                    unpushed_since = Some(*at);
                }
                _ => break,
            }
        }
    }

    // Chronological branch changes over all readable observations in the window.
    let mut branch_changes = Vec::new();
    let mut prev_branch: Option<String> = None;
    for &(_, at, rep) in obs_newest_first.iter().rev() {
        if let Ok(st) = &rep.state {
            let b = st.branch_label();
            if let Some(prev) = &prev_branch {
                if *prev != b {
                    branch_changes.push(BranchTransition {
                        from: prev.clone(),
                        to: b.clone(),
                        at,
                    });
                }
            }
            prev_branch = Some(b);
        }
    }

    let (latest_branch, latest_dirty_files, latest_unpushed, latest_error) =
        match &newest_obs.2.state {
            Ok(st) => (
                Some(st.branch_label()),
                st.changed_files,
                st.ahead.unwrap_or(0),
                false,
            ),
            Err(_) => (None, 0, 0, true),
        };

    RepoHistory {
        path: path.to_path_buf(),
        name,
        scans_seen: obs_newest_first.len(),
        first_seen: oldest_obs.1,
        last_seen: newest_obs.1,
        still_present,
        consecutive_dirty_scans,
        dirty_since,
        consecutive_unpushed_scans,
        unpushed_since,
        unpushed_persisted: consecutive_unpushed_scans >= 2,
        branch_changes,
        latest_branch,
        latest_dirty_files,
        latest_unpushed,
        latest_error,
    }
}

/// For each live `report`, return whole days it has been continuously dirty
/// according to stored scans, when dirty in at least 2 consecutive scans and
/// at least 1 full day old.
pub fn dirty_days_for(
    reports: &[RepoReport],
    scans: &[ScanWithReports],
    now: u64,
) -> Vec<Option<u64>> {
    if scans.len() < 2 {
        return vec![None; reports.len()];
    }
    let summary = summarize(scans, DEFAULT_HISTORY_DAYS, now);
    let by_path: BTreeMap<&Path, &RepoHistory> = summary
        .repos
        .iter()
        .map(|h| (h.path.as_path(), h))
        .collect();

    reports
        .iter()
        .map(|r| {
            if !r.is_dirty() {
                return None;
            }
            let h = by_path.get(r.path.as_path())?;
            if h.consecutive_dirty_scans < 2 {
                return None;
            }
            let since = h.dirty_since?;
            let days = now.saturating_sub(since) / 86_400;
            (days >= 1).then_some(days)
        })
        .collect()
}
