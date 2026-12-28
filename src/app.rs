//! Application entry point logic, separated from `main` so it can be tested
//! end to end with in-memory output and a fake environment.
//!
//! Exit codes: 0 success, 1 runtime or configuration error, 2 usage error.

use crate::ai::ask as ai_ask;
use crate::ai::ollama::{Ollama, Settings as OllamaSettings};
use crate::ai::payload;
use crate::attention;
use crate::changes;
use crate::cli::{
    self, AskArgs, ChangesArgs, Command, DuplicatesArgs, Global, HistoryArgs, NoteArgs,
    NotificationsArgs, ReposArgs, SearchArgs, ServiceAction, ServiceArgs,
};
use crate::config::{self, Config};
use crate::discovery;
use crate::facts;
use crate::gh;
use crate::gh::activity::Activity;
use crate::github::RepoRef;
use crate::history;
use crate::index::{self, IndexOptions};
use crate::render::{self, RenderOptions};
use crate::repo::{self, Remote};
use crate::service;
use crate::stale;
use crate::store::Store;
use crate::timefmt;
use crate::voice::Voice;
use crate::watch::{self, Clock};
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
        Command::Today => cmd_today(&inv.global, env, out, err),
        Command::Help => {
            let _ = write!(out, "{}", cli::help_text());
            0
        }
        Command::Version => {
            let _ = writeln!(out, "ares {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Command::Config => cmd_config(&inv.global, env, out, err),
        Command::Repos(r) => cmd_repos(&inv.global, &r, env, out, err),
        Command::Status(r) => cmd_status(&inv.global, &r, env, out, err),
        Command::Scan(r) => cmd_scan(&inv.global, &r, env, out, err),
        Command::Watch(r) => cmd_watch(&inv.global, &r, env, out, err),
        Command::Changes(c) => cmd_changes(&inv.global, &c, env, out, err),
        Command::History(h) => cmd_history(&inv.global, &h, env, out, err),
        Command::Github(r) => cmd_github(&inv.global, &r, env, out, err),
        Command::Notifications(n) => cmd_notifications(&inv.global, &n, env, out, err),
        Command::Stale(r) => cmd_stale(&inv.global, &r, env, out, err),
        Command::Recent(r) => cmd_recent(&inv.global, &r, env, out, err),
        Command::Ask(a) => cmd_ask(&inv.global, &a, env, out, err),
        Command::Note(n) => cmd_note(&inv.global, &n, env, out, err),
        Command::Index(r) => cmd_index(&inv.global, &r, env, out, err),
        Command::FilesSearch(s) => cmd_files_search(&inv.global, &s, env, out, err),
        Command::FilesDuplicates(d) => cmd_files_duplicates(&inv.global, &d, env, out, err),
        Command::Service(s) => cmd_service(&inv.global, &s, env, out, err),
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
fn load_config(global: &Global, env: &Env) -> Result<(Config, Option<PathBuf>, bool), String> {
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

fn abs(p: &Path, cwd: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    }
}

fn resolve_voice(global: &Global, cfg: &Config) -> Result<Voice, String> {
    let name = global.voice.as_deref().unwrap_or(&cfg.ui.voice);
    Voice::from_name(name).ok_or_else(|| {
        format!(
            "unknown voice '{}'. Available voices: {}",
            name,
            Voice::names()
        )
    })
}

fn cmd_config(global: &Global, env: &Env, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let (cfg, path, exists) = match load_config(global, env) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return 1;
        }
    };
    let file = match (&path, exists) {
        (Some(p), true) => p.display().to_string(),
        (Some(p), false) => format!("{} (not found, using defaults)", p.display()),
        (None, _) => "(none, HOME is not set; using defaults)".to_string(),
    };
    let roots = if cfg.scan.roots.is_empty() {
        "(none)".to_string()
    } else {
        cfg.scan
            .roots
            .iter()
            .map(|r| r.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = writeln!(out, "config file:        {file}");
    let _ = writeln!(out, "ui.voice:           {}", cfg.ui.voice);
    let _ = writeln!(out, "ui.animate:         {}", cfg.ui.animate);
    let _ = writeln!(out, "scan.roots:         {roots}");
    let _ = writeln!(out, "scan.max_depth:     {}", cfg.scan.max_depth);
    let _ = writeln!(
        out,
        "scan.exclude_dirs:  {}",
        cfg.scan.exclude_dirs.join(", ")
    );
    let _ = writeln!(out, "git.timeout_secs:   {}", cfg.git.timeout_secs);
    let _ = writeln!(out, "git.max_parallel:   {}", cfg.git.max_parallel);
    let _ = writeln!(out, "stale.days:         {}", cfg.stale.days);
    let accounts = if cfg.github.accounts.is_empty() {
        "(none set)".to_string()
    } else {
        cfg.github.accounts.join(", ")
    };
    let _ = writeln!(out, "github.accounts:    {accounts}");
    let model = if cfg.ai.model.is_empty() {
        "(none chosen)"
    } else {
        cfg.ai.model.as_str()
    };
    let _ = writeln!(out, "ai.model:           {model}");
    let _ = writeln!(out, "ai.ollama_port:     {}", cfg.ai.ollama_port);
    let _ = writeln!(out, "ai.timeout_secs:    {}", cfg.ai.timeout_secs);
    let _ = writeln!(out, "ai.unload_after:    {}", cfg.ai.unload_after);
    let idx_excludes = if cfg.index.exclude_dirs.is_empty() {
        "(none)".to_string()
    } else {
        cfg.index.exclude_dirs.join(", ")
    };
    let _ = writeln!(out, "index.exclude_dirs: {idx_excludes}");
    let _ = writeln!(out, "index.max_hash_bytes: {}", cfg.index.max_hash_bytes);
    let _ = writeln!(out, "index.max_files:    {}", cfg.index.max_files);
    let _ = writeln!(out, "index.timeout_secs: {}", cfg.index.timeout_secs);
    let _ = writeln!(
        out,
        "watch.interval_minutes: {}",
        cfg.watch.interval_minutes
    );
    if cfg.watch.online_every_ignored {
        let _ = writeln!(
            out,
            "watch.online_every: (ignored; ares watch is offline only)"
        );
    }
    0
}

/// Everything gathered by one scan, ready to render.
struct Scan {
    voice: Voice,
    reports: Vec<repo::RepoReport>,
    errors: Vec<(PathBuf, String)>,
}

/// The result of loading config and discovering repositories.
struct Prepared {
    cfg: Config,
    voice: Voice,
    found: discovery::Discovery,
}

/// Load config, resolve the voice and roots.
fn resolve_roots(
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
fn prepare(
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
fn scan(global: &Global, args: &ReposArgs, env: &Env, err: &mut dyn Write) -> Result<Scan, i32> {
    let p = prepare(global, args, env, err)?;
    let reports = repo::inspect_all(&p.found.repos, p.cfg.git_timeout(), p.cfg.git.max_parallel);
    Ok(Scan {
        voice: p.voice,
        reports,
        errors: p.found.errors,
    })
}

fn cmd_today(global: &Global, env: &Env, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let (cfg, path, _) = match load_config(global, env) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return 1;
        }
    };
    if let Err(e) = resolve_voice(global, &cfg) {
        let _ = writeln!(err, "ares: {e}");
        return 2;
    }
    if cfg.scan.roots.is_empty() {
        let where_ = path
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "your config file".to_string());
        let _ = writeln!(out, "No scan roots configured yet.");
        let _ = writeln!(out, "Add roots to {where_}:");
        let _ = writeln!(out);
        let _ = writeln!(out, "  [scan]");
        let _ = writeln!(out, "  roots = [\"~/code\"]");
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Or run `ares repos ~/code`. Use `ares help` for all commands."
        );
        return 0;
    }

    let found = discovery::discover(&cfg.scan.roots, &cfg.scan_options());
    let timeout = cfg.git_timeout();
    let workers = cfg.git.max_parallel;
    let check_accounts = !cfg.github.accounts.is_empty();

    let fused = {
        let progress = StderrProgress::new("Scanning repositories", env.stderr_is_tty);
        let cb = |d: usize, t: usize| progress.update(d, t);
        let res = repo::par_map_progress(
            &found.repos,
            workers,
            |path| {
                let rep = repo::inspect(path, timeout);
                let last = repo::last_commit_time(path, timeout);
                let origin = if check_accounts {
                    let remote = repo::remote_report(path, timeout);
                    repo::origin_of(&remote.remote, &cfg.github.accounts)
                } else {
                    repo::Origin::Unknown
                };
                (rep, last, origin)
            },
            Some(&cb),
        );
        progress.finish();
        res
    };

    let mut reports = Vec::with_capacity(fused.len());
    let mut last_commits = Vec::with_capacity(fused.len());
    let mut origins = Vec::with_capacity(fused.len());
    for (rep, last, origin) in fused {
        reports.push(rep);
        last_commits.push(last);
        origins.push(origin);
    }
    let origin_slice = check_accounts.then_some(origins.as_slice());
    let attn = attention::build(&reports, None, origin_slice);

    let mut repo_notes = std::collections::HashMap::new();
    if let Some(db) = config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        match Store::open_read_only(&db) {
            Ok(Some((store, ver))) if ver >= 3 => match store.load_notes() {
                Ok(all_notes) => {
                    for r in &reports {
                        let key = crate::store::canonical_repo_key(&r.path);
                        if let Some(n) = all_notes.get(&key) {
                            repo_notes.insert(r.path.clone(), n.clone());
                        }
                    }
                }
                Err(e) => {
                    let msg = crate::redact::clean_terminal(&e.to_string(), ' ');
                    let _ = writeln!(err, "ares: warning: could not read notes: {msg}");
                }
            },
            Ok(Some(_)) | Ok(None) => {}
            Err(e) => {
                let msg = crate::redact::clean_terminal(&e.to_string(), ' ');
                let _ = writeln!(err, "ares: warning: could not read notes: {msg}");
            }
        }
    }

    let _ = write!(
        out,
        "{}",
        render::today_styled(
            &reports,
            &last_commits,
            &attn,
            &repo_notes,
            &found.errors,
            env.now_secs,
            env.style(),
        )
    );
    0
}

fn sanitize_note_input(raw: &str) -> Result<String, String> {
    let cleaned = crate::redact::clean_terminal(raw, ' ')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        return Err("note text cannot be empty (use `ares note --clear` to remove it)".to_string());
    }
    let count = cleaned.chars().count();
    if count > crate::store::MAX_NOTE_CHARS {
        return Err(format!(
            "note is too long ({count} characters; maximum is {})",
            crate::store::MAX_NOTE_CHARS
        ));
    }
    Ok(cleaned)
}

fn cmd_note(
    global: &Global,
    args: &NoteArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (cfg, _, _) = match load_config(global, env) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return 1;
        }
    };
    let Some(repo_root) = discovery::find_repo_root(&env.cwd) else {
        let _ = writeln!(
            err,
            "ares: current directory is not inside a git repository."
        );
        return 1;
    };
    let repo_name = crate::redact::clean_terminal(
        &repo_root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| repo_root.display().to_string()),
        '?',
    );
    let db = match config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(err, "ares: cannot locate database: HOME is not set.");
            return 1;
        }
    };

    if args.clear {
        match Store::open_read_only(&db) {
            Ok(Some((store, ver))) if ver >= 3 => match store.get_note(&repo_root) {
                Ok(None) => {
                    let _ = writeln!(out, "No note saved for {repo_name}.");
                    return 0;
                }
                Ok(Some(_)) => {}
                Err(e) => {
                    let _ = writeln!(err, "ares: could not read note: {e}");
                    return 1;
                }
            },
            Ok(Some(_)) | Ok(None) => {
                let _ = writeln!(out, "No note saved for {repo_name}.");
                return 0;
            }
            Err(e) => {
                let _ = writeln!(err, "ares: could not read note: {e}");
                return 1;
            }
        }
        return match Store::open(&db).and_then(|mut s| s.clear_note(&repo_root)) {
            Ok(true) => {
                let _ = writeln!(out, "Cleared note for {repo_name}.");
                0
            }
            Ok(false) => {
                let _ = writeln!(out, "No note saved for {repo_name}.");
                0
            }
            Err(e) => {
                let _ = writeln!(err, "ares: could not clear note: {e}");
                1
            }
        };
    }

    if let Some(raw) = &args.text {
        let note = match sanitize_note_input(raw) {
            Ok(n) => n,
            Err(e) => {
                let _ = writeln!(err, "ares: {e}");
                return 2;
            }
        };
        if let Err(e) =
            Store::open(&db).and_then(|mut s| s.set_note(&repo_root, &note, env.now_secs))
        {
            let _ = writeln!(err, "ares: could not save note: {e}");
            return 1;
        }
        let _ = writeln!(out, "Saved note for {repo_name}.");
        if cfg.scan.roots.is_empty() {
            let _ = writeln!(
                err,
                "ares: note saved, but no scan roots are configured so bare `ares` won't show it yet."
            );
        } else {
            let target_key = crate::store::canonical_repo_key(&repo_root);
            let found = discovery::discover(&cfg.scan.roots, &cfg.scan_options());
            let visible = found
                .repos
                .iter()
                .any(|p| crate::store::canonical_repo_key(p) == target_key);
            if !visible {
                let _ = writeln!(
                    err,
                    "ares: note saved, but bare `ares` won't show it (repository is outside configured scan roots or skipped by discovery)."
                );
            }
        }
        return 0;
    }

    // Show note (strictly read-only, never creates or migrates DB).
    match Store::open_read_only(&db) {
        Ok(Some((store, ver))) if ver >= 3 => match store.get_note(&repo_root) {
            Ok(Some(note)) => {
                let clean = crate::redact::clean_terminal(&note, ' ')
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(crate::store::MAX_NOTE_CHARS)
                    .collect::<String>();
                let _ = writeln!(out, "{clean}");
                0
            }
            Ok(None) => {
                let _ = writeln!(out, "No note saved for {repo_name}.");
                0
            }
            Err(e) => {
                let _ = writeln!(err, "ares: could not read note: {e}");
                1
            }
        },
        Ok(Some(_)) | Ok(None) => {
            let _ = writeln!(out, "No note saved for {repo_name}.");
            0
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not read note: {e}");
            1
        }
    }
}

fn cmd_repos(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let scan = match scan(global, args, env, err) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let opts = RenderOptions {
        voice: scan.voice,
        day: env.now_secs / 86_400,
        dirty_only: args.dirty_only,
    };
    let _ = write!(
        out,
        "{}",
        render::repos_styled(&scan.reports, &scan.errors, &opts, env.style())
    );
    0
}

fn cmd_status(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let scan = match scan(global, args, env, err) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let opts = RenderOptions {
        voice: scan.voice,
        day: env.now_secs / 86_400,
        dirty_only: false,
    };
    let _ = write!(
        out,
        "{}",
        render::status(&scan.reports, &scan.errors, &opts)
    );
    0
}

fn cmd_scan(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let scan = match scan(global, args, env, err) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let opts = RenderOptions {
        voice: scan.voice,
        day: env.now_secs / 86_400,
        dirty_only: false,
    };
    let _ = write!(
        out,
        "{}",
        render::status(&scan.reports, &scan.errors, &opts)
    );

    let db = match config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(err, "ares: cannot record the scan: HOME is not set.");
            return 1;
        }
    };

    let recorded = Store::open(&db).and_then(|mut store| {
        let previous = store.latest_scan()?;
        let record = store.record_scan(env.now_secs, &scan.reports)?;
        Ok((previous, record))
    });
    match recorded {
        Ok((previous, record)) => {
            let _ = writeln!(out);
            let _ = writeln!(
                out,
                "Recorded scan #{} ({}) in {}",
                record.id,
                plural_repos(record.repo_count),
                db.display()
            );
            match previous {
                Some(p) => {
                    let _ = writeln!(
                        out,
                        "Previous scan: {}, {} ({})",
                        plural_repos(p.repo_count),
                        timefmt::ago(env.now_secs, p.started_at),
                        timefmt::format_utc(p.started_at)
                    );
                }
                None => {
                    let _ = writeln!(out, "This is the first recorded scan.");
                }
            }
            0
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not record the scan: {e}");
            1
        }
    }
}

fn plural_repos(n: usize) -> String {
    format!(
        "{} {}",
        n,
        if n == 1 { "repository" } else { "repositories" }
    )
}

fn open_existing_history_store(
    global: &Global,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Option<(Voice, Store)>, i32> {
    let (cfg, _, _) = match load_config(global, env) {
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
    let db = match config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(err, "ares: cannot find the scan history: HOME is not set.");
            return Err(1);
        }
    };

    // Read-only: looking at history must never create a database.
    match Store::open_existing(&db) {
        Ok(Some(s)) => Ok(Some((voice, s))),
        Ok(None) => {
            let _ = writeln!(out, "No scan history yet. Run `ares scan` first.");
            Ok(None)
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not read the scan history: {e}");
            Err(1)
        }
    }
}

fn cmd_changes(
    global: &Global,
    args: &ChangesArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (voice, store) = match open_existing_history_store(global, env, out, err) {
        Ok(Some(v)) => v,
        Ok(None) => return 0,
        Err(code) => return code,
    };

    let pair = match args.since_days {
        None => store.recent_scans(2).map(|scans| {
            if scans.len() < 2 {
                None
            } else {
                Some((scans[1].clone(), scans[0].clone()))
            }
        }),
        Some(days) => {
            let cutoff = env.now_secs.saturating_sub(days.saturating_mul(86_400));
            store.scans_since(cutoff).map(|scans| {
                if scans.len() < 2 {
                    None
                } else {
                    Some((scans[scans.len() - 1].clone(), scans[0].clone()))
                }
            })
        }
    };

    let loaded = pair.and_then(|opt| match opt {
        None => Ok(None),
        Some((older, newer)) => {
            let previous = store.scan_reports(older.id)?;
            let current = store.scan_reports(newer.id)?;
            Ok(Some((older, newer, previous, current)))
        }
    });

    match loaded {
        Err(e) => {
            let _ = writeln!(err, "ares: could not read the scan history: {e}");
            1
        }
        Ok(None) => {
            match args.since_days {
                None => {
                    let _ = writeln!(
                        out,
                        "Only one scan is recorded so far. Run `ares scan` again later to compare."
                    );
                }
                Some(days) => {
                    let _ = writeln!(
                        out,
                        "Fewer than two scans recorded in the last {days} {}. Run `ares scan` again later to compare.",
                        if days == 1 { "day" } else { "days" }
                    );
                }
            }
            0
        }
        Ok(Some((older, newer, previous, current))) => {
            let found = changes::diff(&previous, &current);
            let opts = RenderOptions {
                voice,
                day: env.now_secs / 86_400,
                dirty_only: false,
            };
            let _ = write!(
                out,
                "{}",
                render::changes(&older, &newer, &found, env.now_secs, &opts)
            );
            0
        }
    }
}

fn cmd_history(
    global: &Global,
    args: &HistoryArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (voice, store) = match open_existing_history_store(global, env, out, err) {
        Ok(Some(v)) => v,
        Ok(None) => return 0,
        Err(code) => return code,
    };

    let cutoff = env
        .now_secs
        .saturating_sub(args.days.saturating_mul(86_400));
    let scans = match store.snapshots_since(cutoff) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(err, "ares: could not read the scan history: {e}");
            return 1;
        }
    };
    if scans.len() < 2 {
        let _ = writeln!(
            out,
            "Fewer than two scans recorded in the last {} {}. Run `ares scan` again later to build history.",
            args.days,
            if args.days == 1 { "day" } else { "days" }
        );
        return 0;
    }

    let report = history::summarize(&scans, args.days, env.now_secs);
    let opts = RenderOptions {
        voice,
        day: env.now_secs / 86_400,
        dirty_only: false,
    };
    let _ = write!(
        out,
        "{}",
        render::history(&report, args.name.as_deref(), env.now_secs, &opts)
    );
    0
}

/// Per-request time allowed for one `gh` call.
const GH_TIMEOUT: Duration = Duration::from_secs(20);

/// Ask GitHub about every repository whose `origin` is on github.com.
///
/// The result lines up with `reports`: `None` for repositories that are not
/// on GitHub.
/// Look up GitHub activity for the repositories whose origin is on github.com
/// and for which `include(index)` is true. Others get `None`.
fn warn_ignored_watch_online(cfg: &Config, err: &mut dyn Write) {
    if cfg.watch.online_every_ignored {
        let _ = writeln!(
            err,
            "ares: [watch] online_every is ignored; ares watch is offline only."
        );
    }
}

/// Delayed single-line progress reporter written to process stderr only on a TTY.
struct StderrProgress<'a> {
    label: &'a str,
    started: Instant,
    enabled: bool,
    shown: AtomicBool,
    lock: Mutex<()>,
}

const PROGRESS_DELAY: Duration = Duration::from_millis(150);

impl<'a> StderrProgress<'a> {
    fn new(label: &'a str, enabled: bool) -> StderrProgress<'a> {
        StderrProgress {
            label,
            started: Instant::now(),
            enabled,
            shown: AtomicBool::new(false),
            lock: Mutex::new(()),
        }
    }

    fn update(&self, done: usize, total: usize) {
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

    fn finish(&self) {
        if self.shown.load(Ordering::Relaxed) {
            if let Ok(_guard) = self.lock.lock() {
                let mut w = std::io::stderr();
                let _ = write!(w, "\r\x1b[K");
                let _ = w.flush();
            }
        }
    }
}

fn online_activity(
    p: &Prepared,
    reports: &[repo::RemoteReport],
    env: &Env,
    include: &dyn Fn(usize) -> bool,
    sem: &gh::fetch::Semaphore,
    progress: Option<&(dyn Fn(usize, usize) + Sync)>,
) -> Vec<Option<Result<Activity, String>>> {
    let wanted =
        |i: usize, r: &repo::RemoteReport| matches!(&r.remote, Ok(Remote::GitHub(_))) && include(i);
    let on_github: Vec<(PathBuf, RepoRef)> = reports
        .iter()
        .enumerate()
        .filter_map(|(i, r)| match &r.remote {
            Ok(Remote::GitHub(g)) if wanted(i, r) => Some((r.path.clone(), g.clone())),
            _ => None,
        })
        .collect();
    // What the local clones last saw of origin, so GitHub's tip can be
    // compared with it. Local only: nothing here touches the network.
    let timeout = p.cfg.git_timeout();
    let local = repo::par_map(&on_github, p.cfg.git.max_parallel, |(path, _)| {
        repo::origin_refs(path, timeout).ok()
    });
    let targets: Vec<gh::fetch::Target> = on_github
        .into_iter()
        .zip(local)
        .map(|((_, repo), origin_refs)| gh::fetch::Target { repo, origin_refs })
        .collect();
    let mut fetched = gh::fetch::fetch_all_with_progress(
        sem,
        &env.gh_program,
        &targets,
        GH_TIMEOUT,
        p.cfg.git.max_parallel,
        env.now_secs,
        progress,
    )
    .into_iter();
    reports
        .iter()
        .enumerate()
        .map(|(i, r)| if wanted(i, r) { fetched.next() } else { None })
        .collect()
}

fn watch_cycle(
    cfg: &Config,
    roots: &[PathBuf],
    db: &Path,
    cycle: usize,
    at: u64,
    err: &mut dyn Write,
) -> Result<String, String> {
    let found = discovery::discover(roots, &cfg.scan_options());
    for (path, e) in &found.errors {
        let _ = writeln!(
            err,
            "ares: watch warning: {}: {}",
            watch::sanitize_line(&path.display().to_string()),
            watch::sanitize_line(e)
        );
    }
    let reports = repo::inspect_all(&found.repos, cfg.git_timeout(), cfg.git.max_parallel);
    let record = Store::open(db)
        .and_then(|mut store| store.record_scan(at, &reports))
        .map_err(|e| format!("could not record scan: {e}"))?;

    Ok(format!(
        "cycle {cycle}: recorded scan #{} ({})",
        record.id,
        plural_repos(record.repo_count)
    ))
}

fn cmd_watch(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    watch_with_clock(global, args, env, &mut watch::SystemClock, out, err)
}

pub(crate) fn watch_with_clock<C: Clock>(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    clock: &mut C,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (cfg, _, roots) = match resolve_roots(global, &args.roots, env, err) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let db = match config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(err, "ares: cannot record scans: HOME is not set.");
            return 1;
        }
    };
    warn_ignored_watch_online(&cfg, err);
    let mins = args.interval.unwrap_or(cfg.watch.interval_minutes);
    let interval = Duration::from_secs(mins * 60);
    watch::run_loop(clock, interval, out, err, |cycle, at, cycle_err| {
        watch_cycle(&cfg, &roots, &db, cycle, at, cycle_err)
    });
    0
}

fn cmd_github(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let p = match prepare(global, args, env, err) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let reports = repo::remote_reports(&p.found.repos, p.cfg.git_timeout(), p.cfg.git.max_parallel);

    if !args.online {
        let _ = write!(
            out,
            "{}",
            render::github_styled(&reports, &p.found.errors, env.style())
        );
        return 0;
    }

    let online = {
        let progress = StderrProgress::new("Checking GitHub", env.stderr_is_tty);
        let cb = |d: usize, t: usize| progress.update(d, t);
        let sem =
            gh::fetch::Semaphore::new(p.cfg.git.max_parallel.min(gh::fetch::MAX_NETWORK_WORKERS));
        let res = online_activity(&p, &reports, env, &|_| true, &sem, Some(&cb));
        progress.finish();
        res
    };
    let _ = write!(
        out,
        "{}",
        render::github_online_styled(
            &reports,
            &online,
            &p.found.errors,
            env.now_secs,
            env.style()
        )
    );
    let mut attempted = 0usize;
    let mut failed = 0usize;
    for res in online.iter().flatten() {
        attempted += 1;
        if res.is_err() {
            failed += 1;
        }
    }
    if attempted > 0 && failed == attempted {
        1
    } else {
        0
    }
}

fn cmd_stale(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let p = match prepare(global, args, env, err) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let days = args.days.unwrap_or(p.cfg.stale.days);
    let timeout = p.cfg.git_timeout();
    // Fused single pass per repository instead of two sequential barriers.
    let paired = {
        let progress = StderrProgress::new("Scanning repositories", env.stderr_is_tty);
        let cb = |d: usize, t: usize| progress.update(d, t);
        let res = repo::par_map_progress(
            &p.found.repos,
            p.cfg.git.max_parallel,
            |path| {
                (
                    repo::inspect(path, timeout),
                    repo::last_commit_time(path, timeout),
                )
            },
            Some(&cb),
        );
        progress.finish();
        res
    };
    let report = stale::classify(&paired, env.now_secs, days);
    let opts = RenderOptions {
        voice: p.voice,
        day: env.now_secs / 86_400,
        dirty_only: false,
    };
    let _ = write!(out, "{}", render::stale(&report, &p.found.errors, &opts));
    0
}

const DEFAULT_RECENT_LIMIT: usize = 3;

fn cmd_recent(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let p = match prepare(global, args, env, err) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let limit = args.limit.unwrap_or(DEFAULT_RECENT_LIMIT);
    let reports = repo::recent_reports(
        &p.found.repos,
        p.cfg.git_timeout(),
        p.cfg.git.max_parallel,
        limit,
    );
    let _ = write!(
        out,
        "{}",
        render::recent(&reports, &p.found.errors, env.now_secs)
    );
    0
}

fn cmd_notifications(
    global: &Global,
    args: &NotificationsArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    if let Err(e) = load_config(global, env) {
        let _ = writeln!(err, "ares: {e}");
        return 1;
    }
    match gh::notifications::fetch_notifications(&env.gh_program, args.all, GH_TIMEOUT) {
        Ok(list) => {
            let _ = write!(
                out,
                "{}",
                render::notifications(&list, args.all, env.now_secs)
            );
            0
        }
        Err(e) => {
            let clean_err = crate::redact::clean_terminal(&e, ' ');
            let _ = writeln!(
                err,
                "ares: {}",
                clean_err.split_whitespace().collect::<Vec<_>>().join(" ")
            );
            1
        }
    }
}

fn cmd_ask(
    global: &Global,
    args: &AskArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let scan_args = ReposArgs {
        roots: args.roots.clone(),
        ..ReposArgs::default()
    };
    let p = match prepare(global, &scan_args, env, err) {
        Ok(p) => p,
        Err(code) => return code,
    };

    let model = args.model.clone().unwrap_or_else(|| p.cfg.ai.model.clone());
    let question = args.question.as_deref().unwrap_or("");
    let is_attn = attention::is_attention_question(question);

    let started = Instant::now();
    let timeout = p.cfg.git_timeout();
    let workers = p.cfg.git.max_parallel;

    // Fused single pass per repository; skip `last_commit_time` for attention questions.
    let fused = {
        let progress = StderrProgress::new("Scanning repositories", env.stderr_is_tty);
        let cb = |d: usize, t: usize| progress.update(d, t);
        let res = repo::par_map_progress(
            &p.found.repos,
            workers,
            |path| {
                let rep = repo::inspect(path, timeout);
                let last = if is_attn {
                    Ok(None)
                } else {
                    repo::last_commit_time(path, timeout)
                };
                let remote = repo::remote_report(path, timeout);
                (rep, last, remote)
            },
            Some(&cb),
        );
        progress.finish();
        res
    };
    let mut reports = Vec::with_capacity(fused.len());
    let mut paired = Vec::with_capacity(fused.len());
    let mut remotes = Vec::with_capacity(fused.len());
    for (rep, last, remote) in fused {
        paired.push((rep.clone(), last));
        reports.push(rep);
        remotes.push(remote);
    }
    let stale_report = stale::classify(&paired, env.now_secs, p.cfg.stale.days);
    let scanned = started.elapsed();

    let origins: Vec<repo::Origin> = remotes
        .iter()
        .map(|r| repo::origin_of(&r.remote, &p.cfg.github.accounts))
        .collect();
    if p.cfg.github.accounts.is_empty()
        && remotes
            .iter()
            .any(|r| matches!(&r.remote, Ok(Remote::GitHub(_))))
    {
        let _ = writeln!(
            err,
            "ares: tip: list your GitHub accounts under [github] accounts in the config file, so clones of other people's projects are not reported as neglected."
        );
    }

    // Run GitHub activity and notifications concurrently under a shared network cap.
    let (online, unread_notifications) = if args.online {
        let progress = StderrProgress::new("Checking GitHub", env.stderr_is_tty);
        let cb = |d: usize, t: usize| progress.update(d, t);
        let sem =
            gh::fetch::Semaphore::new(p.cfg.git.max_parallel.min(gh::fetch::MAX_NETWORK_WORKERS));
        let (act, notif) = std::thread::scope(|scope| {
            let notif_handle = scope.spawn(|| {
                let _permit = sem.acquire();
                gh::notifications::fetch_notifications(&env.gh_program, false, GH_TIMEOUT)
                    .ok()
                    .map(|l| l.items.iter().filter(|n| n.unread).count())
            });
            let act = online_activity(
                &p,
                &remotes,
                env,
                &|i| origins[i] != repo::Origin::Other,
                &sem,
                Some(&cb),
            );
            let notif = notif_handle.join().expect("notifications worker panicked");
            (act, notif)
        });
        progress.finish();
        (Some(act), notif)
    } else {
        (None, None)
    };

    let github = started.elapsed() - scanned;

    let attn_report = attention::build(&reports, online.as_deref(), Some(&origins));
    let opts = payload::Options { alias: args.alias };
    let (facts, payload) = if is_attn {
        let f = attn_report.to_facts(reports.len(), unread_notifications);
        let p = payload::build_attention(question, &f, &opts);
        (f, p)
    } else {
        let dirty_days = config::data_path_from(
            env.xdg_data_home.as_deref(),
            env.home.as_deref().and_then(Path::to_str),
        )
        .and_then(|db| Store::open_existing(&db).ok().flatten())
        .and_then(|store| store.snapshots_since(0).ok())
        .map(|scans| history::dirty_days_for(&reports, &scans, env.now_secs));

        let f = facts::build_full(
            &reports,
            &stale_report,
            online.as_deref(),
            Some(&origins),
            unread_notifications,
            dirty_days.as_deref(),
        );
        let p = payload::build(question, &f, &opts);
        (f, p)
    };

    if args.dry_run {
        print_dry_run(args, &facts, &payload, out);
        return 0;
    }

    let style = env.style();
    if is_attn && !args.explain {
        let _ = write!(out, "{}", attention::render_styled(&attn_report, style));
        let _ = out.flush();
        return 0;
    }

    if is_attn {
        // Print and flush the ranked list immediately before waiting on Ollama.
        let _ = write!(out, "{}", attention::render_styled(&attn_report, style));
        let _ = out.flush();
    }

    if model.is_empty() {
        let _ = writeln!(err, "ares: no model is chosen.");
        let _ = writeln!(
            err,
            "Set `model` under [ai] in the config file, or pass --model NAME."
        );
        let _ = writeln!(
            err,
            "`ollama list` shows the models installed on this machine."
        );
        if !is_attn {
            let _ = write!(out, "{}", ai_ask::render_facts(&facts));
        }
        return 1;
    }

    let ollama = match Ollama::new(OllamaSettings {
        model,
        port: p.cfg.ai.ollama_port,
        timeout: Duration::from_secs(p.cfg.ai.timeout_secs),
        unload_after: p.cfg.ai.unload_after,
    }) {
        Ok(o) => o,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            if !is_attn {
                let _ = write!(out, "{}", ai_ask::render_facts(&facts));
            }
            return 1;
        }
    };
    let _ = writeln!(
        err,
        "ares: facts ready in {:.1}s (local scan {:.1}s, GitHub {:.1}s)",
        started.elapsed().as_secs_f64(),
        scanned.as_secs_f64(),
        github.as_secs_f64()
    );
    let _ = writeln!(
        err,
        "ares: asking {} on this machine (waits up to {} seconds)...",
        ollama.model(),
        p.cfg.ai.timeout_secs
    );
    // Each statement is shown the moment it has been verified, while the
    // model is still writing the rest.
    let typing = if env.stdout_is_tty && p.cfg.ui.animate {
        Some(TYPING_DELAY)
    } else {
        None
    };
    let mut header_printed = false;
    let summary_header = format!(
        "\n{}\n",
        style.paint(
            &format!(
                "AI summary ({} via local Ollama; checked against measured facts):",
                ollama.model()
            ),
            crate::style::Role::Dim
        )
    );
    let asked = Instant::now();
    let result = ai_ask::ask_with(
        &payload.text,
        &facts,
        args.alias,
        args.show_rejected,
        &ollama,
        &mut |c| {
            if let Some(line) = ai_ask::render_statement(c, &facts, args.alias) {
                if is_attn && !header_printed {
                    let _ = out.write_all(summary_header.as_bytes());
                    header_printed = true;
                }
                type_out(out, &line, typing);
            }
        },
    );
    let _ = writeln!(
        err,
        "ares: the model took {:.1}s.",
        asked.elapsed().as_secs_f64()
    );
    match result {
        Ok(ai_ask::Asked {
            outcome: ai_ask::Outcome::Answered { shown, rejected },
            streamed,
            cut_off,
        }) => {
            if cut_off {
                let _ = writeln!(
                    err,
                    "ares: the model's answer was cut off; only its finished statements are shown."
                );
            }
            if is_attn && !header_printed {
                let _ = out.write_all(summary_header.as_bytes());
            }
            let tail = ai_ask::render_tail(
                &shown,
                streamed,
                &rejected,
                &facts,
                args.alias,
                ollama.model(),
            );
            type_out(out, &tail, typing);
            0
        }
        Ok(ai_ask::Asked {
            outcome: ai_ask::Outcome::Unusable { reason, rejected },
            ..
        }) => {
            let _ = writeln!(err, "ares: the model's answer could not be used: {reason}.");
            if !rejected.is_empty() {
                let _ = write!(
                    err,
                    "{}",
                    ai_ask::render_rejections(&rejected, &facts, args.alias)
                );
            }
            if is_attn {
                let _ = writeln!(err, "ares: ranked attention list was shown above.");
            } else {
                let _ = writeln!(err, "ares: showing the measured facts instead.");
                let _ = write!(out, "{}", ai_ask::render_facts(&facts));
            }
            0
        }
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            let _ = writeln!(
                err,
                "Without a model, `ares status` and `ares stale` show the same measured facts."
            );
            if !is_attn {
                let _ = write!(out, "{}", ai_ask::render_facts(&facts));
            }
            1
        }
    }
}

/// Delay between characters of a typed answer.
const TYPING_DELAY: Duration = Duration::from_millis(6);

/// Write `text`, one character at a time with a short pause when `delay` is
/// set, so an answer looks like it is being written. Flushes as it goes so
/// each piece appears at once.
fn type_out(out: &mut dyn Write, text: &str, delay: Option<Duration>) {
    match delay {
        None => {
            let _ = out.write_all(text.as_bytes());
        }
        Some(d) => {
            let mut buf = [0u8; 4];
            for ch in text.chars() {
                let _ = out.write_all(ch.encode_utf8(&mut buf).as_bytes());
                let _ = out.flush();
                std::thread::sleep(d);
            }
        }
    }
    let _ = out.flush();
}

fn print_dry_run(
    args: &AskArgs,
    facts: &facts::Facts,
    payload: &payload::Payload,
    out: &mut dyn Write,
) {
    let _ = writeln!(
        out,
        "Dry run: nothing was sent anywhere. Below is exactly what a model would receive."
    );
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Facts:             {} included, {} left out",
        payload.included, payload.omitted
    );
    let _ = writeln!(
        out,
        "Size:              {} bytes, about {} tokens (an estimate)",
        payload.bytes(),
        payload.estimated_tokens()
    );
    let _ = writeln!(
        out,
        "Repository names:  {}",
        if args.alias {
            "replaced with R1, R2, ..."
        } else {
            "real names"
        }
    );
    let _ = writeln!(
        out,
        "GitHub data:       {}",
        if args.online {
            "included (fetched through gh)"
        } else {
            "not included (add --online to include it)"
        }
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "----- payload begins -----");
    let _ = write!(out, "{}", payload.text);
    let _ = writeln!(out, "----- payload ends -----");

    if args.alias && !facts.names.is_empty() {
        const SHOWN: usize = 50;
        let _ = writeln!(out);
        let _ = writeln!(
            out,
            "Alias key (this stays on your machine and is never part of the payload):"
        );
        for (i, name) in facts.names.iter().take(SHOWN).enumerate() {
            let _ = writeln!(out, "  R{} = {}", i + 1, name);
        }
        if facts.names.len() > SHOWN {
            let _ = writeln!(out, "  ... and {} more", facts.names.len() - SHOWN);
        }
    }
}

fn cmd_index(
    global: &Global,
    args: &ReposArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let (cfg, _voice, roots) = match resolve_roots(global, &args.roots, env, err) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let db = match config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(err, "ares: cannot record the index: HOME is not set.");
            return 1;
        }
    };

    let mut excludes = cfg.scan.exclude_dirs.clone();
    excludes.extend(cfg.index.exclude_dirs.iter().cloned());
    let opts = IndexOptions {
        exclude_dirs: excludes,
        max_hash_bytes: cfg.index.max_hash_bytes,
        max_files: cfg.index.max_files,
        timeout: Duration::from_secs(cfg.index.timeout_secs),
        now_secs: env.now_secs,
    };

    let result =
        Store::open(&db).and_then(|mut store| index::index_roots(&mut store, &roots, &opts));
    match result {
        Ok(report) => {
            let _ = write!(out, "{}", render::index(&report));
            0
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not index files: {e}");
            1
        }
    }
}

fn open_existing_index(
    global: &Global,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Option<Store>, i32> {
    if let Err(e) = load_config(global, env) {
        let _ = writeln!(err, "ares: {e}");
        return Err(1);
    }
    let db = match config::data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(err, "ares: cannot find the file index: HOME is not set.");
            return Err(1);
        }
    };
    let store = match Store::open_existing(&db) {
        Ok(Some(s)) => s,
        Ok(None) => {
            let _ = writeln!(out, "No file index yet. Run `ares index` first.");
            return Ok(None);
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not read the file index: {e}");
            return Err(1);
        }
    };
    match store.has_file_index() {
        Ok(true) => Ok(Some(store)),
        Ok(false) => {
            let _ = writeln!(out, "No file index yet. Run `ares index` first.");
            Ok(None)
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not read the file index: {e}");
            Err(1)
        }
    }
}

fn cmd_files_search(
    global: &Global,
    args: &SearchArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let store = match open_existing_index(global, env, out, err) {
        Ok(Some(s)) => s,
        Ok(None) => return 0,
        Err(code) => return code,
    };
    match store.search_files(&args.query, args.ext.as_deref(), args.limit) {
        Ok(hits) => {
            let _ = write!(out, "{}", render::file_search(&args.query, &hits));
            0
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not search the file index: {e}");
            1
        }
    }
}

fn cmd_files_duplicates(
    global: &Global,
    args: &DuplicatesArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let store = match open_existing_index(global, env, out, err) {
        Ok(Some(s)) => s,
        Ok(None) => return 0,
        Err(code) => return code,
    };
    match index::find_duplicates(&store, args.min_size) {
        Ok(report) => {
            let _ = write!(out, "{}", render::file_duplicates(&report));
            0
        }
        Err(e) => {
            let _ = writeln!(err, "ares: could not check duplicates: {e}");
            1
        }
    }
}

fn cmd_service(
    global: &Global,
    args: &ServiceArgs,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let unit_path = match service::unit_path_from(
        env.xdg_config_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None if args.action != ServiceAction::PrintUnit => {
            let _ = writeln!(
                err,
                "ares: cannot locate systemd user unit path: HOME is not set."
            );
            return 1;
        }
        None => PathBuf::new(),
    };

    if args.action == ServiceAction::Uninstall {
        return match service::uninstall_unit(&unit_path, args.yes, out) {
            Ok(true) => 0,
            Ok(false) => 2,
            Err(e) => {
                let _ = writeln!(err, "ares: {e}");
                1
            }
        };
    }

    let (cfg, _, _) = match load_config(global, env) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return 1;
        }
    };
    let data_dir = match service::data_dir_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    ) {
        Some(p) => p,
        None => {
            let _ = writeln!(
                err,
                "ares: cannot locate ARES data directory: HOME is not set."
            );
            return 1;
        }
    };
    warn_ignored_watch_online(&cfg, err);
    let spec = service::UnitSpec {
        exe_path: env::current_exe().unwrap_or_else(|_| PathBuf::from("ares")),
        config_path: global.config_path.as_ref().map(|p| abs(p, &env.cwd)),
        data_dir,
    };
    let unit = match service::render_unit(&spec) {
        Ok(u) => u,
        Err(e) => {
            let _ = writeln!(err, "ares: {e}");
            return 1;
        }
    };

    match args.action {
        ServiceAction::PrintUnit => {
            let _ = write!(out, "{unit}");
            0
        }
        ServiceAction::Install => match service::install_unit(&unit_path, &unit, args.yes, out) {
            Ok(true) => 0,
            Ok(false) => 2,
            Err(e) => {
                let _ = writeln!(err, "ares: {e}");
                1
            }
        },
        ServiceAction::Uninstall => 1,
    }
}
