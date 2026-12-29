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
    Today,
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
    Note(NoteArgs),
    Park(ParkArgs),
    Unpark(ParkArgs),
    Index(ReposArgs),
    FilesSearch(SearchArgs),
    FilesDuplicates(DuplicatesArgs),
    Service(ServiceArgs),
    Alerts(AlertsAction),
    Key(KeyAction),
    Completions(Shell),
    Man,
}

/// Supported shells for `ares completions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
}

impl Shell {
    pub fn from_name(s: &str) -> Option<Shell> {
        match s {
            "bash" => Some(Shell::Bash),
            "zsh" => Some(Shell::Zsh),
            "fish" => Some(Shell::Fish),
            _ => None,
        }
    }
}

/// Subcommand of `ares key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyAction {
    Set { name: String },
    Status,
    Remove { name: String },
}

/// Subcommand of `ares alerts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertsAction {
    Test,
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

/// Arguments of `ares park` and `ares unpark`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParkArgs {
    /// Optional repository selector (name, unique prefix, full/relative path, or trailing path).
    pub repo: Option<String>,
}

/// Arguments of `ares note`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoteArgs {
    /// Optional repository name (or unique prefix) from discovered scan roots.
    pub repo: Option<String>,
    /// Note text to save, replacing any earlier note.
    pub text: Option<String>,
    /// Remove the saved note for the selected repository.
    pub clear: bool,
}

/// Arguments of `ares ask`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AskArgs {
    /// The question. `None` asks the default question.
    pub question: Option<String>,
    /// Show status for one repository directly from code (no model call unless `--explain`).
    pub repo: Option<String>,
    /// Show exactly what a model would receive, and send nothing.
    pub dry_run: bool,
    /// Include GitHub facts (this queries GitHub through `gh`).
    pub online: bool,
    /// Replace repository names with `R1`, `R2`, ... in the payload.
    pub alias: bool,
    /// Ollama model to use instead of `[ai] model` from the config file
    /// (or Groq model instead of `[ai] groq_model` when `--groq` is set).
    pub model: Option<String>,
    /// Route non-shortcut questions via Groq instead of local Ollama.
    pub groq: bool,
    /// Ask local Ollama to word the ranked attention list (attention questions
    /// skip Ollama by default).
    pub explain: bool,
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
    "note",
    "park",
    "unpark",
    "index",
    "files",
    "service",
    "alerts",
    "key",
    "completions",
    "man",
    "config",
    "help",
    "version",
];

#[derive(Clone, Copy)]
struct FlagSpec {
    short: Option<char>,
    flag: &'static str,
    arg: Option<&'static str>,
    description: &'static str,
}

#[derive(Clone, Copy)]
struct SubcommandSpec {
    name: &'static str,
    flags: &'static [FlagSpec],
    description: &'static str,
}

#[derive(Clone, Copy)]
struct CommandSpec {
    name: &'static str,
    synopsis: &'static str,
    summary: &'static str,
    flags: &'static [FlagSpec],
    subcommands: &'static [SubcommandSpec],
}

const fn flag(
    flag: &'static str,
    arg: Option<&'static str>,
    description: &'static str,
) -> FlagSpec {
    FlagSpec {
        short: None,
        flag,
        arg,
        description,
    }
}

const F_DIRTY: FlagSpec = flag(
    "--dirty",
    None,
    "Only list repositories with uncommitted changes (plus unreadable ones)",
);
const F_ROOT: FlagSpec = flag(
    "--root",
    Some("PATH"),
    "Directory to scan instead of configured roots (repeatable)",
);
const F_INTERVAL: FlagSpec = flag(
    "--interval",
    Some("MINUTES"),
    "Minutes between watch scan cycles (5 to 1440, default 30)",
);
const F_SINCE: FlagSpec = flag(
    "--since",
    Some("DAYS"),
    "Compare the newest scan with the oldest scan within DAYS (1 to 3650)",
);
const F_DAYS_HISTORY: FlagSpec = flag(
    "--days",
    Some("N"),
    "Look back N days (1 to 3650, default 30)",
);
const F_DAYS_STALE: FlagSpec = flag(
    "--days",
    Some("N"),
    "Quiet threshold in days (1 to 3650, default 90)",
);
const F_ONLINE_GH: FlagSpec = flag("--online", None, "Query GitHub via your logged-in `gh` CLI");
const F_ALL: FlagSpec = flag(
    "--all",
    None,
    "Include read notifications as well as unread ones",
);
const F_LIMIT_RECENT: FlagSpec = flag(
    "--limit",
    Some("N"),
    "Maximum commits shown per repository (1 to 50, default 3)",
);
const F_MODEL: FlagSpec = flag(
    "--model",
    Some("NAME"),
    "Model to use instead of [ai] model (or [ai] groq_model with --groq)",
);
const F_GROQ: FlagSpec = flag(
    "--groq",
    None,
    "Use Groq over HTTPS for intent routing (opt-in; --explain stays local)",
);
const F_DRY_RUN: FlagSpec = flag(
    "--dry-run",
    None,
    "Print the exact model payload and send nothing",
);
const F_ALIAS: FlagSpec = flag(
    "--alias",
    None,
    "Replace repository names with R1, R2, ... in the payload",
);
const F_EXPLAIN: FlagSpec = flag(
    "--explain",
    None,
    "Ask local Ollama to word the ranked attention list (skipped by default)",
);
const F_SHOW_REJECTED: FlagSpec = flag(
    "--show-rejected",
    None,
    "Also print statements rejected by fact verification",
);
const F_REPO: FlagSpec = FlagSpec {
    short: Some('r'),
    flag: "--repo",
    arg: Some("NAME"),
    description: "Select a discovered repository by name or unique prefix (case-insensitive)",
};
const F_CLEAR: FlagSpec = flag(
    "--clear",
    None,
    "Remove the saved note for the selected repository",
);
const F_EXT: FlagSpec = flag(
    "--ext",
    Some("EXT"),
    "Filter search results to file extension EXT",
);
const F_LIMIT_SEARCH: FlagSpec = flag(
    "--limit",
    Some("N"),
    "Maximum search hits returned (1 to 1000, default 50)",
);
const F_MIN_SIZE: FlagSpec = flag(
    "--min-size",
    Some("N"),
    "Minimum file size in bytes for duplicate checks (default 1)",
);
const F_YES: FlagSpec = flag(
    "--yes",
    None,
    "Confirm writing or removing the systemd user unit file",
);

const FILES_SUBCOMMANDS: &[SubcommandSpec] = &[
    SubcommandSpec {
        name: "search",
        flags: &[F_EXT, F_LIMIT_SEARCH],
        description: "Search indexed filenames and allowlisted documentation excerpts",
    },
    SubcommandSpec {
        name: "duplicates",
        flags: &[F_MIN_SIZE],
        description: "Find byte-identical files from the local index",
    },
];

const SERVICE_SUBCOMMANDS: &[SubcommandSpec] = &[
    SubcommandSpec {
        name: "print-unit",
        flags: &[],
        description: "Print the hardened systemd user service unit",
    },
    SubcommandSpec {
        name: "install",
        flags: &[F_YES],
        description: "Write ~/.config/systemd/user/ares.service (requires --yes)",
    },
    SubcommandSpec {
        name: "uninstall",
        flags: &[F_YES],
        description: "Remove ~/.config/systemd/user/ares.service (requires --yes)",
    },
];

const ALERTS_SUBCOMMANDS: &[SubcommandSpec] = &[SubcommandSpec {
    name: "test",
    flags: &[],
    description: "Send a sample desktop notification using notify-send",
}];

const KEY_SUBCOMMANDS: &[SubcommandSpec] = &[
    SubcommandSpec {
        name: "set",
        flags: &[],
        description: "Store an API key in the system keyring via secret-tool (currently: groq)",
    },
    SubcommandSpec {
        name: "status",
        flags: &[],
        description:
            "Show whether a Groq key is configured and where it comes from (never prints it)",
    },
    SubcommandSpec {
        name: "remove",
        flags: &[],
        description: "Remove a stored key from the system keyring (currently: groq)",
    },
];

const COMPLETIONS_SUBCOMMANDS: &[SubcommandSpec] = &[
    SubcommandSpec {
        name: "bash",
        flags: &[],
        description: "Print Bash completion script",
    },
    SubcommandSpec {
        name: "zsh",
        flags: &[],
        description: "Print Zsh completion script",
    },
    SubcommandSpec {
        name: "fish",
        flags: &[],
        description: "Print Fish completion script",
    },
];

const SPECS: &[CommandSpec] = &[
    CommandSpec {
        name: "repos",
        synopsis: "[--dirty] [--root PATH]... [PATH]...",
        summary: "List git repositories and their state",
        flags: &[F_DIRTY, F_ROOT],
        subcommands: &[],
    },
    CommandSpec {
        name: "status",
        synopsis: "[--root PATH]... [PATH]...",
        summary: "Overview of which repositories need attention",
        flags: &[F_ROOT],
        subcommands: &[],
    },
    CommandSpec {
        name: "scan",
        synopsis: "[--root PATH]... [PATH]...",
        summary: "Like status, and also record the scan in ares's own database",
        flags: &[F_ROOT],
        subcommands: &[],
    },
    CommandSpec {
        name: "watch",
        synopsis: "[--interval MINUTES] [--root PATH]... [PATH]...",
        summary: "Loop taking periodic offline scan snapshots into ares's database (no network, no LLM)",
        flags: &[F_INTERVAL, F_ROOT],
        subcommands: &[],
    },
    CommandSpec {
        name: "changes",
        synopsis: "[--since DAYS]",
        summary: "Compare recorded scans (last two, or oldest vs newest across DAYS)",
        flags: &[F_SINCE],
        subcommands: &[],
    },
    CommandSpec {
        name: "history",
        synopsis: "[NAME] [--days N]",
        summary: "Show dirty persistence, unpushed commits, and branch history (default 30 days)",
        flags: &[F_DAYS_HISTORY],
        subcommands: &[],
    },
    CommandSpec {
        name: "github",
        synopsis: "[--online] [--root PATH]... [PATH]...",
        summary: "Show which repositories are on GitHub. Offline by default (local git only); --online adds pull requests, issues, and CI status through your `gh` login",
        flags: &[F_ONLINE_GH, F_ROOT],
        subcommands: &[],
    },
    CommandSpec {
        name: "notifications",
        synopsis: "[--all]",
        summary: "Show GitHub notifications grouped by repository (online via `gh`; read-only)",
        flags: &[F_ALL],
        subcommands: &[],
    },
    CommandSpec {
        name: "stale",
        synopsis: "[--days N] [--root PATH]... [PATH]...",
        summary: "List repositories with no commit in N days (default 90)",
        flags: &[F_DAYS_STALE, F_ROOT],
        subcommands: &[],
    },
    CommandSpec {
        name: "recent",
        synopsis: "[--limit N] [--root PATH]... [PATH]...",
        summary: "List the newest N commits across local branches (default 3)",
        flags: &[F_LIMIT_RECENT, F_ROOT],
        subcommands: &[],
    },
    CommandSpec {
        name: "ask",
        synopsis: "[QUESTION] [-r|--repo NAME] [--groq] [--model NAME] [--explain] [--dry-run] [--online] [--alias] [--show-rejected] [--root PATH]...",
        summary: "Answer attention or neglected questions instantly, show one repo with --repo (no model), or route other questions via local Ollama (or --groq) so code computes every answer. --dry-run prints the exact prompt and sends nothing",
        flags: &[F_REPO, F_GROQ, F_MODEL, F_EXPLAIN, F_DRY_RUN, F_ONLINE_GH, F_ALIAS, F_SHOW_REJECTED, F_ROOT],
        subcommands: &[],
    },
    CommandSpec {
        name: "note",
        synopsis: "[-r|--repo NAME] [TEXT | --clear]",
        summary: "Show, save, or clear a next-step note for the current repository or one matched by --repo NAME (case-insensitive, unique prefix). Stored in ares's database, never in the repo or sent to AI/GitHub",
        flags: &[F_REPO, F_CLEAR],
        subcommands: &[],
    },
    CommandSpec {
        name: "park",
        synopsis: "[-r|--repo NAME]",
        summary: "Mark a repository as deliberately on hold so it is never called stale or neglected (conflicts, uncommitted, and unpushed work still show)",
        flags: &[F_REPO],
        subcommands: &[],
    },
    CommandSpec {
        name: "unpark",
        synopsis: "[-r|--repo NAME]",
        summary: "Remove the parked marker from a repository",
        flags: &[F_REPO],
        subcommands: &[],
    },
    CommandSpec {
        name: "index",
        synopsis: "[--root PATH]... [PATH]...",
        summary: "Index files under configured roots into ares's database",
        flags: &[F_ROOT],
        subcommands: &[],
    },
    CommandSpec {
        name: "files",
        synopsis: "search QUERY [--ext EXT] [--limit N] | duplicates [--min-size N]",
        summary: "Search indexed filenames/docs or find byte-identical duplicate files",
        flags: &[],
        subcommands: FILES_SUBCOMMANDS,
    },
    CommandSpec {
        name: "service",
        synopsis: "print-unit | install [--yes] | uninstall [--yes]",
        summary: "Print, install, or remove the systemd user service unit",
        flags: &[],
        subcommands: SERVICE_SUBCOMMANDS,
    },
    CommandSpec {
        name: "alerts",
        synopsis: "test",
        summary: "Send a sample desktop notification via notify-send",
        flags: &[],
        subcommands: ALERTS_SUBCOMMANDS,
    },
    CommandSpec {
        name: "key",
        synopsis: "set groq | status | remove groq",
        summary: "Manage optional API keys in the system keyring via secret-tool (never prints keys)",
        flags: &[],
        subcommands: KEY_SUBCOMMANDS,
    },
    CommandSpec {
        name: "completions",
        synopsis: "bash | zsh | fish",
        summary: "Print a shell completion script to stdout (never installs anything)",
        flags: &[],
        subcommands: COMPLETIONS_SUBCOMMANDS,
    },
    CommandSpec {
        name: "man",
        synopsis: "",
        summary: "Print the ares(1) manual page in roff format",
        flags: &[],
        subcommands: &[],
    },
    CommandSpec {
        name: "config",
        synopsis: "",
        summary: "Show the config file location and effective settings",
        flags: &[],
        subcommands: &[],
    },
    CommandSpec {
        name: "help",
        synopsis: "",
        summary: "Show this help",
        flags: &[],
        subcommands: &[],
    },
    CommandSpec {
        name: "version",
        synopsis: "",
        summary: "Show the version",
        flags: &[],
        subcommands: &[],
    },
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
        Command::Today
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
            "note" => Command::Note(parse_note(&rest[1..])?),
            "park" => Command::Park(parse_park(&rest[1..], "park")?),
            "unpark" => Command::Unpark(parse_park(&rest[1..], "unpark")?),
            "index" => Command::Index(parse_scan_args(&rest[1..], "index", Allowed::NONE)?),
            "files" => parse_files(&rest[1..])?,
            "service" => parse_service(&rest[1..])?,
            "alerts" => Command::Alerts(parse_alerts(&rest[1..])?),
            "key" => Command::Key(parse_key(&rest[1..])?),
            "completions" => Command::Completions(parse_completions(&rest[1..])?),
            "man" => {
                if rest.len() > 1 {
                    return Err(cli_err("'man' takes no arguments"));
                }
                Command::Man
            }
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

fn parse_park(args: &[String], cmd: &str) -> Result<ParkArgs, CliError> {
    let mut out = ParkArgs::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if let Some(v) =
            take_value(a, "--repo", args, &mut i)?.or(take_value(a, "-r", args, &mut i)?)
        {
            if v.trim().is_empty() {
                return Err(cli_err("--repo needs a non-empty name"));
            }
            if out.repo.is_some() {
                return Err(cli_err("--repo may only be given once"));
            }
            out.repo = Some(v);
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(cli_err(format!("unknown option '{a}' for '{cmd}'")));
        } else {
            return Err(cli_err(format!(
                "unexpected argument '{a}' for '{cmd}' (use --repo NAME to choose a repository)"
            )));
        }
        i += 1;
    }
    Ok(out)
}

fn parse_note(args: &[String]) -> Result<NoteArgs, CliError> {
    let mut out = NoteArgs::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--clear" {
            out.clear = true;
        } else if let Some(v) =
            take_value(a, "--repo", args, &mut i)?.or(take_value(a, "-r", args, &mut i)?)
        {
            if v.trim().is_empty() {
                return Err(cli_err("--repo needs a non-empty name"));
            }
            if out.repo.is_some() {
                return Err(cli_err("--repo may only be given once"));
            }
            out.repo = Some(v);
        } else if a.starts_with('-') && a.len() > 1 {
            return Err(cli_err(format!("unknown option '{a}' for 'note'")));
        } else if out.text.is_some() {
            return Err(cli_err(
                "note takes a single text argument; put it in quotes",
            ));
        } else {
            out.text = Some(a.to_string());
        }
        i += 1;
    }
    if out.clear && out.text.is_some() {
        return Err(cli_err("--clear cannot be combined with note text"));
    }
    Ok(out)
}

fn parse_ask(args: &[String]) -> Result<AskArgs, CliError> {
    let mut out = AskArgs::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--dry-run" {
            out.dry_run = true;
        } else if a == "--groq" {
            out.groq = true;
        } else if a == "--online" {
            out.online = true;
        } else if a == "--alias" {
            out.alias = true;
        } else if a == "--explain" {
            out.explain = true;
        } else if a == "--show-rejected" {
            out.show_rejected = true;
        } else if let Some(v) =
            take_value(a, "--repo", args, &mut i)?.or(take_value(a, "-r", args, &mut i)?)
        {
            if v.trim().is_empty() {
                return Err(cli_err("--repo needs a non-empty name"));
            }
            if out.repo.is_some() {
                return Err(cli_err("--repo may only be given once"));
            }
            out.repo = Some(v);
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

fn parse_completions(args: &[String]) -> Result<Shell, CliError> {
    let Some(shell) = args.first() else {
        return Err(cli_err(
            "'completions' needs a shell name: 'bash', 'zsh', or 'fish'",
        ));
    };
    if args.len() > 1 {
        return Err(cli_err("'completions' takes a single shell name"));
    }
    Shell::from_name(shell).ok_or_else(|| {
        cli_err(format!(
            "unknown shell '{shell}'. Supported: bash, zsh, fish"
        ))
    })
}

fn parse_key(args: &[String]) -> Result<KeyAction, CliError> {
    let Some(sub) = args.first() else {
        return Err(cli_err(
            "'key' needs a subcommand: 'set groq', 'status', or 'remove groq'",
        ));
    };
    match sub.as_str() {
        "status" => {
            if args.len() > 1 {
                return Err(cli_err(format!(
                    "unexpected argument '{}' for 'key status'",
                    args[1]
                )));
            }
            Ok(KeyAction::Status)
        }
        "set" | "remove" => {
            let Some(name) = args.get(1) else {
                return Err(cli_err(format!("'key {sub}' needs a key name: 'groq'")));
            };
            if name != "groq" {
                return Err(cli_err(format!(
                    "unknown key name '{name}'. Supported keys: groq"
                )));
            }
            if args.len() > 2 {
                return Err(cli_err(format!(
                    "unexpected argument '{}' for 'key {sub}'",
                    args[2]
                )));
            }
            if sub == "set" {
                Ok(KeyAction::Set { name: name.clone() })
            } else {
                Ok(KeyAction::Remove { name: name.clone() })
            }
        }
        other => Err(cli_err(format!(
            "unknown 'key' subcommand '{other}'. Available subcommands: set, status, remove"
        ))),
    }
}

fn parse_alerts(args: &[String]) -> Result<AlertsAction, CliError> {
    let Some(sub) = args.first() else {
        return Err(cli_err("'alerts' needs a subcommand: 'test'"));
    };
    if sub != "test" {
        return Err(cli_err(format!(
            "unknown 'alerts' subcommand '{sub}'. Available subcommands: test"
        )));
    }
    if args.len() > 1 {
        return Err(cli_err(format!(
            "unexpected argument '{}' for 'alerts test'",
            args[1]
        )));
    }
    Ok(AlertsAction::Test)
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

/// Shared by `repos`, `status`, `scan`, `watch`, `stale`, `recent`, `github`, and `index`.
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
    let mut cmds = String::new();
    for spec in SPECS {
        let usage = if spec.synopsis.is_empty() {
            spec.name.to_string()
        } else {
            format!("{} {}", spec.name, spec.synopsis)
        };
        if usage.len() <= 14 {
            cmds.push_str(&format!("    {usage:<14}  {}\n", spec.summary));
        } else {
            cmds.push_str(&format!(
                "    {usage}\n                    {}\n",
                spec.summary
            ));
        }
    }

    format!(
        "ares {version}
Autonomous Runtime and Environment Supervisor

USAGE:
    ares [OPTIONS] <COMMAND>

COMMANDS:
{cmds}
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

/// Generate shell completion script for `shell` from [`SPECS`]. Printing only.
pub fn completions(shell: Shell) -> String {
    let top_commands = SPECS.iter().map(|s| s.name).collect::<Vec<_>>().join(" ");
    let global_flags = "--config --voice -h --help -V --version";
    let voices = Voice::ALL
        .iter()
        .map(|v| v.name())
        .collect::<Vec<_>>()
        .join(" ");

    match shell {
        Shell::Bash => render_bash_completions(&top_commands, global_flags, &voices),
        Shell::Zsh => render_zsh_completions(&voices),
        Shell::Fish => render_fish_completions(&top_commands),
    }
}

fn join_flags(flags: &[FlagSpec]) -> String {
    let mut out = Vec::new();
    for f in flags {
        if let Some(s) = f.short {
            out.push(format!("-{s}"));
        }
        out.push(f.flag.to_string());
    }
    out.join(" ")
}

fn render_bash_completions(top_commands: &str, global_flags: &str, voices: &str) -> String {
    let mut cases = String::new();
    for spec in SPECS {
        if !spec.subcommands.is_empty() {
            let subs = spec
                .subcommands
                .iter()
                .map(|s| s.name)
                .collect::<Vec<_>>()
                .join(" ");
            cases.push_str(&format!(
                "        {})\n            if [[ -z \"$sub\" ]]; then\n                COMPREPLY=( $(compgen -W \"{subs}\" -- \"$cur\") )\n                return 0\n            fi\n            case \"$sub\" in\n",
                spec.name
            ));
            for sub in spec.subcommands {
                let sf = join_flags(sub.flags);
                cases.push_str(&format!(
                    "                {}) COMPREPLY=( $(compgen -W \"{sf}\" -- \"$cur\") ) ;;\n",
                    sub.name
                ));
            }
            cases.push_str("            esac\n            return 0\n            ;;\n");
        } else if !spec.flags.is_empty() {
            let cf = join_flags(spec.flags);
            cases.push_str(&format!(
                "        {})\n            COMPREPLY=( $(compgen -W \"{cf}\" -- \"$cur\") )\n            return 0\n            ;;\n",
                spec.name
            ));
        }
    }

    format!(
        "# Bash completions for ares\n\
_ares_complete() {{\n\
    local cur prev cmd sub\n\
    cur=\"${{COMP_WORDS[COMP_CWORD]}}\"\n\
    prev=\"${{COMP_WORDS[COMP_CWORD-1]}}\"\n\
    case \"$prev\" in\n\
        --voice)\n\
            COMPREPLY=( $(compgen -W \"{voices}\" -- \"$cur\") )\n\
            return 0\n\
            ;;\n\
        --config)\n\
            COMPREPLY=( $(compgen -f -- \"$cur\") )\n\
            return 0\n\
            ;;\n\
        --root)\n\
            COMPREPLY=( $(compgen -d -- \"$cur\") )\n\
            return 0\n\
            ;;\n\
    esac\n\
\n\
    local i=1\n\
    while [[ $i -lt $COMP_CWORD ]]; do\n\
        local w=\"${{COMP_WORDS[$i]}}\"\n\
        case \"$w\" in\n\
            --config|--voice)\n\
                i=$((i + 2))\n\
                continue\n\
                ;;\n\
            --config=*|--voice=*|-h|--help|-V|--version)\n\
                ;;\n\
            -*)\n\
                ;;\n\
            *)\n\
                if [[ -z \"$cmd\" ]]; then\n\
                    cmd=\"$w\"\n\
                elif [[ -z \"$sub\" ]]; then\n\
                    sub=\"$w\"\n\
                fi\n\
                ;;\n\
        esac\n\
        i=$((i + 1))\n\
    done\n\
\n\
    if [[ -z \"$cmd\" ]]; then\n\
        COMPREPLY=( $(compgen -W \"{top_commands} {global_flags}\" -- \"$cur\") )\n\
        return 0\n\
    fi\n\
\n\
    case \"$cmd\" in\n\
{cases}\
    esac\n\
}}\n\
complete -F _ares_complete ares\n"
    )
}

fn render_zsh_completions(voices: &str) -> String {
    let mut cmd_list = String::new();
    let mut sub_cases = String::new();
    for spec in SPECS {
        let escaped_summary = spec.summary.replace('\'', "'\\''");
        cmd_list.push_str(&format!("        '{}:{}'\n", spec.name, escaped_summary));
        if !spec.subcommands.is_empty() {
            sub_cases.push_str(&format!("        ({})\n", spec.name));
            sub_cases.push_str("            local -a subcmds=(\n");
            for sub in spec.subcommands {
                let desc = sub.description.replace('\'', "'\\''");
                sub_cases.push_str(&format!("                '{}:{}'\n", sub.name, desc));
            }
            sub_cases.push_str("            )\n");
            sub_cases.push_str("            if (( CURRENT == 2 )); then\n");
            sub_cases.push_str("                _describe -t subcommands 'subcommand' subcmds\n");
            sub_cases.push_str("            else\n");
            sub_cases.push_str("                case $words[2] in\n");
            for sub in spec.subcommands {
                sub_cases.push_str(&format!("                    ({})\n", sub.name));
                sub_cases.push_str("                        _arguments \\\n");
                for f in sub.flags {
                    let arg_part = f.arg.map(|a| format!(":{a}: ")).unwrap_or_default();
                    let desc = f.description.replace('\'', "'\\''");
                    sub_cases.push_str(&format!(
                        "                            '{}[{}]{}' \\\n",
                        f.flag, desc, arg_part
                    ));
                }
                sub_cases.push_str("                        ;;\n");
            }
            sub_cases.push_str("                esac\n");
            sub_cases.push_str("            fi\n            ;;\n");
        } else if !spec.flags.is_empty() {
            sub_cases.push_str(&format!(
                "        ({})\n            _arguments \\\n",
                spec.name
            ));
            for f in spec.flags {
                let arg_part = match (f.flag, f.arg) {
                    (_, Some("PATH")) => ":path:_files -/",
                    ("--repo", Some(_)) => ":repo: ",
                    (_, Some(a)) => return_arg_placeholder(a),
                    (_, None) => "",
                };
                let desc = f.description.replace('\'', "'\\''");
                if let Some(s) = f.short {
                    sub_cases.push_str(&format!(
                        "                '(-{s} {})'{{-{s},{}}}'[{desc}]{arg_part}' \\\n",
                        f.flag, f.flag
                    ));
                } else {
                    sub_cases.push_str(&format!(
                        "                '{}[{}]{}' \\\n",
                        f.flag, desc, arg_part
                    ));
                }
            }
            sub_cases.push_str("            ;;\n");
        }
    }

    format!(
        "#compdef ares\n\n\
_ares() {{\n\
    local -a commands=(\n\
{cmd_list}\
    )\n\
    _arguments -C \\\n\
        '--config[Use this config file instead of the default]:path:_files' \\\n\
        '--voice[Wording style for reports]:voice:({voices})' \\\n\
        '(-h --help)'{{-h,--help}}'[Show this help]' \\\n\
        '(-V --version)'{{-V,--version}}'[Show the version]' \\\n\
        '1:command:->cmd' \\\n\
        '*::arg:->args'\n\
\n\
    case $state in\n\
        (cmd)\n\
            _describe -t commands 'ares command' commands\n\
            ;;\n\
        (args)\n\
            case $words[1] in\n\
{sub_cases}\
            esac\n\
            ;;\n\
    esac\n\
}}\n\
\n\
_ares \"$@\"\n"
    )
}

fn return_arg_placeholder(arg: &str) -> &'static str {
    match arg {
        "MINUTES" => ":minutes: ",
        "DAYS" => ":days: ",
        "N" => ":number: ",
        "NAME" => ":model: ",
        "EXT" => ":ext: ",
        _ => ":value: ",
    }
}

fn render_fish_completions(top_commands: &str) -> String {
    let mut out = format!(
        "# Fish completions for ares\n\
complete -c ares -l config -d 'Use this config file instead of the default' -r -F\n\
complete -c ares -l voice -d 'Wording style for reports' -r -a '{}'\n\
complete -c ares -s h -l help -d 'Show this help'\n\
complete -c ares -s V -l version -d 'Show the version'\n\n",
        Voice::ALL
            .iter()
            .map(|v| v.name())
            .collect::<Vec<_>>()
            .join(" ")
    );

    for spec in SPECS {
        let desc = spec.summary.replace('\'', "\\'");
        out.push_str(&format!(
            "complete -c ares -f -n 'not __fish_seen_subcommand_from {top_commands}' -a '{}' -d '{desc}'\n",
            spec.name
        ));
        for sub in spec.subcommands {
            let sdesc = sub.description.replace('\'', "\\'");
            let all_subs = spec
                .subcommands
                .iter()
                .map(|s| s.name)
                .collect::<Vec<_>>()
                .join(" ");
            out.push_str(&format!(
                "complete -c ares -f -n '__fish_seen_subcommand_from {}; and not __fish_seen_subcommand_from {all_subs}' -a '{}' -d '{sdesc}'\n",
                spec.name, sub.name
            ));
            for f in sub.flags {
                let lname = f.flag.trim_start_matches('-');
                let fdesc = f.description.replace('\'', "\\'");
                let req = if f.arg.is_some() { " -r" } else { "" };
                out.push_str(&format!(
                    "complete -c ares -n '__fish_seen_subcommand_from {}; and __fish_seen_subcommand_from {}' -l {lname}{req} -d '{fdesc}'\n",
                    spec.name, sub.name
                ));
            }
        }
        for f in spec.flags {
            let lname = f.flag.trim_start_matches('-');
            let fdesc = f.description.replace('\'', "\\'");
            let req = match f.arg {
                Some("PATH") => " -r -a '(__fish_complete_directories)'",
                Some(_) => " -r",
                None => "",
            };
            let short_opt = f.short.map(|s| format!(" -s {s}")).unwrap_or_default();
            out.push_str(&format!(
                "complete -c ares -n '__fish_seen_subcommand_from {}'{short_opt} -l {lname}{req} -d '{fdesc}'\n",
                spec.name
            ));
        }
    }
    out
}

/// Generate the `ares(1)` manual page in roff format from [`SPECS`].
pub fn man_page() -> String {
    let mut out = format!(
        ".TH ARES 1 \"\" \"ares {}\" \"User Commands\"\n\
.SH NAME\n\
ares \\- Autonomous Runtime and Environment Supervisor\n\
.SH SYNOPSIS\n\
.B ares\n\
[\\fIOPTIONS\\fR] <\\fICOMMAND\\fR> [\\fIARGS\\fR]\n\
.SH DESCRIPTION\n\
ARES inspects local git repositories, stores deterministic scan history and\n\
an optional file index in its own SQLite database, queries GitHub through your\n\
existing \\fBgh\\fR login only when asked, and optionally summarizes measured\n\
facts through a local Ollama model.\n\
.SH GLOBAL OPTIONS\n\
.TP\n\
.B \\-\\-config PATH\n\
Use this config file instead of the default ($XDG_CONFIG_HOME/ares/config.toml\n\
or ~/.config/ares/config.toml).\n\
.TP\n\
.B \\-\\-voice NAME\n\
Wording style for reports: {} (default: plain).\n\
.TP\n\
.B \\-h, \\-\\-help\n\
Show command help and exit.\n\
.TP\n\
.B \\-V, \\-\\-version\n\
Show the version and exit.\n\
.SH COMMANDS\n",
        env!("CARGO_PKG_VERSION"),
        Voice::names()
    );

    for spec in SPECS {
        let synopsis = if spec.synopsis.is_empty() {
            spec.name.to_string()
        } else {
            format!("{} {}", spec.name, spec.synopsis.replace("--", "\\-\\-"))
        };
        let summary = spec.summary.replace("--", "\\-\\-");
        out.push_str(&format!(".TP\n.B ares {synopsis}\n{summary}\n"));
        for f in spec.flags {
            let arg = f.arg.map(|a| format!(" {a}")).unwrap_or_default();
            let flag = match f.short {
                Some(s) => format!("\\-{s}, {}", f.flag.replace("--", "\\-\\-")),
                None => f.flag.replace("--", "\\-\\-"),
            };
            out.push_str(&format!(
                ".RS\n.TP\n.B {flag}{arg}\n{}\n.RE\n",
                f.description.replace("--", "\\-\\-")
            ));
        }
        for sub in spec.subcommands {
            out.push_str(&format!(
                ".RS\n.TP\n.B {} {}\n{}\n",
                spec.name,
                sub.name,
                sub.description.replace("--", "\\-\\-")
            ));
            for f in sub.flags {
                let arg = f.arg.map(|a| format!(" {a}")).unwrap_or_default();
                let flag = f.flag.replace("--", "\\-\\-");
                out.push_str(&format!(
                    ".TP\n.B {flag}{arg}\n{}\n",
                    f.description.replace("--", "\\-\\-")
                ));
            }
            out.push_str(".RE\n");
        }
    }

    out.push_str(
        ".SH FILES\n\
.TP\n\
.I ~/.config/ares/config.toml\n\
Default configuration file ($XDG_CONFIG_HOME/ares/config.toml when set).\n\
.TP\n\
.I ~/.local/share/ares/ares.db\n\
ARES SQLite database ($XDG_DATA_HOME/ares/ares.db when set).\n\
.TP\n\
.I ~/.config/systemd/user/ares.service\n\
Systemd user unit managed only by explicit \\fBares service install \\-\\-yes\\fR or \\fBuninstall \\-\\-yes\\fR.\n\
.SH EXIT STATUS\n\
.TP\n\
.B 0\n\
Success.\n\
.TP\n\
.B 1\n\
Runtime or configuration error.\n\
.TP\n\
.B 2\n\
Usage or confirmation error.\n",
    );
    out
}
