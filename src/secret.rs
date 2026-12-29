//! API key validation, keyring access (`secret-tool`), and safe key-file
//! loading for optional Groq routing.
//!
//! Lookup order:
//! 1. `GROQ_API_KEY` environment variable (if non-empty)
//! 2. System keyring via `secret-tool lookup service ares key groq`
//! 3. Key file `$XDG_CONFIG_HOME/ares/groq_key` (default `~/.config/ares/groq_key`)
//!
//! Every source passes through [`validate_and_normalize_key`]. Keys are never
//! placed in command arguments, error messages, logs, or `--dry-run` output.

use crate::proc::{self, ProcError};
use crate::redact::{clean_terminal, redact};
use std::cell::UnsafeCell;
use std::fs::OpenOptions;
use std::io::{self, BufRead, Read, Write};
use std::mem::MaybeUninit;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Timeout applied to every `secret-tool` invocation so a locked keyring
/// cannot hang indefinitely.
pub const SECRET_TOOL_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum key size accepted from stdin or a key file.
const MAX_KEY_BYTES: usize = 4096;

/// Most output kept from `secret-tool`.
const MAX_OUTPUT_BYTES: usize = 8192;

pub const SECRET_TOOL_MISSING_MSG: &str =
    "secret-tool is not installed. Install it on Ubuntu/Debian with: sudo apt install libsecret-tools";

const KEYRING_SERVICE: &str = "ares";
const KEYRING_KEY: &str = "groq";
const KEYRING_LABEL: &str = "ARES Groq API key";

/// Where a resolved key came from (never holds the key itself).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    Env,
    Keyring,
    File(PathBuf),
}

impl KeySource {
    pub fn label(&self) -> String {
        match self {
            KeySource::Env => "GROQ_API_KEY environment variable".to_string(),
            KeySource::Keyring => "system keyring (secret-tool)".to_string(),
            KeySource::File(p) => format!(
                "key file ({})",
                clean_terminal(&p.display().to_string(), '?')
            ),
        }
    }
}

/// Strip trailing `\r`/`\n` and validate that the key is safe to pass inside
/// `curl -K -` config on stdin (non-empty printable ASCII, no `"`, `\`, or
/// control characters). Never embeds the key in the returned error message.
pub fn validate_and_normalize_key(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return Err("API key is empty");
    }
    if trimmed.len() > MAX_KEY_BYTES {
        return Err("API key is too long");
    }
    if trimmed
        .bytes()
        .any(|b| !b.is_ascii_graphic() || b == b'"' || b == b'\\')
    {
        return Err("API key contains invalid characters (whitespace, quotes, backslashes, or control characters)");
    }
    Ok(trimmed.to_string())
}

/// Compute the default key file path from XDG/HOME without inspecting disk.
pub fn key_file_path(xdg_config_home: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    crate::config::config_path_from(xdg_config_home, home)
        .and_then(|p| p.parent().map(|dir| dir.join("groq_key")))
}

/// State of the on-disk key file (never contains key bytes in error text).
#[derive(Debug, PartialEq, Eq)]
pub enum FileKeyState {
    Missing,
    Valid(String),
    Unsafe(String),
}

/// Open and validate a key file safely: refuses symlinks, non-regular files,
/// files readable/writable/executable by group or others (`mode & 0o077 != 0`),
/// oversized files, and invalid key contents.
pub fn read_key_file(path: &Path) -> FileKeyState {
    let sym = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return FileKeyState::Missing,
        Err(e) => return FileKeyState::Unsafe(format!("cannot inspect key file: {e}")),
    };
    if sym.file_type().is_symlink() {
        return FileKeyState::Unsafe("key file is a symlink".to_string());
    }
    if !sym.file_type().is_file() {
        return FileKeyState::Unsafe("key file is not a regular file".to_string());
    }
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(f) => f,
        Err(e) => return FileKeyState::Unsafe(format!("cannot open key file: {e}")),
    };
    let meta = match file.metadata() {
        Ok(m) => m,
        Err(e) => return FileKeyState::Unsafe(format!("cannot stat key file: {e}")),
    };
    if !meta.file_type().is_file() {
        return FileKeyState::Unsafe("key file is not a regular file".to_string());
    }
    if meta.permissions().mode() & 0o077 != 0 {
        return FileKeyState::Unsafe(
            "key file permissions allow group or others access (run chmod 600)".to_string(),
        );
    }
    let mut buf = Vec::new();
    if let Err(e) = file.take((MAX_KEY_BYTES + 1) as u64).read_to_end(&mut buf) {
        return FileKeyState::Unsafe(format!("cannot read key file: {e}"));
    }
    if buf.len() > MAX_KEY_BYTES {
        return FileKeyState::Unsafe("key file is too large".to_string());
    }
    let text = match String::from_utf8(buf) {
        Ok(s) => s,
        Err(_) => return FileKeyState::Unsafe("key file is not valid UTF-8".to_string()),
    };
    match validate_and_normalize_key(&text) {
        Ok(k) => FileKeyState::Valid(k),
        Err(reason) => FileKeyState::Unsafe(format!("key file rejected: {reason}")),
    }
}

/// Result of querying `secret-tool lookup`.
#[derive(Debug, PartialEq, Eq)]
pub enum KeyringLookup {
    Found(String),
    NotFound,
    MissingTool,
    Error(String),
}

fn format_stderr(bytes: &[u8]) -> String {
    let raw = String::from_utf8_lossy(bytes);
    let cleaned = clean_terminal(&redact(&raw), ' ');
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Look up the Groq API key in the system keyring.
pub fn keyring_lookup(program: &Path, timeout: Duration) -> KeyringLookup {
    let mut cmd = Command::new(program);
    cmd.args(["lookup", "service", KEYRING_SERVICE, "key", KEYRING_KEY]);
    match proc::run_capture(cmd, timeout, MAX_OUTPUT_BYTES) {
        Ok(cap) => {
            if !cap.status.success() {
                if cap.stdout.is_empty() && cap.stderr.is_empty() {
                    return KeyringLookup::NotFound;
                }
                let msg = format_stderr(&cap.stderr);
                if msg.is_empty() {
                    return KeyringLookup::NotFound;
                }
                return KeyringLookup::Error(format!("secret-tool lookup failed: {msg}"));
            }
            if cap.stdout.is_empty() {
                return KeyringLookup::NotFound;
            }
            let raw = match String::from_utf8(cap.stdout) {
                Ok(s) => s,
                Err(_) => return KeyringLookup::Error("keyring returned non-UTF-8 data".into()),
            };
            match validate_and_normalize_key(&raw) {
                Ok(k) => KeyringLookup::Found(k),
                Err(reason) => KeyringLookup::Error(format!("keyring key rejected: {reason}")),
            }
        }
        Err(ProcError::Spawn(e)) if e.kind() == io::ErrorKind::NotFound => {
            KeyringLookup::MissingTool
        }
        Err(ProcError::Timeout(d)) => KeyringLookup::Error(format!(
            "secret-tool timed out after {}s (is the keyring locked?)",
            d.as_secs()
        )),
        Err(ProcError::Spawn(e)) => KeyringLookup::Error(format!("could not run secret-tool: {e}")),
        Err(ProcError::Io(e)) => KeyringLookup::Error(format!("secret-tool i/o error: {e}")),
        Err(ProcError::OutputTooLarge { .. }) => {
            KeyringLookup::Error("secret-tool output was too large".into())
        }
    }
}

/// Store the validated Groq API key in the system keyring via stdin only.
pub fn keyring_store(program: &Path, key: &str, timeout: Duration) -> Result<(), String> {
    let clean = validate_and_normalize_key(key)?;
    let mut cmd = Command::new(program);
    cmd.args([
        "store",
        &format!("--label={KEYRING_LABEL}"),
        "service",
        KEYRING_SERVICE,
        "key",
        KEYRING_KEY,
    ]);
    match proc::run_capture_with_stdin(cmd, clean.as_bytes(), timeout, MAX_OUTPUT_BYTES) {
        Ok(cap) if cap.status.success() => Ok(()),
        Ok(cap) => {
            let msg = format_stderr(&cap.stderr);
            if msg.is_empty() {
                Err(format!(
                    "secret-tool store exited with status {}",
                    cap.status.code().unwrap_or(-1)
                ))
            } else {
                Err(format!("secret-tool store failed: {msg}"))
            }
        }
        Err(ProcError::Spawn(e)) if e.kind() == io::ErrorKind::NotFound => {
            Err(SECRET_TOOL_MISSING_MSG.to_string())
        }
        Err(ProcError::Timeout(d)) => Err(format!(
            "secret-tool timed out after {}s (is the keyring locked?)",
            d.as_secs()
        )),
        Err(ProcError::Spawn(e)) => Err(format!("could not run secret-tool: {e}")),
        Err(ProcError::Io(e)) => Err(format!("secret-tool i/o error: {e}")),
        Err(ProcError::OutputTooLarge { .. }) => {
            Err("secret-tool output was too large".to_string())
        }
    }
}

/// Remove the Groq API key from the system keyring.
pub fn keyring_remove(program: &Path, timeout: Duration) -> Result<(), String> {
    let mut cmd = Command::new(program);
    cmd.args(["clear", "service", KEYRING_SERVICE, "key", KEYRING_KEY]);
    match proc::run_capture(cmd, timeout, MAX_OUTPUT_BYTES) {
        Ok(cap) if cap.status.success() => Ok(()),
        Ok(cap) => {
            let msg = format_stderr(&cap.stderr);
            if msg.is_empty() {
                Err(format!(
                    "secret-tool clear exited with status {}",
                    cap.status.code().unwrap_or(-1)
                ))
            } else {
                Err(format!("secret-tool clear failed: {msg}"))
            }
        }
        Err(ProcError::Spawn(e)) if e.kind() == io::ErrorKind::NotFound => {
            Err(SECRET_TOOL_MISSING_MSG.to_string())
        }
        Err(ProcError::Timeout(d)) => Err(format!(
            "secret-tool timed out after {}s (is the keyring locked?)",
            d.as_secs()
        )),
        Err(ProcError::Spawn(e)) => Err(format!("could not run secret-tool: {e}")),
        Err(ProcError::Io(e)) => Err(format!("secret-tool i/o error: {e}")),
        Err(ProcError::OutputTooLarge { .. }) => {
            Err("secret-tool output was too large".to_string())
        }
    }
}

/// Resolve the Groq API key following lookup order:
/// `GROQ_API_KEY` -> keyring (`secret-tool`) -> key file (`0600`, no symlink).
pub fn resolve_groq_key(
    env_key: Option<&str>,
    secret_tool_program: &Path,
    file_path: Option<&Path>,
) -> Result<(String, KeySource), String> {
    if let Some(raw) = env_key {
        if !raw.trim_end_matches(['\r', '\n']).is_empty() {
            let key = validate_and_normalize_key(raw)
                .map_err(|r| format!("GROQ_API_KEY rejected: {r}"))?;
            return Ok((key, KeySource::Env));
        }
    }

    let mut keyring_note: Option<String> = None;
    match keyring_lookup(secret_tool_program, SECRET_TOOL_TIMEOUT) {
        KeyringLookup::Found(k) => return Ok((k, KeySource::Keyring)),
        KeyringLookup::NotFound | KeyringLookup::MissingTool => {}
        KeyringLookup::Error(e) if e.starts_with("keyring key rejected:") => return Err(e),
        KeyringLookup::Error(e) => keyring_note = Some(e),
    }

    if let Some(path) = file_path {
        match read_key_file(path) {
            FileKeyState::Valid(k) => return Ok((k, KeySource::File(path.to_path_buf()))),
            FileKeyState::Unsafe(reason) => return Err(reason),
            FileKeyState::Missing => {}
        }
    }

    if let Some(err) = keyring_note {
        return Err(err);
    }
    Err(
        "no Groq API key found. Set GROQ_API_KEY, run `ares key set groq`, or create ~/.config/ares/groq_key (chmod 600)."
            .to_string(),
    )
}

// ---- Hidden terminal input with SIGINT echo restoration ----

struct SignalSlot<T>(UnsafeCell<MaybeUninit<T>>);

// SAFETY: accessed only from `EchoGuard` on the foreground prompt thread or
// from the `SIGINT` handler while `SAVED_ACTIVE` gates initialization.
unsafe impl<T> Sync for SignalSlot<T> {}

static SAVED_ACTIVE: AtomicBool = AtomicBool::new(false);
static SAVED_TERMIOS: SignalSlot<libc::termios> =
    SignalSlot(UnsafeCell::new(MaybeUninit::uninit()));
static PREV_SIGINT: SignalSlot<libc::sigaction> =
    SignalSlot(UnsafeCell::new(MaybeUninit::uninit()));

extern "C" fn restore_echo_on_sigint(sig: libc::c_int) {
    // SAFETY: only async-signal-safe calls (`tcsetattr`, `sigaction`, `raise`)
    // are executed here, and `SAVED_ACTIVE` is only set after both slots are
    // initialized.
    unsafe {
        if SAVED_ACTIVE.load(Ordering::SeqCst) {
            let termios = (*SAVED_TERMIOS.0.get()).as_ptr();
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, termios);
            SAVED_ACTIVE.store(false, Ordering::SeqCst);
            let prev = (*PREV_SIGINT.0.get()).as_ptr();
            libc::sigaction(libc::SIGINT, prev, std::ptr::null_mut());
        }
        libc::raise(sig);
    }
}

struct EchoGuard;

impl EchoGuard {
    fn disable() -> Result<EchoGuard, String> {
        // SAFETY: `tcgetattr`, `tcsetattr`, and `sigaction` operate on stdin
        // and the process SIGINT disposition. `SAVED_ACTIVE` is set only after
        // initializing both slots, and cleared before exit.
        unsafe {
            let mut orig = MaybeUninit::<libc::termios>::uninit();
            if libc::tcgetattr(libc::STDIN_FILENO, orig.as_mut_ptr()) != 0 {
                return Err("could not read terminal settings".to_string());
            }
            let orig_val = orig.assume_init();
            (*SAVED_TERMIOS.0.get()).write(orig_val);

            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = restore_echo_on_sigint as *const () as usize;
            sa.sa_flags = 0;
            libc::sigemptyset(&mut sa.sa_mask);
            let mut prev = MaybeUninit::<libc::sigaction>::uninit();
            if libc::sigaction(libc::SIGINT, &sa, prev.as_mut_ptr()) != 0 {
                return Err("could not install Ctrl+C handler".to_string());
            }
            (*PREV_SIGINT.0.get()).write(prev.assume_init());
            SAVED_ACTIVE.store(true, Ordering::SeqCst);

            let mut no_echo = orig_val;
            no_echo.c_lflag &= !libc::ECHO;
            if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &no_echo) != 0 {
                SAVED_ACTIVE.store(false, Ordering::SeqCst);
                let prev_ptr = (*PREV_SIGINT.0.get()).as_ptr();
                libc::sigaction(libc::SIGINT, prev_ptr, std::ptr::null_mut());
                return Err("could not disable terminal echo".to_string());
            }
            Ok(EchoGuard)
        }
    }
}

impl Drop for EchoGuard {
    fn drop(&mut self) {
        // SAFETY: restores the saved termios and previous SIGINT handler if
        // the signal handler has not already done so.
        unsafe {
            if SAVED_ACTIVE.swap(false, Ordering::SeqCst) {
                let termios = (*SAVED_TERMIOS.0.get()).as_ptr();
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, termios);
                let prev = (*PREV_SIGINT.0.get()).as_ptr();
                libc::sigaction(libc::SIGINT, prev, std::ptr::null_mut());
            }
        }
    }
}

/// Read a single API key line from stdin (hidden prompt when `is_tty` is true).
pub fn read_key_from_stdin(is_tty: bool, err: &mut dyn Write) -> Result<String, String> {
    let mut line = String::new();
    if is_tty {
        let _ = write!(err, "Enter Groq API key (input hidden): ");
        let _ = err.flush();
        let _guard = EchoGuard::disable()?;
        let res = io::stdin()
            .lock()
            .take((MAX_KEY_BYTES + 2) as u64)
            .read_line(&mut line);
        let _ = writeln!(err);
        res.map_err(|e| format!("could not read key from terminal: {e}"))?;
    } else {
        io::stdin()
            .lock()
            .take((MAX_KEY_BYTES + 2) as u64)
            .read_line(&mut line)
            .map_err(|e| format!("could not read key from stdin: {e}"))?;
    }
    if line.len() > MAX_KEY_BYTES + 2 {
        return Err("API key is too long".to_string());
    }
    validate_and_normalize_key(&line).map_err(|r| r.to_string())
}
