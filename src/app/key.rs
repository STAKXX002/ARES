use super::Env;
use crate::cli::KeyAction;
use crate::redact::clean_terminal;
use crate::secret::{
    self, FileKeyState, KeyringLookup, SECRET_TOOL_MISSING_MSG, SECRET_TOOL_TIMEOUT,
};
use std::io::Write;
use std::path::Path;

pub(super) fn cmd_key(
    action: &KeyAction,
    env: &Env,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let file_path = secret::key_file_path(
        env.xdg_config_home.as_deref(),
        env.home.as_deref().and_then(Path::to_str),
    );
    match action {
        KeyAction::Set { .. } => {
            let key = match secret::read_key_from_stdin(env.stdin_is_tty, err) {
                Ok(k) => k,
                Err(e) => {
                    let _ = writeln!(err, "ares: {e}");
                    return 1;
                }
            };
            match secret::keyring_store(&env.secret_tool_program, &key, SECRET_TOOL_TIMEOUT) {
                Ok(()) => {
                    let _ = writeln!(out, "Stored Groq API key in system keyring (secret-tool).");
                    0
                }
                Err(e) => {
                    let _ = writeln!(err, "ares: {e}");
                    1
                }
            }
        }
        KeyAction::Status => cmd_status(env, file_path.as_deref(), out),
        KeyAction::Remove { .. } => {
            match secret::keyring_remove(&env.secret_tool_program, SECRET_TOOL_TIMEOUT) {
                Ok(()) => {
                    let _ = writeln!(out, "Removed Groq API key from system keyring.");
                    let mut still_active = Vec::new();
                    if env
                        .groq_api_key
                        .as_deref()
                        .is_some_and(|v| !v.trim_end_matches(['\r', '\n']).is_empty())
                    {
                        still_active.push("GROQ_API_KEY environment variable".to_string());
                    }
                    if let Some(p) = file_path.as_deref() {
                        if std::fs::symlink_metadata(p).is_ok() {
                            still_active.push(secret::KeySource::File(p.to_path_buf()).label());
                        }
                    }
                    if !still_active.is_empty() {
                        let _ = writeln!(
                            out,
                            "Note: ares ask --groq would still use: {}.",
                            still_active.join(" and ")
                        );
                    }
                    0
                }
                Err(e) => {
                    let _ = writeln!(err, "ares: {e}");
                    1
                }
            }
        }
    }
}

fn cmd_status(env: &Env, file_path: Option<&Path>, out: &mut dyn Write) -> i32 {
    let mut warnings: Vec<String> = Vec::new();
    let mut found_source: Option<String> = None;

    if let Some(raw) = env.groq_api_key.as_deref() {
        if !raw.trim_end_matches(['\r', '\n']).is_empty() {
            match secret::validate_and_normalize_key(raw) {
                Ok(_) => {
                    found_source = Some(secret::KeySource::Env.label());
                }
                Err(reason) => {
                    warnings.push(format!("GROQ_API_KEY is invalid: {reason}"));
                }
            }
        }
    }

    match secret::keyring_lookup(&env.secret_tool_program, SECRET_TOOL_TIMEOUT) {
        KeyringLookup::Found(_) => {
            if found_source.is_none() {
                found_source = Some(secret::KeySource::Keyring.label());
            }
        }
        KeyringLookup::NotFound => {}
        KeyringLookup::MissingTool => {
            warnings.push(SECRET_TOOL_MISSING_MSG.to_string());
        }
        KeyringLookup::Error(e) => {
            warnings.push(e);
        }
    }

    if let Some(path) = file_path {
        let shown = clean_terminal(&path.display().to_string(), '?');
        match secret::read_key_file(path) {
            FileKeyState::Valid(_) => {
                if found_source.is_none() {
                    found_source = Some(secret::KeySource::File(path.to_path_buf()).label());
                }
            }
            FileKeyState::Missing => {}
            FileKeyState::Unsafe(reason) => {
                warnings.push(format!("{shown}: {reason}"));
            }
        }
    }

    match found_source {
        Some(src) => {
            let _ = writeln!(out, "Groq API key: configured (source: {src}).");
        }
        None => {
            let _ = writeln!(out, "Groq API key: not configured.");
        }
    }
    for w in warnings {
        let _ = writeln!(out, "warning: {w}");
    }
    0
}
