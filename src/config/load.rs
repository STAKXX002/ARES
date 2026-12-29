//! Turn config file text into a validated [`Config`].
//!
//! Unknown sections and keys are errors, so a typo like `root` instead of
//! `roots` is reported instead of silently ignored.

use super::toml_lite::{self, Entry, Value};
use super::{
    Config, MAX_AI_TIMEOUT_SECS, MAX_ALERTS_UNPUSHED_DAYS, MAX_INDEX_FILES, MAX_INDEX_HASH_BYTES,
    MAX_INDEX_TIMEOUT_SECS, MAX_PARALLEL_LIMIT, MAX_STALE_DAYS, MAX_WATCH_INTERVAL_MINUTES,
    MIN_AI_TIMEOUT_SECS, MIN_WATCH_INTERVAL_MINUTES,
};
use crate::ai::ollama::valid_model_name;
use std::error::Error;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

const MAX_CONFIG_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub line: Option<usize>,
    pub message: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(n) => write!(f, "line {}: {}", n, self.message),
            None => write!(f, "{}", self.message),
        }
    }
}

impl Error for ConfigError {}

fn cerr(entry: &Entry, message: impl Into<String>) -> ConfigError {
    ConfigError {
        line: Some(entry.line),
        message: message.into(),
    }
}

fn expand_tilde(s: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    if s == "~" || s.starts_with("~/") {
        let home = home.ok_or_else(|| "cannot expand '~' because HOME is not set".to_string())?;
        Ok(if s == "~" {
            home.to_path_buf()
        } else {
            home.join(&s[2..])
        })
    } else {
        Ok(PathBuf::from(s))
    }
}

fn want_int(entry: &Entry, min: i64, max: i64) -> Result<i64, ConfigError> {
    match &entry.value {
        Value::Int(n) if (min..=max).contains(n) => Ok(*n),
        Value::Int(_) => Err(cerr(
            entry,
            format!("{} must be between {} and {}", entry.key, min, max),
        )),
        _ => Err(cerr(entry, format!("{} must be an integer", entry.key))),
    }
}

fn want_bool(entry: &Entry) -> Result<bool, ConfigError> {
    match &entry.value {
        Value::Bool(b) => Ok(*b),
        _ => Err(cerr(
            entry,
            format!("{} must be true or false (without quotes)", entry.key),
        )),
    }
}

fn want_str_array(entry: &Entry) -> Result<&Vec<String>, ConfigError> {
    match &entry.value {
        Value::StrArray(v) => Ok(v),
        _ => Err(cerr(
            entry,
            format!("{} must be an array of strings", entry.key),
        )),
    }
}

fn want_plain_dirs(entry: &Entry) -> Result<Vec<String>, ConfigError> {
    let v = want_str_array(entry)?;
    if let Some(bad) = v.iter().find(|n| n.is_empty() || n.contains('/')) {
        return Err(cerr(
            entry,
            format!("exclude_dirs entry {bad:?} must be a plain directory name"),
        ));
    }
    Ok(v.clone())
}

impl Config {
    /// Parse and validate config text. `home` is used to expand a leading `~`.
    pub fn from_toml(text: &str, home: Option<&Path>) -> Result<Config, ConfigError> {
        let entries = toml_lite::parse(text).map_err(|e| ConfigError {
            line: Some(e.line),
            message: e.message,
        })?;

        let mut cfg = Config::default();
        for e in &entries {
            match (e.section.as_str(), e.key.as_str()) {
                ("scan", "roots") => {
                    let mut roots = Vec::new();
                    for raw in want_str_array(e)? {
                        if raw.is_empty() {
                            return Err(cerr(e, "roots must not contain empty paths"));
                        }
                        let p = expand_tilde(raw, home).map_err(|m| cerr(e, m))?;
                        if !p.is_absolute() {
                            return Err(cerr(
                                e,
                                format!("root {raw:?} must be an absolute path or start with '~/'"),
                            ));
                        }
                        roots.push(p);
                    }
                    cfg.scan.roots = roots;
                }
                ("scan", "max_depth") => cfg.scan.max_depth = want_int(e, 0, 32)? as usize,
                ("scan", "exclude_dirs") => cfg.scan.exclude_dirs = want_plain_dirs(e)?,
                ("git", "timeout_secs") => cfg.git.timeout_secs = want_int(e, 1, 300)? as u64,
                ("git", "max_parallel") => {
                    cfg.git.max_parallel = want_int(e, 1, MAX_PARALLEL_LIMIT as i64)? as usize
                }
                ("stale", "days") => cfg.stale.days = want_int(e, 1, MAX_STALE_DAYS as i64)? as u64,
                ("github", "accounts") => {
                    let v = want_str_array(e)?;
                    if let Some(bad) = v.iter().find(|a| !crate::github::valid_owner(a)) {
                        return Err(cerr(
                            e,
                            format!("accounts entry {bad:?} is not a valid GitHub user or organization name"),
                        ));
                    }
                    cfg.github.accounts = v.clone();
                }
                ("ai", "model") => match &e.value {
                    Value::Str(s) if s.is_empty() || valid_model_name(s) => {
                        cfg.ai.model = s.clone()
                    }
                    Value::Str(s) => {
                        return Err(cerr(e, format!("{s:?} is not a valid model name")))
                    }
                    _ => return Err(cerr(e, "model must be a string")),
                },
                ("ai", "groq_model") => match &e.value {
                    Value::Str(s) if valid_model_name(s) => cfg.ai.groq_model = s.clone(),
                    Value::Str(s) => {
                        return Err(cerr(e, format!("{s:?} is not a valid model name")))
                    }
                    _ => return Err(cerr(e, "groq_model must be a string")),
                },
                ("ai", "ollama_port") => cfg.ai.ollama_port = want_int(e, 1, 65535)? as u16,
                ("ai", "timeout_secs") => {
                    cfg.ai.timeout_secs =
                        want_int(e, MIN_AI_TIMEOUT_SECS as i64, MAX_AI_TIMEOUT_SECS as i64)? as u64
                }
                ("ai", "unload_after") => cfg.ai.unload_after = want_bool(e)?,
                ("index", "exclude_dirs") => cfg.index.exclude_dirs = want_plain_dirs(e)?,
                ("index", "max_hash_bytes") => {
                    cfg.index.max_hash_bytes = want_int(e, 0, MAX_INDEX_HASH_BYTES as i64)? as u64
                }
                ("index", "max_files") => {
                    cfg.index.max_files = want_int(e, 1, MAX_INDEX_FILES as i64)? as usize
                }
                ("index", "timeout_secs") => {
                    cfg.index.timeout_secs = want_int(e, 1, MAX_INDEX_TIMEOUT_SECS as i64)? as u64
                }
                ("watch", "interval_minutes") => {
                    cfg.watch.interval_minutes = want_int(
                        e,
                        MIN_WATCH_INTERVAL_MINUTES as i64,
                        MAX_WATCH_INTERVAL_MINUTES as i64,
                    )? as u64
                }
                ("watch", "online_every") => {
                    // Accepted for backward compatibility with older configs; ignored.
                    cfg.watch.online_every_ignored = true;
                }
                ("alerts", "enabled") => cfg.alerts.enabled = want_bool(e)?,
                ("alerts", "unpushed_days") => {
                    cfg.alerts.unpushed_days =
                        want_int(e, 1, MAX_ALERTS_UNPUSHED_DAYS as i64)? as u64
                }
                ("ui", "animate") => cfg.ui.animate = want_bool(e)?,
                ("ui", "voice") => match &e.value {
                    Value::Str(s) if !s.is_empty() => cfg.ui.voice = s.clone(),
                    _ => return Err(cerr(e, "voice must be a non-empty string")),
                },
                ("", key) => {
                    return Err(cerr(e, format!("key {key:?} must be inside a [section]")))
                }
                (section, key) => {
                    return Err(cerr(e, format!("unknown setting [{section}] {key}")))
                }
            }
        }
        Ok(cfg)
    }

    /// Load config from a file. A missing file is not an error: it yields
    /// the defaults. Any other problem is reported with the file path.
    pub fn load(path: &Path, home: Option<&Path>) -> Result<Config, ConfigError> {
        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => {
                return Err(ConfigError {
                    line: None,
                    message: format!("cannot read {}: {}", path.display(), e),
                })
            }
        };
        if meta.file_type().is_symlink() {
            return Err(ConfigError {
                line: None,
                message: format!("{}: refusing to follow symlink config file", path.display()),
            });
        }
        if !meta.file_type().is_file() {
            return Err(ConfigError {
                line: None,
                message: format!("cannot read {}: not a regular file", path.display()),
            });
        }
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Config::default()),
            Err(e) => {
                return Err(ConfigError {
                    line: None,
                    message: format!("cannot read {}: {}", path.display(), e),
                })
            }
        };
        let mut buf = Vec::new();
        if let Err(e) = file.take(MAX_CONFIG_BYTES as u64 + 1).read_to_end(&mut buf) {
            return Err(ConfigError {
                line: None,
                message: format!("cannot read {}: {}", path.display(), e),
            });
        }
        if buf.len() > MAX_CONFIG_BYTES {
            return Err(ConfigError {
                line: None,
                message: format!(
                    "{}: config file is too large (limit {} bytes)",
                    path.display(),
                    MAX_CONFIG_BYTES
                ),
            });
        }
        let text = String::from_utf8(buf).map_err(|_| ConfigError {
            line: None,
            message: format!("{}: config file is not valid UTF-8", path.display()),
        })?;
        Config::from_toml(&text, home).map_err(|e| ConfigError {
            line: e.line,
            message: format!("{}: {}", path.display(), e.message),
        })
    }
}
