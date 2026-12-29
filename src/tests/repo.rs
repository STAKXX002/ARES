use crate::config::MAX_PARALLEL_LIMIT;
use crate::git::status;
use crate::github::RepoRef;
use crate::repo::{
    inspect, inspect_all, inspect_remote, inspect_remotes, last_commit_time, origin_refs,
    parse_origin_refs, Remote, RepoReport, RepoState, MAX_WORKERS,
};
use crate::tests::util::{commit_file, git, init_repo, TempDir};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const T: Duration = Duration::from_secs(10);
const H: &str = "1111111111111111111111111111111111111111";

fn z(records: &[&str]) -> String {
    let mut s = records.join("\0");
    s.push('\0');
    s
}

fn state(records: &[&str]) -> RepoState {
    RepoState::from_status(&status::parse(&z(records)).unwrap())
}

#[test]
fn from_status_copies_branch_and_counts() {
    let m = format!("1 .M N... 100644 100644 100644 {H} {H} a.rs");
    let a = format!("1 A. N... 000000 100644 100644 {H} {H} b.rs");
    let s = state(&[
        "# branch.oid abc",
        "# branch.head dev",
        "# branch.upstream origin/dev",
        "# branch.ab +2 -1",
        &m,
        &a,
        "? c.txt",
    ]);
    assert_eq!(s.branch.as_deref(), Some("dev"));
    assert_eq!(s.upstream.as_deref(), Some("origin/dev"));
    assert_eq!((s.ahead, s.behind), (Some(2), Some(1)));
    assert_eq!(
        (s.staged, s.unstaged, s.untracked, s.conflicted),
        (1, 1, 1, 0)
    );
    assert_eq!(s.changed_files, 3);
    assert!(s.is_dirty());
    assert!(s.has_unpushed());
}

#[test]
fn file_both_staged_and_modified_counts_once_in_changed_files() {
    let e = format!("1 MM N... 100644 100644 100644 {H} {H} a.rs");
    let s = state(&["# branch.oid abc", "# branch.head main", &e]);
    assert_eq!((s.staged, s.unstaged), (1, 1));
    assert_eq!(s.changed_files, 1);
}

#[test]
fn no_upstream_leaves_ahead_and_behind_unknown() {
    let s = state(&["# branch.oid abc", "# branch.head main"]);
    assert_eq!((s.ahead, s.behind), (None, None));
    assert!(!s.has_unpushed());
}

#[test]
fn unborn_and_detached_flags() {
    let s = state(&["# branch.oid (initial)", "# branch.head main"]);
    assert!(s.unborn);
    let d = state(&["# branch.oid abc", "# branch.head (detached)"]);
    assert!(d.detached);
    assert_eq!(d.branch, None);
}

#[test]
fn ignored_files_do_not_make_a_repo_dirty() {
    let s = state(&["# branch.oid abc", "# branch.head main", "! target/"]);
    assert!(!s.is_dirty());
}

#[test]
fn report_name_is_the_directory_name() {
    let r = RepoReport::new(Path::new("/home/u/code/StakML"), Err("x".into()));
    assert_eq!(r.name, "StakML");
    assert!(r.is_error());
    assert!(!r.is_dirty());
}

#[test]
fn inspect_clean_repo() {
    let t = init_repo();
    commit_file(&t, "a.txt", "hi\n");
    let r = inspect(t.path(), T);
    let s = r.state.unwrap();
    assert!(!s.is_dirty());
    assert_eq!(s.branch.as_deref(), Some("main"));
}

#[test]
fn inspect_dirty_repo() {
    let t = init_repo();
    commit_file(&t, "a.txt", "hi\n");
    fs::write(t.path().join("a.txt"), "changed\n").unwrap();
    fs::write(t.path().join("new.txt"), "x\n").unwrap();
    let r = inspect(t.path(), T);
    assert!(r.is_dirty());
    assert_eq!(r.state.unwrap().changed_files, 2);
}

#[test]
fn inspect_non_repo_reports_error_instead_of_panicking() {
    let t = TempDir::new();
    let r = inspect(t.path(), T);
    assert!(r.is_error());
    assert!(r.state.unwrap_err().contains("not a git repository"));
}

#[test]
fn inspect_sees_commits_ahead_of_upstream() {
    let origin = init_repo();
    commit_file(&origin, "a.txt", "one\n");

    let holder = TempDir::new();
    git(
        holder.path(),
        &["clone", "-q", origin.path().to_str().unwrap(), "work"],
    );
    let work = holder.path().join("work");
    fs::write(work.join("b.txt"), "two\n").unwrap();
    git(&work, &["add", "b.txt"]);
    git(&work, &["commit", "-q", "-m", "local commit"]);

    let s = inspect(&work, T).state.unwrap();
    assert_eq!(s.upstream.as_deref(), Some("origin/main"));
    assert_eq!((s.ahead, s.behind), (Some(1), Some(0)));
    assert!(s.has_unpushed());
    assert!(!s.is_dirty());
}

/// Build `n` directories: most are repos, every third is dirty, and every
/// seventh is a plain directory that is not a repo (so it reports an error).
fn mixed_dirs(n: usize) -> (TempDir, Vec<PathBuf>) {
    let t = TempDir::new();
    let mut paths = Vec::new();
    for i in 0..n {
        let dir = t.path().join(format!("r{i:02}"));
        fs::create_dir_all(&dir).unwrap();
        if i % 7 == 6 {
            paths.push(dir);
            continue;
        }
        git(&dir, &["init", "-q", "-b", "main"]);
        fs::write(dir.join("f.txt"), "x\n").unwrap();
        git(&dir, &["add", "f.txt"]);
        git(&dir, &["commit", "-q", "-m", "init"]);
        if i % 3 == 0 {
            fs::write(dir.join("loose.txt"), "y\n").unwrap();
        }
        paths.push(dir);
    }
    (t, paths)
}

#[test]
fn inspect_all_of_nothing_is_empty() {
    assert!(inspect_all(&[], T, 4).is_empty());
}

#[test]
fn inspect_all_matches_sequential_results_in_order() {
    let (_t, paths) = mixed_dirs(20);
    let expected: Vec<RepoReport> = paths.iter().map(|p| inspect(p, T)).collect();
    assert!(expected.iter().any(|r| r.is_error()));
    assert!(expected.iter().any(|r| r.is_dirty()));

    for workers in [1, 2, 4, 16] {
        let got = inspect_all(&paths, T, workers);
        assert_eq!(got, expected, "workers = {workers}");
    }
}

#[test]
fn inspect_all_handles_more_workers_than_repos() {
    let (_t, paths) = mixed_dirs(3);
    let expected: Vec<RepoReport> = paths.iter().map(|p| inspect(p, T)).collect();
    assert_eq!(inspect_all(&paths, T, 16), expected);
}

#[test]
fn inspect_all_clamps_unreasonable_worker_counts() {
    let (_t, paths) = mixed_dirs(4);
    let expected: Vec<RepoReport> = paths.iter().map(|p| inspect(p, T)).collect();
    assert_eq!(inspect_all(&paths, T, 0), expected);
    assert_eq!(inspect_all(&paths, T, 100_000), expected);
}

#[test]
fn worker_limit_matches_the_config_limit() {
    assert_eq!(MAX_WORKERS, MAX_PARALLEL_LIMIT);
}

fn gh(owner: &str, name: &str) -> Remote {
    Remote::GitHub(RepoRef {
        owner: owner.into(),
        name: name.into(),
    })
}

fn repo_with_origin(url: Option<&str>) -> TempDir {
    let t = init_repo();
    if let Some(u) = url {
        git(t.path(), &["remote", "add", "origin", u]);
    }
    t
}

#[test]
fn repo_without_origin_has_no_remote() {
    let t = repo_with_origin(None);
    assert_eq!(inspect_remote(t.path(), T), Ok(Remote::None));
}

#[test]
fn github_https_and_ssh_origins_are_recognized() {
    let a = repo_with_origin(Some("https://github.com/STAKXX002/ARES.git"));
    assert_eq!(inspect_remote(a.path(), T), Ok(gh("STAKXX002", "ARES")));
    let b = repo_with_origin(Some("git@github.com:STAKXX002/dockctl.git"));
    assert_eq!(inspect_remote(b.path(), T), Ok(gh("STAKXX002", "dockctl")));
}

#[test]
fn a_token_in_the_origin_url_never_reaches_the_result() {
    let t = repo_with_origin(Some("https://user:ghp_SECRETTOKEN123@github.com/o/n.git"));
    let got = inspect_remote(t.path(), T);
    assert_eq!(got, Ok(gh("o", "n")));
    assert!(!format!("{got:?}").contains("SECRET"));
}

#[test]
fn other_and_local_origins_are_classified_without_their_urls() {
    let gl = repo_with_origin(Some("https://user:SECRETPW@gitlab.com/o/n.git"));
    let got = inspect_remote(gl.path(), T);
    assert_eq!(got, Ok(Remote::Other));
    assert!(!format!("{got:?}").contains("SECRET"));

    let local = repo_with_origin(Some("/srv/git/thing.git"));
    assert_eq!(inspect_remote(local.path(), T), Ok(Remote::Other));
}

#[test]
fn url_rewrites_are_resolved_before_classification() {
    let t = repo_with_origin(Some("gh:o/n"));
    git(
        t.path(),
        &["config", "url.https://github.com/.insteadOf", "gh:"],
    );
    assert_eq!(inspect_remote(t.path(), T), Ok(gh("o", "n")));
}

#[test]
fn remote_lookup_of_a_non_repo_is_an_error_not_none() {
    let t = TempDir::new();
    let e = inspect_remote(t.path(), T).unwrap_err();
    assert!(e.contains("not a git repository"), "{e}");
}

#[test]
fn remote_lookup_makes_no_network_attempt() {
    // An unroutable address would hang or fail if git tried to connect.
    let t = repo_with_origin(Some("https://github.com.invalid/o/n.git"));
    let start = std::time::Instant::now();
    assert_eq!(inspect_remote(t.path(), T), Ok(Remote::Other));
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn inspect_remotes_matches_sequential_results_in_order() {
    let t = TempDir::new();
    let urls = [
        Some("https://github.com/o/a.git"),
        None,
        Some("https://gitlab.com/o/b.git"),
        Some("git@github.com:o/c.git"),
        Some("https://github.com/o/d"),
    ];
    let mut paths = Vec::new();
    for (i, u) in urls.iter().enumerate() {
        let d = t.path().join(format!("r{i}"));
        fs::create_dir_all(&d).unwrap();
        git(&d, &["init", "-q", "-b", "main"]);
        if let Some(u) = u {
            git(&d, &["remote", "add", "origin", u]);
        }
        paths.push(d);
    }
    paths.push(t.path().join("not-a-repo"));
    fs::create_dir_all(&paths[5]).unwrap();

    let expected: Vec<_> = paths.iter().map(|p| inspect_remote(p, T)).collect();
    assert!(expected[5].is_err());
    for workers in [1, 3, 16] {
        assert_eq!(
            inspect_remotes(&paths, T, workers),
            expected,
            "workers = {workers}"
        );
    }
}

const SHA_A: &str = "0123456789abcdef0123456789abcdef01234567";
const SHA_B: &str = "89abcdef0123456789abcdef0123456789abcdef";

#[test]
fn origin_ref_lines_are_parsed_into_a_map() {
    let text = format!("main {SHA_A}\nfeature/x {SHA_B}\nHEAD {SHA_A}\n");
    let m = parse_origin_refs(&text);
    assert_eq!(m.len(), 2);
    assert_eq!(m["main"], SHA_A);
    assert_eq!(m["feature/x"], SHA_B);
    assert!(!m.contains_key("HEAD"));
}

#[test]
fn malformed_origin_ref_lines_are_skipped() {
    let long = "a".repeat(64);
    let text = format!(
        "\nnonsense\nmain not-a-sha\nmain {}\nupper {}\n {SHA_A}\nok {long}\n",
        &SHA_A[..39],
        SHA_A.to_uppercase()
    );
    let m = parse_origin_refs(&text);
    assert_eq!(m.len(), 1, "{m:?}");
    assert_eq!(m["ok"], long);
}

#[test]
fn an_empty_listing_gives_an_empty_map() {
    assert!(parse_origin_refs("").is_empty());
}

fn rev_parse(dir: &Path, rev: &str) -> String {
    let out = std::process::Command::new("git")
        .args(["-C"])
        .arg(dir)
        .args(["rev-parse", rev])
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
fn origin_refs_come_from_the_last_fetch_not_from_the_network() {
    let origin = init_repo();
    commit_file(&origin, "a.txt", "one\n");
    git(origin.path(), &["branch", "feature/x"]);
    let first_tip = rev_parse(origin.path(), "main");

    let holder = TempDir::new();
    git(
        holder.path(),
        &["clone", "-q", origin.path().to_str().unwrap(), "work"],
    );
    let work = holder.path().join("work");

    // The origin moves on after the clone. Without a fetch, the local record
    // must still show the old tip.
    fs::write(origin.path().join("b.txt"), "two\n").unwrap();
    git(origin.path(), &["add", "b.txt"]);
    git(origin.path(), &["commit", "-q", "-m", "second"]);
    assert_ne!(rev_parse(origin.path(), "main"), first_tip);

    let refs = origin_refs(&work, T).unwrap();
    assert_eq!(refs.get("main"), Some(&first_tip));
    assert_eq!(refs.get("feature/x"), Some(&first_tip));
    assert!(!refs.contains_key("HEAD"));
    assert_eq!(refs.len(), 2, "{refs:?}");
}

#[test]
fn a_repository_with_no_remote_branches_has_an_empty_map() {
    let t = init_repo();
    commit_file(&t, "a.txt", "x\n");
    assert!(origin_refs(t.path(), T).unwrap().is_empty());
}

#[test]
fn origin_refs_of_a_non_repository_is_an_error() {
    let t = TempDir::new();
    assert!(origin_refs(t.path(), T)
        .unwrap_err()
        .contains("not a git repository"));
}

/// Commit whatever is staged, with a fixed commit time.
fn commit_at(dir: &Path, message: &str, iso: &str) {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .arg("-C")
        .arg(dir)
        .args(["commit", "-q", "--allow-empty", "-m", message])
        .env("GIT_AUTHOR_DATE", iso)
        .env("GIT_COMMITTER_DATE", iso)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn last_commit_time_is_the_commit_time_of_the_newest_commit() {
    let t = init_repo();
    commit_at(t.path(), "old", "2020-01-01T00:00:00Z");
    assert_eq!(last_commit_time(t.path(), T), Ok(Some(1_577_836_800)));
    commit_at(t.path(), "newer", "2023-11-14T22:13:20Z");
    assert_eq!(last_commit_time(t.path(), T), Ok(Some(1_700_000_000)));
}

#[test]
fn last_commit_time_looks_at_every_local_branch() {
    let t = init_repo();
    commit_at(t.path(), "on main", "2020-01-01T00:00:00Z");
    git(t.path(), &["checkout", "-q", "-b", "side"]);
    commit_at(t.path(), "on side", "2023-11-14T22:13:20Z");
    git(t.path(), &["checkout", "-q", "main"]);
    // HEAD is on main, but the newest work is on the other branch.
    assert_eq!(last_commit_time(t.path(), T), Ok(Some(1_700_000_000)));
}

#[test]
fn a_repository_without_commits_has_no_last_commit_time() {
    let t = init_repo();
    assert_eq!(last_commit_time(t.path(), T), Ok(None));
}

#[test]
fn last_commit_time_of_a_non_repository_is_an_error() {
    let t = TempDir::new();
    assert!(last_commit_time(t.path(), T)
        .unwrap_err()
        .contains("not a git repository"));
}

#[test]
fn last_commit_time_ignores_commits_that_only_exist_on_the_remote() {
    let origin = init_repo();
    commit_at(origin.path(), "first", "2020-01-01T00:00:00Z");
    let holder = TempDir::new();
    git(
        holder.path(),
        &["clone", "-q", origin.path().to_str().unwrap(), "work"],
    );
    commit_at(origin.path(), "later upstream work", "2023-11-14T22:13:20Z");
    let work = holder.path().join("work");
    git(&work, &["fetch", "-q"]);
    // The fetched commit is only on origin/main, not on a local branch.
    assert_eq!(last_commit_time(&work, T), Ok(Some(1_577_836_800)));
}

// ---- whose account an origin belongs to ----

fn on_github(owner: &str, name: &str) -> Result<crate::repo::Remote, String> {
    Ok(crate::repo::Remote::GitHub(RepoRef {
        owner: owner.into(),
        name: name.into(),
    }))
}

fn mine(names: &[&str]) -> Vec<String> {
    names.iter().map(|s| s.to_string()).collect()
}

#[test]
fn an_origin_under_your_account_is_yours() {
    use crate::repo::{origin_of, Origin};
    assert_eq!(
        origin_of(&on_github("STAKXX002", "ARES"), &mine(&["STAKXX002"])),
        Origin::Yours
    );
    assert_eq!(
        origin_of(
            &on_github("my-org", "tool"),
            &mine(&["STAKXX002", "my-org"])
        ),
        Origin::Yours
    );
}

#[test]
fn account_names_match_without_regard_to_case() {
    use crate::repo::{origin_of, Origin};
    assert_eq!(
        origin_of(&on_github("stakxx002", "ARES"), &mine(&["STAKXX002"])),
        Origin::Yours
    );
    assert_eq!(
        origin_of(&on_github("STAKXX002", "ARES"), &mine(&["stakxx002"])),
        Origin::Yours
    );
}

#[test]
fn an_origin_under_another_account_is_other() {
    use crate::repo::{origin_of, Origin};
    assert_eq!(
        origin_of(
            &on_github("WireGuard", "wireguard-go"),
            &mine(&["STAKXX002"])
        ),
        Origin::Other
    );
    // A prefix or suffix of your name is not your name.
    assert_eq!(
        origin_of(&on_github("STAKXX0021", "x"), &mine(&["STAKXX002"])),
        Origin::Other
    );
    assert_eq!(
        origin_of(&on_github("TAKXX002", "x"), &mine(&["STAKXX002"])),
        Origin::Other
    );
}

#[test]
fn without_accounts_nothing_can_be_said() {
    use crate::repo::{origin_of, Origin};
    assert_eq!(
        origin_of(&on_github("WireGuard", "wireguard-go"), &[]),
        Origin::Unknown
    );
    assert_eq!(
        origin_of(&on_github("STAKXX002", "ARES"), &[]),
        Origin::Unknown
    );
}

#[test]
fn missing_odd_or_unreadable_origins_are_unknown() {
    use crate::repo::{origin_of, Origin, Remote};
    let a = mine(&["STAKXX002"]);
    assert_eq!(origin_of(&Ok(Remote::None), &a), Origin::Unknown);
    assert_eq!(origin_of(&Ok(Remote::Other), &a), Origin::Unknown);
    assert_eq!(origin_of(&Err("git failed".into()), &a), Origin::Unknown);
}

#[test]
fn par_map_progress_preserves_order_and_reports_every_completion() {
    let items: Vec<usize> = (0..12).collect();
    let seen = std::sync::Mutex::new(Vec::new());
    let cb = |done: usize, total: usize| {
        seen.lock().unwrap().push((done, total));
    };
    let out = crate::repo::par_map_progress(&items, 4, |x| x * 2, Some(&cb));
    assert_eq!(out, (0..12).map(|x| x * 2).collect::<Vec<_>>());
    let mut done_vals: Vec<usize> = seen.lock().unwrap().iter().map(|(d, _)| *d).collect();
    assert!(seen.lock().unwrap().iter().all(|(_, t)| *t == 12));
    done_vals.sort_unstable();
    assert_eq!(done_vals, (1..=12).collect::<Vec<_>>());
}

#[test]
fn latest_changed_mtime_skips_symlinks_deleted_traversal_and_caps_files() {
    use crate::git::status::{Entry, EntryKind, FileState, Status};
    use crate::repo::latest_changed_mtime;

    let t = TempDir::new();
    let repo_dir = t.path().join("webshop");
    let outside = t.path().join("outside.txt");
    fs::create_dir_all(repo_dir.join("newdir")).unwrap();

    let set_time = |p: &Path, secs: u64| {
        let f = fs::File::open(p).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .unwrap();
    };

    fs::write(&outside, "outside\n").unwrap();
    set_time(&outside, 5_000_000);

    let normal = repo_dir.join("a.txt");
    fs::write(&normal, "ok\n").unwrap();
    set_time(&normal, 1_000_000);

    let second = repo_dir.join("b.txt");
    fs::write(&second, "newer\n").unwrap();
    set_time(&second, 2_000_000);

    let link = repo_dir.join("link.txt");
    std::os::unix::fs::symlink(&outside, &link).unwrap();

    let entry = |path: &str| Entry {
        kind: EntryKind::Ordinary,
        index: FileState::Unmodified,
        worktree: FileState::Modified,
        path: path.to_string(),
        orig_path: None,
    };

    let status = Status {
        entries: vec![
            entry("deleted.txt"),
            entry("../outside.txt"),
            entry(&outside.to_string_lossy()),
            entry("link.txt"),
            entry("a.txt"),
            entry("b.txt"),
        ],
        untracked: vec!["newdir/".to_string()],
        ..Status::default()
    };

    // With cap = 6, `b.txt` (2_000_000) wins; symlink, deleted, `..`, and absolute are skipped.
    assert_eq!(latest_changed_mtime(&repo_dir, &status, 6), Some(2_000_000));
    // With cap = 5, `b.txt` is past the cap so `a.txt` (1_000_000) wins.
    assert_eq!(latest_changed_mtime(&repo_dir, &status, 5), Some(1_000_000));
    // Deleted-only returns None.
    let del_only = Status {
        entries: vec![entry("deleted.txt")],
        ..Status::default()
    };
    assert_eq!(latest_changed_mtime(&repo_dir, &del_only, 10), None);
}

#[test]
fn commit_count_handles_unborn_single_and_multi_branch_repos() {
    let t = TempDir::new();
    let d = t.path().join("webshop");
    fs::create_dir_all(&d).unwrap();
    git(&d, &["init", "-q", "-b", "main"]);
    assert_eq!(crate::repo::commit_count(&d, T), Ok(0));

    fs::write(d.join("a.txt"), "1\n").unwrap();
    git(&d, &["add", "a.txt"]);
    git(&d, &["commit", "-q", "-m", "one"]);
    assert_eq!(crate::repo::commit_count(&d, T), Ok(1));

    git(&d, &["checkout", "-q", "-b", "feature"]);
    fs::write(d.join("b.txt"), "2\n").unwrap();
    git(&d, &["add", "b.txt"]);
    git(&d, &["commit", "-q", "-m", "two"]);
    git(&d, &["checkout", "-q", "main"]);
    fs::write(d.join("c.txt"), "3\n").unwrap();
    git(&d, &["add", "c.txt"]);
    git(&d, &["commit", "-q", "-m", "three"]);
    // Unique commits across main and feature = 3.
    assert_eq!(crate::repo::commit_count(&d, T), Ok(3));
}
