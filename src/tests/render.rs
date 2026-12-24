use crate::changes::diff;
use crate::gh::activity::{Activity, Ci, SyncState};
use crate::github::RepoRef;
use crate::render::{changes, facts, github, github_online, repos, stale, status, RenderOptions};
use crate::repo::{Remote, RemoteReport};
use crate::repo::{RepoReport, RepoState};
use crate::stale::{StaleItem, StaleReport};
use crate::store::ScanRecord;
use crate::voice::Voice;
use std::path::{Path, PathBuf};

fn st(changed: usize, ahead: Option<u32>) -> RepoState {
    RepoState {
        branch: Some("main".into()),
        detached: false,
        unborn: false,
        upstream: ahead.map(|_| "origin/main".to_string()),
        ahead,
        behind: ahead.map(|_| 0),
        staged: changed / 2,
        unstaged: changed - changed / 2,
        untracked: 0,
        conflicted: 0,
        changed_files: changed,
    }
}

fn rep(name: &str, state: Result<RepoState, String>) -> RepoReport {
    RepoReport::new(&Path::new("/r").join(name), state)
}

fn opts(voice: Voice, dirty_only: bool) -> RenderOptions {
    RenderOptions {
        voice,
        day: 20000,
        dirty_only,
    }
}

fn sample() -> Vec<RepoReport> {
    vec![
        rep("alpha", Ok(st(0, Some(0)))),
        rep("StakML", Ok(st(14, Some(2)))),
        rep("dockctl", Ok(st(0, Some(4)))),
        rep("broken", Err("fatal: not a git\nrepository".into())),
    ]
}

#[test]
fn facts_for_clean_repo() {
    assert_eq!(facts(&st(0, Some(0))), "clean");
}

#[test]
fn facts_for_dirty_and_ahead() {
    assert_eq!(
        facts(&st(14, Some(2))),
        "14 changed (7 staged, 7 unstaged, 0 untracked), 2 ahead"
    );
}

#[test]
fn facts_for_no_upstream_unborn_and_behind() {
    assert_eq!(facts(&st(0, None)), "clean, no upstream");
    let mut s = st(0, Some(0));
    s.behind = Some(3);
    assert_eq!(facts(&s), "clean, 3 behind");
    let mut u = st(0, None);
    u.unborn = true;
    assert_eq!(facts(&u), "clean, no commits yet");
}

#[test]
fn facts_mention_conflicts() {
    let mut s = st(2, Some(0));
    s.conflicted = 1;
    assert!(facts(&s).contains("1 conflicted"));
}

#[test]
fn plain_output_is_exact() {
    let out = repos(&sample(), &[], &opts(Voice::Plain, false));
    let expected = "\
4 repositories: 1 with uncommitted changes, 2 with unpushed commits. 1 could not be read.

  REPO     BRANCH  STATE
  alpha    main    ok clean
  StakML   main    * 14 changed (7 staged, 7 unstaged, 0 untracked), ^ 2 ahead
  dockctl  main    ok clean, ^ 4 ahead
  broken   -       ERR fatal: not a git repository
";
    assert_eq!(out, expected);
}

#[test]
fn dirty_only_filters_but_keeps_errors_and_full_summary() {
    let out = repos(&sample(), &[], &opts(Voice::Plain, true));
    assert!(out.contains("4 repositories"), "summary covers all repos");
    assert!(out.contains("Showing only repositories with uncommitted changes."));
    assert!(out.contains("StakML"));
    assert!(out.contains("broken"));
    assert!(!out.contains("alpha"));
    assert!(!out.contains("dockctl"));
}

#[test]
fn dirty_only_with_nothing_dirty_prints_no_repo_lines() {
    let reports = vec![rep("alpha", Ok(st(0, Some(0))))];
    let out = repos(&reports, &[], &opts(Voice::Plain, true));
    assert!(!out.contains("alpha"));
    assert!(out.starts_with("1 repository:"));
}

#[test]
fn empty_scan_reports_no_repositories() {
    let out = repos(&[], &[], &opts(Voice::Plain, false));
    assert_eq!(out, "No repositories found.\n");
}

#[test]
fn scan_errors_become_plain_warnings() {
    let errs = vec![(
        PathBuf::from("/root/locked"),
        "Permission denied".to_string(),
    )];
    let out = repos(&[], &errs, &opts(Voice::Cheerful, false));
    assert!(out.contains("warning: could not read /root/locked: Permission denied"));
}

#[test]
fn fact_lines_are_identical_across_voices() {
    let names = ["alpha", "StakML", "dockctl", "broken"];
    let fact_lines = |voice| -> Vec<String> {
        repos(&sample(), &[], &opts(voice, false))
            .lines()
            .filter(|l| names.iter().any(|n| l.trim_start().starts_with(n)))
            .map(|l| l.to_string())
            .collect()
    };
    let plain = fact_lines(Voice::Plain);
    assert_eq!(plain.len(), 4);
    assert_eq!(fact_lines(Voice::Cheerful), plain);
    assert_eq!(fact_lines(Voice::Deadpan), plain);
}

#[test]
fn flavored_voices_add_notes_for_notable_repos_only() {
    let plain = repos(&sample(), &[], &opts(Voice::Plain, false));
    assert!(
        !plain.lines().any(|l| l.starts_with("    ")),
        "plain has no indented notes"
    );

    for v in [Voice::Cheerful, Voice::Deadpan] {
        let out = repos(&sample(), &[], &opts(v, false));
        let notes: Vec<&str> = out.lines().filter(|l| l.starts_with("    ")).collect();
        // StakML has 14 changed files, dockctl has 4 unpushed commits.
        assert_eq!(notes.len(), 2, "{v:?}: {out}");
        assert!(notes.iter().any(|n| n.contains("14")));
        assert!(notes.iter().any(|n| n.contains('4')));
    }
}

#[test]
fn wording_is_stable_within_a_day_and_all_ascii() {
    for v in Voice::ALL {
        let a = repos(&sample(), &[], &opts(v, false));
        let b = repos(&sample(), &[], &opts(v, false));
        assert_eq!(a, b);
        assert!(a.is_ascii(), "{v:?}");
    }
}

#[test]
fn detached_head_is_labelled() {
    let mut s = st(0, None);
    s.detached = true;
    s.branch = None;
    let out = repos(&[rep("x", Ok(s))], &[], &opts(Voice::Plain, false));
    assert!(out.contains("(detached)"));
}

#[test]
fn output_always_ends_with_one_newline() {
    for v in Voice::ALL {
        let out = repos(&sample(), &[], &opts(v, false));
        assert!(out.ends_with('\n'));
        assert!(!out.ends_with("\n\n"));
    }
}

#[test]
fn control_characters_in_names_and_errors_are_neutralized() {
    let reports = vec![
        rep("evil\x1b[31mred", Ok(st(0, Some(0)))),
        rep("bad\x07bell", Err("fatal:\x1b[2Jboom\nnext line".into())),
    ];
    let errs = vec![(
        PathBuf::from("/tmp/\x1b]0;pwned\x07dir"),
        "denied\x1b[0m".to_string(),
    )];
    for v in Voice::ALL {
        let out = repos(&reports, &errs, &opts(v, false));
        assert!(
            !out.chars().any(|c| c.is_control() && c != '\n'),
            "{v:?} leaked a control character: {out:?}"
        );
        assert!(out.contains("evil?[31mred"));
        assert!(out.contains("bad?bell"));
        assert!(out.contains("warning: could not read /tmp/?]0;pwned?dir"));
    }
}

#[test]
fn status_plain_output_is_exact() {
    let out = status(&sample(), &[], &opts(Voice::Plain, false));
    let expected = "\
4 repositories: 1 with uncommitted changes, 2 with unpushed commits. 1 could not be read.

uncommitted: StakML (14)
unpushed:    StakML (2), dockctl (4)
unreadable:  broken
";
    assert_eq!(out, expected);
}

#[test]
fn status_with_nothing_to_report_is_just_the_headline() {
    let reports = vec![rep("a", Ok(st(0, Some(0)))), rep("b", Ok(st(0, None)))];
    let out = status(&reports, &[], &opts(Voice::Plain, false));
    assert_eq!(out.lines().count(), 1);
    assert!(out.starts_with("2 repositories:"));
}

#[test]
fn status_groups_conflicts_and_behind() {
    let mut c = st(2, Some(0));
    c.conflicted = 1;
    let mut b = st(0, Some(0));
    b.behind = Some(5);
    let reports = vec![rep("merging", Ok(c)), rep("stale", Ok(b))];
    let out = status(&reports, &[], &opts(Voice::Plain, false));
    assert!(out.contains("conflicted:  merging\n"));
    assert!(out.contains("behind:      stale (5)\n"));
}

#[test]
fn status_truncates_long_lists_with_a_count() {
    let reports: Vec<RepoReport> = (0..11)
        .map(|i| rep(&format!("r{i:02}"), Ok(st(1, Some(0)))))
        .collect();
    let out = status(&reports, &[], &opts(Voice::Plain, false));
    assert!(out.contains("r07 (1), +3 more"), "{out}");
    assert!(!out.contains("r08"));
}

#[test]
fn status_group_lines_are_identical_across_voices() {
    let labels = [
        "conflicted:",
        "uncommitted:",
        "unpushed:",
        "behind:",
        "unreadable:",
    ];
    let groups = |voice| -> Vec<String> {
        status(&sample(), &[], &opts(voice, false))
            .lines()
            .filter(|l| labels.iter().any(|x| l.starts_with(x)))
            .map(|l| l.to_string())
            .collect()
    };
    let plain = groups(Voice::Plain);
    assert_eq!(plain.len(), 3);
    assert_eq!(groups(Voice::Cheerful), plain);
    assert_eq!(groups(Voice::Deadpan), plain);
}

#[test]
fn status_neutralizes_control_characters() {
    let reports = vec![rep("evil\x1b[2Jname", Ok(st(3, Some(0))))];
    for v in Voice::ALL {
        let out = status(&reports, &[], &opts(v, false));
        assert!(!out.chars().any(|c| c.is_control() && c != '\n'), "{v:?}");
        assert!(out.contains("evil?[2Jname (3)"));
    }
}

const T0: u64 = 1_700_000_000;

fn scan(id: i64, at: u64, n: usize) -> ScanRecord {
    ScanRecord {
        id,
        started_at: at,
        repo_count: n,
    }
}

fn changes_for(before: &[RepoReport], after: &[RepoReport], voice: Voice) -> String {
    changes(
        &scan(1, T0, before.len()),
        &scan(2, T0 + 7_200, after.len()),
        &diff(before, after),
        T0 + 7_200,
        &opts(voice, false),
    )
}

fn before_after() -> (Vec<RepoReport>, Vec<RepoReport>) {
    let before = vec![
        rep("a", Ok(st(0, Some(0)))),
        rep("b", Ok(st(4, Some(0)))),
        rep("c", Ok(st(0, Some(3)))),
        rep("gone", Ok(st(0, None))),
    ];
    let after = vec![
        rep("a", Ok(st(12, Some(0)))),
        rep("b", Ok(st(0, Some(0)))),
        rep("c", Ok(st(0, Some(0)))),
        rep("fresh", Ok(st(0, None))),
    ];
    (before, after)
}

#[test]
fn changes_plain_output_is_exact() {
    let (b, a) = before_after();
    let expected = "Comparing scan #1 (2 hours ago, 2023-11-14 22:13 UTC) with scan #2 (just now, 2023-11-15 00:13 UTC).

new:               fresh
gone:              gone
became dirty:      a (12 files)
became clean:      b (was 4)
pushed:            c (was 3)
";
    assert_eq!(changes_for(&b, &a, Voice::Plain), expected);
}

#[test]
fn changes_with_nothing_different_says_so_plainly() {
    let (b, _) = before_after();
    let out = changes_for(&b, &b, Voice::Plain);
    assert!(out.starts_with("Comparing scan #1 (2 hours ago"));
    assert!(out.ends_with("\n\nNo changes between these scans.\n"));
}

#[test]
fn changes_group_lines_are_identical_across_voices() {
    let (b, a) = before_after();
    let labels = ["new:", "gone:", "became dirty:", "became clean:", "pushed:"];
    let groups = |voice| -> Vec<String> {
        changes_for(&b, &a, voice)
            .lines()
            .filter(|l| labels.iter().any(|x| l.starts_with(x)))
            .map(|l| l.to_string())
            .collect()
    };
    let plain = groups(Voice::Plain);
    assert_eq!(plain.len(), 5);
    assert_eq!(groups(Voice::Cheerful), plain);
    assert_eq!(groups(Voice::Deadpan), plain);
}

#[test]
fn flavored_voices_add_one_closing_remark_and_plain_adds_none() {
    let (b, a) = before_after();
    let plain = changes_for(&b, &a, Voice::Plain);
    for v in [Voice::Cheerful, Voice::Deadpan] {
        let out = changes_for(&b, &a, v);
        assert!(
            out.starts_with(plain.trim_end()),
            "{v:?} must keep every plain line"
        );
        assert!(out.len() > plain.len());
        assert!(out.is_ascii());
    }
}

#[test]
fn changes_report_covers_the_remaining_groups() {
    let mut detached = st(0, None);
    detached.detached = true;
    detached.branch = None;
    let before = vec![
        rep("files", Ok(st(2, None))),
        rep("up", Ok(st(0, Some(1)))),
        rep("br", Ok(st(0, None))),
        rep("ok", Ok(st(0, None))),
        rep("bad", Err("x".into())),
    ];
    let after = vec![
        rep("files", Ok(st(9, None))),
        rep("up", Ok(st(0, Some(4)))),
        rep("br", Ok(detached)),
        rep("ok", Err("boom".into())),
        rep("bad", Ok(st(0, None))),
    ];
    let out = changes_for(&before, &after, Voice::Plain);
    assert!(out.contains("files changed:     files (2 -> 9)\n"), "{out}");
    assert!(out.contains("unpushed changed:  up (1 -> 4)\n"), "{out}");
    assert!(
        out.contains("branch changed:    br (main -> (detached))\n"),
        "{out}"
    );
    assert!(out.contains("unreadable now:    ok\n"), "{out}");
    assert!(out.contains("readable again:    bad\n"), "{out}");
}

#[test]
fn changes_truncate_long_lists() {
    let before: Vec<RepoReport> = (0..11)
        .map(|i| rep(&format!("r{i:02}"), Ok(st(0, None))))
        .collect();
    let after: Vec<RepoReport> = (0..11)
        .map(|i| rep(&format!("r{i:02}"), Ok(st(1, None))))
        .collect();
    let out = changes_for(&before, &after, Voice::Plain);
    assert!(out.contains("r07 (1 file), +3 more"), "{out}");
}

#[test]
fn changes_neutralize_control_characters() {
    let before = vec![rep("evil\x1b[2Jname", Ok(st(0, None)))];
    let mut moved = st(0, None);
    moved.branch = Some("b\x07ell".into());
    let after = vec![
        rep("evil\x1b[2Jname", Ok(moved)),
        rep("new\x1bone", Ok(st(0, None))),
    ];
    for v in Voice::ALL {
        let out = changes_for(&before, &after, v);
        assert!(
            !out.chars().any(|c| c.is_control() && c != '\n'),
            "{v:?}: {out:?}"
        );
        assert!(out.contains("evil?[2Jname (main -> b?ell)"));
        assert!(out.contains("new?one"));
    }
}

fn remote_rep(name: &str, remote: Result<Remote, String>) -> RemoteReport {
    RemoteReport {
        path: Path::new("/r").join(name),
        name: name.to_string(),
        remote,
    }
}

fn on_github(owner: &str, name: &str) -> Result<Remote, String> {
    Ok(Remote::GitHub(RepoRef {
        owner: owner.into(),
        name: name.into(),
    }))
}

#[test]
fn github_report_output_is_exact() {
    let reports = vec![
        remote_rep("ARES", on_github("STAKXX002", "ARES")),
        remote_rep("scratch", Ok(Remote::None)),
        remote_rep("mirror", Ok(Remote::Other)),
        remote_rep("broken", Err("not a git repository\nsecond line".into())),
    ];
    let expected = "\
4 repositories: 1 on GitHub, 1 with another remote, 1 with no remote. 1 could not be read.

  REPO     REMOTE
  ARES     STAKXX002/ARES
  scratch  (no remote)
  mirror   (another remote)
  broken   ERR not a git repository second line
";
    assert_eq!(github(&reports, &[]), expected);
}

#[test]
fn github_report_for_nothing_and_for_one_repo() {
    assert_eq!(github(&[], &[]), "No repositories found.\n");
    let one = vec![remote_rep("solo", on_github("o", "n"))];
    assert!(github(&one, &[])
        .starts_with("1 repository: 1 on GitHub, 0 with another remote, 0 with no remote.\n"));
}

#[test]
fn github_report_neutralizes_control_characters_and_shows_scan_warnings() {
    let reports = vec![remote_rep("evil\x1b[2Jname", Ok(Remote::None))];
    let errs = vec![(PathBuf::from("/x/\x07bad"), "denied".to_string())];
    let out = github(&reports, &errs);
    assert!(!out.chars().any(|c| c.is_control() && c != '\n'));
    assert!(out.contains("evil?[2Jname"));
    assert!(out.contains("warning: could not read /x/?bad: denied"));
}

fn activity(prs: usize, issues: Option<u64>, ci: Option<Ci>) -> Activity {
    Activity {
        private: false,
        archived: false,
        fork: false,
        default_branch: Some("main".into()),
        pushed_at: Some(T0),
        open_prs: prs,
        prs_capped: false,
        open_issues: issues,
        ci,
        ci_error: None,
        other_branch_failures: Vec::new(),
        sync: None,
    }
}

fn run(status: &str, conclusion: Option<&str>, branch: &str) -> Ci {
    Ci {
        status: status.into(),
        conclusion: conclusion.map(String::from),
        branch: Some(branch.into()),
        workflow: Some("CI".into()),
        updated_at: None,
    }
}

#[test]
fn online_report_output_is_exact() {
    let reports = vec![
        remote_rep("ARES", on_github("STAKXX002", "ARES")),
        remote_rep("local", Ok(Remote::None)),
        remote_rep("mirror", Ok(Remote::Other)),
        remote_rep("broken", Err("boom".into())),
    ];
    let mut a = activity(2, Some(3), Some(run("completed", Some("failure"), "main")));
    a.private = true;
    let online = vec![Some(Ok(a)), None, None, None];
    let expected = "\
4 repositories: 1 on GitHub, 1 with another remote, 1 with no remote. 1 could not be read.
Checked 1 on GitHub: 1 with failing CI, 1 with open pull requests.

  REPO    REMOTE          DETAILS
  ARES    STAKXX002/ARES  private, 2 open PRs, 3 open issues, [CI] CI failing on main (CI), pushed 2 hours ago
  local   (no remote)
  mirror  (another remote)
  broken  ERR boom
";
    assert_eq!(github_online(&reports, &online, &[], T0 + 7_200), expected);
}

#[test]
fn online_details_cover_each_ci_state_and_edge() {
    let cases = vec![
        (
            activity(1, Some(1), Some(run("completed", Some("success"), "main"))),
            "1 open PR, 1 open issue, ok CI passing on main",
        ),
        (
            activity(0, Some(0), Some(run("in_progress", None, "dev"))),
            "0 open PRs, 0 open issues, CI running on dev",
        ),
        (
            activity(
                0,
                Some(0),
                Some(run("completed", Some("cancelled"), "main")),
            ),
            "CI cancelled on main",
        ),
        (activity(0, Some(0), None), "no CI runs"),
        (
            Activity {
                prs_capped: true,
                open_prs: 100,
                open_issues: None,
                ..activity(0, None, None)
            },
            "100+ open PRs, open issues unknown",
        ),
        (
            Activity {
                ci_error: Some("x".into()),
                ..activity(0, Some(0), None)
            },
            "CI unavailable",
        ),
        (
            Activity {
                archived: true,
                fork: true,
                ..activity(0, Some(0), None)
            },
            "archived, fork, 0 open PRs",
        ),
    ];
    for (a, want) in cases {
        let reports = vec![remote_rep("r", on_github("o", "r"))];
        let out = github_online(&reports, &[Some(Ok(a))], &[], T0);
        assert!(out.contains(want), "{want:?} missing from {out}");
        assert!(out.contains("pushed just now"), "{out}");
    }
}

#[test]
fn when_every_lookup_fails_the_same_way_it_is_said_once() {
    let reports = vec![
        remote_rep("a", on_github("o", "a")),
        remote_rep("b", on_github("o", "b")),
        remote_rep("c", Ok(Remote::None)),
    ];
    let msg = "could not start gh (is it installed?): No such file or directory (os error 2)";
    let online = vec![Some(Err(msg.to_string())), Some(Err(msg.to_string())), None];
    let out = github_online(&reports, &online, &[], T0);
    assert_eq!(out.matches("is it installed").count(), 1, "{out}");
    assert!(out.contains("GitHub could not be queried: could not start gh"));
    assert!(out.contains("  a     o/a\n"), "{out}");
    assert!(out.contains("  c     (no remote)"), "{out}");
    assert!(!out.contains("Checked"));
    assert!(!out.contains("ERROR"));
}

#[test]
fn mixed_results_show_per_repository_errors_and_a_count() {
    let reports = vec![
        remote_rep("a", on_github("o", "a")),
        remote_rep("b", on_github("o", "b")),
    ];
    let online = vec![
        Some(Ok(activity(
            0,
            Some(0),
            Some(run("completed", Some("success"), "main")),
        ))),
        Some(Err("gh: Not Found (HTTP 404)".to_string())),
    ];
    let out = github_online(&reports, &online, &[], T0);
    assert!(out.contains("Checked 2 on GitHub: 0 with failing CI, 0 with open pull requests, 1 could not be checked."), "{out}");
    assert!(
        out.contains("  b     o/b     ERR gh: Not Found (HTTP 404)"),
        "{out}"
    );
    assert!(!out.contains("GitHub could not be queried"));
}

#[test]
fn online_report_with_no_github_repositories_has_no_summary_line() {
    let reports = vec![remote_rep("x", Ok(Remote::None))];
    let out = github_online(&reports, &[None], &[], T0);
    assert_eq!(out.lines().count(), 4);
    assert!(!out.contains("Checked"));
    assert_eq!(github_online(&[], &[], &[], T0), "No repositories found.\n");
}

#[test]
fn online_report_neutralizes_text_that_came_from_the_network() {
    let reports = vec![remote_rep("r", on_github("o", "r"))];
    let mut ci = run("completed", Some("fail\x1b[2Jure"), "ma\x07in");
    ci.status = "completed".into();
    let a = activity(0, Some(0), Some(ci));
    let out = github_online(&reports, &[Some(Ok(a))], &[], T0);
    assert!(!out.chars().any(|c| c.is_control() && c != '\n'), "{out:?}");
    assert!(out.contains("ma?in"));

    let err = github_online(&reports, &[Some(Err("bad\x1b[0m\nnews".into()))], &[], T0);
    assert!(!err.chars().any(|c| c.is_control() && c != '\n'), "{err:?}");
}

#[test]
fn online_report_counts_failing_ci_and_open_prs_across_repositories() {
    let reports: Vec<RemoteReport> = (0..4)
        .map(|i| remote_rep(&format!("r{i}"), on_github("o", &format!("r{i}"))))
        .collect();
    let online = vec![
        Some(Ok(activity(
            2,
            Some(0),
            Some(run("completed", Some("failure"), "main")),
        ))),
        Some(Ok(activity(
            0,
            Some(0),
            Some(run("completed", Some("timed_out"), "main")),
        ))),
        Some(Ok(activity(
            1,
            Some(0),
            Some(run("completed", Some("success"), "main")),
        ))),
        Some(Ok(activity(0, Some(0), None))),
    ];
    let out = github_online(&reports, &online, &[], T0);
    assert!(
        out.contains("Checked 4 on GitHub: 2 with failing CI, 2 with open pull requests."),
        "{out}"
    );
}

fn synced(state: SyncState) -> Activity {
    Activity {
        sync: Some(state),
        ..activity(0, Some(0), Some(run("completed", Some("success"), "main")))
    }
}

#[test]
fn sync_states_are_described_in_plain_words() {
    let cases = [
        (SyncState::Current, "origin/main in sync"),
        (
            SyncState::FetchNeeded { new_commits: 1 },
            "GitHub has 1 new commit, fetch needed",
        ),
        (
            SyncState::FetchNeeded { new_commits: 7 },
            "GitHub has 7 new commits, fetch needed",
        ),
        (
            SyncState::Diverged {
                ahead_by: 2,
                behind_by: 3,
            },
            "diverged from GitHub (it has 2 new, your last fetch has 3 it lacks)",
        ),
        (
            SyncState::RemoteBehind { by: 4 },
            "GitHub is 4 behind your last fetch (history rewritten?)",
        ),
        (
            SyncState::NotOnGitHub,
            "your last fetch of main is not on GitHub",
        ),
        (SyncState::NoLocalCopy, "main never fetched"),
        (SyncState::Unavailable, "sync with GitHub unknown"),
    ];
    for (state, want) in cases {
        let reports = vec![remote_rep("r", on_github("o", "r"))];
        let out = github_online(&reports, &[Some(Ok(synced(state)))], &[], T0);
        assert!(out.contains(want), "{want:?} missing from {out}");
    }
}

#[test]
fn the_sync_phrase_sits_between_ci_and_the_push_time() {
    let reports = vec![remote_rep("r", on_github("o", "r"))];
    let out = github_online(&reports, &[Some(Ok(synced(SyncState::Current)))], &[], T0);
    assert!(
        out.contains("ok CI passing on main, ok origin/main in sync, pushed just now"),
        "{out}"
    );
}

#[test]
fn the_headline_counts_repositories_that_need_a_fetch() {
    let reports: Vec<RemoteReport> = (0..4)
        .map(|i| remote_rep(&format!("r{i}"), on_github("o", &format!("r{i}"))))
        .collect();
    let online = vec![
        Some(Ok(synced(SyncState::FetchNeeded { new_commits: 2 }))),
        Some(Ok(synced(SyncState::Diverged {
            ahead_by: 1,
            behind_by: 1,
        }))),
        Some(Ok(synced(SyncState::Current))),
        Some(Ok(synced(SyncState::RemoteBehind { by: 3 }))),
    ];
    let out = github_online(&reports, &online, &[], T0);
    assert!(
        out.contains("0 with failing CI, 0 with open pull requests, 2 needing a fetch."),
        "{out}"
    );
}

#[test]
fn no_fetch_count_is_shown_when_nothing_needs_one() {
    let reports = vec![remote_rep("r", on_github("o", "r"))];
    let out = github_online(&reports, &[Some(Ok(synced(SyncState::Current)))], &[], T0);
    assert!(!out.contains("needing a fetch"), "{out}");
}

#[test]
fn a_hostile_branch_name_is_neutralized_in_sync_phrases() {
    let a = Activity {
        default_branch: Some("ma\x1b[2Jin".into()),
        sync: Some(SyncState::NoLocalCopy),
        ..activity(0, Some(0), None)
    };
    let reports = vec![remote_rep("r", on_github("o", "r"))];
    let out = github_online(&reports, &[Some(Ok(a))], &[], T0);
    assert!(!out.chars().any(|c| c.is_control() && c != '\n'), "{out:?}");
    assert!(out.contains("ma?[2Jin never fetched"));
}

#[test]
fn online_report_shows_failing_non_default_branch_and_workflow_sanitized() {
    let a = Activity {
        other_branch_failures: vec![crate::gh::activity::FailingBranch {
            branch: "feat/\x1b[31mx".into(),
            workflows: vec!["build\u{202e}".into(), "test".into()],
        }],
        ..activity(0, Some(0), Some(run("completed", Some("success"), "main")))
    };
    let reports = vec![remote_rep("r", on_github("o", "r"))];
    let out = github_online(&reports, &[Some(Ok(a))], &[], T0);
    assert!(out.contains("1 with failing CI"), "{out}");
    assert!(
        out.contains("failing CI on other branches: feat/?[31mx (build?, test)"),
        "{out}"
    );
    assert!(!out.contains('\x1b'));
    assert!(!out.contains('\u{202e}'));
}

fn item(name: &str, age: u64, dirty: usize, unpushed: u32) -> StaleItem {
    StaleItem {
        name: name.into(),
        path: Path::new("/r").join(name),
        age_days: age,
        dirty_files: dirty,
        unpushed,
    }
}

fn stale_sample() -> StaleReport {
    StaleReport {
        days: 90,
        total: 6,
        inactive: vec![item("old", 300, 0, 0), item("mid", 120, 3, 2)],
        no_commits: vec!["fresh".into()],
        unreadable: vec!["broken".into()],
    }
}

#[test]
fn stale_plain_output_is_exact() {
    let expected = "\
6 repositories: 2 active, 2 with no commit in 90+ days, 1 without any commits, 1 could not be read.

old  last commit 300 days ago
mid  last commit 120 days ago, 3 uncommitted files, 2 unpushed commits

no commits yet:  fresh
unreadable:      broken
";
    assert_eq!(
        stale(&stale_sample(), &[], &opts(Voice::Plain, false)),
        expected
    );
}

#[test]
fn stale_with_nothing_quiet_is_one_line() {
    let r = StaleReport {
        days: 90,
        total: 3,
        ..StaleReport::default()
    };
    let out = stale(&r, &[], &opts(Voice::Plain, false));
    assert_eq!(
        out,
        "3 repositories: 3 active, 0 with no commit in 90+ days.\n"
    );
}

#[test]
fn stale_uses_singular_forms() {
    let r = StaleReport {
        days: 1,
        total: 1,
        inactive: vec![item("x", 1, 1, 1)],
        ..StaleReport::default()
    };
    let out = stale(&r, &[], &opts(Voice::Plain, false));
    assert!(
        out.starts_with("1 repository: 0 active, 1 with no commit in 1+ days."),
        "{out}"
    );
    assert!(
        out.contains("x  last commit 1 day ago, 1 uncommitted file, 1 unpushed commit\n"),
        "{out}"
    );
}

#[test]
fn stale_for_no_repositories() {
    assert_eq!(
        stale(&StaleReport::default(), &[], &opts(Voice::Cheerful, false)),
        "No repositories found.\n"
    );
}

#[test]
fn stale_lists_are_truncated_and_names_are_sanitized() {
    let names: Vec<String> = (0..11).map(|i| format!("n{i:02}")).collect();
    let r = StaleReport {
        days: 90,
        total: 11,
        unreadable: names,
        ..StaleReport::default()
    };
    assert!(stale(&r, &[], &opts(Voice::Plain, false)).contains("n07, +3 more"));

    let evil = StaleReport {
        days: 90,
        total: 3,
        inactive: vec![item("ev\x1b[2Jil", 200, 0, 0)],
        no_commits: vec!["no\x07pe".into()],
        unreadable: vec!["bad\x1bname".into()],
    };
    for v in Voice::ALL {
        let out = stale(&evil, &[], &opts(v, false));
        assert!(
            !out.chars().any(|c| c.is_control() && c != '\n'),
            "{v:?}: {out:?}"
        );
        assert!(out.contains("ev?[2Jil"));
    }
}

#[test]
fn stale_fact_lines_are_identical_across_voices_and_flavor_is_one_remark() {
    let plain = stale(&stale_sample(), &[], &opts(Voice::Plain, false));
    for v in [Voice::Cheerful, Voice::Deadpan] {
        let out = stale(&stale_sample(), &[], &opts(v, false));
        assert!(out.starts_with(plain.trim_end()), "{v:?}");
        assert!(out.len() > plain.len());
        assert!(out.is_ascii());
    }
}

#[test]
fn stale_shows_scan_warnings() {
    let errs = vec![(PathBuf::from("/x/locked"), "denied".to_string())];
    let out = stale(
        &StaleReport {
            days: 90,
            total: 1,
            ..StaleReport::default()
        },
        &errs,
        &opts(Voice::Plain, false),
    );
    assert!(out.contains("warning: could not read /x/locked: denied"));
}

#[test]
fn c1_controls_and_bidi_overrides_are_sanitized_in_terminal_output() {
    let hostile = "r\u{0085}ep\u{009B}31m\u{202E}txt\u{2066}iso\u{2069}\u{200F}\u{061C}";
    let mut s = st(0, None);
    s.branch = Some(hostile.into());
    let reports = vec![rep(hostile, Ok(s))];
    let out = repos(&reports, &[], &opts(Voice::Plain, false));
    for forbidden in [
        '\u{0085}', '\u{009B}', '\u{202E}', '\u{2066}', '\u{2069}', '\u{200F}', '\u{061C}',
    ] {
        assert!(
            !out.contains(forbidden),
            "render leaked {forbidden:?} in {out:?}"
        );
    }
}

#[test]
fn singular_counts_render_correctly_in_changes_history_and_index() {
    let ch = changes(
        &ScanRecord {
            id: 1,
            started_at: 100,
            repo_count: 1,
        },
        &ScanRecord {
            id: 2,
            started_at: 200,
            repo_count: 1,
        },
        &crate::changes::Changes {
            added: vec![],
            removed: vec![],
            changes: vec![
                crate::changes::RepoChange {
                    name: "a".into(),
                    path: PathBuf::from("/r/a"),
                    change: crate::changes::Change::BecameDirty { files: 1 },
                },
                crate::changes::RepoChange {
                    name: "a".into(),
                    path: PathBuf::from("/r/a"),
                    change: crate::changes::Change::NewlyUnpushed { commits: 1 },
                },
            ],
        },
        200,
        &opts(Voice::Plain, false),
    );
    assert!(ch.contains("became dirty:      a (1 file)\n"), "{ch}");
    assert!(ch.contains("newly unpushed:    a (1 commit)\n"), "{ch}");

    let idx = crate::render::index(&crate::index::IndexReport {
        files_visited: 1,
        excerpts_stored: 1,
        ..crate::index::IndexReport::default()
    });
    assert!(idx.contains("1 file"), "{idx}");
    assert!(idx.contains("1 excerpt,"), "{idx}");

    let hist = crate::render::history(
        &crate::history::HistoryReport {
            days: 30,
            scan_count: 2,
            oldest_scan_at: Some(100),
            newest_scan_at: Some(200),
            repos: vec![crate::history::RepoHistory {
                path: PathBuf::from("/r/a"),
                name: "a".into(),
                scans_seen: 2,
                first_seen: 100,
                last_seen: 200,
                still_present: true,
                consecutive_dirty_scans: 1,
                dirty_since: Some(200),
                consecutive_unpushed_scans: 2,
                unpushed_since: Some(100),
                unpushed_persisted: true,
                branch_changes: vec![],
                latest_branch: Some("main".into()),
                latest_dirty_files: 1,
                latest_unpushed: 1,
                latest_error: false,
            }],
        },
        None,
        200,
        &opts(Voice::Plain, false),
    );
    assert!(hist.contains("(1 file, since"), "{hist}");
    assert!(hist.contains("(1 commit, since"), "{hist}");
}
