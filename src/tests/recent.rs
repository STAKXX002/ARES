use crate::app::{run, Env};
use crate::repo::{parse_recent_commits, recent_commits, MAX_SUBJECT_CHARS};
use crate::tests::util::{git, init_repo, FakeGh, TempDir};
use std::fs;
use std::process::Command;
use std::time::Duration;

const T: Duration = Duration::from_secs(10);

fn commit_at(dir: &std::path::Path, file: &str, msg: &str, epoch: u64) {
    fs::write(dir.join(file), format!("{msg}\n")).unwrap();
    git(dir, &["add", file]);
    let date = format!("@{epoch} +0000");
    let out = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .arg("-C")
        .arg(dir)
        .args(["commit", "-q", "-m", msg])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "commit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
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

#[test]
fn parses_and_sanitizes_commit_subjects_and_skips_malformed_records() {
    let long = "x".repeat(MAX_SUBJECT_CHARS + 50);
    let raw = format!(
        "abc1234\x1f1700000100\x1ffix \x1b[31mred\x1b[0m\tbug\x00\
         badhash\x1f1700000090\x1fskip\x00\
         def5678\x1fnot_a_num\x1fskip\x00\
         fedcba9\x1f1700000050\x1f{long}\x00\
         1112223\x1f1700000010\x1fthird\x00"
    );
    let parsed = parse_recent_commits(&raw, 2);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].id, "abc1234");
    assert_eq!(parsed[0].timestamp, 1_700_000_100);
    assert_eq!(parsed[0].subject, "fix [31mred [0m bug");
    assert!(!parsed[0].subject.contains('\x1b'));
    assert_eq!(parsed[1].id, "fedcba9");
    assert_eq!(parsed[1].subject.chars().count(), MAX_SUBJECT_CHARS);
}

#[test]
fn reads_newest_commits_across_local_branches_and_handles_empty_repo() {
    let empty = init_repo();
    assert!(recent_commits(empty.path(), T, 3).unwrap().is_empty());

    let repo = init_repo();
    commit_at(repo.path(), "a.txt", "first on main", 1_700_000_000);
    commit_at(repo.path(), "b.txt", "second on main", 1_700_000_100);
    git(repo.path(), &["checkout", "-q", "-b", "side"]);
    commit_at(repo.path(), "c.txt", "newest on side", 1_700_000_300);
    git(repo.path(), &["checkout", "-q", "main"]);
    commit_at(repo.path(), "d.txt", "third on main", 1_700_000_200);

    let top2 = recent_commits(repo.path(), T, 2).unwrap();
    assert_eq!(top2.len(), 2);
    assert_eq!(top2[0].subject, "newest on side");
    assert_eq!(top2[1].subject, "third on main");

    let all = recent_commits(repo.path(), T, 10).unwrap();
    assert_eq!(all.len(), 4);
}

#[test]
fn recent_command_is_offline_read_only_and_never_leaks_subjects_to_ai_facts() {
    let t = TempDir::new();
    let code_dir = t.path().join("code");
    fs::create_dir_all(&code_dir).unwrap();

    let proj = code_dir.join("proj");
    fs::create_dir_all(&proj).unwrap();
    git(&proj, &["init", "-q", "-b", "main"]);
    for i in 1..=4 {
        commit_at(
            &proj,
            &format!("f{i}.txt"),
            &format!("SECRET_SUBJECT_{i} \x1b[31mhostile"),
            1_700_000_000 + i * 100,
        );
    }
    let empty = code_dir.join("empty");
    fs::create_dir_all(&empty).unwrap();
    git(&empty, &["init", "-q", "-b", "main"]);

    let index_before = fs::read(proj.join(".git/index")).unwrap();
    let gh = FakeGh::new(&[]);
    let env = Env {
        home: Some(t.path().join("home")),
        xdg_config_home: Some(t.path().join("cfg").to_string_lossy().into_owned()),
        xdg_data_home: Some(t.path().join("data").to_string_lossy().into_owned()),
        cwd: t.path().to_path_buf(),
        now_secs: 1_700_001_000,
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
    };

    let (code, out, err) = run_cli(&env, &["recent", "--root", code_dir.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("2 repositories: 1 with recent commits, 1 without commits."),
        "{out}"
    );
    assert!(out.contains("empty  (no commits yet)"), "{out}");
    assert!(out.contains("SECRET_SUBJECT_4"), "{out}");
    assert!(out.contains("SECRET_SUBJECT_2"), "{out}");
    assert!(
        !out.contains("SECRET_SUBJECT_1"),
        "default limit is 3: {out}"
    );
    assert!(
        !out.contains('\x1b'),
        "control chars must be stripped: {out:?}"
    );
    assert_eq!(fs::read(proj.join(".git/index")).unwrap(), index_before);
    assert!(gh.calls().is_empty(), "recent must never invoke gh");
    assert!(
        !t.path().join("data").exists(),
        "recent must never create db"
    );

    // Verify --limit 1 works and commit subjects never reach `ask --dry-run`.
    let (code, out_1, err) = run_cli(
        &env,
        &[
            "recent",
            "--limit",
            "1",
            "--root",
            code_dir.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert!(out_1.contains("SECRET_SUBJECT_4"));
    assert!(!out_1.contains("SECRET_SUBJECT_3"));

    let (code, dry_out, err) = run_cli(
        &env,
        &["ask", "--dry-run", "--root", code_dir.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{err}");
    assert!(!dry_out.contains("SECRET_SUBJECT_"));
}
