use crate::ai::answer::Verdict;
use crate::ai::ask::*;
use crate::ai::ollama::{BackendError, Ollama, Settings};
use crate::facts::{build, Facts};
use crate::repo::{RepoReport, RepoState};
use crate::stale::{StaleItem, StaleReport};
use crate::tests::util::{http_response, Behavior, FakeHttp};
use std::path::Path;
use std::time::Duration;

fn st(changed: usize, ahead: u32) -> RepoState {
    RepoState {
        branch: Some("main".into()),
        detached: false,
        unborn: false,
        upstream: Some("origin/main".into()),
        ahead: Some(ahead),
        behind: Some(0),
        staged: 0,
        unstaged: changed,
        untracked: 0,
        conflicted: 0,
        changed_files: changed,
    }
}

fn rep(name: &str, changed: usize, ahead: u32) -> RepoReport {
    RepoReport {
        path: Path::new("/r").join(name),
        name: name.into(),
        state: Ok(st(changed, ahead)),
    }
}

/// Facts (ids shown for the sample):
///  F1 summary, F2 summary, F3 StakOS uncommitted (3 files),
///  F4 ARES unpushed (10 commits), F5 StakOS quiet (108 days),
///  F6 weather-cli quiet (200 days)
fn facts() -> Facts {
    let reports = vec![
        rep("StakOS", 3, 0),
        rep("ARES", 0, 10),
        rep("weather-cli", 0, 0),
    ];
    let stale = StaleReport {
        days: 90,
        total: 3,
        inactive: vec![
            StaleItem {
                name: "StakOS".into(),
                path: Path::new("/r/StakOS").into(),
                age_days: 108,
                dirty_files: 3,
                unpushed: 0,
            },
            StaleItem {
                name: "weather-cli".into(),
                path: Path::new("/r/weather-cli").into(),
                age_days: 200,
                dirty_files: 0,
                unpushed: 0,
            },
        ],
        ..StaleReport::default()
    };
    build(&reports, &stale, None)
}

fn ollama(port: u16) -> Ollama {
    Ollama::new(Settings {
        model: "qwen2.5:1.5b".into(),
        port,
        timeout: Duration::from_secs(5),
        unload_after: false,
    })
    .unwrap()
}

/// Wrap `reply` the way Ollama's /api/generate does.
fn generate(reply: &str) -> Behavior {
    let body = serde_json::json!({"model": "m", "response": reply, "done": true}).to_string();
    Behavior::Raw(http_response(200, &body))
}

fn run(reply: &str, alias: bool) -> Outcome {
    let srv = FakeHttp::serve(vec![generate(reply)]);
    ask("PROMPT", &facts(), alias, false, &ollama(srv.addr.port())).unwrap()
}

const GOOD: &str = r#"{"statements":[
  {"text":"StakOS has 3 files uncommitted.","cites":["F3"]},
  {"text":"ARES has 10 commits not yet pushed.","cites":["F4"]}]}"#;

#[test]
fn the_sample_facts_are_what_the_tests_assume() {
    let f = facts();
    assert_eq!(
        f.find("F3").unwrap().predicate,
        "has 3 files uncommitted (0 staged, 3 unstaged, 0 untracked)."
    );
    assert_eq!(
        f.find("F4").unwrap().predicate,
        "has 10 commits not yet pushed to its upstream."
    );
    assert_eq!(
        f.find("F5").unwrap().predicate,
        "has been quiet for 108 days since its last commit."
    );
}

#[test]
fn a_good_reply_is_answered_with_every_statement_verified() {
    match run(GOOD, false) {
        Outcome::Answered { shown, rejected } => {
            assert_eq!(shown.len(), 2);
            assert!(shown.iter().all(|c| c.verdict == Verdict::Verified));
            assert!(rejected.is_empty());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_prompt_reaches_the_model_exactly_once() {
    let srv = FakeHttp::serve(vec![generate(GOOD)]);
    ask(
        "THE PROMPT TEXT",
        &facts(),
        false,
        false,
        &ollama(srv.addr.port()),
    )
    .unwrap();
    let reqs = srv.requests();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].contains("THE PROMPT TEXT"));
}

#[test]
fn a_fenced_reply_still_works() {
    let fenced = format!("```json\n{GOOD}\n```");
    assert!(matches!(run(&fenced, false), Outcome::Answered { .. }));
}

#[test]
fn bad_statements_are_dropped_and_the_good_ones_kept() {
    let reply = r#"{"statements":[
      {"text":"StakOS has 3 files uncommitted.","cites":["F3"]},
      {"text":"ARES has 99 commits not yet pushed.","cites":["F4"]},
      {"text":"Everything is on fire.","cites":["F77"]}]}"#;
    match run(reply, false) {
        Outcome::Answered { shown, rejected } => {
            assert_eq!(shown.len(), 1);
            assert_eq!(shown[0].statement.cites, vec!["F3".to_string()]);
            assert_eq!(rejected.len(), 2);
            assert!(rejected[0].contains("number 99"));
            assert!(rejected[1].contains("F77"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_reply_citing_only_invented_facts_falls_back() {
    let reply = r#"{"statements":[{"text":"Nothing is wrong.","cites":["F40"]},{"text":"All good.","cites":["F41","F42"]}]}"#;
    match run(reply, false) {
        Outcome::Unusable { reason, rejected } => {
            assert_eq!(reason, "none of the model's statements passed the checks");
            assert_eq!(rejected.len(), 2);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn garbage_replies_fall_back_with_a_reason() {
    for (reply, want) in [
        ("I think you should look at StakOS.", "no JSON object"),
        ("{not json}", "not valid JSON"),
        (r#"{"answer":"hello"}"#, "no list of statements"),
        ("", "no JSON object"),
        (r#"{"statements":[]}"#, "no statements"),
        (
            r#"{"statements":[{"text":"","cites":[]},{"cites":["F1"]}]}"#,
            "no statements",
        ),
    ] {
        match run(reply, false) {
            Outcome::Unusable { reason, .. } => {
                assert!(reason.contains(want), "{reply:?}: {reason}")
            }
            other => panic!("{reply:?}: {other:?}"),
        }
    }
}

#[test]
fn only_uncited_remarks_do_not_count_as_an_answer() {
    let reply = r#"{"statements":[{"text":"The facts do not say.","cites":[]}]}"#;
    match run(reply, false) {
        Outcome::Unusable { reason, rejected } => {
            assert!(reason.contains("no statement backed by a measured fact"));
            assert!(rejected.is_empty());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_uncited_remark_next_to_a_verified_statement_is_kept_and_marked() {
    let reply = r#"{"statements":[
      {"text":"StakOS has 3 files uncommitted.","cites":["F3"]},
      {"text":"Worth a look soon.","cites":[]}]}"#;
    match run(reply, false) {
        Outcome::Answered { shown, .. } => {
            assert_eq!(shown[0].verdict, Verdict::Verified);
            assert_eq!(shown[1].verdict, Verdict::Inferred);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_truncated_or_unreadable_server_reply_is_unusable_not_an_error() {
    let cut = Behavior::Raw(http_response(
        200,
        r#"{"response":"{\"statem","done":true,"done_reason":"length"}"#,
    ));
    let srv = FakeHttp::serve(vec![cut]);
    match ask("P", &facts(), false, false, &ollama(srv.addr.port())).unwrap() {
        Outcome::Unusable { reason, .. } => assert!(reason.contains("cut off")),
        other => panic!("{other:?}"),
    }
    let odd = Behavior::Raw(http_response(200, "not json at all"));
    let srv = FakeHttp::serve(vec![odd]);
    match ask("P", &facts(), false, false, &ollama(srv.addr.port())).unwrap() {
        Outcome::Unusable { reason, .. } => assert!(reason.contains("not understood")),
        other => panic!("{other:?}"),
    }
}

#[test]
fn backend_problems_are_errors() {
    // Nothing listening: bind a port, then free it.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    assert_eq!(
        ask("P", &facts(), false, false, &ollama(port)).unwrap_err(),
        BackendError::NotRunning(port)
    );
    let srv = FakeHttp::serve(vec![Behavior::Raw(http_response(
        404,
        r#"{"error":"model 'x' not found"}"#,
    ))]);
    assert!(matches!(
        ask("P", &facts(), false, false, &ollama(srv.addr.port())).unwrap_err(),
        BackendError::ModelMissing(_)
    ));
}

#[test]
fn aliased_replies_are_checked_with_aliases_and_shown_with_real_names() {
    // In the payload StakOS is R1, ARES is R2.
    let reply = r#"{"statements":[
      {"text":"R1 has 3 files uncommitted.","cites":["F3"]},
      {"text":"R2 has 10 commits not yet pushed.","cites":["F4"]}]}"#;
    let facts = facts();
    match judge(reply, &facts, true, false) {
        Outcome::Answered { shown, rejected } => {
            assert_eq!(shown.len(), 2);
            let text = render_answer(&shown, &rejected, &facts, true, "m");
            assert!(
                text.contains("- StakOS has 3 files uncommitted. [F3]\n"),
                "{text}"
            );
            assert!(
                text.contains("- ARES has 10 commits not yet pushed. [F4]\n"),
                "{text}"
            );
            assert!(!text.contains("R1"));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn rendering_an_answer_shows_citations_marks_inferred_and_lists_rejections() {
    let reply = r#"{"statements":[
      {"text":"StakOS has 3 files uncommitted.","cites":["F3","F5"]},
      {"text":"Worth a look soon.","cites":[]},
      {"text":"ARES has 77 commits not yet pushed.","cites":["F4"]}]}"#;
    let f = facts();
    let Outcome::Answered { shown, rejected } = judge(reply, &f, false, false) else {
        panic!()
    };
    let text = render_answer(&shown, &rejected, &f, false, "qwen2.5:1.5b");
    assert_eq!(
        text,
        "- StakOS has 3 files uncommitted. [F3, F5]\n\
         - Worth a look soon. (inferred, no fact cited)\n\
         \n\
         1 statement was rejected by the checks:\n\
         \x20 - mentioned the number 77, which is not in the cited facts\n\
         \n\
         Answered by qwen2.5:1.5b through Ollama on this machine; ids, numbers, repo names, and claim words were matched against measured facts; meaning is not verified.\n"
    );
}

#[test]
fn many_rejections_are_summarised() {
    let rejected: Vec<String> = (1..=8).map(|i| format!("reason {i}")).collect();
    let text = render_answer(&[], &rejected, &facts(), false, "m");
    assert!(text.contains("8 statements were rejected by the checks:"));
    assert!(text.contains("reason 5\n"));
    assert!(!text.contains("reason 6"));
    assert!(text.contains("and 3 more"));
}

#[test]
fn the_fallback_lists_every_fact_with_its_id_and_real_names() {
    let text = render_facts(&facts());
    assert!(text.starts_with("Measured facts:\n"));
    assert!(
        text.contains("  F1   3 repositories were scanned.\n"),
        "{text}"
    );
    assert!(
        text.contains(
            "  F3   StakOS has 3 files uncommitted (0 staged, 3 unstaged, 0 untracked).\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("  F6   weather-cli has been quiet for 200 days since its last commit.\n"),
        "{text}"
    );
    assert!(!text.contains("more"));
}

#[test]
fn the_fallback_is_capped() {
    let mut f = Facts::default();
    for i in 1..=70 {
        f.facts.push(crate::facts::Fact {
            id: i,
            kind: crate::facts::Kind::Summary,
            subject: None,
            predicate: format!("fact number {i}."),
        });
    }
    f.omitted = 5;
    let text = render_facts(&f);
    assert!(text.contains("fact number 60."));
    assert!(!text.contains("fact number 61."));
    assert!(text.contains("... and 15 more"));
}

#[test]
fn rejected_statements_are_hidden_unless_asked_for() {
    let reply = r#"{"statements":[
      {"text":"StakOS has 3 files uncommitted.","cites":["F3"]},
      {"text":"ARES has 99 commits not yet pushed.","cites":["F4"]}]}"#;
    let f = facts();
    let Outcome::Answered { rejected, .. } = judge(reply, &f, false, false) else {
        panic!()
    };
    assert_eq!(
        rejected,
        vec!["mentioned the number 99, which is not in the cited facts".to_string()]
    );

    let Outcome::Answered { rejected, .. } = judge(reply, &f, false, true) else {
        panic!()
    };
    assert_eq!(rejected.len(), 1);
    assert!(rejected[0].starts_with("mentioned the number 99, which is not in the cited facts"));
    assert!(
        rejected[0].contains("ARES has 99 commits not yet pushed."),
        "{}",
        rejected[0]
    );
    assert!(rejected[0].contains("citing [F4]"));
}

#[test]
fn shown_rejections_are_dealiased_for_display_and_also_in_the_fallback() {
    let reply = r#"{"statements":[{"text":"R1 has 99 files uncommitted.","cites":["F3"]}]}"#;
    let f = facts();
    let Outcome::Unusable { rejected, .. } = judge(reply, &f, true, true) else {
        panic!()
    };
    let text = render_rejections(&rejected, &f, true);
    assert!(text.starts_with("1 statement was rejected by the checks:\n"));
    assert!(text.contains("StakOS has 99 files uncommitted."), "{text}");
    assert!(!text.contains("R1"));
}

// ---- live delivery ----

use crate::ai::ask::{ask_with, render_tail, Asked};
use std::net::TcpListener;

/// Ollama-style framing: the reply text cut into pieces of `size` chars, one
/// JSON line per chunk.
fn ndjson_pieces(text: &str, size: usize, done_reason: &str) -> Vec<u8> {
    let chars: Vec<char> = text.chars().collect();
    let mut lines: Vec<String> = chars
        .chunks(size)
        .map(|c| {
            serde_json::json!({"response": c.iter().collect::<String>(), "done": false}).to_string()
                + "\n"
        })
        .collect();
    lines.push(
        serde_json::json!({"response": "", "done": true, "done_reason": done_reason}).to_string()
            + "\n",
    );
    let mut out = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    for l in lines {
        out.extend_from_slice(format!("{:x}\r\n{l}\r\n", l.len()).as_bytes());
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

fn streamed(reply: &str, size: usize, done_reason: &str, alias: bool) -> (Asked, Vec<String>) {
    let srv = FakeHttp::serve(vec![Behavior::Raw(ndjson_pieces(reply, size, done_reason))]);
    let f = facts();
    let mut live = Vec::new();
    let asked = ask_with("P", &f, alias, false, &ollama(srv.addr.port()), &mut |c| {
        live.push(c.statement.text.clone())
    })
    .unwrap();
    (asked, live)
}

#[test]
fn verified_statements_are_delivered_live_and_counted() {
    let (asked, live) = streamed(GOOD, 7, "stop", false);
    assert_eq!(
        live,
        vec![
            "StakOS has 3 files uncommitted.",
            "ARES has 10 commits not yet pushed."
        ]
    );
    assert_eq!(asked.streamed, 2);
    assert!(!asked.cut_off);
    assert!(matches!(asked.outcome, Outcome::Answered { ref shown, .. } if shown.len() == 2));
}

#[test]
fn the_piece_size_never_changes_the_outcome() {
    let whole = streamed(GOOD, 10_000, "stop", false).0.outcome;
    for size in [1, 2, 3, 5, 13, 64] {
        assert_eq!(
            streamed(GOOD, size, "stop", false).0.outcome,
            whole,
            "size {size}"
        );
    }
}

#[test]
fn rejected_and_uncited_statements_are_never_delivered_live() {
    let reply = r#"{"statements":[
      {"text":"StakOS has 3 files uncommitted.","cites":["F3"]},
      {"text":"ARES has 99 commits not yet pushed.","cites":["F4"]},
      {"text":"Worth a look soon.","cites":[]},
      {"text":"Nothing real.","cites":["F77"]}]}"#;
    let (asked, live) = streamed(reply, 9, "stop", false);
    assert_eq!(live, vec!["StakOS has 3 files uncommitted."]);
    assert_eq!(asked.streamed, 1);
    match asked.outcome {
        Outcome::Answered { shown, rejected } => {
            assert_eq!(shown.len(), 2, "the verified one and the inferred remark");
            assert_eq!(rejected.len(), 2);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_cut_off_reply_keeps_the_statements_that_were_finished() {
    let cut = r#"{"statements":[{"text":"StakOS has 3 files uncommitted.","cites":["F3"]},{"text":"ARES has 10 comm"#;
    let (asked, live) = streamed(cut, 6, "length", false);
    assert_eq!(live, vec!["StakOS has 3 files uncommitted."]);
    assert!(asked.cut_off);
    assert!(matches!(asked.outcome, Outcome::Answered { ref shown, .. } if shown.len() == 1));
}

#[test]
fn a_cut_off_reply_with_nothing_finished_is_unusable() {
    let (asked, live) = streamed(
        r#"{"statements":[{"text":"StakOS has 3 fi"#,
        4,
        "length",
        false,
    );
    assert!(live.is_empty());
    assert!(asked.cut_off);
    assert!(
        matches!(asked.outcome, Outcome::Unusable { ref reason, .. } if reason.contains("cut off"))
    );
}

#[test]
fn a_stream_that_dies_after_a_good_statement_keeps_it() {
    let text =
        r#"{"statements":[{"text":"StakOS has 3 files uncommitted.","cites":["F3"]},{"text":"ARES"#;
    let line = |t: &str| serde_json::json!({"response": t, "done": false}).to_string() + "\n";
    let mut raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    let l = line(text);
    raw.extend_from_slice(format!("{:x}\r\n{l}\r\n", l.len()).as_bytes()); // then the connection just closes
    let srv = FakeHttp::serve(vec![Behavior::Raw(raw)]);
    let mut live = Vec::new();
    let asked = ask_with(
        "P",
        &facts(),
        false,
        false,
        &ollama(srv.addr.port()),
        &mut |c| live.push(c.statement.text.clone()),
    )
    .unwrap();
    assert_eq!(live, vec!["StakOS has 3 files uncommitted."]);
    assert!(matches!(asked.outcome, Outcome::Answered { .. }));
    assert!(asked.cut_off, "the answer is incomplete");
}

#[test]
fn a_stream_that_dies_before_anything_is_checked_is_unusable() {
    let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    let srv = FakeHttp::serve(vec![Behavior::Raw(raw)]);
    let asked = ask_with(
        "P",
        &facts(),
        false,
        false,
        &ollama(srv.addr.port()),
        &mut |_| panic!("nothing to show"),
    )
    .unwrap();
    assert!(matches!(asked.outcome, Outcome::Unusable { .. }));
    assert_eq!(asked.streamed, 0);
}

#[test]
fn a_reply_of_another_shape_is_judged_as_a_whole_and_streams_nothing() {
    let reply = r#"Here: {"statements":"nope"}"#;
    let (asked, live) = streamed(reply, 5, "stop", false);
    assert!(live.is_empty());
    assert_eq!(asked.streamed, 0);
    assert!(matches!(asked.outcome, Outcome::Unusable { .. }));
}

#[test]
fn no_more_than_the_maximum_number_of_statements_is_considered() {
    let one = r#"{"text":"StakOS has 3 files uncommitted.","cites":["F3"]}"#;
    let reply = format!(r#"{{"statements":[{}]}}"#, vec![one; 30].join(","));
    let (asked, live) = streamed(&reply, 50, "stop", false);
    assert_eq!(live.len(), crate::ai::answer::MAX_STATEMENTS);
    assert_eq!(asked.streamed, crate::ai::answer::MAX_STATEMENTS);
}

#[test]
fn aliased_statements_stream_with_aliases_and_display_with_real_names() {
    let reply = r#"{"statements":[{"text":"R1 has 3 files uncommitted.","cites":["F3"]}]}"#;
    let srv = FakeHttp::serve(vec![Behavior::Raw(ndjson_pieces(reply, 8, "stop"))]);
    let f = facts();
    let mut lines = Vec::new();
    ask_with("P", &f, true, false, &ollama(srv.addr.port()), &mut |c| {
        lines.push(crate::ai::ask::render_statement(c, &f, true).unwrap())
    })
    .unwrap();
    assert_eq!(lines, vec!["- StakOS has 3 files uncommitted. [F3]\n"]);
}

#[test]
fn the_first_statement_is_delivered_while_the_model_is_still_writing() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut conn, _) = listener.accept().unwrap();
        let mut buf = [0u8; 65536];
        let _ = conn.read(&mut buf);
        conn.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
            .unwrap();
        let send = |conn: &mut std::net::TcpStream, t: &str, done: bool| {
            let l = serde_json::json!({"response": t, "done": done, "done_reason": "stop"})
                .to_string()
                + "\n";
            conn.write_all(format!("{:x}\r\n{l}\r\n", l.len()).as_bytes())
                .unwrap();
            conn.flush().unwrap();
        };
        send(
            &mut conn,
            r#"{"statements":[{"text":"StakOS has 3 files uncommitted.","cites":["F3"]}"#,
            false,
        );
        std::thread::sleep(Duration::from_millis(500));
        send(
            &mut conn,
            r#",{"text":"ARES has 10 commits not yet pushed.","cites":["F4"]}]}"#,
            false,
        );
        send(&mut conn, "", true);
        conn.write_all(b"0\r\n\r\n").unwrap();
    });
    let t0 = std::time::Instant::now();
    let mut times = Vec::new();
    let asked = ask_with("P", &facts(), false, false, &ollama(port), &mut |_| {
        times.push(t0.elapsed())
    })
    .unwrap();
    assert_eq!(times.len(), 2);
    assert!(
        times[0] < Duration::from_millis(350),
        "first statement was held back: {:?}",
        times[0]
    );
    assert!(times[1] >= Duration::from_millis(450));
    assert_eq!(asked.streamed, 2);
}

#[test]
fn the_tail_skips_what_was_shown_live_and_keeps_the_rest() {
    let reply = r#"{"statements":[
      {"text":"StakOS has 3 files uncommitted.","cites":["F3"]},
      {"text":"Worth a look soon.","cites":[]},
      {"text":"ARES has 10 commits not yet pushed.","cites":["F4"]},
      {"text":"ARES has 99 commits not yet pushed.","cites":["F4"]}]}"#;
    let f = facts();
    let Outcome::Answered { shown, rejected } = judge(reply, &f, false, false) else {
        panic!()
    };
    let all = render_tail(&shown, 0, &rejected, &f, false, "m");
    let after_two = render_tail(&shown, 2, &rejected, &f, false, "m");
    assert!(all.starts_with("- StakOS has 3 files uncommitted. [F3]\n- Worth a look soon. (inferred, no fact cited)\n- ARES has 10 commits"));
    assert!(
        after_two.starts_with(
            "- Worth a look soon. (inferred, no fact cited)\n\n1 statement was rejected"
        ),
        "{after_two}"
    );
    assert!(!after_two.contains("StakOS"));
    assert!(!after_two.contains("ARES has 10"));
    assert!(after_two.ends_with(&format!(
        "Answered by m through Ollama on this machine; {NOTE}.\n"
    )));
    // Skipping everything verified leaves only the inferred remark and the notes.
    let skip_all = render_tail(&shown, 5, &rejected, &f, false, "m");
    assert!(skip_all.starts_with("- Worth a look soon."));
}

#[test]
fn cannot_answer_reply_returns_cannot_answer_outcome() {
    let reply =
        r#"{"statements":[{"cites":[],"text":"The measured facts do not answer this question."}]}"#;
    assert_eq!(judge(reply, &facts(), false, false), Outcome::CannotAnswer);
}
