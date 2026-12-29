use crate::ai::intent::{
    build_prompt, de_alias_name, find_exact_repo_mention, parse, parse_detailed, render_read_as,
    schema, Intent, RankDirection, RankMetric,
};

#[test]
fn schema_has_two_closed_fields_action_and_repo() {
    let s = schema();
    assert_eq!(s["additionalProperties"], false);
    assert_eq!(s["required"], serde_json::json!(["action", "repo"]));
    assert!(s["properties"]["confident"].is_null());
    assert_eq!(
        s["properties"]["action"]["enum"],
        serde_json::json!([
            "repo_status",
            "most_commits",
            "fewest_commits",
            "newest",
            "oldest",
            "most_uncommitted",
            "fewest_uncommitted",
            "neglected",
            "attention",
            "ci_status",
            "open_prs",
            "unsupported"
        ])
    );
}

#[test]
fn parse_accepts_every_action_and_ignores_repo_unless_repo_status() {
    assert_eq!(
        parse(r#"{"action":"repo_status","repo":"webshop"}"#),
        Intent::RepoStatus {
            name: "webshop".into()
        }
    );
    assert_eq!(
        parse(r#"{"action":"most_commits","repo":"ignored-name"}"#),
        Intent::Rank {
            metric: RankMetric::Commits,
            direction: RankDirection::Highest,
        }
    );
    assert_eq!(
        parse(r#"{"action":"fewest_commits","repo":null}"#),
        Intent::Rank {
            metric: RankMetric::Commits,
            direction: RankDirection::Lowest,
        }
    );
    assert_eq!(
        parse(r#"{"action":"newest","repo":"ignored"}"#),
        Intent::Rank {
            metric: RankMetric::LastCommit,
            direction: RankDirection::Highest,
        }
    );
    assert_eq!(
        parse(r#"{"action":"oldest","repo":null}"#),
        Intent::Rank {
            metric: RankMetric::LastCommit,
            direction: RankDirection::Lowest,
        }
    );
    assert_eq!(
        parse(r#"{"action":"most_uncommitted","repo":null}"#),
        Intent::Rank {
            metric: RankMetric::Uncommitted,
            direction: RankDirection::Highest,
        }
    );
    assert_eq!(
        parse(r#"{"action":"fewest_uncommitted","repo":"ignored"}"#),
        Intent::Rank {
            metric: RankMetric::Uncommitted,
            direction: RankDirection::Lowest,
        }
    );
    assert_eq!(
        parse(r#"{"action":"neglected","repo":"ignored"}"#),
        Intent::Neglected
    );
    assert_eq!(
        parse(r#"{"action":"attention","repo":"ignored"}"#),
        Intent::Attention
    );
    assert_eq!(
        parse(r#"{"action":"ci_status","repo":"ignored"}"#),
        Intent::CiStatus
    );
    assert_eq!(
        parse(r#"{"action":"open_prs","repo":"ignored"}"#),
        Intent::OpenPrs
    );
    assert_eq!(
        parse(r#"{"action":"unsupported","repo":"ignored"}"#),
        Intent::Unsupported
    );
}

#[test]
fn parse_rejects_invalid_extra_or_missing_repo_for_repo_status() {
    for (bad, want_reason) in [
        ("not json", "invalid JSON"),
        (r#"{}"#, "expected exactly keys action and repo"),
        (
            r#"{"action":"neglected","repo":null,"extra":1}"#,
            "expected exactly keys action and repo",
        ),
        (r#"{"action":123,"repo":null}"#, "action must be a string"),
        (
            r#"{"action":"repo_status","repo":null}"#,
            "repo_status requires a non-empty repo string",
        ),
        (
            r#"{"action":"repo_status","repo":"   "}"#,
            "repo_status requires a non-empty repo string",
        ),
        (r#"{"action":"delete_repo","repo":null}"#, "unknown action"),
    ] {
        assert_eq!(parse_detailed(bad), Err(want_reason), "bad input: {bad}");
        assert_eq!(parse(bad), Intent::Unsupported, "bad input: {bad}");
    }
}

#[test]
fn build_prompt_aliases_repo_names_and_de_alias_restores_them() {
    let names = vec!["webshop".into(), "blog-engine".into()];
    let p = build_prompt("how is webshop looking?", &names, true);
    assert!(p.contains("\"R1\""), "{p}");
    assert!(p.contains("\"R2\""), "{p}");
    assert!(p.contains("\"how is R1 looking?\""), "{p}");
    assert!(!p.contains("webshop"), "{p}");
    assert!(!p.contains("blog-engine"), "{p}");

    assert_eq!(de_alias_name("R1", &names).as_deref(), Some("webshop"));
    assert_eq!(de_alias_name("R2", &names).as_deref(), Some("blog-engine"));
    assert_eq!(de_alias_name("R3", &names), None);
    assert_eq!(de_alias_name("R0", &names), None);
    assert_eq!(de_alias_name("webshop", &names), None);
}

#[test]
fn render_read_as_formats_clean_single_lines() {
    assert_eq!(
        render_read_as(&Intent::RepoStatus {
            name: "web\x1b[2Jshop".into()
        }),
        "Read as: status of web?[2Jshop"
    );
    assert_eq!(
        render_read_as(&Intent::Rank {
            metric: RankMetric::Commits,
            direction: RankDirection::Highest
        }),
        "Read as: rank by commits (highest first)"
    );
    assert_eq!(
        render_read_as(&Intent::Rank {
            metric: RankMetric::LastCommit,
            direction: RankDirection::Lowest
        }),
        "Read as: rank by last commit (oldest first)"
    );
    assert_eq!(
        render_read_as(&Intent::Neglected),
        "Read as: neglected repositories"
    );
    assert_eq!(
        render_read_as(&Intent::Attention),
        "Read as: attention list"
    );
    assert_eq!(render_read_as(&Intent::CiStatus), "Read as: CI status");
    assert_eq!(
        render_read_as(&Intent::OpenPrs),
        "Read as: open pull requests"
    );
    assert_eq!(
        render_read_as(&Intent::Unsupported),
        "Read as: unsupported question"
    );
}

#[test]
fn find_exact_repo_mention_matches_whole_word_unique_names_only() {
    let names = vec!["webshop".into(), "blog-engine".into(), "app".into()];
    assert_eq!(
        find_exact_repo_mention("anything pending in Webshop?", &names).as_deref(),
        Some("webshop")
    );
    assert_eq!(
        find_exact_repo_mention("check blog-engine", &names).as_deref(),
        Some("blog-engine")
    );
    // Substring inside a longer word does not match.
    assert_eq!(find_exact_repo_mention("happy birthday", &names), None);
    // Multiple distinct repo names return None.
    assert_eq!(
        find_exact_repo_mention("compare webshop and blog-engine", &names),
        None
    );
}
