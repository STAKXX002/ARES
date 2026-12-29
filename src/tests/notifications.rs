use crate::app::{run, Env};
use crate::cli::{parse, Command, NotificationsArgs};
use crate::tests::util::{git, FakeGh, Route, TempDir};
use std::fs;

const GET_PREFIX: &str =
    "api --method GET --hostname github.com -H Accept: application/vnd.github+json ";

fn run_cli(env: &Env, args: &[&str]) -> (i32, String, String) {
    let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(&owned, env, &mut out, &mut err);
    (
        code,
        String::from_utf8(out).unwrap(),
        String::from_utf8(err).unwrap(),
    )
}

fn sandbox_env(t: &TempDir, gh: &FakeGh) -> Env {
    Env {
        home: Some(t.path().join("home")),
        xdg_config_home: Some(t.path().join("cfg").to_string_lossy().into_owned()),
        xdg_data_home: Some(t.path().join("data").to_string_lossy().into_owned()),
        cwd: t.path().to_path_buf(),
        now_secs: 1_700_000_600,
        gh_program: gh.program.clone(),
        notify_program: std::path::PathBuf::from("/nonexistent/notify-send"),
        curl_program: std::path::PathBuf::from("/nonexistent/curl"),
        secret_tool_program: std::path::PathBuf::from("/nonexistent/secret-tool"),
        groq_api_key: None,
        stdin_is_tty: false,
        stdout_is_tty: false,
        stderr_is_tty: false,
        no_color: false,
        term_is_dumb: false,
        utf8_locale: false,
    }
}

#[test]
fn cli_parses_notifications_flags_and_rejects_bad_args() {
    assert_eq!(
        parse(&["notifications".into()]).unwrap().command,
        Command::Notifications(NotificationsArgs { all: false })
    );
    assert_eq!(
        parse(&["notifications".into(), "--all".into()])
            .unwrap()
            .command,
        Command::Notifications(NotificationsArgs { all: true })
    );
    assert!(parse(&["notifications".into(), "--bogus".into()]).is_err());
    assert!(parse(&["notifications".into(), "extra".into()]).is_err());
}

#[test]
fn notifications_groups_by_repo_shows_counts_first_and_strips_hostile_titles() {
    let body = r#"[
        {
            "unread": true,
            "reason": "review_requested",
            "updated_at": "2023-11-14T22:13:20Z",
            "subject": {
                "type": "PullRequest",
                "title": "SECRET_TITLE \u001b[31mred\u001b[0m\nnext\tline"
            },
            "repository": { "full_name": "o/alpha\u001b[2J" }
        },
        {
            "unread": true,
            "reason": "mention",
            "updated_at": "2023-11-14T22:18:20Z",
            "subject": { "type": "Issue", "title": "Second unread" },
            "repository": { "full_name": "o/beta" }
        },
        {
            "unread": true,
            "reason": "assign",
            "updated_at": "2023-11-14T22:16:40Z",
            "subject": { "type": "Issue", "title": "Third unread" },
            "repository": { "full_name": "o/beta" }
        }
    ]"#;
    let t = TempDir::new();
    let gh = FakeGh::new(&[Route::ok("notifications*", body)]);
    let env = sandbox_env(&t, &gh);

    let (code, out, err) = run_cli(&env, &["notifications"]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.starts_with("3 notifications (3 unread) across 2 repositories."),
        "{out}"
    );
    let beta_pos = out.find("o/beta  (2 total, 2 unread)").expect(&out);
    let alpha_pos = out.find("o/alpha?[2J  (1 total, 1 unread)").expect(&out);
    assert!(
        beta_pos < alpha_pos,
        "highest unread repo should come first: {out}"
    );
    assert!(out.contains("SECRET_TITLE ?[31mred?[0m next line"), "{out}");
    assert!(!out.contains('\x1b'), "ESC must be stripped: {out:?}");
    assert!(
        !t.path().join("data").exists(),
        "notifications must not create db"
    );

    let calls = gh.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].starts_with(GET_PREFIX));
    assert!(calls[0].ends_with("notifications?per_page=50"));

    let (code_all, out_all, err_all) = run_cli(&env, &["notifications", "--all"]);
    assert_eq!(code_all, 0, "{err_all}");
    assert!(out_all.contains("3 notifications"), "{out_all}");
    let calls = gh.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls[1].ends_with("notifications?all=true&per_page=50"));
}

#[test]
fn notifications_handles_empty_lists_and_http_errors_cleanly() {
    let t = TempDir::new();
    let gh_empty = FakeGh::new(&[Route::ok("notifications*", "[]")]);
    let env_empty = sandbox_env(&t, &gh_empty);

    let (c1, o1, e1) = run_cli(&env_empty, &["notifications"]);
    assert_eq!(c1, 0, "{e1}");
    assert_eq!(o1, "No unread notifications.\n");

    let (c2, o2, e2) = run_cli(&env_empty, &["notifications", "--all"]);
    assert_eq!(c2, 0, "{e2}");
    assert_eq!(o2, "No notifications.\n");

    for (stderr, want) in [
        ("gh: Bad credentials (HTTP 401)", "gh auth login"),
        (
            "gh: Resource not accessible by personal access token (HTTP 403)",
            "notifications",
        ),
        ("gh: Not Found (HTTP 404)", "HTTP 404"),
        ("gh: API rate limit exceeded (HTTP 429)", "rate limit"),
    ] {
        let gh = FakeGh::new(&[Route::fail("notifications*", 1, stderr)]);
        let env = sandbox_env(&t, &gh);
        let (code, out, err) = run_cli(&env, &["notifications"]);
        assert_eq!(code, 1);
        assert!(out.is_empty());
        assert!(err.contains(want), "missing {want:?} in {err}");
    }
}

#[test]
fn ask_online_uses_only_unread_notification_count_and_offline_never_calls_gh() {
    let t = TempDir::new();
    let code_dir = t.path().join("code");
    let proj = code_dir.join("proj");
    fs::create_dir_all(&proj).unwrap();
    git(&proj, &["init", "-q", "-b", "main"]);

    let notif_json = r#"[
        {
            "unread": true,
            "reason": "mention",
            "subject": { "type": "Issue", "title": "PRIVATE_NOTIF_TITLE_DO_NOT_LEAK" },
            "repository": { "full_name": "o/other" }
        },
        {
            "unread": true,
            "reason": "assign",
            "subject": { "type": "PullRequest", "title": "SECOND_PRIVATE_TITLE" },
            "repository": { "full_name": "o/other" }
        },
        {
            "unread": false,
            "reason": "subscribed",
            "subject": { "type": "Issue", "title": "ALREADY_READ_TITLE" },
            "repository": { "full_name": "o/other" }
        }
    ]"#;
    let gh = FakeGh::new(&[Route::ok("notifications*", notif_json)]);
    let env = sandbox_env(&t, &gh);

    // Offline `ask --dry-run` must never touch `gh`.
    let (code_off, dry_off, err_off) = run_cli(
        &env,
        &["ask", "--dry-run", "--root", code_dir.to_str().unwrap()],
    );
    assert_eq!(code_off, 0, "{err_off}");
    assert!(
        gh.calls().is_empty(),
        "offline ask called gh: {:?}",
        gh.calls()
    );
    assert!(!dry_off.contains("unread on GitHub"));

    // Online `ask --dry-run --online` includes the numeric unread count only, never titles.
    let (code_on, dry_on, err_on) = run_cli(
        &env,
        &[
            "ask",
            "--dry-run",
            "--online",
            "--root",
            code_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(code_on, 0, "{err_on}");
    assert!(
        dry_on.contains("2 notifications are unread on GitHub."),
        "{dry_on}"
    );
    assert!(
        !dry_on.contains("PRIVATE_NOTIF_TITLE_DO_NOT_LEAK"),
        "{dry_on}"
    );
    assert!(!dry_on.contains("SECOND_PRIVATE_TITLE"), "{dry_on}");
    assert!(!dry_on.contains("ALREADY_READ_TITLE"), "{dry_on}");
    let calls = gh.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].ends_with("notifications?per_page=50"));

    // If notifications lookup fails (e.g. 403 missing scope), `ask --online` still succeeds.
    let gh_403 = FakeGh::new(&[Route::fail(
        "notifications*",
        1,
        "gh: Resource not accessible (HTTP 403)",
    )]);
    let env_403 = sandbox_env(&t, &gh_403);
    let (code_403, dry_403, err_403) = run_cli(
        &env_403,
        &[
            "ask",
            "--dry-run",
            "--online",
            "--root",
            code_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(code_403, 0, "{err_403}");
    assert!(!dry_403.contains("unread on GitHub"));
}
