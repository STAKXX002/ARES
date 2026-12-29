//! The local Ollama backend, reached over loopback HTTP.
//!
//! Why the HTTP API and not the `ollama` command line: the API lets ARES ask
//! for deterministic output (temperature 0, fixed seed), constrain the reply to
//! a JSON shape, set the context window explicitly, and unload the model
//! afterwards. The command line can do none of these.
//!
//! The context window matters. A payload can be thousands of tokens, which is
//! more than Ollama's default window, and Ollama silently drops the *start* of
//! a prompt that does not fit, which is where the instructions are. So the
//! window is always set to fit the prompt and the reply.

use super::http::{post_json_stream, HttpError};
use crate::redact::redact;
use serde_json::{json, Value};
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

/// Tokens reserved for the model's reply.
pub const NUM_PREDICT: usize = 768;

/// Most of a reply ARES will read.
const MAX_RESPONSE: usize = 2 * 1024 * 1024;

/// Longest error text kept.
const MAX_ERROR_TEXT: usize = 200;

#[derive(Debug, Clone)]
pub struct Settings {
    pub model: String,
    pub port: u16,
    pub timeout: Duration,
    /// Ask Ollama to unload the model as soon as the answer is produced.
    pub unload_after: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum BackendError {
    InvalidModel(String),
    NotRunning(u16),
    ModelMissing(String),
    Timeout(Duration),
    /// The model stopped because it hit the reply-length limit.
    Truncated,
    /// Ollama replied, but not in a way ARES understands.
    BadResponse(String),
    /// Ollama reported an error.
    Failed(String),
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackendError::InvalidModel(m) => write!(f, "{m:?} is not a valid model name"),
            BackendError::NotRunning(port) => write!(
                f,
                "Ollama is not running on 127.0.0.1:{port}. Start it with `ollama serve` (or `sudo snap start ollama` if you installed the snap) and try again."
            ),
            BackendError::ModelMissing(m) => {
                write!(f, "the model '{m}' is not installed. Install it with: ollama pull {m}")
            }
            BackendError::Timeout(d) => write!(
                f,
                "Ollama did not answer within {} seconds. A first load or a larger model can be slow; raise [ai] timeout_secs",
                d.as_secs()
            ),
            BackendError::Truncated => write!(f, "the model's answer was cut off before it finished"),
            BackendError::BadResponse(m) => write!(f, "Ollama's reply was not understood: {m}"),
            BackendError::Failed(m) => write!(f, "Ollama reported an error: {m}"),
        }
    }
}

impl std::error::Error for BackendError {}

/// Model names look like `qwen2.5:1.5b`, `library/llama3.2:1b`, or
/// `hf.co/user/model:Q4_K_M`.
pub fn valid_model_name(s: &str) -> bool {
    (1..=100).contains(&s.len())
        && !s.starts_with(['-', '.', '/', ':'])
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '/' | '-'))
        && !s.contains("..")
}

/// A context window large enough for a prompt of about `prompt_tokens` plus
/// the reply, in multiples of 1024, never below 4096 or above 16384.
pub fn context_for(prompt_tokens: usize) -> usize {
    let need = prompt_tokens + NUM_PREDICT + 512;
    (need.div_ceil(1024) * 1024).clamp(4096, 16384)
}

/// The JSON shape the model must reply in.
fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "statements": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "text": {"type": "string"},
                        "cites": {"type": "array", "items": {"type": "string"}}
                    },
                    "required": ["text", "cites"]
                }
            }
        },
        "required": ["statements"]
    })
}

fn request_body(s: &Settings, prompt: &str, format: Value) -> String {
    let tokens = prompt.len().div_ceil(4);
    let mut body = json!({
        "model": s.model,
        "prompt": prompt,
        "stream": true,
        "format": format,
        "options": {
            "temperature": 0,
            "seed": 0,
            "num_ctx": context_for(tokens),
            "num_predict": NUM_PREDICT
        }
    });
    if s.unload_after {
        body["keep_alive"] = json!(0);
    }
    body.to_string()
}

fn error_text(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let msg = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| text.to_string());
    let clean_msg = crate::redact::clean_terminal(&msg, ' ');
    let one_line = clean_msg.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = redact(&one_line);
    if clean.chars().count() > MAX_ERROR_TEXT {
        let cut: String = clean.chars().take(MAX_ERROR_TEXT).collect();
        format!("{cut}...")
    } else {
        clean
    }
}

pub struct Ollama {
    settings: Settings,
}

impl Ollama {
    /// Validates the model name; nothing is contacted.
    pub fn new(settings: Settings) -> Result<Ollama, BackendError> {
        if !valid_model_name(&settings.model) {
            return Err(BackendError::InvalidModel(settings.model));
        }
        Ok(Ollama { settings })
    }

    pub fn model(&self) -> &str {
        &self.settings.model
    }

    fn map_http(&self, e: HttpError) -> BackendError {
        match e {
            HttpError::Connect(_) => BackendError::NotRunning(self.settings.port),
            HttpError::Timeout => BackendError::Timeout(self.settings.timeout),
            HttpError::TooLarge => BackendError::BadResponse("the reply was too large".into()),
            HttpError::Malformed(m) => BackendError::BadResponse(m),
            HttpError::NotLoopback | HttpError::InvalidRequest(_) => {
                BackendError::Failed("the request was refused before it was sent".into())
            }
            HttpError::Io(e) => BackendError::Failed(redact(&e.to_string())),
        }
    }

    /// One request. Tokens go to `on_text` as they arrive.
    fn stream_once(
        &self,
        prompt: &str,
        format: Value,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Attempt, BackendError> {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.settings.port));
        let body = request_body(&self.settings, prompt, format);
        let mut a = Attempt::default();
        let mut pending: Vec<u8> = Vec::new();
        let status = post_json_stream(
            addr,
            "/api/generate",
            &body,
            self.settings.timeout,
            MAX_RESPONSE,
            &mut |status, bytes| {
                if status != 200 {
                    a.error_body.extend_from_slice(bytes);
                    return;
                }
                pending.extend_from_slice(bytes);
                while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = pending.drain(..=pos).collect();
                    a.take_line(&line, on_text);
                }
            },
        )
        .map_err(|e| self.map_http(e))?;
        if !pending.is_empty() {
            let line = std::mem::take(&mut pending);
            a.take_line(&line, on_text);
        }
        a.status = status;
        Ok(a)
    }

    /// Send `prompt` and return the model's reply, calling `on_text` with each
    /// piece of text as it arrives. A reply cut off at the length limit is
    /// returned with `truncated` set, so what was written can still be used.
    pub fn complete_stream(
        &self,
        prompt: &str,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Reply, BackendError> {
        self.complete_with_schema(prompt, schema(), on_text)
    }

    /// Send `prompt` constrained by the given JSON `format` schema, calling
    /// `on_text` with each streamed piece of text.
    pub fn complete_with_schema(
        &self,
        prompt: &str,
        format: Value,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Reply, BackendError> {
        let mut a = self.stream_once(prompt, format, on_text)?;

        // An older server may not accept a JSON schema for `format`. Ask again
        // for plain JSON mode.
        if a.status == 400
            && error_text(&a.error_body)
                .to_ascii_lowercase()
                .contains("format")
        {
            a = self.stream_once(prompt, json!("json"), on_text)?;
        }

        match a.status {
            200 => {
                if let Some(e) = a.stream_error {
                    return Err(BackendError::Failed(e));
                }
                if !a.saw_response && !a.truncated {
                    return Err(BackendError::BadResponse(if a.bad_json {
                        "the reply is not valid JSON".into()
                    } else {
                        "the reply has no text".into()
                    }));
                }
                Ok(Reply {
                    text: a.text,
                    truncated: a.truncated,
                })
            }
            404 if error_text(&a.error_body)
                .to_ascii_lowercase()
                .contains("not found") =>
            {
                Err(BackendError::ModelMissing(self.settings.model.clone()))
            }
            other => Err(BackendError::Failed(format!(
                "status {other}: {}",
                error_text(&a.error_body)
            ))),
        }
    }

    /// Send `prompt` and return the model's whole reply text. A convenience
    /// for tests; the program streams with [`Ollama::complete_stream`].
    #[cfg(test)]
    pub fn complete(&self, prompt: &str) -> Result<String, BackendError> {
        let r = self.complete_stream(prompt, &mut |_| {})?;
        if r.truncated {
            return Err(BackendError::Truncated);
        }
        Ok(r.text)
    }
}

/// What the model said, and whether it was cut off at the length limit.
#[derive(Debug, PartialEq, Eq)]
pub struct Reply {
    pub text: String,
    pub truncated: bool,
}

/// Everything learned from one request.
#[derive(Default)]
struct Attempt {
    status: u16,
    text: String,
    truncated: bool,
    /// An `{"error": ...}` line inside an otherwise successful stream.
    stream_error: Option<String>,
    bad_json: bool,
    /// A `response` field was seen, even an empty one.
    saw_response: bool,
    /// The body of a non-200 reply.
    error_body: Vec<u8>,
}

impl Attempt {
    /// Handle one line of Ollama's newline-delimited JSON.
    fn take_line(&mut self, line: &[u8], on_text: &mut dyn FnMut(&str)) {
        let line = String::from_utf8_lossy(line);
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            self.bad_json = true;
            return;
        };
        if let Some(e) = v.get("error").and_then(Value::as_str) {
            self.stream_error = Some(error_text(e.as_bytes()));
        }
        if let Some(piece) = v.get("response").and_then(Value::as_str) {
            self.saw_response = true;
            if !piece.is_empty() {
                self.text.push_str(piece);
                on_text(piece);
            }
        }
        if v.get("done_reason").and_then(Value::as_str) == Some("length") {
            self.truncated = true;
        }
    }
}
