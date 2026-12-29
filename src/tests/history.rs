use crate::ai::answer::{check, parse as parse_answer, Verdict};
use crate::app::{run, Env};
use crate::facts::{build_full, Kind};
use crate::history::{dirty_days_for, summarize};
use crate::render::{history as render_history, RenderOptions};
use crate::repo::{RepoReport, RepoState};
use crate::stale::StaleReport;
use crate::store::Store;
use crate::tests::util::{git, FakeGh, TempDir};
use crate::voice::Voice;
use std::fs;
use std::path::Path;

const DAY: u64 = 86_400;

fn mk_state(branch: &str, changed: usize, ahead: Option<u32>) -> RepoState {
    RepoState {
        branch: Some(branch.into()),
        detached: false,
        unborn: false,
        upstream: ahead.map(|_| format!("origin/{branch}")),
        ahead,
        behind: ahead.map(|_| 0),
        staged: changed,
        unstaged: 0,
        untracked: 0,
        conflicted: 0,
        changed_files: changed,
    }
}

fn rep(path: &str, branch: &str, changed: usize, ahead: Option<u32>) -> RepoReport {
    RepoReport::new(Path::new(path), Ok(mk_state(branch, changed, ahead)))
}

fn broken(path: &str) -> RepoReport {
    RepoReport::new(Path::new(path), Err("unreadable".into()))
}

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

fn sandbox_env(t: &TempDir, now_secs: u64) -> Env {
    let gh = FakeGh::new(&[]);
    Env {
        home: Some(t.path().join("home")),
        xdg_config_home: Some(t.path().join("cfg").to_string_lossy().into_owned()),
        xdg_data_home: Some(t.path().join("data").to_string_lossy().into_owned()),
        cwd: t.path().to_path_buf(),
        now_secs,
        gh_program: gh.program,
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
fn dirty_streaks_survive_scan_gaps_and_reset_on_clean_or_error() {
    let t = TempDir::new();
    let db = t.path().join("data/ares/ares.db");
    let t0 = 1_700_000_000;
    {
        let mut store = Store::open(&db).unwrap();
        // Scan 1 at t0: both dirty, steady already unpushed.
        store
            .record_scan(
                t0,
                &[
                    rep("/r/steady", "main", 2, Some(1)),
                    rep("/r/reset", "main", 1, Some(1)),
                    rep("/r/glitched", "main", 3, None),
                ],
            )
            .unwrap();
        // 10-day gap before scan 2: `reset` was cleaned, `glitched` unreadable.
        store
            .record_scan(
                t0 + 10 * DAY,
                &[
                    rep("/r/steady", "main", 4, Some(2)),
                    rep("/r/reset", "main", 0, None),
                    broken("/r/glitched"),
                ],
            )
            .unwrap();
        // Scan 3 at t0 + 12 days: all dirty, `reset` has 1 unpushed commit (latest only).
        store
            .record_scan(
                t0 + 12 * DAY,
                &[
                    rep("/r/steady", "main", 5, Some(2)),
                    rep("/r/reset", "main", 2, Some(1)),
                    rep("/r/glitched", "main", 1, None),
                ],
            )
            .unwrap();
    }

    let store = Store::open_existing(&db).unwrap().unwrap();
    let scans = store.snapshots_since(0).unwrap();
    let now = t0 + 13 * DAY;
    let hist = summarize(&scans, 30, now);
    assert_eq!(hist.scan_count, 3);

    let find = |p: &str| hist.repos.iter().find(|r| r.path == Path::new(p)).unwrap();
    let steady = find("/r/steady");
    assert_eq!(steady.consecutive_dirty_scans, 3);
    assert_eq!(steady.dirty_since, Some(t0));
    assert_eq!(steady.consecutive_unpushed_scans, 3);
    assert!(steady.unpushed_persisted);

    let reset = find("/r/reset");
    assert_eq!(reset.consecutive_dirty_scans, 1);
    assert_eq!(reset.dirty_since, Some(t0 + 12 * DAY));
    assert_eq!(reset.consecutive_unpushed_scans, 1);
    assert!(!reset.unpushed_persisted);

    let glitched = find("/r/glitched");
    assert_eq!(glitched.consecutive_dirty_scans, 1);
    assert_eq!(glitched.dirty_since, Some(t0 + 12 * DAY));
}

#[test]
fn history_handles_appearing_disappearing_repos_and_branch_changes() {
    let t = TempDir::new();
    let db = t.path().join("data/ares/ares.db");
    let t0 = 1_700_000_000;
    {
        let mut store = Store::open(&db).unwrap();
        store
            .record_scan(
                t0,
                &[
                    rep("/r/hopper", "main", 0, None),
                    rep("/r/ephemeral", "dev", 1, None),
                ],
            )
            .unwrap();
        store
            .record_scan(
                t0 + 2 * DAY,
                &[
                    rep("/r/hopper", "feat-a", 1, None),
                    rep("/r/ephemeral", "hotfix", 2, None),
                    rep("/r/newcomer", "main", 1, None),
                ],
            )
            .unwrap();
        store
            .record_scan(
                t0 + 5 * DAY,
                &[
                    rep("/r/hopper", "main", 1, None),
                    rep("/r/newcomer", "main", 3, None),
                ],
            )
            .unwrap();
    }

    let store = Store::open_existing(&db).unwrap().unwrap();
    let scans = store.snapshots_since(0).unwrap();
    let hist = summarize(&scans, 30, t0 + 6 * DAY);
    let find = |p: &str| hist.repos.iter().find(|r| r.path == Path::new(p)).unwrap();

    let hopper = find("/r/hopper");
    assert_eq!(hopper.branch_changes.len(), 2);
    assert_eq!(hopper.branch_changes[0].from, "main");
    assert_eq!(hopper.branch_changes[0].to, "feat-a");
    assert_eq!(hopper.branch_changes[0].at, t0 + 2 * DAY);
    assert_eq!(hopper.branch_changes[1].from, "feat-a");
    assert_eq!(hopper.branch_changes[1].to, "main");
    assert_eq!(hopper.branch_changes[1].at, t0 + 5 * DAY);

    let newcomer = find("/r/newcomer");
    assert_eq!(newcomer.scans_seen, 2);
    assert_eq!(newcomer.first_seen, t0 + 2 * DAY);
    assert_eq!(newcomer.consecutive_dirty_scans, 2);
    assert!(newcomer.still_present);

    let eph = find("/r/ephemeral");
    assert!(!eph.still_present);
    assert_eq!(eph.consecutive_dirty_scans, 0);
    assert_eq!(eph.dirty_since, None);
    assert_eq!(eph.branch_changes.len(), 1);
    assert_eq!(eph.branch_changes[0].from, "dev");
    assert_eq!(eph.branch_changes[0].to, "hotfix");
}

#[test]
fn retention_pruning_and_same_name_in_two_folders_work_cleanly() {
    let t = TempDir::new();
    let db = t.path().join("data/ares/ares.db");
    let t0 = 1_700_000_000;
    {
        let mut store = Store::open(&db).unwrap();
        for d in 0..5 {
            store
                .record_scan_keeping(
                    t0 + d * DAY,
                    &[
                        rep("/work/app", "main", (d + 1) as usize, None),
                        rep("/personal/app", "topic", 0, None),
                    ],
                    3,
                )
                .unwrap();
        }
    }

    let env = sandbox_env(&t, t0 + 5 * DAY);
    let (code, out, err) = run_cli(&env, &["history", "app"]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("3 scans, 2 repositories"),
        "expected only 3 retained scans and both app paths: {out}"
    );
    assert!(out.contains("app (/work/app)"), "{out}");
    assert!(out.contains("app (/personal/app)"), "{out}");
    assert!(
        out.contains("dirty for 3 scans"),
        "streak clipped cleanly at retained boundary: {out}"
    );
}

#[test]
fn history_and_changes_since_never_create_db_handle_few_scans_and_strip_controls() {
    let t = TempDir::new();
    let t0 = 1_700_000_000;
    let env_missing = sandbox_env(&t, t0 + 10 * DAY);

    let (c1, o1, e1) = run_cli(&env_missing, &["history"]);
    assert_eq!(c1, 0, "{e1}");
    assert!(o1.contains("No scan history yet"));
    assert!(!t.path().join("data").exists());

    let (c2, o2, e2) = run_cli(&env_missing, &["changes", "--since", "7"]);
    assert_eq!(c2, 0, "{e2}");
    assert!(o2.contains("No scan history yet"));
    assert!(!t.path().join("data").exists());

    let db = t.path().join("data/ares/ares.db");
    {
        let mut store = Store::open(&db).unwrap();
        // Outside 7-day window (20 days old):
        store
            .record_scan(t0, &[rep("/r/proj", "old-branch", 0, None)])
            .unwrap();
        // Inside 7-day window (only 1 scan so far):
        store
            .record_scan(
                t0 + 18 * DAY,
                &[rep(
                    "/r/proj\x1b[31m\u{202e}",
                    "feat\x1b[0m\u{202e}",
                    1,
                    None,
                )],
            )
            .unwrap();
    }

    let env_one_in_window = sandbox_env(&t, t0 + 20 * DAY);
    let (c3, o3, _) = run_cli(&env_one_in_window, &["history", "--days", "7"]);
    assert_eq!(c3, 0);
    assert!(o3.contains("Fewer than two scans"));

    let (c4, o4, _) = run_cli(&env_one_in_window, &["changes", "--since", "7"]);
    assert_eq!(c4, 0);
    assert!(o4.contains("Fewer than two scans"));

    // Plain `ares changes` compares last 2 overall scans regardless of window and stays intact.
    let (c5, o5, e5) = run_cli(&env_one_in_window, &["changes"]);
    assert_eq!(c5, 0, "{e5}");
    assert!(o5.contains("Comparing scan #1"));
    assert!(o5.contains("with scan #2"));

    // Add another scan inside the 7-day window:
    {
        let mut store = Store::open(&db).unwrap();
        store
            .record_scan(
                t0 + 19 * DAY,
                &[rep("/r/proj\x1b[31m\u{202e}", "main", 3, None)],
            )
            .unwrap();
    }
    let (c6, o6, e6) = run_cli(&env_one_in_window, &["changes", "--since", "7"]);
    assert_eq!(c6, 0, "{e6}");
    assert!(o6.contains("Comparing scan #2"), "{o6}");
    assert!(o6.contains("with scan #3"), "{o6}");
    assert!(o6.contains("files changed:"));
    assert!(!o6.contains('\x1b'));
    assert!(!o6.contains('\u{202e}'));

    // Check voices preserve exact fact lines in `history` and strip control/bidi chars.
    let mut fact_lines_by_voice = Vec::new();
    for v in Voice::ALL {
        let (code, out, err) = run_cli(
            &env_one_in_window,
            &["--voice", v.name(), "history", "--days", "30"],
        );
        assert_eq!(code, 0, "{err}");
        assert!(!out.contains('\x1b'));
        assert!(!out.contains('\u{202e}'));
        let fact_lines: Vec<String> = out
            .lines()
            .filter(|l| l.starts_with("proj"))
            .map(|l| l.to_string())
            .collect();
        assert_eq!(fact_lines.len(), 2, "{out}");
        fact_lines_by_voice.push(fact_lines);
    }
    assert_eq!(fact_lines_by_voice[0], fact_lines_by_voice[1]);
    assert_eq!(fact_lines_by_voice[0], fact_lines_by_voice[2]);

    // Check cheerful and deadpan add a remark line around the facts.
    let (_, plain_out, _) = run_cli(&env_one_in_window, &["history", "--days", "30"]);
    let (_, cheer_out, _) = run_cli(
        &env_one_in_window,
        &["--voice", "cheerful", "history", "--days", "30"],
    );
    assert!(cheer_out.len() > plain_out.len());
    let _ = render_history(
        &summarize(&[], 30, t0),
        None,
        t0,
        &RenderOptions {
            voice: Voice::Plain,
            day: 0,
            dirty_only: false,
        },
    );
}

#[test]
fn dirty_for_fact_is_numeric_only_and_passes_answer_checker() {
    let t = TempDir::new();
    let code_dir = t.path().join("code");
    let proj = code_dir.join("dirty-proj");
    fs::create_dir_all(&proj).unwrap();
    git(&proj, &["init", "-q", "-b", "main"]);
    fs::write(proj.join("README.md"), "wip\n").unwrap();

    let live = [rep(proj.to_str().unwrap(), "main", 1, None)];
    let db = t.path().join("data/ares/ares.db");
    let t0 = 1_700_000_000;
    {
        let mut store = Store::open(&db).unwrap();
        store.record_scan(t0, &live).unwrap();
        store.record_scan(t0 + 4 * DAY, &live).unwrap();
    }

    let now = t0 + 4 * DAY;
    let store = Store::open_existing(&db).unwrap().unwrap();
    let scans = store.snapshots_since(0).unwrap();
    let dd = dirty_days_for(&live, &scans, now);
    assert_eq!(dd, vec![Some(4)]);

    let f = build_full(&live, &StaleReport::default(), None, None, None, Some(&dd));
    let dirty_fact = f.facts.iter().find(|x| x.kind == Kind::DirtyFor).unwrap();
    assert_eq!(dirty_fact.predicate, "has been dirty for 4 days.");

    let reply = format!(
        r#"{{"statements":[{{"cites":["{}"],"text":"dirty-proj has been dirty for 4 days."}}]}}"#,
        dirty_fact.label()
    );
    let parsed = parse_answer(&reply).unwrap();
    let checked = check(&parsed, &f, false);
    assert_eq!(checked[0].verdict, Verdict::Verified);

    // End-to-end `ask --dry-run` picks up the dirty_for fact without writing to DB.
    let env = sandbox_env(&t, now);
    let (code, dry, err) = run_cli(
        &env,
        &[
            "ask",
            "Which projects are neglected?",
            "--dry-run",
            "--root",
            code_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert!(dry.contains("has been dirty for 4 days."), "{dry}");
}
