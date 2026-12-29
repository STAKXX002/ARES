use crate::ai::intent::{
    build_prompt, de_alias_name, parse, render_read_as, schema, Intent, RankDirection, RankMetric,
};

#[test]
fn schema_requires_closed_fields_and_expected_enums() {
    let s = schema();
    assert_eq!(s["additionalProperties"], false);
    assert_eq!(
        s["required"],
        serde_json::json!(["intent", "repo", "metric", "direction", "confident"])
    );
}

#[test]
fn parse_accepts_every_valid_intent_and_arguments() {
    assert_eq!(
        parse(
            r#"{"intent":"repo_status","repo":"webshop","metric":null,"direction":null,"confident":true}"#
        ),
        Intent::RepoStatus {
            name: "webshop".into()
        }
    );
    assert_eq!(
        parse(
            r#"{"intent":"rank","repo":null,"metric":"commits","direction":"highest","confident":true}"#
        ),
        Intent::Rank {
            metric: RankMetric::Commits,
            direction: RankDirection::Highest,
        }
    );
    assert_eq!(
        parse(
            r#"{"intent":"rank","repo":null,"metric":"last_commit","direction":"lowest","confident":true}"#
        ),
        Intent::Rank {
            metric: RankMetric::LastCommit,
            direction: RankDirection::Lowest,
        }
    );
    assert_eq!(
        parse(
            r#"{"intent":"rank","repo":null,"metric":"uncommitted","direction":"highest","confident":true}"#
        ),
        Intent::Rank {
            metric: RankMetric::Uncommitted,
            direction: RankDirection::Highest,
        }
    );
    assert_eq!(
        parse(
            r#"{"intent":"neglected","repo":null,"metric":null,"direction":null,"confident":true}"#
        ),
        Intent::Neglected
    );
    assert_eq!(
        parse(
            r#"{"intent":"attention","repo":null,"metric":null,"direction":null,"confident":true}"#
        ),
        Intent::Attention
    );
    assert_eq!(
        parse(
            r#"{"intent":"unsupported","repo":null,"metric":null,"direction":null,"confident":true}"#
        ),
        Intent::Unsupported
    );
}

#[test]
fn parse_rejects_unsure_invalid_extra_or_mismatched_outputs() {
    for bad in [
        "not json",
        r#"{}"#,
        // confident = false
        r#"{"intent":"neglected","repo":null,"metric":null,"direction":null,"confident":false}"#,
        // missing field
        r#"{"intent":"neglected","repo":null,"metric":null,"direction":null}"#,
        // extra field
        r#"{"intent":"neglected","repo":null,"metric":null,"direction":null,"confident":true,"extra":1}"#,
        // empty repo name
        r#"{"intent":"repo_status","repo":"   ","metric":null,"direction":null,"confident":true}"#,
        // repo_status with metric set
        r#"{"intent":"repo_status","repo":"webshop","metric":"commits","direction":null,"confident":true}"#,
        // rank with repo set
        r#"{"intent":"rank","repo":"webshop","metric":"commits","direction":"highest","confident":true}"#,
        // rank with unknown metric
        r#"{"intent":"rank","repo":null,"metric":"stars","direction":"highest","confident":true}"#,
        // rank with null direction
        r#"{"intent":"rank","repo":null,"metric":"commits","direction":null,"confident":true}"#,
        // attention with non-null repo
        r#"{"intent":"attention","repo":"webshop","metric":null,"direction":null,"confident":true}"#,
        // unknown intent
        r#"{"intent":"delete_repo","repo":null,"metric":null,"direction":null,"confident":true}"#,
    ] {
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
    assert_eq!(
        render_read_as(&Intent::Unsupported),
        "Read as: unsupported question"
    );
}
