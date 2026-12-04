use crate::ai::stream::StatementStream;

const REPLY: &str = r#"{"statements":[{"text":"StakOS has 3 files uncommitted.","cites":["F3"]},{"text":"ARES has 10 commits not yet pushed.","cites":["F4","F5"]}]}"#;

fn all(pieces: &[&str]) -> Vec<String> {
    let mut s = StatementStream::new();
    pieces.iter().flat_map(|p| s.push(p)).collect()
}

fn expected() -> Vec<String> {
    vec![
        r#"{"text":"StakOS has 3 files uncommitted.","cites":["F3"]}"#.to_string(),
        r#"{"text":"ARES has 10 commits not yet pushed.","cites":["F4","F5"]}"#.to_string(),
    ]
}

#[test]
fn a_whole_reply_yields_each_statement_object_in_order() {
    assert_eq!(all(&[REPLY]), expected());
}

#[test]
fn a_statement_is_handed_over_the_moment_it_closes() {
    let mut s = StatementStream::new();
    let cut = REPLY.find("},{").unwrap();
    assert!(s.push(&REPLY[..cut]).is_empty(), "not complete yet");
    let first = s.push("}");
    assert_eq!(first, vec![expected()[0].clone()]);
    assert!(s.push(",{\"text\":\"ARES has").is_empty());
    assert_eq!(
        s.push(" 10 commits not yet pushed.\",\"cites\":[\"F4\",\"F5\"]}")
            .len(),
        1
    );
}

#[test]
fn splitting_the_reply_anywhere_gives_the_same_result() {
    let chars: Vec<char> = REPLY.chars().collect();
    for i in 0..=chars.len() {
        for j in i..=chars.len() {
            let a: String = chars[..i].iter().collect();
            let b: String = chars[i..j].iter().collect();
            let c: String = chars[j..].iter().collect();
            assert_eq!(all(&[&a, &b, &c]), expected(), "split at {i} and {j}");
        }
    }
    let one_by_one: Vec<String> = REPLY.chars().map(|c| c.to_string()).collect();
    let refs: Vec<&str> = one_by_one.iter().map(String::as_str).collect();
    assert_eq!(all(&refs), expected());
}

#[test]
fn braces_brackets_and_quotes_inside_text_do_not_confuse_it() {
    let reply = r#"{"statements":[{"text":"odd } name { with ] and [ and \"quotes\" and \\ slash","cites":["F1"]},{"text":"second","cites":[]}]}"#;
    let got = all(&[reply]);
    assert_eq!(got.len(), 2);
    assert!(got[0].contains(r#"odd } name { with ] and [ and \"quotes\" and \\ slash"#));
    let v: serde_json::Value = serde_json::from_str(&got[0]).unwrap();
    assert_eq!(v["cites"][0], "F1");
}

#[test]
fn prose_and_code_fences_around_the_json_are_ignored() {
    let reply = format!("Sure! Here you go:\n```json\n{REPLY}\n```\nHope that helps {{really}}.");
    assert_eq!(all(&[&reply]), expected());
}

#[test]
fn only_the_statements_array_counts() {
    let reply = r#"{"notes":[{"text":"not a statement","cites":["F1"]}],"statements":[{"text":"real","cites":["F2"]}],"more":[{"x":1}]}"#;
    assert_eq!(
        all(&[reply]),
        vec![r#"{"text":"real","cites":["F2"]}"#.to_string()]
    );
}

#[test]
fn a_statements_key_that_comes_after_other_keys_still_works() {
    let reply = r#"{"summary":"x","statements":[{"text":"a","cites":["F1"]}]}"#;
    assert_eq!(all(&[reply]).len(), 1);
}

#[test]
fn an_unfinished_statement_is_never_handed_over() {
    assert!(all(&[r#"{"statements":[{"text":"half","cites":["F1""#]).is_empty());
    assert!(all(&[r#"{"statements":[{"text":"unterminated"#]).is_empty());
}

#[test]
fn replies_of_other_shapes_yield_nothing_and_never_panic() {
    for reply in [
        "",
        "no json here",
        r#"[{"text":"top level list","cites":["F1"]}]"#,
        r#"{"statements":"a string"}"#,
        r#"{"statements":[1,2,3]}"#,
        r#"{"statements":[]}"#,
        "}}}]]]{{{[[[",
        "\"\"\"\\\\",
    ] {
        assert!(all(&[reply]).is_empty(), "{reply:?}");
    }
}

#[test]
fn nested_arrays_and_objects_inside_a_statement_stay_inside_it() {
    let reply = r#"{"statements":[{"text":"t","cites":["F1","F2"],"extra":{"a":[1,{"b":2}]}},{"text":"u","cites":[]}]}"#;
    let got = all(&[reply]);
    assert_eq!(got.len(), 2);
    assert!(got[0].ends_with(r#""extra":{"a":[1,{"b":2}]}}"#));
}

#[test]
fn unicode_survives_and_a_runaway_object_is_dropped() {
    let reply = r#"{"statements":[{"text":"caf\u00e9 \u{1F600} 日本","cites":["F1"]}]}"#;
    let got = all(&[reply]);
    assert!(got[0].contains("日本"));

    let huge = format!(
        r#"{{"statements":[{{"text":"{}","cites":["F1"]}},{{"text":"ok","cites":["F2"]}}]}}"#,
        "x".repeat(20_000)
    );
    let got = all(&[&huge]);
    assert!(
        got.iter().all(|g| g.len() < 9000),
        "the oversized object is not kept"
    );
}

#[test]
fn top_level_key_buffer_is_bounded() {
    let mut s = StatementStream::new();
    let payload = format!("{{\"{}", "a".repeat(100_000));
    assert!(s.push(&payload).is_empty());
    assert!(
        s.key_buf_len() <= 64,
        "key_buf grew unboundedly to {} bytes",
        s.key_buf_len()
    );
}
