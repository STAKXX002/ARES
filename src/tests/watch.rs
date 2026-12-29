use crate::app::{self, run, Env};
use crate::cli::{parse, Command};
use crate::config::data_path_from;
use crate::store::Store;
use crate::tests::util::{git, init_repo, FakeGh, TempDir};
use crate::watch::{run_loop, Clock};
use rusqlite::Connection;
use std::fs;
use std::ops::ControlFlow;
use std::time::Duration;

struct FakeClock {
    now: u64,
    remaining_sleeps: usize,
    sleeps: Vec<Duration>,
}

impl FakeClock {
    fn new(start: u64, total_cycles: usize) -> Self {
        Self {
            now: start,
            remaining_sleeps: total_cycles.saturating_sub(1),
            sleeps: Vec::new(),
        }
    }
}

impl Clock for FakeClock {
    fn now_secs(&self) -> u64 {
        self.now
    }

    fn sleep(&mut self, duration: Duration) -> ControlFlow<()> {
        self.sleeps.push(duration);
        self.now += duration.as_secs();
        if self.remaining_sleeps == 0 {
            ControlFlow::Break(())
        } else {
            self.remaining_sleeps -= 1;
            ControlFlow::Continue(())
        }
    }
}

fn sandbox_env(t: &TempDir, gh: &FakeGh) -> Env {
    Env {
        home: Some(t.path().join("home")),
        xdg_config_home: Some(t.path().join("cfg").to_string_lossy().into_owned()),
        xdg_data_home: Some(t.path().join("data").to_string_lossy().into_owned()),
        cwd: t.path().to_path_buf(),
        now_secs: 1_700_000_000,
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
fn cli_parses_watch_interval_and_rejects_out_of_range() {
    match parse(&["watch".into()]).unwrap().command {
        Command::Watch(r) => assert_eq!(r.interval, None),
        other => panic!("{other:?}"),
    }
    match parse(&[
        "watch".into(),
        "--interval".into(),
        "5".into(),
        "/tmp/code".into(),
    ])
    .unwrap()
    .command
    {
        Command::Watch(r) => {
            assert_eq!(r.interval, Some(5));
            assert_eq!(r.roots, vec![std::path::PathBuf::from("/tmp/code")]);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        match parse(&["watch".into(), "--interval=1440".into()])
            .unwrap()
            .command
        {
            Command::Watch(r) => r.interval,
            _ => None,
        },
        Some(1440)
    );
    assert!(parse(&["watch".into(), "--interval".into(), "4".into()]).is_err());
    assert!(parse(&["watch".into(), "--interval".into(), "1441".into()]).is_err());
    assert!(parse(&["watch".into(), "--interval".into(), "ten".into()]).is_err());
    assert!(parse(&["watch".into(), "--dirty".into()]).is_err());
}

#[test]
fn watch_loop_logs_failed_cycles_cleanly_and_continues() {
    let mut clock = FakeClock::new(1_700_000_000, 3);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut seen_times = Vec::new();

    run_loop(
        &mut clock,
        Duration::from_secs(1800),
        &mut out,
        &mut err,
        |cycle, at, _| {
            seen_times.push((cycle, at));
            if cycle == 2 {
                Err("transient \x1b[31mdb\nerror".to_string())
            } else {
                Ok(format!("cycle {cycle}: ok"))
            }
        },
    );

    assert_eq!(
        seen_times,
        vec![(1, 1_700_000_000), (2, 1_700_001_800), (3, 1_700_003_600),]
    );
    assert_eq!(clock.sleeps, vec![Duration::from_secs(1800); 3]);

    let stdout = String::from_utf8(out).unwrap();
    let stderr = String::from_utf8(err).unwrap();
    assert_eq!(stdout, "cycle 1: ok\ncycle 3: ok\n");
    assert_eq!(stderr.lines().count(), 1, "{stderr:?}");
    assert!(stderr.contains("watch cycle 2 failed: transient [31mdb error"));
    assert!(!stderr.contains('\x1b'));
}

#[test]
fn watch_records_snapshots_offline_by_default_and_leaves_repos_unchanged() {
    let t = TempDir::new();
    let code = t.path().join("code");
    let proj = code.join("proj");
    fs::create_dir_all(&proj).unwrap();
    git(&proj, &["init", "-q", "-b", "main"]);
    fs::write(proj.join("README.md"), "hi\n").unwrap();
    git(&proj, &["add", "README.md"]);
    git(
        &proj,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "-m",
            "init",
        ],
    );
    let index_before = fs::read(proj.join(".git/index")).unwrap();

    let gh = FakeGh::new(&[]);
    let env = sandbox_env(&t, &gh);
    let args = match parse(&[
        "watch".into(),
        "--interval".into(),
        "15".into(),
        "--root".into(),
        code.to_string_lossy().into_owned(),
    ])
    .unwrap()
    {
        crate::cli::Invocation {
            command: Command::Watch(r),
            ..
        } => r,
        other => panic!("{other:?}"),
    };

    let mut clock = FakeClock::new(1_700_000_000, 3);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code_exit = app::watch_with_clock(
        &Default::default(),
        &args,
        &env,
        &mut clock,
        &mut out,
        &mut err,
    );
    assert_eq!(code_exit, 0, "{}", String::from_utf8_lossy(&err));
    assert!(gh.calls().is_empty(), "offline watch must never call gh");
    assert_eq!(clock.sleeps, vec![Duration::from_secs(900); 3]);
    assert_eq!(fs::read(proj.join(".git/index")).unwrap(), index_before);

    let db = data_path_from(
        env.xdg_data_home.as_deref(),
        env.home.as_deref().and_then(|p| p.to_str()),
    )
    .unwrap();
    let store = Store::open_existing(&db).unwrap().unwrap();
    let scans = store.recent_scans(10).unwrap();
    assert_eq!(scans.len(), 3);
    assert_eq!(scans[0].started_at, 1_700_001_800);
    assert_eq!(scans[1].started_at, 1_700_000_900);
    assert_eq!(scans[2].started_at, 1_700_000_000);
    assert!(scans.iter().all(|s| s.repo_count == 1));
}

#[test]
fn watch_ignores_online_every_and_stays_offline() {
    let t = TempDir::new();
    let code = t.path().join("code");
    let proj = code.join("proj");
    fs::create_dir_all(&proj).unwrap();
    git(&proj, &["init", "-q", "-b", "main"]);
    git(
        &proj,
        &["remote", "add", "origin", "https://github.com/o/proj.git"],
    );

    let gh = FakeGh::new(&[]);
    let env = sandbox_env(&t, &gh);
    let cfg_dir = t.path().join("cfg/ares");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(
        cfg_dir.join("config.toml"),
        format!(
            "[scan]\nroots = [{}]\n[watch]\ninterval_minutes = 5\nonline_every = 2\n",
            serde_json::to_string(code.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();

    let inv = parse(&["watch".into()]).unwrap();
    let args = match inv.command {
        Command::Watch(r) => r,
        other => panic!("{other:?}"),
    };
    let mut clock = FakeClock::new(1_700_000_000, 4);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let exit = app::watch_with_clock(&inv.global, &args, &env, &mut clock, &mut out, &mut err);
    assert_eq!(exit, 0, "{}", String::from_utf8_lossy(&err));

    let stdout = String::from_utf8(out).unwrap();
    let stderr = String::from_utf8(err).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 4, "{stdout}");
    for line in lines {
        assert!(
            !line.contains("github"),
            "watch must stay offline: {stdout}"
        );
    }
    assert!(
        stderr.contains("online_every") && stderr.contains("ignored"),
        "{stderr}"
    );
    assert!(gh.calls().is_empty(), "watch must never call gh");
}

#[test]
fn aborting_mid_cycle_leaves_database_consistent_and_previous_scans_intact() {
    let t = TempDir::new();
    let repo = init_repo();
    let reports = crate::repo::inspect_all(&[repo.path().to_path_buf()], Duration::from_secs(5), 1);
    let db = t.path().join("data/ares/ares.db");

    {
        let mut store = Store::open(&db).unwrap();
        let rec = store.record_scan(1_700_000_000, &reports).unwrap();
        assert_eq!(rec.id, 1);
    }

    // Open raw SQLite connection, start a transaction, write partial rows, and drop
    // without committing to simulate SIGKILL / crash mid-cycle.
    {
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
        conn.execute(
            "INSERT INTO scans (started_at, repo_count) VALUES (1700000300, 99)",
            [],
        )
        .unwrap();
        let partial_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO repo_snapshots (scan_id, path, name) VALUES (?1, '/tmp/x', 'x')",
            [partial_id],
        )
        .unwrap();
    }

    let mut store = Store::open(&db).unwrap();
    let scans = store.recent_scans(10).unwrap();
    assert_eq!(scans.len(), 1, "uncommitted partial cycle must roll back");
    assert_eq!(scans[0].started_at, 1_700_000_000);
    assert_eq!(scans[0].repo_count, 1);

    // Subsequent writes succeed cleanly.
    let next = store.record_scan(1_700_000_600, &reports).unwrap();
    assert_eq!(store.recent_scans(10).unwrap().len(), 2);
    assert_eq!(next.started_at, 1_700_000_600);
}

#[test]
fn watch_requires_roots_upfront() {
    let t = TempDir::new();
    let gh = FakeGh::new(&[]);
    let env = sandbox_env(&t, &gh);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run(&["watch".into()], &env, &mut out, &mut err);
    assert_eq!(code, 2);
    assert!(String::from_utf8(err).unwrap().contains("no scan roots"));
}
