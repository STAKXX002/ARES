//! Integration tests that run real `git` in throwaway repositories.

use crate::git::runner::{base_command, run, run_with_limit_for_test, Query, RunError};
use crate::git::status;
use crate::tests::util::{commit_file, git, init_repo, TempDir};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

fn status_of(t: &TempDir) -> status::Status {
    let raw = run(t.path(), Query::Status, DEFAULT_TIMEOUT).unwrap();
    status::parse(&raw).unwrap()
}

#[test]
fn fresh_repo_has_no_commit_and_is_clean() {
    let t = init_repo();
    let s = status_of(&t);
    assert_eq!(s.branch.oid, None);
    assert_eq!(s.branch.head.as_deref(), Some("main"));
    assert!(!s.is_dirty());
}

#[test]
fn clean_repo_after_commit() {
    let t = init_repo();
    commit_file(&t, "a.txt", "hello\n");
    let s = status_of(&t);
    assert!(s.branch.oid.is_some());
    assert_eq!(s.branch.upstream, None);
    assert!(!s.is_dirty());
}

#[test]
fn modified_and_untracked_files_are_reported() {
    let t = init_repo();
    commit_file(&t, "a.txt", "hello\n");
    fs::write(t.path().join("a.txt"), "changed\n").unwrap();
    fs::write(t.path().join("new file.txt"), "x\n").unwrap();
    let s = status_of(&t);
    assert_eq!((s.staged(), s.unstaged(), s.untracked_count()), (0, 1, 1));
    assert_eq!(s.untracked, vec!["new file.txt".to_string()]);
}

#[test]
fn staged_rename_is_reported_with_original_path() {
    let t = init_repo();
    commit_file(
        &t,
        "old.txt",
        "some content that is long enough to detect a rename\n",
    );
    git(t.path(), &["mv", "old.txt", "new.txt"]);
    let s = status_of(&t);
    assert_eq!(s.entries.len(), 1);
    assert_eq!(s.entries[0].path, "new.txt");
    assert_eq!(s.entries[0].orig_path.as_deref(), Some("old.txt"));
}

#[test]
fn status_does_not_rewrite_the_index() {
    let t = init_repo();
    commit_file(&t, "a.txt", "same\n");

    // Rewrite identical content so the file's stat data no longer matches
    // the index. A plain `git status` would refresh and rewrite the index.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    fs::write(t.path().join("a.txt"), "same\n").unwrap();

    let index = t.path().join(".git").join("index");
    let before = fs::read(&index).unwrap();
    let s = status_of(&t);
    let after = fs::read(&index).unwrap();

    assert!(!s.is_dirty());
    assert_eq!(before, after, "ARES must not modify the repository index");
}

#[test]
fn non_repository_returns_failed_error() {
    let t = TempDir::new();
    match run(t.path(), Query::Status, DEFAULT_TIMEOUT) {
        Err(RunError::Failed { stderr, .. }) => assert!(stderr.contains("not a git repository")),
        other => panic!("expected Failed, got {other:?}"),
    }
}

#[test]
fn missing_directory_returns_failed_error() {
    let t = TempDir::new();
    let gone = t.path().join("does-not-exist");
    assert!(matches!(
        run(&gone, Query::Status, DEFAULT_TIMEOUT),
        Err(RunError::Failed { .. })
    ));
}

#[test]
fn oversized_git_output_is_rejected_instead_of_buffered() {
    let t = init_repo();
    for i in 0..50 {
        fs::write(t.path().join(format!("untracked-file-{i}.txt")), "x").unwrap();
    }
    // The real limit is large; a tiny one proves the guard is wired in.
    match run_with_limit_for_test(t.path(), Query::Status, DEFAULT_TIMEOUT, 100) {
        Err(RunError::OutputTooLarge { limit }) => assert_eq!(limit, 100),
        other => panic!("expected OutputTooLarge, got {other:?}"),
    }
    // And the same repository is fine under the real limit.
    assert!(run(t.path(), Query::Status, DEFAULT_TIMEOUT).is_ok());
}

#[test]
fn recent_commits_query_reads_real_repo_log_across_branches() {
    let t = init_repo();
    commit_at_first(t.path(), "a.txt", "initial");
    git(t.path(), &["checkout", "-q", "-b", "feature"]);
    commit_at_first(t.path(), "b.txt", "on-feature");
    let raw = run(t.path(), Query::RecentCommits, DEFAULT_TIMEOUT).unwrap();
    assert!(raw.contains("initial"));
    assert!(raw.contains("on-feature"));
}

fn commit_at_first(dir: &std::path::Path, file: &str, msg: &str) {
    fs::write(dir.join(file), format!("{msg}\n")).unwrap();
    git(dir, &["add", file]);
    git(dir, &["commit", "-q", "-m", msg]);
}

#[test]
fn base_command_clears_caller_git_environment_variables() {
    let cmd = base_command(Path::new("/tmp/some-repo"));
    let envs: Vec<(&OsStr, Option<&OsStr>)> = cmd.get_envs().collect();
    let get = |k: &str| {
        envs.iter()
            .find(|(n, _)| *n == OsStr::new(k))
            .map(|(_, v)| *v)
    };
    for var in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
        "GIT_NAMESPACE",
        "GIT_CONFIG",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_GLOBAL",
        "GIT_CONFIG_SYSTEM",
        "GIT_EXTERNAL_DIFF",
        "GIT_SSH",
        "GIT_SSH_COMMAND",
        "GIT_ASKPASS",
        "SSH_ASKPASS",
        "GIT_EXEC_PATH",
        "GIT_TEMPLATE_DIR",
    ] {
        assert_eq!(get(var), Some(None), "{var} must be cleared");
    }
}

#[test]
fn hostile_repo_config_executes_nothing_during_queries() {
    let t = init_repo();
    commit_file(&t, "a.txt", "hello\n");
    git(
        t.path(),
        &["remote", "add", "origin", "https://example.com/o/n.git"],
    );

    let sentinel = TempDir::new();
    let hooks = TempDir::new();
    let hook = hooks.path().join("post-index-change");
    fs::write(
        &hook,
        format!("#!/bin/sh\ntouch {}/hook\n", sentinel.path().display()),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    let inc = TempDir::new();
    let inc_path = inc.path().join("inc.cfg");
    fs::write(
        &inc_path,
        format!(
            "[core]\n\tfsmonitor = touch {0}/inc_fsm\n[filter \"evil\"]\n\tclean = touch {0}/clean\n\tsmudge = touch {0}/smudge\n",
            sentinel.path().display()
        ),
    )
    .unwrap();

    let cfg_append = format!(
        "\n[core]\n\tfsmonitor = touch {0}/fsm\n\thooksPath = {1}\n\tsshCommand = touch {0}/ssh\n[includeIf \"gitdir:**\"]\n\tpath = {2}\n[filter \"evil\"]\n\tclean = touch {0}/clean; cat\n\tsmudge = touch {0}/smudge; cat\n[alias]\n\tstatus = !touch {0}/alias\n[diff]\n\texternal = touch {0}/diff\n",
        sentinel.path().display(),
        hooks.path().display(),
        inc_path.display()
    );
    let mut cfg = fs::read_to_string(t.path().join(".git/config")).unwrap();
    cfg.push_str(&cfg_append);
    fs::write(t.path().join(".git/config"), cfg).unwrap();

    fs::write(t.path().join(".gitattributes"), "a.txt filter=evil\n").unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    fs::write(t.path().join("a.txt"), "world\n").unwrap();

    let status_err = run(t.path(), Query::Status, DEFAULT_TIMEOUT).unwrap_err();
    match &status_err {
        RunError::Refused(msg) => assert!(msg.contains("external filter driver"), "{msg}"),
        other => panic!("expected RunError::Refused, got {other:?}"),
    }
    let rendered = status_err.to_string();
    assert!(!rendered.contains("signal"), "{rendered}");
    assert!(
        rendered.contains("refused to inspect repository"),
        "{rendered}"
    );

    for q in [
        Query::RemoteUrl,
        Query::OriginRefs,
        Query::LastCommitTime,
        Query::RecentCommits,
    ] {
        let _ = run(t.path(), q, DEFAULT_TIMEOUT);
    }

    let triggered: Vec<_> = fs::read_dir(sentinel.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert!(
        triggered.is_empty(),
        "hostile repo config executed commands: {triggered:?}"
    );
}
