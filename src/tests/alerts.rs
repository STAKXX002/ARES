use crate::alerts::{escape_markup, evaluate, format_notification, send, AlertKind, PendingAlert};
use crate::app::{self, run, Env};
use crate::cli::{
    completions, help_text, man_page, parse, AlertsAction, Command, ReposArgs, Shell,
};
use crate::config::{data_path_from, Config};
use crate::repo::{RepoReport, RepoState};
use crate::store::{AlertRow, Store};
use crate::tests::util::{git, TempDir};
use crate::watch::Clock;
use std::fs;
use std::ops::ControlFlow;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

struct MultiClock {
    times: Vec<u64>,
    idx: usize,
}

impl MultiClock {
    fn new(times: Vec<u64>) -> Self {
        Self { times, idx: 0 }
    }
}

impl Clock for MultiClock {
    fn now_secs(&self) -> u64 {
        self.times[self.idx.min(self.times.len() - 1)]
    }

    fn sleep(&mut self, _: Duration) -> ControlFlow<()> {
        if self.idx + 1 >= self.times.len() {
            ControlFlow::Break(())
        } else {
            self.idx += 1;
            ControlFlow::Continue(())
        }
    }
}

fn make_state(conflicted: usize, ahead: Option<u32>) -> RepoState {
    RepoState {
        branch: Some("main".into()),
        detached: false,
        unborn: false,
        upstream: ahead.map(|_| "origin/main".to_string()),
        ahead,
        behind: ahead.map(|_| 0),
        staged: 0,
        unstaged: 0,
        untracked: 0,
        conflicted,
        changed_files: conflicted,
    }
}

fn make_report(path: &str, state: Result<RepoState, String>) -> RepoReport {
    RepoReport::new(Path::new(path), state)
}

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, body).unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    // Sync file descriptor metadata to avoid ETXTBSY when immediately executed.
    let f = fs::File::open(&p).unwrap();
    f.sync_all().unwrap();
    p
}

fn sandbox_env(t: &TempDir, notify_program: PathBuf) -> Env {
    Env {
        home: Some(t.path().join("home")),
        xdg_config_home: Some(t.path().join("cfg").to_string_lossy().into_owned()),
        xdg_data_home: Some(t.path().join("data").to_string_lossy().into_owned()),
        cwd: t.path().to_path_buf(),
        now_secs: 1_700_000_000,
        gh_program: PathBuf::from("/nonexistent/gh"),
        notify_program,
        stdout_is_tty: false,
        stderr_is_tty: false,
        no_color: false,
        term_is_dumb: false,
        utf8_locale: false,
    }
}

#[test]
fn config_defaults_and_validates_alerts_section() {
    let cfg = Config::default();
    assert!(!cfg.alerts.enabled);
    assert_eq!(cfg.alerts.unpushed_days, 3);

    let parsed = Config::from_toml("[alerts]\nenabled = true\nunpushed_days = 7\n", None).unwrap();
    assert!(parsed.alerts.enabled);
    assert_eq!(parsed.alerts.unpushed_days, 7);

    assert!(Config::from_toml("[alerts]\nunpushed_days = 0\n", None).is_err());
    assert!(Config::from_toml("[alerts]\nunpushed_days = 366\n", None).is_err());
    assert!(Config::from_toml("[alerts]\nenabled = \"yes\"\n", None).is_err());
}

#[test]
fn evaluate_conflict_and_unpushed_episode_lifecycle() {
    let r_path = "/tmp/nonexistent/webshop";
    let t0 = 1_000_000u64;
    let day = 86_400u64;

    // 1. New conflict alerts immediately; new unpushed opens episode without alerting yet.
    let reports = vec![make_report(r_path, Ok(make_state(2, Some(3))))];
    let e1 = evaluate(&reports, &[], t0, 3);
    assert_eq!(e1.upserts.len(), 2);
    assert_eq!(e1.pending.len(), 1);
    assert_eq!(e1.pending[0].kind, AlertKind::Conflict);
    assert!(e1.deletes.is_empty());

    // 2. Conflict already alerted, unpushed at 2 days (< 3 days) -> no alerts.
    let existing = vec![
        AlertRow {
            path: r_path.into(),
            kind: "conflict".into(),
            first_seen: t0,
            alerted_at: Some(t0),
        },
        AlertRow {
            path: r_path.into(),
            kind: "unpushed".into(),
            first_seen: t0,
            alerted_at: None,
        },
    ];
    let e2 = evaluate(&reports, &existing, t0 + 2 * day, 3);
    assert!(e2.pending.is_empty());
    assert!(e2.deletes.is_empty());

    // 3. Unpushed reaches 3 days -> fires once.
    let e3 = evaluate(&reports, &existing, t0 + 3 * day, 3);
    assert_eq!(e3.pending.len(), 1);
    assert_eq!(e3.pending[0].kind, AlertKind::Unpushed);
    assert_eq!(e3.pending[0].age_days, 3);

    // 4. Unreadable repo must NOT resolve existing episodes.
    let unreadable = vec![make_report(r_path, Err("git failed".into()))];
    let e4 = evaluate(&unreadable, &existing, t0 + 4 * day, 3);
    assert!(e4.deletes.is_empty());
    assert!(e4.pending.is_empty());

    // 5. Resolved repo deletes both rows so a future occurrence alerts again.
    let clean = vec![make_report(r_path, Ok(make_state(0, Some(0))))];
    let e5 = evaluate(&clean, &existing, t0 + 5 * day, 3);
    assert_eq!(e5.deletes.len(), 2);
    assert!(e5.pending.is_empty());
}

#[test]
fn format_notification_disambiguates_duplicate_names_escapes_markup_and_caps_lines() {
    assert_eq!(escape_markup("a<b>&\"c\""), "a&lt;b&gt;&amp;&quot;c&quot;");

    let mut pending = vec![
        PendingAlert {
            key: "/code/webshop".into(),
            path: PathBuf::from("/code/webshop"),
            name: "webshop".into(),
            kind: AlertKind::Conflict,
            count: 2,
            age_days: 0,
        },
        PendingAlert {
            key: "/code/archive/webshop".into(),
            path: PathBuf::from("/code/archive/webshop"),
            name: "webshop".into(),
            kind: AlertKind::Conflict,
            count: 1,
            age_days: 0,
        },
        PendingAlert {
            key: "/code/bad".into(),
            path: PathBuf::from("/code/bad"),
            name: "<b>\x1b[31m\u{202e}shop&co</b>".into(),
            kind: AlertKind::Unpushed,
            count: 3,
            age_days: 4,
        },
    ];
    for i in 0..7 {
        pending.push(PendingAlert {
            key: format!("/code/extra-{i}"),
            path: PathBuf::from(format!("/code/extra-{i}")),
            name: format!("extra-{i}"),
            kind: AlertKind::Unpushed,
            count: 1,
            age_days: 3,
        });
    }

    let (title, body) = format_notification(&pending);
    assert_eq!(title, "ARES: 10 alerts");
    assert!(
        body.contains("code/webshop: merge conflict (2 files)"),
        "{body}"
    );
    assert!(
        body.contains("archive/webshop: merge conflict (1 file)"),
        "{body}"
    );
    assert!(body.contains("&lt;b&gt;"), "{body}");
    assert!(body.contains("shop&amp;co"), "{body}");
    assert!(!body.contains("\x1b["), "{body:?}");
    assert!(!body.contains('\u{202e}'), "{body:?}");
    assert!(body.contains("...and 2 more"), "{body}");
    assert_eq!(body.lines().count(), 9, "{body}");
}

#[test]
fn send_runs_without_shell_uses_separator_handles_failure_and_timeout() {
    let t = TempDir::new();
    let log = t.path().join("args.log");
    let ok_script = write_script(
        t.path(),
        "fake-notify-ok",
        &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", log.display()),
    );
    send(&ok_script, "-s", "$(echo pwned)", Duration::from_secs(5)).unwrap();
    let recorded = fs::read_to_string(&log).unwrap();
    let lines: Vec<&str> = recorded.lines().collect();
    assert_eq!(
        lines,
        vec![
            "--app-name=ARES",
            "--urgency=normal",
            "--",
            "-s",
            "$(echo pwned)"
        ]
    );

    let fail_script = write_script(
        t.path(),
        "fake-notify-fail",
        "#!/bin/sh\necho 'dbus \x1b[31merror' >&2\nexit 1\n",
    );
    let err = send(&fail_script, "ARES", "body", Duration::from_secs(5)).unwrap_err();
    assert!(err.contains("status 1"), "{err}");
    assert!(err.contains("dbus"), "{err}");
    assert!(!err.contains("\x1b["), "{err:?}");

    let slow_script = write_script(t.path(), "fake-notify-slow", "#!/bin/sh\nsleep 5\n");
    let err = send(&slow_script, "ARES", "body", Duration::from_millis(200)).unwrap_err();
    assert!(err.contains("timed out"), "{err}");
}

fn create_conflicted_repo(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    fs::write(dir.join("shared.txt"), "base\n").unwrap();
    git(dir, &["add", "shared.txt"]);
    git(dir, &["commit", "-q", "-m", "base"]);
    git(dir, &["checkout", "-q", "-b", "other"]);
    fs::write(dir.join("shared.txt"), "other\n").unwrap();
    git(dir, &["commit", "-q", "-am", "other"]);
    git(dir, &["checkout", "-q", "main"]);
    fs::write(dir.join("shared.txt"), "main\n").unwrap();
    git(dir, &["commit", "-q", "-am", "main"]);
    let _ = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["merge", "other"])
        .output()
        .unwrap();
}

#[test]
fn watch_alerts_once_across_restart_logs_count_and_excludes_notes() {
    let t = TempDir::new();
    let code = t.path().join("code");
    let repo = code.join("webshop");
    create_conflicted_repo(&repo);

    fs::create_dir_all(t.path().join("cfg/ares")).unwrap();
    fs::write(
        t.path().join("cfg/ares/config.toml"),
        format!(
            "[scan]\nroots = [\"{}\"]\n[alerts]\nenabled = true\nunpushed_days = 3\n",
            code.display()
        ),
    )
    .unwrap();

    let calls_log = t.path().join("calls.log");
    let notify = write_script(
        t.path(),
        "fake-notify",
        &format!(
            "#!/bin/sh\necho '---' >> '{0}'\nprintf '%s\\n' \"$@\" >> '{0}'\n",
            calls_log.display()
        ),
    );
    let env = sandbox_env(&t, notify);

    // Save a private note on the conflicted repo; it must never enter the alert.
    let mut note_env = env.clone();
    note_env.cwd = repo.clone();
    let (mut o, mut e) = (Vec::new(), Vec::new());
    let nc = run(
        &["note".into(), "SECRET_NOTE_VALUE".into()],
        &note_env,
        &mut o,
        &mut e,
    );
    assert_eq!(nc, 0, "{}", String::from_utf8_lossy(&e));

    // First watch run alerts once and logs count.
    let (mut out1, mut err1) = (Vec::new(), Vec::new());
    let mut c1 = MultiClock::new(vec![1_700_000_000]);
    let code1 = app::watch_with_clock(
        &crate::cli::Global::default(),
        &ReposArgs::default(),
        &env,
        &mut c1,
        &mut out1,
        &mut err1,
    );
    assert_eq!(code1, 0, "{}", String::from_utf8_lossy(&err1));
    let out1_s = String::from_utf8(out1).unwrap();
    assert!(out1_s.contains("sent desktop alert (1 issue)"), "{out1_s}");
    let logged = fs::read_to_string(&calls_log).unwrap();
    assert_eq!(logged.matches("---\n").count(), 1, "{logged}");
    assert!(logged.contains("webshop: merge conflict"), "{logged}");
    assert!(!logged.contains("SECRET_NOTE_VALUE"), "{logged}");

    // Restarted watch run must NOT re-alert while conflict persists.
    let (mut out2, mut err2) = (Vec::new(), Vec::new());
    let mut c2 = MultiClock::new(vec![1_700_001_800]);
    app::watch_with_clock(
        &crate::cli::Global::default(),
        &ReposArgs::default(),
        &env,
        &mut c2,
        &mut out2,
        &mut err2,
    );
    assert!(!String::from_utf8(out2)
        .unwrap()
        .contains("sent desktop alert"));
    assert_eq!(
        fs::read_to_string(&calls_log)
            .unwrap()
            .matches("---\n")
            .count(),
        1
    );

    // Resolve conflict, watch sees clean, then conflict returns -> alerts again.
    git(&repo, &["merge", "--abort"]);
    let (mut o3, mut e3) = (Vec::new(), Vec::new());
    app::watch_with_clock(
        &crate::cli::Global::default(),
        &ReposArgs::default(),
        &env,
        &mut MultiClock::new(vec![1_700_003_600]),
        &mut o3,
        &mut e3,
    );
    let _ = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["merge", "other"])
        .output()
        .unwrap();
    let (mut o4, mut e4) = (Vec::new(), Vec::new());
    app::watch_with_clock(
        &crate::cli::Global::default(),
        &ReposArgs::default(),
        &env,
        &mut MultiClock::new(vec![1_700_005_400]),
        &mut o4,
        &mut e4,
    );
    assert!(String::from_utf8(o4)
        .unwrap()
        .contains("sent desktop alert (1 issue)"));
    assert_eq!(
        fs::read_to_string(&calls_log)
            .unwrap()
            .matches("---\n")
            .count(),
        2
    );
}

#[test]
fn watch_alerts_failure_logs_once_and_marks_all_sent_including_overflow() {
    let t = TempDir::new();
    let code = t.path().join("code");
    for i in 0..10 {
        create_conflicted_repo(&code.join(format!("app-{i}")));
    }
    fs::create_dir_all(t.path().join("cfg/ares")).unwrap();
    fs::write(
        t.path().join("cfg/ares/config.toml"),
        format!(
            "[scan]\nroots = [\"{}\"]\n[alerts]\nenabled = true\n",
            code.display()
        ),
    )
    .unwrap();

    // Missing notify-send across 2 cycles: log warning ONCE and keep all 10 unalerted.
    let env_bad = sandbox_env(&t, PathBuf::from("/nonexistent/notify-send"));
    let (mut out_b, mut err_b) = (Vec::new(), Vec::new());
    app::watch_with_clock(
        &crate::cli::Global::default(),
        &ReposArgs::default(),
        &env_bad,
        &mut MultiClock::new(vec![1_700_000_000, 1_700_001_800]),
        &mut out_b,
        &mut err_b,
    );
    let err_s = String::from_utf8(err_b).unwrap();
    assert_eq!(
        err_s.matches("desktop alert failed").count(),
        1,
        "must log failure only once: {err_s}"
    );
    let db = data_path_from(
        env_bad.xdg_data_home.as_deref(),
        env_bad.home.as_deref().and_then(Path::to_str),
    )
    .unwrap();
    let rows = Store::open_existing(&db)
        .unwrap()
        .unwrap()
        .load_alert_state()
        .unwrap();
    assert_eq!(rows.len(), 10);
    assert!(rows.iter().all(|r| r.alerted_at.is_none()));

    // Now notify-send works: sends 1 combined alert covering all 10 (8 + "...and 2 more")
    // and marks all 10 as sent.
    let notify = write_script(t.path(), "ok-notify", "#!/bin/sh\nexit 0\n");
    let env_ok = sandbox_env(&t, notify);
    let (mut out_o, mut err_o) = (Vec::new(), Vec::new());
    app::watch_with_clock(
        &crate::cli::Global::default(),
        &ReposArgs::default(),
        &env_ok,
        &mut MultiClock::new(vec![1_700_003_600]),
        &mut out_o,
        &mut err_o,
    );
    let out_s = String::from_utf8(out_o).unwrap();
    assert!(out_s.contains("sent desktop alert (10 issues)"), "{out_s}");
    let rows_after = Store::open_existing(&db)
        .unwrap()
        .unwrap()
        .load_alert_state()
        .unwrap();
    assert_eq!(rows_after.len(), 10);
    assert!(
        rows_after
            .iter()
            .all(|r| r.alerted_at == Some(1_700_003_600)),
        "all 10 alerts including overflow must be marked sent: {rows_after:?}"
    );
}

#[test]
fn cli_alerts_test_and_disabled_default() {
    assert_eq!(
        parse(&["alerts".into(), "test".into()]).unwrap().command,
        Command::Alerts(AlertsAction::Test)
    );
    assert!(parse(&["alerts".into()]).is_err());
    assert!(parse(&["alerts".into(), "bogus".into()]).is_err());
    assert!(parse(&["alerts".into(), "test".into(), "extra".into()]).is_err());
    assert!(help_text().contains("alerts test"));
    assert!(man_page().contains("ares alerts test"));
    assert!(completions(Shell::Bash).contains("alerts)"));
    assert!(completions(Shell::Zsh).contains("alerts)"));
    assert!(completions(Shell::Fish).contains("__fish_seen_subcommand_from alerts"));

    let t = TempDir::new();
    let log = t.path().join("test-alert.log");
    let notify = write_script(
        t.path(),
        "test-notify",
        &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n", log.display()),
    );
    // Works even with default config ([alerts] enabled = false).
    let env = sandbox_env(&t, notify);
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let c = run(&["alerts".into(), "test".into()], &env, &mut out, &mut err);
    assert_eq!(c, 0, "{}", String::from_utf8_lossy(&err));
    assert!(String::from_utf8(out)
        .unwrap()
        .contains("Sent test notification."));
    assert!(!t.path().join("data/ares/ares.db").exists());
    assert!(fs::read_to_string(&log)
        .unwrap()
        .contains("ARES: test alert"));

    // Fails cleanly when notify-send is missing.
    let bad_env = sandbox_env(&t, PathBuf::from("/nonexistent/notify-send"));
    let (mut out2, mut err2) = (Vec::new(), Vec::new());
    let c2 = run(
        &["alerts".into(), "test".into()],
        &bad_env,
        &mut out2,
        &mut err2,
    );
    assert_eq!(c2, 1);
    assert!(String::from_utf8(err2)
        .unwrap()
        .contains("could not run notify-send"));
}
