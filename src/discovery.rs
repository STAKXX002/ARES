//! Git repository discovery.
//!
//! Walks user-configured roots looking for directories that contain a
//! `.git` entry. Read-only: it only lists directories and inspects metadata.
//!
//! Behavior:
//! - Symlinks are never followed, which avoids loops and escaping the roots.
//! - Once a repository is found, discovery does not descend into it, so
//!   submodules and vendored repos are not reported separately.
//! - Heavy directories such as `node_modules` and `target` are skipped.
//! - Unreadable directories are recorded, not fatal.
//! - A `.git` file counts as well as a `.git` directory, covering worktrees
//!   and submodules. Bare repositories are not detected.

use std::fs;
use std::path::{Path, PathBuf};

/// Directory names skipped by default. They are large, generated, or
/// not places where a person keeps source repositories.
pub const DEFAULT_EXCLUDES: &[&str] = &[
    "node_modules",
    "target",
    "build",
    "dist",
    "venv",
    ".venv",
    "__pycache__",
    ".cache",
    ".cargo",
    ".rustup",
    ".npm",
    ".local",
    ".history",
    "snap",
];

#[derive(Debug, Clone)]
pub struct Options {
    /// Maximum directory depth below each root. Depth 0 is the root itself.
    pub max_depth: usize,
    /// Directory names to skip, matched exactly against each entry name.
    pub exclude_dirs: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            max_depth: 6,
            exclude_dirs: DEFAULT_EXCLUDES.iter().map(|s| s.to_string()).collect(),
        }
    }
}

#[derive(Debug, Default)]
pub struct Discovery {
    /// Repository working directories, sorted and de-duplicated.
    pub repos: Vec<PathBuf>,
    /// Directories that could not be read, with the reason.
    pub errors: Vec<(PathBuf, String)>,
}

fn is_repo_root(dir: &Path) -> bool {
    match fs::symlink_metadata(dir.join(".git")) {
        Ok(m) => m.is_dir() || m.is_file(),
        Err(_) => false,
    }
}

/// Find the repository root containing `start` by walking upward without
/// following a symlinked `.git` entry or spawning git.
pub fn find_repo_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| is_repo_root(dir))
        .map(Path::to_path_buf)
}

/// Error returned when resolving a repository name against discovered repos.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepoMatchError {
    /// More than one repository matched (either duplicate exact names or an ambiguous prefix).
    Ambiguous(Vec<PathBuf>),
    /// No repository matched; includes up to 5 close name suggestions.
    NotFound { suggestions: Vec<String> },
}

fn repo_display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

fn repo_key(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

fn normalized_components_lower(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            std::path::Component::Normal(os) => Some(os.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect()
}

/// Match `query` against discovered repository paths and names.
///
/// If `query` contains a path separator (or is `.` / `..`), first try exact
/// canonical path equality relative to `cwd`, then case-insensitive trailing
/// path-component suffix matching. Otherwise match by repository basename
/// (exact case-insensitive, then unique prefix, then close suggestions).
pub fn resolve_repo_by_name(
    query: &str,
    repos: &[PathBuf],
    cwd: &Path,
) -> Result<PathBuf, RepoMatchError> {
    let trimmed = query.trim();
    if trimmed.contains('/') || trimmed == "." || trimmed == ".." {
        let candidate = Path::new(trimmed);
        let abs = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            cwd.join(candidate)
        };
        let target_key = repo_key(&abs);
        let exact_path: Vec<PathBuf> = repos
            .iter()
            .filter(|r| repo_key(r) == target_key)
            .cloned()
            .collect();
        if exact_path.len() == 1 {
            return Ok(exact_path.into_iter().next().expect("len checked"));
        }
        if exact_path.len() > 1 {
            let mut sorted = exact_path;
            sorted.sort();
            return Err(RepoMatchError::Ambiguous(sorted));
        }

        let q_parts = normalized_components_lower(candidate);
        if !q_parts.is_empty() {
            let mut suffix_matches: Vec<PathBuf> = repos
                .iter()
                .filter(|r| {
                    let r_parts = normalized_components_lower(r);
                    r_parts.len() >= q_parts.len()
                        && r_parts[r_parts.len() - q_parts.len()..] == q_parts[..]
                })
                .cloned()
                .collect();
            if suffix_matches.len() == 1 {
                return Ok(suffix_matches.pop().expect("len checked"));
            }
            if suffix_matches.len() > 1 {
                suffix_matches.sort();
                return Err(RepoMatchError::Ambiguous(suffix_matches));
            }
        }
        return Err(RepoMatchError::NotFound {
            suggestions: Vec::new(),
        });
    }

    let q = trimmed.to_lowercase();
    let mut exact: Vec<PathBuf> = Vec::new();
    let mut prefix: Vec<PathBuf> = Vec::new();

    for path in repos {
        let name = repo_display_name(path).to_lowercase();
        if name == q {
            exact.push(path.clone());
        } else if name.starts_with(&q) {
            prefix.push(path.clone());
        }
    }

    if !exact.is_empty() {
        if exact.len() == 1 {
            return Ok(exact.pop().expect("len checked"));
        }
        exact.sort();
        return Err(RepoMatchError::Ambiguous(exact));
    }
    if !prefix.is_empty() {
        if prefix.len() == 1 {
            return Ok(prefix.pop().expect("len checked"));
        }
        prefix.sort();
        return Err(RepoMatchError::Ambiguous(prefix));
    }

    let max_dist = (q.chars().count() / 3).max(2);
    let q_len = q.chars().count();
    let mut candidates: Vec<(usize, String)> = Vec::new();
    for path in repos {
        let display = repo_display_name(path);
        let lower = display.to_lowercase();
        let full_dist = edit_distance(&q, &lower);
        let prefix_dist = if q_len >= 3 {
            let prefix: String = lower.chars().take(q_len + 1).collect();
            edit_distance(&q, &prefix)
        } else {
            full_dist
        };
        let dist = full_dist.min(prefix_dist);
        let contains = !q.is_empty() && (lower.contains(&q) || q.contains(&lower));
        if dist <= max_dist || contains {
            candidates.push((dist, display));
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut suggestions = Vec::new();
    for (_, name) in candidates {
        if !suggestions.contains(&name) {
            suggestions.push(name);
            if suggestions.len() >= 5 {
                break;
            }
        }
    }
    Err(RepoMatchError::NotFound { suggestions })
}

/// Return the shortest selector string that resolves uniquely to `target`
/// among `all_repos` when evaluated from `cwd`, falling back to the full path.
pub fn unique_selector(target: &Path, all_repos: &[PathBuf], cwd: &Path) -> String {
    let target_key = repo_key(target);
    let parts: Vec<String> = target
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(os) => Some(os.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    for n in 1..=parts.len() {
        let cand = parts[parts.len() - n..].join("/");
        if let Ok(resolved) = resolve_repo_by_name(&cand, all_repos, cwd) {
            if repo_key(&resolved) == target_key {
                return cand;
            }
        }
    }
    target.to_string_lossy().into_owned()
}

/// Discover repositories under each of `roots`.
pub fn discover(roots: &[PathBuf], opts: &Options) -> Discovery {
    let mut out = Discovery::default();
    let mut stack: Vec<(PathBuf, usize)> = Vec::new();
    for root in roots {
        match fs::symlink_metadata(root) {
            Ok(meta) if meta.file_type().is_symlink() => {
                out.errors
                    .push((root.clone(), "refusing to follow symlink root".to_string()));
            }
            Ok(meta) if !meta.is_dir() => {
                out.errors
                    .push((root.clone(), "root is not a directory".to_string()));
            }
            Ok(_) => stack.push((root.clone(), 0)),
            Err(e) => out.errors.push((root.clone(), e.to_string())),
        }
    }

    while let Some((dir, depth)) = stack.pop() {
        if is_repo_root(&dir) {
            out.repos.push(dir);
            continue;
        }
        if depth >= opts.max_depth {
            continue;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) => {
                out.errors.push((dir, e.to_string()));
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    out.errors.push((dir.clone(), e.to_string()));
                    continue;
                }
            };
            // DirEntry::file_type does not follow symlinks.
            let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
            if !is_dir {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if opts.exclude_dirs.iter().any(|x| x == name.as_ref()) {
                continue;
            }
            stack.push((entry.path(), depth + 1));
        }
    }

    out.repos.sort();
    out.repos.dedup();
    out
}
