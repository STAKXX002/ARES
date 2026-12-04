//! Reading GitHub notifications through `gh`.
//!
//! Strictly read-only: uses only `GET notifications` with a bounded page size
//! and never marks notifications as read.

use super::runner::{run, GhError, Query};
use crate::timefmt::parse_rfc3339_utc;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

/// Page size requested from `GET /notifications`.
pub const NOTIFICATIONS_PAGE: usize = 50;

/// Maximum notification objects parsed from one response.
pub const MAX_NOTIFICATIONS: usize = 100;

const MAX_STR: usize = 200;
const MAX_TITLE: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub repo: String,
    pub reason: String,
    pub subject_type: String,
    pub title: String,
    pub unread: bool,
    pub updated_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationList {
    pub items: Vec<Notification>,
    /// True when the response had at least a full page (more may exist).
    pub capped: bool,
}

fn bounded(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn non_empty_bounded(v: Option<&Value>, max: usize) -> Option<String> {
    v.and_then(Value::as_str)
        .map(|s| bounded(s, max))
        .filter(|s| !s.is_empty())
}

/// Defensively parse a GitHub `/notifications` JSON array.
pub fn parse_notifications(text: &str) -> Result<NotificationList, String> {
    let parsed: Value = serde_json::from_str(text)
        .map_err(|e| format!("unexpected response: not valid JSON ({e})"))?;
    let arr = parsed
        .as_array()
        .ok_or_else(|| "unexpected response: notifications are not a list".to_string())?;

    let capped = arr.len() >= NOTIFICATIONS_PAGE;
    let mut items = Vec::with_capacity(arr.len().min(MAX_NOTIFICATIONS));
    for entry in arr.iter().take(MAX_NOTIFICATIONS) {
        if !entry.is_object() {
            return Err("unexpected response: notification entry is not an object".to_string());
        }
        let repo = non_empty_bounded(
            entry.get("repository").and_then(|r| r.get("full_name")),
            MAX_STR,
        )
        .unwrap_or_else(|| "(unknown repository)".to_string());
        let reason = non_empty_bounded(entry.get("reason"), MAX_STR)
            .unwrap_or_else(|| "unknown".to_string());
        let subject = entry.get("subject");
        let subject_type = non_empty_bounded(subject.and_then(|s| s.get("type")), MAX_STR)
            .unwrap_or_else(|| "Notification".to_string());
        let title = subject
            .and_then(|s| s.get("title"))
            .and_then(Value::as_str)
            .map(|s| bounded(s, MAX_TITLE))
            .unwrap_or_default();
        let unread = entry
            .get("unread")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let updated_at = entry
            .get("updated_at")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_utc);

        items.push(Notification {
            repo,
            reason,
            subject_type,
            title,
            unread,
            updated_at,
        });
    }

    Ok(NotificationList { items, capped })
}

fn format_failed_message(message: &str) -> String {
    let low = message.to_ascii_lowercase();
    if low.contains("rate limit") || low.contains("http 429") {
        return format!("GitHub API rate limit exceeded; wait and retry later ({message})");
    }
    if low.contains("http 401")
        || low.contains("bad credentials")
        || low.contains("requires authentication")
    {
        return format!(
            "GitHub authentication failed (HTTP 401); run `gh auth login` or check GH_TOKEN ({message})"
        );
    }
    if low.contains("http 403")
        || low.contains("forbidden")
        || low.contains("resource not accessible")
        || low.contains("scope")
    {
        return format!(
            "GitHub denied access to notifications (HTTP 403); ensure your token has the `notifications` scope, e.g. `gh auth refresh -s notifications` ({message})"
        );
    }
    if low.contains("http 404") || low.contains("not found") {
        return format!("GitHub notifications endpoint was not found (HTTP 404) ({message})");
    }
    message.to_string()
}

/// Fetch GitHub notifications via `gh` using a GET-only endpoint.
pub fn fetch_notifications(
    program: &Path,
    all: bool,
    timeout: Duration,
) -> Result<NotificationList, String> {
    let raw = run(program, &Query::Notifications { all }, timeout).map_err(|e| match e {
        GhError::Failed { message } => format_failed_message(&message),
        other => other.to_string(),
    })?;
    parse_notifications(&raw)
}
