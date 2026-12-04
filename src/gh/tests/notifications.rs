use crate::gh::notifications::{
    fetch_notifications, parse_notifications, MAX_NOTIFICATIONS, NOTIFICATIONS_PAGE,
};
use crate::tests::util::{FakeGh, Route, TempDir};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

const T: Duration = Duration::from_secs(10);
const GET_PREFIX: &str =
    "api --method GET --hostname github.com -H Accept: application/vnd.github+json ";

fn assert_strict_get(call: &str, expected_suffix: &str) {
    assert!(call.starts_with(GET_PREFIX), "not strict GET: {call}");
    assert!(call.ends_with(expected_suffix), "unexpected path: {call}");
    for forbidden in ["PATCH", "PUT", "POST", "DELETE", "--input", " -X ", " -F "] {
        assert!(
            !call.contains(forbidden),
            "forbidden token {forbidden}: {call}"
        );
    }
}

#[test]
fn parses_real_shaped_notifications_json_and_handles_missing_fields() {
    let raw = r#"[
        {
            "id": "101",
            "unread": true,
            "reason": "review_requested",
            "updated_at": "2023-11-14T22:13:20Z",
            "subject": {
                "title": "Fix race in scanner",
                "type": "PullRequest",
                "url": "https://api.github.com/repos/o/a/pulls/7"
            },
            "repository": { "full_name": "o/a", "private": true }
        },
        {
            "unread": false
        }
    ]"#;
    let list = parse_notifications(raw).unwrap();
    assert!(!list.capped);
    assert_eq!(list.items.len(), 2);

    let first = &list.items[0];
    assert_eq!(first.repo, "o/a");
    assert_eq!(first.reason, "review_requested");
    assert_eq!(first.subject_type, "PullRequest");
    assert_eq!(first.title, "Fix race in scanner");
    assert!(first.unread);
    assert_eq!(first.updated_at, Some(1_700_000_000));

    let second = &list.items[1];
    assert_eq!(second.repo, "(unknown repository)");
    assert_eq!(second.reason, "unknown");
    assert_eq!(second.subject_type, "Notification");
    assert_eq!(second.title, "");
    assert!(!second.unread);
    assert_eq!(second.updated_at, None);
}

#[test]
fn caps_huge_notification_lists_and_bounds_long_titles() {
    let long_title = "T".repeat(300);
    let entry = format!(
        r#"{{"unread":true,"reason":"mention","subject":{{"type":"Issue","title":"{long_title}"}},"repository":{{"full_name":"o/big"}}}}"#
    );
    let total = MAX_NOTIFICATIONS + 25;
    let raw = format!("[{}]", vec![entry.as_str(); total].join(","));
    let list = parse_notifications(&raw).unwrap();
    assert!(list.capped);
    const _: () = assert!(MAX_NOTIFICATIONS >= NOTIFICATIONS_PAGE);
    assert_eq!(list.items.len(), MAX_NOTIFICATIONS);
    assert_eq!(list.items[0].title.chars().count(), 120);
}

#[test]
fn rejects_malformed_json_and_wrong_shapes_without_panicking() {
    assert!(parse_notifications("<html>login</html>")
        .unwrap_err()
        .contains("not valid JSON"));
    assert!(parse_notifications(r#"{"message":"oops"}"#)
        .unwrap_err()
        .contains("not a list"));
    assert!(parse_notifications("[123]")
        .unwrap_err()
        .contains("not an object"));
}

#[test]
fn fetch_notifications_uses_strict_get_endpoints_for_unread_and_all() {
    let body = r#"[{"unread":true,"reason":"assign","updated_at":"2023-11-14T22:13:20Z","subject":{"type":"Issue","title":"Bug"},"repository":{"full_name":"o/repo"}}]"#;
    let gh = FakeGh::new(&[Route::ok("notifications*", body)]);

    let unread = fetch_notifications(&gh.program, false, T).unwrap();
    assert_eq!(unread.items.len(), 1);
    let all = fetch_notifications(&gh.program, true, T).unwrap();
    assert_eq!(all.items.len(), 1);

    let calls = gh.calls();
    assert_eq!(calls.len(), 2);
    assert_strict_get(&calls[0], "notifications?per_page=50");
    assert_strict_get(&calls[1], "notifications?all=true&per_page=50");
}

#[test]
fn translates_401_403_404_and_rate_limit_errors_and_redacts_tokens() {
    let cases = [
        (
            "gh: Bad credentials (HTTP 401) token ghp_secret1234567890abcdef",
            "HTTP 401",
            "gh auth login",
        ),
        (
            "gh: Resource not accessible by personal access token (HTTP 403)",
            "HTTP 403",
            "notifications",
        ),
        (
            "gh: This endpoint requires the 'notifications' scope",
            "gh auth refresh -s notifications",
            "notifications",
        ),
        ("gh: Not Found (HTTP 404)", "HTTP 404", "not found"),
        (
            "gh: API rate limit exceeded (HTTP 429)",
            "rate limit",
            "retry later",
        ),
    ];

    for (stderr, want_a, want_b) in cases {
        let gh = FakeGh::new(&[Route::fail("notifications*", 1, stderr)]);
        let err = fetch_notifications(&gh.program, false, T).unwrap_err();
        assert!(err.contains(want_a), "missing {want_a:?} in {err}");
        assert!(err.contains(want_b), "missing {want_b:?} in {err}");
        assert!(!err.contains("ghp_secret"), "token leaked in {err}");
    }
}

#[test]
fn fetch_notifications_enforces_timeout_and_output_cap() {
    let t = TempDir::new();
    let slow = t.path().join("slow-gh");
    fs::write(&slow, "#!/bin/sh\nsleep 5\n").unwrap();
    fs::set_permissions(&slow, fs::Permissions::from_mode(0o755)).unwrap();
    let err = fetch_notifications(&slow, false, Duration::from_millis(50)).unwrap_err();
    assert!(
        err.to_ascii_lowercase().contains("timed out"),
        "expected timeout error: {err}"
    );

    let big_title = "A".repeat(9 * 1024 * 1024);
    let big_body = format!(
        r#"[{{"unread":true,"reason":"mention","subject":{{"type":"Issue","title":"{big_title}"}},"repository":{{"full_name":"o/big"}}}}]"#
    );
    let gh = FakeGh::new(&[Route::ok("notifications*", &big_body)]);
    let err = fetch_notifications(&gh.program, false, T).unwrap_err();
    assert!(!err.is_empty(), "expected output cap error: {err}");
}
