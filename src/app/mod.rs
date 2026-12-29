//! Application entry point logic, separated from `main` so it can be tested
//! end to end with in-memory output and a fake environment.
//!
//! Exit codes: 0 success, 1 runtime or configuration error, 2 usage error.

mod ask;
mod files;
mod github;
mod history;
mod key;
mod repos;
mod service;
mod today;
mod watch;

#[cfg(test)]
pub(crate) use self::watch::watch_with_clock;

use crate::cli::{self, Command, Global, ReposArgs};
use crate::config::{self, Config};
use crate::discovery;
use crate::repo;
use crate::voice::Voice;
use std::env;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Everything ARES reads from the process environment.
#[derive(Debug, Clone)]
pub struct Env {
    pub home: Option<PathBuf>,
    pub xdg_config_home: Option<String>,
    pub xdg_data_home: Option<String>,
    pub cwd: PathBuf,
    pub now_secs: u64,
    /// The GitHub CLI program. Always `gh` in real use; tests substitute a fake.
    pub gh_program: PathBuf,
    /// Desktop notification program. Always `notify-send` in real use; tests substitute a fake.
    pub notify_program: PathBuf,
    /// HTTP client used for opt-in Groq routing. Always `curl` in real use; tests substitute a fake.
    pub curl_program: PathBuf,
    /// Keyring helper used by `ares key` and `ares ask --groq`. Always `secret-tool` in real use.
    pub secret_tool_program: PathBuf,
    /// Value of `GROQ_API_KEY`, if set (never printed or logged).
    pub groq_api_key: Option<String>,
    /// Whether standard input is a terminal (used for hidden key prompts).
    pub stdin_is_tty: bool,
    /// Whether standard output is a terminal, where colors, Unicode symbols,
    /// and typing animations may be used.
    pub stdout_is_tty: bool,
    /// Whether standard error is a terminal, where live progress may be shown.
    pub stderr_is_tty: bool,
    /// Whether `NO_COLOR` is set to a non-empty value (disables color only).
    pub no_color: bool,
    /// Whether `TERM` is `"dumb"`.
    pub term_is_dumb: bool,
    /// Whether the active locale supports UTF-8.
    pub utf8_locale: bool,
}

impl Env {
    pub fn from_process() -> Env {
        Env {
            home: env::var_os("HOME").map(PathBuf::from),
            xdg_config_home: env::var("XDG_CONFIG_HOME").ok(),
            xdg_data_home: env::var("XDG_DATA_HOME").ok(),
            cwd: env::current_dir().unwrap_or_else(|_| PathBuf::from("/")),
            stdout_is_tty: std::io::IsTerminal::is_terminal(&std::io::stdout()),
            stderr_is_tty: std::io::IsTerminal::is_terminal(&std::io::stderr()),
            no_color: env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()),
            term_is_dumb: env::var("TERM").is_ok_and(|t| t == "dumb"),
            utf8_locale: crate::style::env_is_utf8(),
            gh_program: PathBuf::from("gh"),
            notify_program: PathBuf::from("notify-send"),
            curl_program: PathBuf::from("curl"),
            secret_tool_program: PathBuf::from("secret-tool"),
            groq_api_key: env::var("GROQ_API_KEY").ok(),
            stdin_is_tty: std::io::IsTerminal::is_terminal(&std::io::stdin()),
            now_secs: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        }
    }

    pub fn style(&self) -> crate::style::Style {
        crate::style::Style::from_flags(
            self.stdout_is_tty,
            self.no_color,
            self.term_is_dumb,
            self.utf8_locale,
        )
    }
}

pub fn run(args: &[String], env: &Env, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let inv = match cli::parse(args) {
        Ok(i) => i,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            let _ = writeln!(err, "Try 'ares --help'.");
            return 2;
        }
    };

    match inv.command {
        Command::Today => today::cmd_today(&inv.global, env, out, err),
        Command::Help => {
            let _ = write!(out, "{}", cli::help_text());
            0
        }
        Command::Version => {
            let _ = writeln!(out, "ares {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Command::Config => repos::cmd_config(&inv.global, env, out, err),
        Command::Repos(r) => repos::cmd_repos(&inv.global, &r, env, out, err),
        Command::Status(r) => repos::cmd_status(&inv.global, &r, env, out, err),
        Command::Scan(r) => repos::cmd_scan(&inv.global, &r, env, out, err),
        Command::Watch(r) => watch::cmd_watch(&inv.global, &r, env, out, err),
        Command::Changes(c) => history::cmd_changes(&inv.global, &c, env, out, err),
        Command::History(h) => history::cmd_history(&inv.global, &h, env, out, err),
        Command::Github(r) => github::cmd_github(&inv.global, &r, env, out, err),
        Command::Notifications(n) => github::cmd_notifications(&inv.global, &n, env, out, err),
        Command::Stale(r) => repos::cmd_stale(&inv.global, &r, env, out, err),
        Command::Recent(r) => repos::cmd_recent(&inv.global, &r, env, out, err),
        Command::Ask(a) => ask::cmd_ask(&inv.global, &a, env, out, err),
        Command::Note(n) => today::cmd_note(&inv.global, &n, env, out, err),
        Command::Park(p) => today::cmd_park(&inv.global, &p, true, env, out, err),
        Command::Unpark(p) => today::cmd_park(&inv.global, &p, false, env, out, err),
        Command::Index(r) => files::cmd_index(&inv.global, &r, env, out, err),
        Command::FilesSearch(s) => files::cmd_files_search(&inv.global, &s, env, out, err),
        Command::FilesDuplicates(d) => files::cmd_files_duplicates(&inv.global, &d, env, out, err),
        Command::Service(s) => service::cmd_service(&inv.global, &s, env, out, err),
        Command::Alerts(a) => watch::cmd_alerts(&inv.global, a, env, out, err),
        Command::Key(k) => key::cmd_key(&k, env, out, err),
        Command::Completions(shell) => {
            let _ = write!(out, "{}", cli::completions(shell));
            0
        }
        Command::Man => {
            let _ = write!(out, "{}", cli::man_page());
            0
        }
    }
}

/// Load config, honoring an explicit `--config` (which must exist) or the
/// default location (which may be absent, giving defaults).
pub(super) fn load_config(
    global: &Global,
    env: &Env,
) -> Result<(Config, Option<PathBuf>, bool), String> {
    let (path, explicit) = match &global.config_path {
        Some(p) => (Some(abs(p, &env.cwd)), true),
        None => (
            config::config_path_from(
                env.xdg_config_home.as_deref(),
                env.home.as_deref().and_then(Path::to_str),
            ),
            false,
        ),
    };
    match path {
        None => Ok((Config::default(), None, false)),
        Some(p) => {
            let exists = p.exists();
            if explicit && !exists {
                return Err(format!("config file not found: {}", p.display()));
            }
            let cfg =
                Config::load(&p, env.home.as_deref()).map_err(|e| format!("config error: {e}"))?;
            Ok((cfg, Some(p), exists))
        }
    }
}

pub(super) fn abs(p: &Path, cwd: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    }
}

pub(super) fn resolve_voice(global: &Global, cfg: &Config) -> Result<Voice, String> {
    let name = global.voice.as_deref().unwrap_or(&cfg.ui.voice);
    Voice::from_name(name).ok_or_else(|| {
        format!(
            "unknown voice '{}'. Available voices: {}",
            name,
            Voice::names()
        )
    })
}

/// Everything gathered by one scan, ready to render.
pub(super) struct Scan {
    voice: Voice,
    reports: Vec<repo::RepoReport>,
    errors: Vec<(PathBuf, String)>,
}

/// The result of loading config and discovering repositories.
pub(super) struct Prepared {
    cfg: Config,
    voice: Voice,
    found: discovery::Discovery,
}

/// Load config, resolve the voice and roots.
pub(super) fn resolve_roots(
    global: &Global,
    cli_roots: &[PathBuf],
    env: &Env,
    err: &mut dyn Write,
) -> Result<(Config, Voice, Vec<PathBuf>), i32> {
    let (cfg, path, _) = match load_config(global, env) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return Err(1);
        }
    };
    let voice = match resolve_voice(global, &cfg) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return Err(2);
        }
    };

    let roots: Vec<PathBuf> = if cli_roots.is_empty() {
        cfg.scan.roots.clone()
    } else {
        cli_roots.iter().map(|r| abs(r, &env.cwd)).collect()
    };
    if roots.is_empty() {
        let _ = writeln!(err, "ares: no scan roots configured.");
        let _ = writeln!(err, "Pass a directory, for example: ares repos ~/code");
        let where_ = path
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "your config file".to_string());
        let _ = writeln!(err, "Or add roots to {where_}:");
        let _ = writeln!(err);
        let _ = writeln!(err, "[scan]");
        let _ = writeln!(err, "roots = [\"~/code\"]");
        return Err(2);
    }

    Ok((cfg, voice, roots))
}

/// Load config, resolve the voice and roots, and discover repositories.
/// On failure, writes the message to `err` and returns the exit code.
pub(super) fn prepare(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    err: &mut dyn Write,
) -> Result<Prepared, i32> {
    let (cfg, voice, roots) = resolve_roots(global, &args.roots, env, err)?;
    let found = discovery::discover(&roots, &cfg.scan_options());
    Ok(Prepared { cfg, voice, found })
}

/// Discover and inspect the working-tree state of every repository.
pub(super) fn scan(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    err: &mut dyn Write,
) -> Result<Scan, i32> {
    let p = prepare(global, args, env, err)?;
    let reports = repo::inspect_all(&p.found.repos, p.cfg.git_timeout(), p.cfg.git.max_parallel);
    Ok(Scan {
        voice: p.voice,
        reports,
        errors: p.found.errors,
    })
}

pub(super) fn load_parked_set(env: &Env, err: &mut dyn Write) -> std::collections::HashSet<String> {
    let Some(db) = config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) else {
        return std::collections::HashSet::new();
    };
    match crate::store::Store::open_read_only(&db) {
        Ok(Some((store, ver))) if ver >= 5 => store.load_parked().unwrap_or_else(|e| {
            let msg = crate::redact::clean_terminal(&e.to_string(), ' ');
            let _ = writeln!(err, "ares: warning: could not read parked list: {msg}");
            std::collections::HashSet::new()
        }),
        Ok(Some(_)) | Ok(None) => std::collections::HashSet::new(),
        Err(e) => {
            let msg = crate::redact::clean_terminal(&e.to_string(), ' ');
            let _ = writeln!(err, "ares: warning: could not read parked list: {msg}");
            std::collections::HashSet::new()
        }
    }
}

/// Load a single repository's saved note strictly read-only (never creates or
/// migrates the database).
pub(super) fn load_note_for_repo(
    env: &Env,
    repo_path: &Path,
    err: &mut dyn Write,
) -> Option<crate::store::RepoNote> {
    let db = config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    )?;
    match crate::store::Store::open_read_only(&db) {
        Ok(Some((store, ver))) if ver >= 3 => {
            let key = crate::store::canonical_repo_key(repo_path);
            store
                .load_notes()
                .ok()
                .and_then(|map| map.get(&key).cloned())
        }
        Ok(Some(_)) | Ok(None) => None,
        Err(e) => {
            let msg = crate::redact::clean_terminal(&e.to_string(), ' ');
            let _ = writeln!(err, "ares: warning: could not read notes: {msg}");
            None
        }
    }
}

pub(super) fn shell_quote(s: &str) -> String {
    let safe = !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./=:@+".contains(&b));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

pub(super) fn plural_repos(n: usize) -> String {
    format!(
        "{} {}",
        n,
        if n == 1 { "repository" } else { "repositories" }
    )
}

/// Per-request time allowed for one `gh` call.
pub(super) const GH_TIMEOUT: Duration = Duration::from_secs(20);

pub(super) fn warn_ignored_watch_online(cfg: &Config, err: &mut dyn Write) {
    if cfg.watch.online_every_ignored {
        let _ = writeln!(
            err,
            "ares: [watch] online_every is ignored; ares watch is offline only."
        );
    }
}

/// Delayed single-line progress reporter written to process stderr only on a TTY.
pub(super) struct StderrProgress<'a> {
    label: &'a str,
    started: Instant,
    enabled: bool,
    shown: AtomicBool,
    lock: Mutex<()>,
}

const PROGRESS_DELAY: Duration = Duration::from_millis(150);

impl<'a> StderrProgress<'a> {
    pub(super) fn new(label: &'a str, enabled: bool) -> StderrProgress<'a> {
        StderrProgress {
            label,
            started: Instant::now(),
            enabled,
            shown: AtomicBool::new(false),
            lock: Mutex::new(()),
        }
    }

    pub(super) fn update(&self, done: usize, total: usize) {
        if !self.enabled || total <= 1 {
            return;
        }
        if done < total && self.started.elapsed() < PROGRESS_DELAY {
            return;
        }
        if let Ok(_guard) = self.lock.lock() {
            self.shown.store(true, Ordering::Relaxed);
            let mut w = std::io::stderr();
            let _ = write!(w, "\r{} {done}/{total}", self.label);
            let _ = w.flush();
        }
    }

    pub(super) fn finish(&self) {
        if self.shown.load(Ordering::Relaxed) {
            if let Ok(_guard) = self.lock.lock() {
                let mut w = std::io::stderr();
                let _ = write!(w, "\r\x1b[K");
                let _ = w.flush();
            }
        }
    }
}
