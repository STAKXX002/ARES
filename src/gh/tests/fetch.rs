use crate::gh::activity::{CiState, SyncState, PULLS_PAGE};
use crate::gh::fetch::{fetch_activity, fetch_all, Target, MAX_NETWORK_WORKERS};
use crate::github::RepoRef;
use crate::tests::util::{FakeGh, Route};
use std::collections::HashMap;
use std::time::Duration;

const T: Duration = Duration::from_secs(10);
const NOW: u64 = 1_700_000_100;
const GET_PREFIX: &str =
    "api --method GET --hostname github.com -H Accept: application/vnd.github+json ";

fn repo(owner: &str, name: &str) -> RepoRef {
    RepoRef {
        owner: owner.into(),
        name: name.into(),
    }
}

const REPO_JSON: &str = r#"{"private": false, "archived": false, "fork": false,
    "default_branch": "main", "pushed_at": "2023-11-14T22:13:20Z", "open_issues_count": 5}"#;
const PULLS_JSON: &str = r#"[{"number": 1}, {"number": 2}]"#;
const RUNS_JSON: &str = r#"{"workflow_runs": [{"name": "CI", "status": "completed",
    "conclusion": "failure", "head_branch": "main", "updated_at": "2023-11-14T22:13:20Z"}]}"#;

fn targets(repos: &[RepoRef]) -> Vec<Target> {
    repos
        .iter()
        .map(|r| Target {
            repo: r.clone(),
            origin_refs: None,
        })
        .collect()
}

fn happy() -> FakeGh {
    FakeGh::new(&[
        Route::ok("repos/o/n", REPO_JSON),
        Route::ok("repos/o/n/pulls*", PULLS_JSON),
        Route::ok("repos/o/n/actions/runs*", RUNS_JSON),
    ])
}

#[test]
fn a_repository_is_summarized_from_three_get_requests() {
    let gh = happy();
    let a = fetch_activity(&gh.program, &repo("o", "n"), None, T, NOW).unwrap();
    assert_eq!(
        (a.open_prs, a.open_issues, a.prs_capped),
        (2, Some(3), false)
    );
    assert_eq!(a.pushed_at, Some(1_700_000_000));
    assert_eq!(a.default_branch.as_deref(), Some("main"));
    let ci = a.ci.unwrap();
    assert_eq!(ci.state(), CiState::Failing);
    assert_eq!(a.ci_error, None);

    let calls = gh.calls();
    assert_eq!(calls.len(), 3);
    assert!(calls.iter().all(|c| c.starts_with(GET_PREFIX)), "{calls:?}");
    assert!(calls[0].ends_with("repos/o/n"), "{calls:?}");
    assert!(
        calls
            .iter()
            .any(|c| c.ends_with("repos/o/n/pulls?state=open&per_page=100")),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|c| c.ends_with("actions/runs?per_page=30")),
        "{calls:?}"
    );
}

#[test]
fn archived_repositories_skip_the_workflow_lookup() {
    let gh = FakeGh::new(&[
        Route::ok(
            "repos/o/n",
            r#"{"archived": true, "open_issues_count": 0, "default_branch": "main"}"#,
        ),
        Route::ok("repos/o/n/pulls*", "[]"),
    ]);
    let a = fetch_activity(&gh.program, &repo("o", "n"), None, T, NOW).unwrap();
    assert!(a.archived);
    assert_eq!(a.ci, None);
    assert_eq!(gh.calls().len(), 2);
}

#[test]
fn an_unsafe_default_branch_name_is_not_put_in_the_request() {
    let gh = FakeGh::new(&[
        Route::ok(
            "repos/o/n",
            r#"{"open_issues_count": 0, "default_branch": "feat/x y&z=1"}"#,
        ),
        Route::ok("repos/o/n/pulls*", "[]"),
        Route::ok("repos/o/n/actions/runs*", r#"{"workflow_runs": []}"#),
    ]);
    let a = fetch_activity(&gh.program, &repo("o", "n"), None, T, NOW).unwrap();
    assert_eq!(a.ci, None);
    let calls = gh.calls();
    assert!(
        calls
            .iter()
            .all(|c| !c.contains("branch=") && !c.contains("z=1")),
        "{calls:?}"
    );
}

#[test]
fn missing_workflow_access_is_not_an_error() {
    let gh = FakeGh::new(&[
        Route::ok("repos/o/n", REPO_JSON),
        Route::ok("repos/o/n/pulls*", "[]"),
        Route::fail("repos/o/n/actions/runs*", 1, "gh: Not Found (HTTP 404)"),
    ]);
    let a = fetch_activity(&gh.program, &repo("o", "n"), None, T, NOW).unwrap();
    assert_eq!(a.ci, None);
    assert_eq!(a.ci_error, None);
}

#[test]
fn a_workflow_failure_keeps_the_rest_of_the_data() {
    let gh = FakeGh::new(&[
        Route::ok("repos/o/n", REPO_JSON),
        Route::ok("repos/o/n/pulls*", PULLS_JSON),
        Route::fail("repos/o/n/actions/runs*", 1, "gh: Server Error (HTTP 500)"),
    ]);
    let a = fetch_activity(&gh.program, &repo("o", "n"), None, T, NOW).unwrap();
    assert_eq!(a.open_prs, 2);
    assert_eq!(a.ci, None);
    assert!(a.ci_error.unwrap().contains("HTTP 500"));
}

#[test]
fn a_missing_repository_stops_after_one_request() {
    let gh = FakeGh::new(&[Route::fail("repos/o/n", 1, "gh: Not Found (HTTP 404)")]);
    let e = fetch_activity(&gh.program, &repo("o", "n"), None, T, NOW).unwrap_err();
    assert!(e.contains("HTTP 404"), "{e}");
    assert_eq!(gh.calls().len(), 1);
}

#[test]
fn a_pull_request_failure_is_an_error_for_that_repository() {
    let gh = FakeGh::new(&[
        Route::ok("repos/o/n", REPO_JSON),
        Route::fail(
            "repos/o/n/pulls*",
            1,
            "gh: API rate limit exceeded (HTTP 403)",
        ),
    ]);
    let e = fetch_activity(&gh.program, &repo("o", "n"), None, T, NOW).unwrap_err();
    assert!(e.contains("rate limit"), "{e}");
}

#[test]
fn garbage_responses_are_errors_not_panics() {
    let gh = FakeGh::new(&[Route::ok("repos/o/n", "<html>captive portal</html>")]);
    let e = fetch_activity(&gh.program, &repo("o", "n"), None, T, NOW).unwrap_err();
    assert!(e.contains("not valid JSON"), "{e}");
}

#[test]
fn a_full_page_of_pull_requests_is_reported_as_capped() {
    let many = format!("[{}]", vec!["{}"; PULLS_PAGE].join(","));
    let gh = FakeGh::new(&[
        Route::ok("repos/o/n", REPO_JSON),
        Route::ok("repos/o/n/pulls*", &many),
        Route::ok("repos/o/n/actions/runs*", r#"{"workflow_runs": []}"#),
    ]);
    let a = fetch_activity(&gh.program, &repo("o", "n"), None, T, NOW).unwrap();
    assert!(a.prs_capped);
    assert_eq!(a.open_prs, PULLS_PAGE);
    assert_eq!(a.open_issues, None);
}

#[test]
fn many_repositories_come_back_in_order_and_failures_stay_local() {
    let gh = FakeGh::new(&[
        Route::ok("repos/o/a", REPO_JSON),
        Route::ok("repos/o/a/pulls*", "[]"),
        Route::ok("repos/o/a/actions/runs*", r#"{"workflow_runs": []}"#),
        Route::fail("repos/o/b", 1, "gh: Not Found (HTTP 404)"),
        Route::ok("repos/o/c", r#"{"open_issues_count": 9}"#),
        Route::ok("repos/o/c/pulls*", PULLS_JSON),
        Route::ok("repos/o/c/actions/runs*", r#"{"workflow_runs": []}"#),
    ]);
    let repos = vec![repo("o", "a"), repo("o", "b"), repo("o", "c")];
    let sequential = fetch_all(&gh.program, &targets(&repos), T, 1, NOW);
    assert!(sequential[0].is_ok() && sequential[1].is_err() && sequential[2].is_ok());
    assert_eq!(sequential[2].as_ref().unwrap().open_issues, Some(7));
    for workers in [2, 4, 16] {
        assert_eq!(
            fetch_all(&gh.program, &targets(&repos), T, workers, NOW),
            sequential,
            "workers = {workers}"
        );
    }
}

#[test]
fn network_parallelism_is_capped() {
    const _: () = assert!(MAX_NETWORK_WORKERS <= 8);
    let gh = happy();
    let repos = vec![repo("o", "n"); 8];
    // Asking for 16 workers must still work, using at most the cap.
    let out = fetch_all(&gh.program, &targets(&repos), T, 16, NOW);
    assert_eq!(out.len(), 8);
    assert!(out.iter().all(Result::is_ok));
}

#[test]
fn a_missing_gh_gives_a_clear_error_for_every_repository() {
    let repos = vec![repo("o", "a"), repo("o", "b")];
    let out = fetch_all(
        std::path::Path::new("/nonexistent/gh"),
        &targets(&repos),
        T,
        4,
        NOW,
    );
    for r in out {
        assert!(r.unwrap_err().contains("is it installed"));
    }
}

const LOCAL_TIP: &str = "0123456789abcdef0123456789abcdef01234567";

fn refs(branch: &str) -> HashMap<String, String> {
    HashMap::from([(branch.to_string(), LOCAL_TIP.to_string())])
}

fn with_compare(route: Route) -> FakeGh {
    FakeGh::new(&[
        Route::ok("repos/o/n", REPO_JSON),
        Route::ok("repos/o/n/pulls*", "[]"),
        Route::ok("repos/o/n/actions/runs*", r#"{"workflow_runs": []}"#),
        route,
    ])
}

fn sync_of(gh: &FakeGh, origin: Option<&HashMap<String, String>>) -> Option<SyncState> {
    fetch_activity(&gh.program, &repo("o", "n"), origin, T, NOW)
        .unwrap()
        .sync
}

#[test]
fn identical_means_current_and_the_request_uses_the_local_tip() {
    let gh = with_compare(Route::ok(
        "repos/o/n/compare/*",
        r#"{"status": "identical", "ahead_by": 0, "behind_by": 0}"#,
    ));
    assert_eq!(sync_of(&gh, Some(&refs("main"))), Some(SyncState::Current));
    let calls = gh.calls();
    assert_eq!(calls.len(), 4);
    let expected = format!("repos/o/n/compare/{LOCAL_TIP}...main?per_page=1");
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with(GET_PREFIX) && c.ends_with(&expected)),
        "{calls:?}"
    );
}

#[test]
fn github_being_ahead_means_a_fetch_is_needed() {
    let gh = with_compare(Route::ok(
        "repos/o/n/compare/*",
        r#"{"status": "ahead", "ahead_by": 3, "behind_by": 0}"#,
    ));
    assert_eq!(
        sync_of(&gh, Some(&refs("main"))),
        Some(SyncState::FetchNeeded { new_commits: 3 })
    );
}

#[test]
fn diverged_and_rewound_histories_are_distinguished() {
    let diverged = with_compare(Route::ok(
        "repos/o/n/compare/*",
        r#"{"status": "diverged", "ahead_by": 2, "behind_by": 5}"#,
    ));
    assert_eq!(
        sync_of(&diverged, Some(&refs("main"))),
        Some(SyncState::Diverged {
            ahead_by: 2,
            behind_by: 5
        })
    );
    let rewound = with_compare(Route::ok(
        "repos/o/n/compare/*",
        r#"{"status": "behind", "ahead_by": 0, "behind_by": 4}"#,
    ));
    assert_eq!(
        sync_of(&rewound, Some(&refs("main"))),
        Some(SyncState::RemoteBehind { by: 4 })
    );
}

#[test]
fn a_commit_github_does_not_know_is_reported_not_treated_as_an_error() {
    let gh = with_compare(Route::fail(
        "repos/o/n/compare/*",
        1,
        "gh: No commit found for SHA (HTTP 404)",
    ));
    assert_eq!(
        sync_of(&gh, Some(&refs("main"))),
        Some(SyncState::NotOnGitHub)
    );
}

#[test]
fn other_compare_failures_leave_the_rest_intact_and_the_sync_unknown() {
    let gh = with_compare(Route::fail(
        "repos/o/n/compare/*",
        1,
        "gh: Server Error (HTTP 500)",
    ));
    let a = fetch_activity(&gh.program, &repo("o", "n"), Some(&refs("main")), T, NOW).unwrap();
    assert_eq!(a.sync, Some(SyncState::Unavailable));
    assert_eq!(a.open_prs, 0);
    let garbled = with_compare(Route::ok("repos/o/n/compare/*", "<html>nope</html>"));
    assert_eq!(
        sync_of(&garbled, Some(&refs("main"))),
        Some(SyncState::Unavailable)
    );
}

#[test]
fn a_branch_never_fetched_is_reported_without_asking_github() {
    let gh = with_compare(Route::ok("repos/o/n/compare/*", "{}"));
    assert_eq!(
        sync_of(&gh, Some(&refs("other-branch"))),
        Some(SyncState::NoLocalCopy)
    );
    assert_eq!(
        sync_of(&gh, Some(&HashMap::new())),
        Some(SyncState::NoLocalCopy)
    );
    assert!(
        gh.calls().iter().all(|c| !c.contains("compare")),
        "{:?}",
        gh.calls()
    );
}

#[test]
fn without_local_refs_no_comparison_is_attempted() {
    let gh = with_compare(Route::ok("repos/o/n/compare/*", "{}"));
    assert_eq!(sync_of(&gh, None), None);
    assert!(gh.calls().iter().all(|c| !c.contains("compare")));
}

#[test]
fn an_unsafe_default_branch_is_never_compared() {
    let gh = FakeGh::new(&[
        Route::ok(
            "repos/o/n",
            r#"{"open_issues_count": 0, "default_branch": "a..b"}"#,
        ),
        Route::ok("repos/o/n/pulls*", "[]"),
        Route::ok("repos/o/n/actions/runs*", r#"{"workflow_runs": []}"#),
        Route::ok("repos/o/n/compare/*", "{}"),
    ]);
    assert_eq!(sync_of(&gh, Some(&refs("a..b"))), None);
    assert!(gh.calls().iter().all(|c| !c.contains("compare")));
}

#[test]
fn falls_back_to_default_branch_when_top_page_is_full_of_other_branches() {
    let other_runs: Vec<String> = (0..30)
        .map(|i| {
            format!(
                r#"{{"name":"CI","workflow_id":1,"event":"push","status":"completed","conclusion":"failure","head_branch":"topic-{i}","updated_at":"2023-11-14T22:13:20Z"}}"#
            )
        })
        .collect();
    let full_page = format!(r#"{{"workflow_runs":[{}]}}"#, other_runs.join(","));
    let gh = FakeGh::new(&[
        Route::ok("repos/o/n", REPO_JSON),
        Route::ok("repos/o/n/pulls*", "[]"),
        Route::ok("repos/o/n/actions/runs*branch=main", RUNS_JSON),
        Route::ok("repos/o/n/actions/runs*", &full_page),
    ]);
    let a = fetch_activity(&gh.program, &repo("o", "n"), None, T, NOW).unwrap();
    assert_eq!(a.ci.unwrap().state(), CiState::Failing);
    assert_eq!(a.other_branch_failures.len(), 30);
    assert!(gh
        .calls()
        .iter()
        .any(|c| c.ends_with("actions/runs?per_page=30&branch=main")));
}

#[test]
fn semaphore_bounds_concurrent_permits() {
    use crate::gh::fetch::Semaphore;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let sem = Arc::new(Semaphore::new(2));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));

    std::thread::scope(|scope| {
        for _ in 0..8 {
            let sem = Arc::clone(&sem);
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            scope.spawn(move || {
                let _p = sem.acquire();
                let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(cur, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(20));
                active.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    assert!(peak.load(Ordering::SeqCst) <= 2);
    assert_eq!(active.load(Ordering::SeqCst), 0);
}

#[test]
fn fetch_activity_runs_pulls_runs_and_compare_concurrently() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    let dir = crate::tests::util::TempDir::new();
    let script = dir.path().join("slow_gh");
    std::fs::write(
        &script,
        r#"#!/bin/sh
sleep 0.12
for a in "$@"; do last="$a"; done
case "$last" in
  */pulls*) echo '[]' ;;
  */actions/runs*) echo '{"workflow_runs":[]}' ;;
  */compare/*) echo '{"status":"identical","ahead_by":0,"behind_by":0}' ;;
  repos/*) echo '{"default_branch":"main","open_issues_count":0}' ;;
  *) echo '{}' ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

    let start = Instant::now();
    let a = fetch_activity(&script, &repo("o", "n"), Some(&refs("main")), T, NOW).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(a.sync, Some(SyncState::Current));
    // 4 calls of 120ms each: sequential would be >=480ms; parallel Repo + {Pulls, Runs, Compare}
    // is ~240ms. Use a generous ceiling to stay flake-free.
    assert!(
        elapsed < Duration::from_millis(440),
        "expected concurrent gh calls (<440ms), took {elapsed:?}"
    );
}
