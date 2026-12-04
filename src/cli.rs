//! Command-line argument parsing. Pure and dependency-free.
//!
//! Global options (`--config`, `--voice`, `-h`, `-V`) are accepted anywhere
//! on the line. The first remaining word is the command.

use crate::ai::ollama::valid_model_name;
use crate::config::{MAX_STALE_DAYS, MAX_WATCH_INTERVAL_MINUTES, MIN_WATCH_INTERVAL_MINUTES};
use crate::history::DEFAULT_HISTORY_DAYS;
use crate::repo::MAX_RECENT_COMMITS;
use crate::voice::Voice;
use std::error::Error;
use std::fmt;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    Config,
    Repos(ReposArgs),
    Status(ReposArgs),
    Scan(ReposArgs),
    Watch(ReposArgs),
    Changes(ChangesArgs),
    History(HistoryArgs),
    Github(ReposArgs),
    Notifications(NotificationsArgs),
    Stale(ReposArgs),
    Recent(ReposArgs),
    Ask(AskArgs),
    Index(ReposArgs),
    FilesSearch(SearchArgs),
    FilesDuplicates(DuplicatesArgs),
    Service(ServiceArgs),
}

/// Subcommand of `ares service`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceAction {
    PrintUnit,
    Install,
    Uninstall,
}

/// Arguments of `ares service`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceArgs {
    pub action: ServiceAction,
    pub yes: bool,
}

/// Arguments of `ares changes`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChangesArgs {
    pub since_days: Option<u64>,
}

/// Arguments of `ares history`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryArgs {
    pub name: Option<String>,
    pub days: u64,
}

/// Arguments of `ares files search`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchArgs {
    pub query: String,
    pub ext: Option<String>,
    pub limit: usize,
}

/// Arguments of `ares files duplicates`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicatesArgs {
    pub min_size: u64,
}

/// Arguments of `ares notifications`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotificationsArgs {
    pub all: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReposArgs {
    /// Only list repositories with uncommitted changes.
    pub dirty_only: bool,
    /// Roots given on the command line. They replace the configured roots.
    pub roots: Vec<PathBuf>,
    /// Ask GitHub for pull requests, issues, and CI (`github` only).
    pub online: bool,
    /// Quiet threshold in days (`stale` only). Overrides the configured value.
    pub days: Option<u64>,
    /// Maximum commits per repository (`recent` only).
    pub limit: Option<usize>,
    /// Minutes between scan cycles (`watch` only).
    pub interval: Option<u64>,
}

/// Arguments of `ares ask`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AskArgs {
    /// The question. `None` asks the default question.
    pub question: Option<String>,
    /// Show exactly what a model would receive, and send nothing.
    pub dry_run: bool,
    /// Include GitHub facts (this queries GitHub through `gh`).
    pub online: bool,
    /// Replace repository names with `R1`, `R2`, ... in the payload.
    pub alias: bool,
    /// Ollama model to use instead of `[ai] model` from the config file.
    pub model: Option<String>,
    /// Also show the statements that failed the checks, with the reason.
    pub show_rejected: bool,
    pub roots: Vec<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Global {
    pub config_path: Option<PathBuf>,
    pub voice: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub global: Global,
    pub command: Command,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError(pub String);

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl Error for CliError {}

fn cli_err(msg: impl Into<String>) -> CliError {
    CliError(msg.into())
}

pub const COMMANDS: &[&str] = &[
    "repos",
    "status",
    "scan",
    "watch",
    "changes",
    "history",
    "github",
    "notifications",
    "stale",
    "recent",
    "ask",
    "index",
    "files",
    "service",
    "config",
    "help",
    "version",
];

/// Take the value of `--name VALUE` or `--name=VALUE`.
fn take_value(
    arg: &str,
    name: &str,
    args: &[String],
    i: &mut usize,
) -> Result<Option<String>, CliError> {
    if arg == name {
        *i += 1;
        let v = args
            .get(*i)
            .ok_or_else(|| cli_err(format!("{name} needs a value")))?;
        Ok(Some(v.clone()))
    } else if let Some(v) = arg.strip_prefix(&format!("{name}=")) {
        Ok(Some(v.to_string()))
    } else {
        Ok(None)
    }
}

pub fn parse(args: &[String]) -> Result<Invocation, CliError> {
    let mut global = Global::default();
    let mut help = false;
    let mut version = false;
    let mut rest: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "-h" || a == "--help" {
            help = true;
        } else if a == "-V" || a == "--version" {
            version = true;
        } else if let Some(v) = take_value(a, "--config", args, &mut i)? {
            if v.is_empty() {
                return Err(cli_err("--config needs a non-empty path"));
            }
            global.config_path = Some(PathBuf::from(v));
        } else if let Some(v) = take_value(a, "--voice", args, &mut i)? {
            global.voice = Some(v);
        } else {
            rest.push(args[i].clone());
        }
        i += 1;
    }

    let command = if help {
        Command::Help
    } else if version {
        Command::Version
    } else if rest.is_empty() {
        Command::Help
    } else {
        match rest[0].as_str() {
            "help" => Command::Help,
            "version" => Command::Version,
            "config" => {
                if rest.len() > 1 {
                    return Err(cli_err("'config' takes no arguments"));
                }
                Command::Config
            }
            "changes" => Command::Changes(parse_changes(&rest[1..])?),
            "history" => Command::History(parse_history(&rest[1..])?),
            "repos" => Command::Repos(parse_scan_args(
                &rest[1..],
                "repos",
                Allowed {
                    dirty: true,
                    ..Allowed::NONE
                },
            )?),
            "status" => Command::Status(parse_scan_args(&rest[1..], "status", Allowed::NONE)?),
            "scan" => Command::Scan(parse_scan_args(&rest[1..], "scan", Allowed::NONE)?),
            "watch" => Command::Watch(parse_scan_args(
                &rest[1..],
                "watch",
                Allowed {
                    interval: true,
                    ..Allowed::NONE
                },
            )?),
            "stale" => Command::Stale(parse_scan_args(
                &rest[1..],
                "stale",
                Allowed {
                    days: true,
                    ..Allowed::NONE
                },
            )?),
            "recent" => Command::Recent(parse_scan_args(
                &rest[1..],
                "recent",
                Allowed {
                    limit: true,
                    ..Allowed::NONE
                },
            )?),
            "ask" => Command::Ask(parse_ask(&rest[1..])?),
            "index" => Command::Index(parse_scan_args(&rest[1..], "index", Allowed::NONE)?),
            "files" => parse_files(&rest[1..])?,
            "service" => parse_service(&rest[1..])?,
            "github" => Command::Github(parse_scan_args(
                &rest[1..],
                "github",
                Allowed {
                    online: true,
                    ..Allowed::NONE
                },
            )?),
            "notifications" => Command::Notifications(parse_notifications(&rest[1..])?),
            other => {
                return Err(cli_err(format!(
                    "unknown command '{}'. Available commands: {}",
                    other,
                    COMMANDS.join(", ")
                )))
            }
        }
    };

    Ok(Invocation { global, command })
}

fn parse_ask(args: &[String]) -> Result<AskArgs, CliError> {
    let mut out = AskArgs::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--dry-run" {
            out.dry_run = true;
        } else if a == "--online" {
            out.online = true;
        } else if a == "--alias" {
            out.alias = true;
        } else if a == "--show-rejected" {
            out.show_rejected = true;
        } else if let Some(v) = take_value(a, "--model", args, &mut i)? {
            if !valid_model_name(&v) {
                return Err(cli_err(format!("--model {v:?} is not a valid model name")));
            }
            out.model = Some(v);
        } else if let Some(v) = take_value(a, "--root", args, &mut i)? {
            if v.is_empty() {
                return Err(cli_err("--root needs a non-empty path"));
            }
            out.roots.push(PathBuf::from(v));
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(cli_err(format!("unknown option '{a}' for 'ask'")));
        } else if out.question.is_some() {
            return Err(cli_err("ask takes a single question; put it in quotes"));
        } else {
            out.question = Some(a.to_string());
        }
        i += 1;
    }
    Ok(out)
}

const DEFAULT_SEARCH_LIMIT: usize = 50;
const MAX_SEARCH_LIMIT: usize = 1000;
const DEFAULT_MIN_DUP_SIZE: u64 = 1;

fn parse_notifications(args: &[String]) -> Result<NotificationsArgs, CliError> {
    let mut out = NotificationsArgs::default();
    for a in args {
        if a == "--all" {
            out.all = true;
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(cli_err(format!("unknown option '{a}' for 'notifications'")));
        } else {
            return Err(cli_err(format!(
                "unexpected argument '{a}' for 'notifications'"
            )));
        }
    }
    Ok(out)
}

fn parse_changes(args: &[String]) -> Result<ChangesArgs, CliError> {
    let mut out = ChangesArgs::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if let Some(v) = take_value(a, "--since", args, &mut i)? {
            let days = v
                .parse::<u64>()
                .ok()
                .filter(|d| (1..=MAX_STALE_DAYS).contains(d))
                .ok_or_else(|| {
                    cli_err(format!(
                        "--since must be a whole number from 1 to {MAX_STALE_DAYS}"
                    ))
                })?;
            out.since_days = Some(days);
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(cli_err(format!("unknown option '{a}' for 'changes'")));
        } else {
            return Err(cli_err(format!("unexpected argument '{a}' for 'changes'")));
        }
        i += 1;
    }
    Ok(out)
}

fn parse_history(args: &[String]) -> Result<HistoryArgs, CliError> {
    let mut name: Option<String> = None;
    let mut days = DEFAULT_HISTORY_DAYS;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if let Some(v) = take_value(a, "--days", args, &mut i)? {
            days = v
                .parse::<u64>()
                .ok()
                .filter(|d| (1..=MAX_STALE_DAYS).contains(d))
                .ok_or_else(|| {
                    cli_err(format!(
                        "--days must be a whole number from 1 to {MAX_STALE_DAYS}"
                    ))
                })?;
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(cli_err(format!("unknown option '{a}' for 'history'")));
        } else if name.is_some() {
            return Err(cli_err("'history' takes at most one repository name"));
        } else if a.is_empty() {
            return Err(cli_err("repository name must not be empty"));
        } else {
            name = Some(a.to_string());
        }
        i += 1;
    }
    Ok(HistoryArgs { name, days })
}

fn parse_service(args: &[String]) -> Result<Command, CliError> {
    let Some(sub) = args.first() else {
        return Err(cli_err(
            "'service' needs a subcommand: 'print-unit', 'install', or 'uninstall'",
        ));
    };
    let action = match sub.as_str() {
        "print-unit" => ServiceAction::PrintUnit,
        "install" => ServiceAction::Install,
        "uninstall" => ServiceAction::Uninstall,
        other => {
            return Err(cli_err(format!(
                "unknown 'service' subcommand '{other}'. Available subcommands: print-unit, install, uninstall"
            )))
        }
    };
    let mut yes = false;
    for a in &args[1..] {
        if a == "--yes" && action != ServiceAction::PrintUnit {
            yes = true;
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(cli_err(format!("unknown option '{a}' for 'service {sub}'")));
        } else {
            return Err(cli_err(format!(
                "unexpected argument '{a}' for 'service {sub}'"
            )));
        }
    }
    Ok(Command::Service(ServiceArgs { action, yes }))
}

fn parse_files(args: &[String]) -> Result<Command, CliError> {
    let Some(sub) = args.first() else {
        return Err(cli_err(
            "'files' needs a subcommand: 'search' or 'duplicates'",
        ));
    };
    match sub.as_str() {
        "search" => parse_files_search(&args[1..]),
        "duplicates" => parse_files_duplicates(&args[1..]),
        other => Err(cli_err(format!(
            "unknown 'files' subcommand '{other}'. Available subcommands: search, duplicates"
        ))),
    }
}

fn parse_files_search(args: &[String]) -> Result<Command, CliError> {
    let mut query: Option<String> = None;
    let mut ext: Option<String> = None;
    let mut limit = DEFAULT_SEARCH_LIMIT;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if let Some(v) = take_value(a, "--ext", args, &mut i)? {
            let trimmed = v.trim().trim_start_matches('.').to_ascii_lowercase();
            if trimmed.is_empty() || trimmed.contains('/') || trimmed.len() > 32 {
                return Err(cli_err("--ext must be a plain file extension"));
            }
            ext = Some(trimmed);
        } else if let Some(v) = take_value(a, "--limit", args, &mut i)? {
            limit = v
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=MAX_SEARCH_LIMIT).contains(n))
                .ok_or_else(|| cli_err("--limit must be a whole number from 1 to 1000"))?;
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(cli_err(format!("unknown option '{a}' for 'files search'")));
        } else if query.is_some() {
            return Err(cli_err(
                "files search takes a single query; put it in quotes",
            ));
        } else {
            query = Some(a.to_string());
        }
        i += 1;
    }
    let query = query
        .filter(|q| !q.trim().is_empty())
        .ok_or_else(|| cli_err("'files search' needs a non-empty query"))?;
    Ok(Command::FilesSearch(SearchArgs { query, ext, limit }))
}

fn parse_files_duplicates(args: &[String]) -> Result<Command, CliError> {
    let mut min_size = DEFAULT_MIN_DUP_SIZE;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if let Some(v) = take_value(a, "--min-size", args, &mut i)? {
            min_size = v
                .parse::<u64>()
                .map_err(|_| cli_err("--min-size must be a whole number of bytes"))?;
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(cli_err(format!(
                "unknown option '{a}' for 'files duplicates'"
            )));
        } else {
            return Err(cli_err(format!(
                "unexpected argument '{a}' for 'files duplicates'"
            )));
        }
        i += 1;
    }
    Ok(Command::FilesDuplicates(DuplicatesArgs { min_size }))
}

/// Which optional flags a scan-style command accepts.
#[derive(Clone, Copy)]
struct Allowed {
    dirty: bool,
    online: bool,
    days: bool,
    limit: bool,
    interval: bool,
}

impl Allowed {
    const NONE: Allowed = Allowed {
        dirty: false,
        online: false,
        days: false,
        limit: false,
        interval: false,
    };
}

/// Shared by `repos`, `status`, `scan`, and `github`.
fn parse_scan_args(
    args: &[String],
    command: &str,
    allowed: Allowed,
) -> Result<ReposArgs, CliError> {
    let mut out = ReposArgs::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--dirty" && allowed.dirty {
            out.dirty_only = true;
        } else if a == "--online" && allowed.online {
            out.online = true;
        } else if let Some(v) = allowed
            .days
            .then(|| take_value(a, "--days", args, &mut i))
            .transpose()?
            .flatten()
        {
            out.days = Some(
                v.parse::<u64>()
                    .ok()
                    .filter(|d| (1..=3650).contains(d))
                    .ok_or_else(|| cli_err("--days must be a whole number from 1 to 3650"))?,
            );
        } else if let Some(v) = allowed
            .limit
            .then(|| take_value(a, "--limit", args, &mut i))
            .transpose()?
            .flatten()
        {
            out.limit = Some(
                v.parse::<usize>()
                    .ok()
                    .filter(|n| (1..=MAX_RECENT_COMMITS).contains(n))
                    .ok_or_else(|| {
                        cli_err(format!(
                            "--limit must be a whole number from 1 to {MAX_RECENT_COMMITS}"
                        ))
                    })?,
            );
        } else if let Some(v) = allowed
            .interval
            .then(|| take_value(a, "--interval", args, &mut i))
            .transpose()?
            .flatten()
        {
            out.interval = Some(
                v.parse::<u64>()
                    .ok()
                    .filter(|m| {
                        (MIN_WATCH_INTERVAL_MINUTES..=MAX_WATCH_INTERVAL_MINUTES).contains(m)
                    })
                    .ok_or_else(|| {
                        cli_err(format!(
                            "--interval must be a whole number from {MIN_WATCH_INTERVAL_MINUTES} to {MAX_WATCH_INTERVAL_MINUTES}"
                        ))
                    })?,
            );
        } else if let Some(v) = take_value(a, "--root", args, &mut i)? {
            if v.is_empty() {
                return Err(cli_err("--root needs a non-empty path"));
            }
            out.roots.push(PathBuf::from(v));
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(cli_err(format!("unknown option '{a}' for '{command}'")));
        } else {
            // A bare path is treated as a root, so `ares repos ~/code` works.
            out.roots.push(PathBuf::from(a));
        }
        i += 1;
    }
    Ok(out)
}

pub fn help_text() -> String {
    format!(
        "ares {version}
Autonomous Runtime and Environment Supervisor

USAGE:
    ares [OPTIONS] <COMMAND>

COMMANDS:
    repos [--dirty] [--root PATH]... [PATH]...
                    List git repositories and their state
    status [--root PATH]... [PATH]...
                    Overview of which repositories need attention
    scan [--root PATH]... [PATH]...
                    Like status, and also record the scan in ares's own database
    watch [--interval MINUTES] [--root PATH]... [PATH]...
                    Loop taking periodic scan snapshots into ares's database
    changes [--since DAYS]
                    Compare recorded scans (last two, or across DAYS)
    history [NAME] [--days N]
                    Show dirty persistence, unpushed commits, and branch history (default 30 days)
    ask [QUESTION] [--model NAME] [--dry-run] [--online] [--alias]
        [--show-rejected] [--root PATH]...
                    Ask a model on this machine (Ollama) about your projects.
                    Only measured facts are sent, and answers are checked
                    against them. --dry-run prints exactly what the model would
                    be sent, and sends nothing. --show-rejected also prints the
                    statements that failed the checks
    stale [--days N] [--root PATH]... [PATH]...
                    List repositories with no commit in N days (default 90)
    recent [--limit N] [--root PATH]... [PATH]...
                    List the newest N commits across local branches (default 3)
    github [--online] [--root PATH]... [PATH]...
                    Show which repositories are on GitHub. Offline by default
                    (local git only); --online adds pull requests, issues,
                    and CI status through your `gh` login
    notifications [--all]
                    Show GitHub notifications grouped by repository (online,
                    through your `gh` login; never marks notifications read)
    index [--root PATH]... [PATH]...
                    Index files under configured roots into ares's database
    files search QUERY [--ext EXT] [--limit N]
                    Search indexed filenames and allowlisted documentation
    files duplicates [--min-size N]
                    Find byte-identical files from the local index
    service print-unit | install [--yes] | uninstall [--yes]
                    Print, install, or remove the systemd user service unit
    config          Show the config file location and effective settings
    help            Show this help
    version         Show the version

OPTIONS:
    --config PATH   Use this config file instead of the default
    --voice NAME    Wording style for reports: {voices} (default: plain)
    -h, --help      Show this help
    -V, --version   Show the version

ares never modifies your repositories or files. `scan`, `watch`, and `index`
write only to ares's own database; `service` touches only ares.service with --yes.
",
        version = env!("CARGO_PKG_VERSION"),
        voices = Voice::names()
    )
}
