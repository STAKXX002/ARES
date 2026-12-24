use crate::attention::{build, is_attention_question, render, Priority};
use crate::gh::activity::{Activity, Ci, FailingBranch};
use crate::repo::{Origin, RepoReport, RepoState};
use std::path::Path;

fn st() -> RepoState {
    RepoState {
        branch: Some("main".into()),
        detached: false,
        unborn: false,
        upstream: Some("origin/main".into()),
        ahead: Some(0),
        behind: Some(0),
        staged: 0,
        unstaged: 0,
        untracked: 0,
        conflicted: 0,
        changed_files: 0,
    }
}

fn rep(name: &str, state: Result<RepoState, String>) -> RepoReport {
    RepoReport::new(&Path::new("/r").join(name), state)
}

fn failing_activity(branch: &str, workflow: &str, other: Vec<FailingBranch>) -> Activity {
    Activity {
        private: false,
        archived: false,
        fork: false,
        default_branch: Some("main".into()),
        pushed_at: None,
        open_prs: 0,
        prs_capped: false,
        open_issues: Some(0),
        ci: Some(Ci {
            status: "completed".into(),
            conclusion: Some("failure".into()),
            branch: Some(branch.into()),
            workflow: Some(workflow.into()),
            updated_at: None,
        }),
        ci_error: None,
        other_branch_failures: other,
        sync: None,
    }
}

#[test]
fn ranks_conflicted_ci_unpushed_uncommitted_behind_and_separates_unreadable() {
    let mut conflicted = st();
    conflicted.conflicted = 2;
    conflicted.changed_files = 2;

    let mut unpushed = st();
    unpushed.ahead = Some(3);

    let mut uncommitted = st();
    uncommitted.changed_files = 1;
    uncommitted.unstaged = 1;

    let mut behind = st();
    behind.behind = Some(5);

    let reports = vec![
        rep("clean", Ok(st())),
        rep("behind-r", Ok(behind)),
        rep("dirty-r", Ok(uncommitted)),
        rep("ahead-r", Ok(unpushed)),
        rep("ci-r", Ok(st())),
        rep("conflict-r", Ok(conflicted)),
        rep("broken-r", Err("cannot read".into())),
    ];
    let online = vec![
        None,
        None,
        None,
        None,
        Some(Ok(failing_activity(
            "main",
            "SECRET_WF",
            vec![FailingBranch {
                branch: "SECRET_BRANCH".into(),
                workflows: vec!["OTHER_WF".into()],
            }],
        ))),
        None,
        None,
    ];

    let r = build(&reports, Some(&online), None);
    let order: Vec<(&str, Priority)> = r
        .items
        .iter()
        .map(|i| (i.name.as_str(), i.priority))
        .collect();
    assert_eq!(
        order,
        vec![
            ("conflict-r", Priority::Conflicted),
            ("ci-r", Priority::FailingCi),
            ("ahead-r", Priority::Unpushed),
            ("dirty-r", Priority::Uncommitted),
            ("behind-r", Priority::Behind),
        ]
    );
    assert_eq!(r.unreadable, vec!["broken-r".to_string()]);

    // Local render shows branch and workflow names.
    let rendered = render(&r);
    assert!(
        rendered.contains("CI failing on main (SECRET_WF)"),
        "{rendered}"
    );
    assert!(rendered.contains("SECRET_BRANCH (OTHER_WF)"), "{rendered}");
    assert!(rendered.contains("Unreadable:\n  broken-r\n"), "{rendered}");

    // AI payload facts omit branch and workflow names completely.
    let facts = r.to_facts(reports.len(), None);
    assert_eq!(facts.facts.len(), 5);
    let payload_text: String = facts
        .facts
        .iter()
        .map(|f| f.predicate.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!payload_text.contains("SECRET_WF"), "{payload_text}");
    assert!(!payload_text.contains("SECRET_BRANCH"), "{payload_text}");
    assert!(!payload_text.contains("OTHER_WF"), "{payload_text}");
    assert!(
        payload_text.contains("1 non-default branch with failing latest CI"),
        "{payload_text}"
    );
}

#[test]
fn other_account_clone_ci_is_ignored_in_attention() {
    let reports = vec![rep("fork-r", Ok(st()))];
    let online = vec![Some(Ok(failing_activity("main", "CI", vec![])))];
    let origins = vec![Origin::Other];
    let r = build(&reports, Some(&online), Some(&origins));
    assert!(r.items.is_empty());
    assert!(r.unreadable.is_empty());
    assert_eq!(render(&r), "Nothing needs attention right now.\n");
}

#[test]
fn attention_question_detection() {
    assert!(is_attention_question(""));
    assert!(is_attention_question("   "));
    assert!(is_attention_question("What needs my attention?"));
    assert!(is_attention_question("what needs attention right now"));
    assert!(!is_attention_question("Which projects are neglected?"));
}
