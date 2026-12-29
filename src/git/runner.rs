//! Read-only git command runner.
//!
//! Safety model: callers cannot pass arbitrary arguments. They pick a
//! [`Query`] variant, and each variant maps to a fixed, reviewed argument
//! list. Subcommands such as `branch` and `remote` can mutate state when
//! given the wrong flags, so an argument filter would be fragile. A closed
//! enum is safe by construction.
//!
//! Every invocation also:
//! - passes `--no-optional-locks`, so `git status` does not refresh and
//!   rewrite the index inside the repository,
//! - disables `core.fsmonitor`, which can execute a configured program,
//! - disables terminal prompts and forces the `C` locale,
//! - is killed if it exceeds a timeout or produces too much output.

use crate::proc::{self, ProcError};
use crate::redact::redact;
use std::error::Error;
use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Most stdout kept from one git invocation.
const MAX_OUTPUT: usize = 32 * 1024 * 1024;

/// The complete set of git operations ARES is allowed to perform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Query {
    /// `git status --porcelain=v2 --branch -z`, parsed by `git::status`.
    Status,
    /// `git remote get-url origin`. Read-only; resolves URL rewrites but
    /// contacts nothing.
    RemoteUrl,
    /// `git for-each-ref` over `refs/remotes/origin`: the local record of
    /// where each of origin's branches was at the last fetch. Prints
    /// `<branch> <object id>` per line. Read-only; contacts nothing.
    OriginRefs,
    /// `git log -1 --branches --format=%ct`: the commit time (seconds since
    /// the epoch) of the newest commit on any local branch. Prints nothing
    /// when there are no commits.
    LastCommitTime,
    /// `git log -z --branches -n50 --format=%h%x1f%ct%x1f%s`: up to 50 of
    /// the newest commits across local branches.
    RecentCommits,
    /// `git rev-list --count --branches`: unique commits reachable from any
    /// local branch. Prints `0` when there are no commits.
    CommitCount,
}

impl Query {
    fn args(self) -> &'static [&'static str] {
        match self {
            Query::Status => &[
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--untracked-files=normal",
            ],
            Query::RemoteUrl => &["remote", "get-url", "origin"],
            Query::OriginRefs => &[
                "for-each-ref",
                "--format=%(refname:strip=3) %(objectname)",
                "refs/remotes/origin",
            ],
            Query::LastCommitTime => &["log", "-1", "--branches", "--format=%ct"],
            Query::RecentCommits => &[
                "log",
                "-z",
                "--branches",
                "-n50",
                "--format=%h%x1f%ct%x1f%s",
            ],
            Query::CommitCount => &["rev-list", "--count", "--branches"],
        }
    }
}

#[derive(Debug)]
pub enum RunError {
    /// git could not be started (for example, not installed).
    Spawn(io::Error),
    /// Waiting on the process failed.
    Io(io::Error),
    /// git exited with a non-zero status.
    Failed { code: Option<i32>, stderr: String },
    /// git did not finish within the timeout and was killed.
    Timeout(Duration),
    /// git produced more output than ARES will keep.
    OutputTooLarge { limit: usize },
    /// ARES refused to run the query for safety reasons.
    Refused(String),
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunError::Spawn(e) => write!(f, "could not start git: {e}"),
            RunError::Io(e) => write!(f, "i/o error while running git: {e}"),
            RunError::Failed { code, stderr } => match code {
                Some(c) => write!(f, "git exited with status {c}: {stderr}"),
                None => write!(f, "git was terminated by a signal: {stderr}"),
            },
            RunError::Timeout(d) => write!(f, "git timed out after {}s", d.as_secs()),
            RunError::OutputTooLarge { limit } => {
                write!(f, "git produced more than {limit} bytes of output")
            }
            RunError::Refused(reason) => write!(f, "{reason}"),
        }
    }
}

impl Error for RunError {}

const CLEARED_GIT_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
    "GIT_EXTERNAL_DIFF",
    "GIT_EXEC_PATH",
    "GIT_TEMPLATE_DIR",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_ASKPASS",
    "GIT_PAGER",
    "SSH_ASKPASS",
];

pub(super) fn base_command(repo: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("--no-optional-locks")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.sshCommand=false",
            "-c",
            "core.pager=cat",
            "-c",
            "diff.external=false",
        ])
        .arg("-C")
        .arg(repo);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("GIT_") {
            cmd.env_remove(k);
        }
    }
    for k in CLEARED_GIT_ENV {
        cmd.env_remove(k);
    }
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    cmd
}

const MAX_CONFIG_PROBE_BYTES: usize = 256 * 1024;

/// Fast pre-check: returns `false` only when `<repo>/.git/config` is a normal
/// file containing neither `filter` nor `include` (ASCII case-insensitive).
fn may_have_repo_filters(repo: &Path) -> bool {
    let dot_git = repo.join(".git");
    let Ok(meta) = std::fs::symlink_metadata(&dot_git) else {
        return false;
    };
    if !meta.is_dir() {
        // Worktree/submodule `.git` file points elsewhere: let `git config` inspect.
        return true;
    }
    let cfg_path = dot_git.join("config");
    let Ok(mut file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(cfg_path)
    else {
        return true;
    };
    let mut buf = vec![0u8; MAX_CONFIG_PROBE_BYTES + 1];
    let mut read = 0usize;
    while read < buf.len() {
        match file.read(&mut buf[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(_) => return true,
        }
    }
    if read > MAX_CONFIG_PROBE_BYTES {
        return true;
    }
    let lower = String::from_utf8_lossy(&buf[..read]).to_ascii_lowercase();
    lower.contains("filter") || lower.contains("include")
}

fn capture_git(
    cmd: Command,
    timeout: Duration,
    max_output: usize,
) -> Result<proc::Captured, RunError> {
    proc::run_capture(cmd, timeout, max_output).map_err(|e| match e {
        ProcError::Spawn(e) => RunError::Spawn(e),
        ProcError::Io(e) => RunError::Io(e),
        ProcError::Timeout(d) => RunError::Timeout(d),
        ProcError::OutputTooLarge { limit } => RunError::OutputTooLarge { limit },
    })
}

/// Refuse `git status` if the repository's local config (or included files)
/// defines external `filter.*` commands, which `git status` would execute
/// when hashing stat-dirty tracked files.
fn ensure_no_repo_filters(repo: &Path, timeout: Duration) -> Result<(), RunError> {
    if !may_have_repo_filters(repo) {
        return Ok(());
    }
    let mut cmd = base_command(repo);
    cmd.args([
        "config",
        "--local",
        "--includes",
        "--name-only",
        "--get-regexp",
        r"^filter\..*\.(clean|smudge|process)$",
    ]);
    let captured = capture_git(cmd, timeout, 64 * 1024)?;
    // `git config --get-regexp` exits 0 when matches exist, 1 when none exist.
    if captured.status.success() && !captured.stdout.is_empty() {
        return Err(RunError::Refused(
            "refused to inspect repository: local git config defines an external filter driver"
                .to_string(),
        ));
    }
    Ok(())
}

/// Run a query in `repo` and return its stdout, decoded lossily as UTF-8.
pub fn run(repo: &Path, query: Query, timeout: Duration) -> Result<String, RunError> {
    run_limited(repo, query, timeout, MAX_OUTPUT)
}

fn run_limited(
    repo: &Path,
    query: Query,
    timeout: Duration,
    max_output: usize,
) -> Result<String, RunError> {
    if query == Query::Status {
        ensure_no_repo_filters(repo, timeout)?;
    }
    let mut cmd = base_command(repo);
    cmd.args(query.args());
    let captured = capture_git(cmd, timeout, max_output)?;

    if !captured.status.success() {
        return Err(RunError::Failed {
            code: captured.status.code(),
            // Error text can echo a remote URL that contains a password, or control chars.
            stderr: crate::redact::clean_terminal(
                &redact(String::from_utf8_lossy(&captured.stderr).trim()),
                ' ',
            ),
        });
    }
    Ok(String::from_utf8_lossy(&captured.stdout).into_owned())
}

#[cfg(test)]
pub(super) fn run_with_limit_for_test(
    repo: &Path,
    query: Query,
    timeout: Duration,
    max_output: usize,
) -> Result<String, RunError> {
    run_limited(repo, query, timeout, max_output)
}
