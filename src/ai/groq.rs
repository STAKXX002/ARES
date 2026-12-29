//! Optional Groq intent router (`ares ask --groq`).
//!
//! Calls `https://api.groq.com/openai/v1/chat/completions` through `curl`
//! without a shell, passing both the `Authorization` header and the JSON
//! request body on stdin via `-K -` so neither the key nor the prompt appears
//! in process arguments. Always sends aliased repository names (`R1`, `R2`, ...)
//! and enforces a strict JSON schema matching [`crate::ai::intent::schema`].

use crate::ai::intent;
use crate::proc::{self, ProcError};
use crate::redact::{clean_terminal, redact};
use serde_json::{json, Value};
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

pub const GROQ_ENDPOINT: &str = "https://api.groq.com/openai/v1/chat/completions";
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_ERROR_CHARS: usize = 200;

/// Build the Groq chat-completions JSON request body with strict JSON schema
/// (`additionalProperties: false`, every property listed in `required`, `repo`
/// nullable and required).
pub fn request_body(model: &str, aliased_prompt: &str) -> String {
    json!({
        "model": model,
        "temperature": 0,
        "messages": [
            {
                "role": "system",
                "content": "You classify repository questions into a single strict JSON object matching the schema."
            },
            {
                "role": "user",
                "content": aliased_prompt
            }
        ],
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "ares_route",
                "strict": true,
                "schema": intent::schema()
            }
        }
    })
    .to_string()
}

/// Escape a value for placement inside double quotes in a `curl -K -` config.
pub fn escape_curl_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

/// Build the stdin config passed to `curl -K -`.
pub fn curl_stdin_config(api_key: &str, body_json: &str) -> String {
    format!(
        "header = \"Authorization: Bearer {api_key}\"\ndata-raw = \"{}\"\n",
        escape_curl_value(body_json)
    )
}

/// Fixed `curl` argument list: `-q` first ignores `~/.curlrc`, and neither the
/// API key nor the prompt appears in argv.
pub fn curl_args(timeout_secs: u64) -> Vec<String> {
    vec![
        "-q".to_string(),
        "--silent".to_string(),
        "--show-error".to_string(),
        "--fail-with-body".to_string(),
        "--proto".to_string(),
        "=https".to_string(),
        "--tlsv1.2".to_string(),
        "--max-time".to_string(),
        timeout_secs.to_string(),
        "--max-filesize".to_string(),
        MAX_RESPONSE_BYTES.to_string(),
        "-X".to_string(),
        "POST".to_string(),
        GROQ_ENDPOINT.to_string(),
        "-H".to_string(),
        "Content-Type: application/json".to_string(),
        "-K".to_string(),
        "-".to_string(),
    ]
}

fn clean_err(bytes: &[u8]) -> String {
    let raw = String::from_utf8_lossy(bytes);
    let redacted = redact(&raw);
    let flat = clean_terminal(&redacted, ' ');
    let one_line = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() > MAX_ERROR_CHARS {
        let cut: String = one_line.chars().take(MAX_ERROR_CHARS).collect();
        format!("{cut}...")
    } else {
        one_line
    }
}

/// Extract `choices[0].message.content` from a Groq chat-completions response.
pub fn parse_response(bytes: &[u8]) -> Result<String, String> {
    let val: Value =
        serde_json::from_slice(bytes).map_err(|_| "Groq reply was not valid JSON".to_string())?;
    let content = val
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
        .ok_or_else(|| "Groq reply did not contain choices[0].message.content".to_string())?;
    Ok(content.to_string())
}

/// Send the aliased routing request to Groq via `curl` and return the model's
/// JSON content string. Never logs or returns the API key.
pub fn route(
    curl_program: &Path,
    api_key: &str,
    model: &str,
    aliased_prompt: &str,
    timeout: Duration,
) -> Result<String, String> {
    let clean_key = crate::secret::validate_and_normalize_key(api_key)
        .map_err(|r| format!("Groq API key rejected: {r}"))?;
    let body = request_body(model, aliased_prompt);
    let stdin_cfg = curl_stdin_config(&clean_key, &body);
    let args = curl_args(timeout.as_secs().max(1));

    let mut cmd = Command::new(curl_program);
    cmd.args(&args);
    cmd.env_remove("CURL_HOME");
    cmd.env_remove("DEBUG");

    let cap = proc::run_capture_with_stdin(
        cmd,
        stdin_cfg.as_bytes(),
        timeout + Duration::from_secs(2),
        MAX_RESPONSE_BYTES,
    )
    .map_err(|e| match e {
        ProcError::Spawn(io_e) if io_e.kind() == io::ErrorKind::NotFound => {
            "curl is not installed (required for --groq)".to_string()
        }
        ProcError::Spawn(io_e) => format!("could not run curl: {io_e}"),
        ProcError::Io(io_e) => format!("curl i/o error: {io_e}"),
        ProcError::Timeout(d) => format!("Groq request timed out after {}s", d.as_secs()),
        ProcError::OutputTooLarge { .. } => "Groq reply was too large".to_string(),
    })?;

    if !cap.status.success() {
        let detail = if !cap.stdout.is_empty() {
            clean_err(&cap.stdout)
        } else {
            clean_err(&cap.stderr)
        };
        let detail = detail.replace(&clean_key, "[redacted]");
        return if detail.is_empty() {
            Err(format!(
                "Groq request failed (curl exited {})",
                cap.status.code().unwrap_or(-1)
            ))
        } else {
            Err(format!("Groq request failed: {detail}"))
        };
    }

    parse_response(&cap.stdout)
}
