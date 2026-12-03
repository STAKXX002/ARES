use crate::ai::http::{post_json, HttpError};
use crate::tests::util::{http_response, Behavior, FakeHttp};
use std::net::{SocketAddr, TcpListener};
use std::time::{Duration, Instant};

const T: Duration = Duration::from_secs(5);
const BIG: usize = 1 << 20;

fn ok_body(status: u16, body: &str) -> Vec<u8> {
    http_response(status, body)
}

#[test]
fn a_request_is_one_well_formed_post_with_the_exact_body() {
    let server = FakeHttp::serve(vec![Behavior::Raw(ok_body(200, r#"{"ok":true}"#))]);
    let body = r#"{"model":"m","prompt":"caf\u00e9 \u4e2d"}"#;
    let r = post_json(server.addr, "/api/generate", body, T, BIG).unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(r.body, br#"{"ok":true}"#);

    let req = &server.requests()[0];
    let (head, sent_body) = req.split_once("\r\n\r\n").unwrap();
    assert!(
        head.starts_with("POST /api/generate HTTP/1.1\r\n"),
        "{head}"
    );
    assert!(head.contains(&format!("Host: {}", server.addr)));
    assert!(head.contains("Content-Type: application/json"));
    assert!(head.contains("Connection: close"));
    assert!(head.contains(&format!("Content-Length: {}", body.len())));
    assert_eq!(sent_body, body);
}

#[test]
fn content_length_counts_bytes_not_characters() {
    let server = FakeHttp::serve(vec![Behavior::Raw(ok_body(200, "{}"))]);
    let body = "{\"p\":\"caf\u{e9} \u{4e2d}\u{6587} \u{1f600}\"}";
    assert_ne!(body.len(), body.chars().count());
    post_json(server.addr, "/x", body, T, BIG).unwrap();
    let req = &server.requests()[0];
    assert!(req.contains(&format!("Content-Length: {}\r\n", body.len())));
    assert!(req.ends_with(body));
}

#[test]
fn error_statuses_are_returned_not_hidden() {
    for code in [400u16, 404, 500, 503] {
        let server = FakeHttp::serve(vec![Behavior::Raw(ok_body(code, r#"{"error":"nope"}"#))]);
        let r = post_json(server.addr, "/x", "{}", T, BIG).unwrap();
        assert_eq!(r.status, code);
        assert_eq!(r.body, br#"{"error":"nope"}"#);
    }
}

#[test]
fn chunked_responses_are_decoded_including_extensions() {
    let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;ext=1\r\nhello\r\n7\r\n, world\r\n0\r\n\r\n".to_vec();
    let server = FakeHttp::serve(vec![Behavior::Raw(raw)]);
    let r = post_json(server.addr, "/x", "{}", T, BIG).unwrap();
    assert_eq!(r.body, b"hello, world");
}

#[test]
fn a_response_with_no_length_is_read_until_the_connection_closes() {
    let raw =
        b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"until\":\"close\"}".to_vec();
    let server = FakeHttp::serve(vec![Behavior::Raw(raw)]);
    let r = post_json(server.addr, "/x", "{}", T, BIG).unwrap();
    assert_eq!(r.body, br#"{"until":"close"}"#);
}

#[test]
fn headers_are_case_insensitive() {
    let raw = b"HTTP/1.1 200 OK\r\ncontent-LENGTH: 2\r\n\r\nhiEXTRA".to_vec();
    let server = FakeHttp::serve(vec![Behavior::Raw(raw)]);
    assert_eq!(
        post_json(server.addr, "/x", "{}", T, BIG).unwrap().body,
        b"hi"
    );
}

#[test]
fn a_slowly_arriving_response_within_the_deadline_is_accepted() {
    let body = ok_body(200, r#"{"slow":true}"#);
    let server = FakeHttp::serve(vec![Behavior::Dribble(body, 7, Duration::from_millis(20))]);
    let r = post_json(server.addr, "/x", "{}", T, BIG).unwrap();
    assert_eq!(r.body, br#"{"slow":true}"#);
}

#[test]
fn a_server_that_never_answers_hits_the_deadline() {
    let server = FakeHttp::serve(vec![Behavior::Hang]);
    let start = Instant::now();
    let e = post_json(server.addr, "/x", "{}", Duration::from_millis(300), BIG).unwrap_err();
    assert!(matches!(e, HttpError::Timeout), "{e:?}");
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "took {:?}",
        start.elapsed()
    );
}

#[test]
fn a_response_that_trickles_forever_is_cut_off_by_the_overall_deadline() {
    let endless = ok_body(200, &"x".repeat(5000));
    let server = FakeHttp::serve(vec![Behavior::Dribble(
        endless,
        1,
        Duration::from_millis(40),
    )]);
    let start = Instant::now();
    let e = post_json(server.addr, "/x", "{}", Duration::from_millis(400), BIG).unwrap_err();
    assert!(matches!(e, HttpError::Timeout), "{e:?}");
    assert!(start.elapsed() < Duration::from_secs(3));
}

#[test]
fn oversized_responses_are_rejected_in_every_framing() {
    let big = "x".repeat(10_000);
    let by_length = FakeHttp::serve(vec![Behavior::Raw(ok_body(200, &big))]);
    assert!(matches!(
        post_json(by_length.addr, "/x", "{}", T, 5_000),
        Err(HttpError::TooLarge)
    ));

    let chunked = format!(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{big}\r\n0\r\n\r\n",
        big.len()
    );
    let by_chunks = FakeHttp::serve(vec![Behavior::Raw(chunked.into_bytes())]);
    assert!(matches!(
        post_json(by_chunks.addr, "/x", "{}", T, 5_000),
        Err(HttpError::TooLarge)
    ));

    let until_close = format!("HTTP/1.1 200 OK\r\n\r\n{big}");
    let by_close = FakeHttp::serve(vec![Behavior::Raw(until_close.into_bytes())]);
    assert!(matches!(
        post_json(by_close.addr, "/x", "{}", T, 5_000),
        Err(HttpError::TooLarge)
    ));
}

#[test]
fn malformed_responses_are_errors_not_panics() {
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("garbage", b"not http at all".to_vec()),
        (
            "no header end",
            b"HTTP/1.1 200 OK\r\nContent-Length: 2".to_vec(),
        ),
        ("bad version", b"FTP/1.0 200 OK\r\n\r\nhi".to_vec()),
        ("bad status", b"HTTP/1.1 abc OK\r\n\r\nhi".to_vec()),
        ("status out of range", b"HTTP/1.1 999 X\r\n\r\nhi".to_vec()),
        (
            "bad length",
            b"HTTP/1.1 200 OK\r\nContent-Length: ten\r\n\r\nhi".to_vec(),
        ),
        (
            "short body",
            b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nhi".to_vec(),
        ),
        (
            "bad chunk size",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nhi\r\n0\r\n\r\n".to_vec(),
        ),
        (
            "truncated chunk",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10\r\nhi".to_vec(),
        ),
        (
            "chunk without CRLF",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhiXX0\r\n\r\n".to_vec(),
        ),
        ("empty", Vec::new()),
        (
            "binary headers",
            b"HTTP/1.1 200 OK\r\nX: \xff\xfe\r\n\r\nhi".to_vec(),
        ),
    ];
    for (name, raw) in cases {
        let server = FakeHttp::serve(vec![Behavior::Raw(raw)]);
        let r = post_json(server.addr, "/x", "{}", T, BIG);
        assert!(matches!(r, Err(HttpError::Malformed(_))), "{name}: {r:?}");
    }
}

#[test]
fn a_refused_connection_is_a_connect_error() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let e = post_json(addr, "/x", "{}", T, BIG).unwrap_err();
    assert!(matches!(e, HttpError::Connect(_)), "{e:?}");
}

#[test]
fn only_loopback_addresses_are_ever_contacted() {
    for addr in [
        "192.0.2.1:80",
        "10.0.0.5:11434",
        "8.8.8.8:443",
        "[2001:db8::1]:80",
    ] {
        let a: SocketAddr = addr.parse().unwrap();
        let start = Instant::now();
        let e = post_json(a, "/x", "{}", T, BIG).unwrap_err();
        assert!(matches!(e, HttpError::NotLoopback), "{addr}: {e:?}");
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "must refuse without connecting"
        );
    }
    let v6: SocketAddr = "[::1]:9".parse().unwrap();
    assert!(!matches!(
        post_json(v6, "/x", "{}", T, BIG),
        Err(HttpError::NotLoopback)
    ));
}

#[test]
fn paths_that_could_alter_the_request_are_refused() {
    let server = FakeHttp::serve(vec![Behavior::Raw(ok_body(200, "{}"))]);
    for path in [
        "api/generate",
        "",
        "/a b",
        "/a\r\nHost: evil",
        "/a\nX: y",
        "/a?x=1",
        "/a#f",
        "/\u{e9}",
        &format!("/{}", "a".repeat(300)),
    ] {
        let e = post_json(server.addr, path, "{}", T, BIG).unwrap_err();
        assert!(matches!(e, HttpError::InvalidRequest(_)), "{path:?}: {e:?}");
    }
    assert!(
        server.requests().is_empty(),
        "nothing may be sent for a refused path"
    );
}

#[test]
fn an_http_error_describes_itself_without_hiding_the_detail() {
    assert_eq!(HttpError::Timeout.to_string(), "timed out");
    assert!(
        HttpError::InvalidRequest("path \"x\" is not allowed".into())
            .to_string()
            .contains("path \"x\" is not allowed")
    );
    let e = HttpError::Connect(std::io::Error::new(
        std::io::ErrorKind::ConnectionRefused,
        "refused",
    ));
    assert!(e.to_string().contains("refused"));
}

// ---- streaming ----

use crate::ai::http::post_json_stream;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

fn chunked(status: u16, parts: &[&str]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status} X\r\nTransfer-Encoding: chunked\r\n\r\n").into_bytes();
    for p in parts {
        out.extend_from_slice(format!("{:x}\r\n{p}\r\n", p.len()).as_bytes());
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

/// Collect what a streaming call delivers: (status, pieces).
fn stream(addr: SocketAddr, limit: usize) -> (Result<u16, HttpError>, Vec<String>) {
    let mut pieces = Vec::new();
    let r = post_json_stream(
        addr,
        "/x",
        "{}",
        Duration::from_secs(5),
        limit,
        &mut |st, b| {
            assert!(!b.is_empty(), "empty pieces are never delivered");
            let _ = st;
            pieces.push(String::from_utf8_lossy(b).into_owned());
        },
    );
    (r, pieces)
}

#[test]
fn a_chunked_body_arrives_piece_by_piece() {
    let srv = FakeHttp::serve(vec![Behavior::Raw(chunked(
        200,
        &["one\n", "two\n", "three\n"],
    ))]);
    let (r, pieces) = stream(srv.addr, 1 << 20);
    assert_eq!(r.unwrap(), 200);
    assert_eq!(pieces.concat(), "one\ntwo\nthree\n");
}

#[test]
fn a_slow_trickle_is_decoded_the_same_way() {
    let bytes = chunked(200, &["hello ", "streaming ", "world"]);
    let srv = FakeHttp::serve(vec![Behavior::Dribble(bytes, 3, Duration::from_millis(2))]);
    let (r, pieces) = stream(srv.addr, 1 << 20);
    assert_eq!(r.unwrap(), 200);
    assert_eq!(pieces.concat(), "hello streaming world");
    assert!(
        pieces.len() > 3,
        "data is delivered as it arrives, not at the end: {pieces:?}"
    );
}

#[test]
fn the_first_piece_arrives_before_the_response_is_finished() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let _ = conn.read(&mut buf);
        conn.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nfirst\n\r\n")
            .unwrap();
        conn.flush().unwrap();
        std::thread::sleep(Duration::from_millis(400));
        conn.write_all(b"7\r\nsecond\n\r\n0\r\n\r\n").unwrap();
    });
    let stamps: Arc<Mutex<Vec<(String, Instant)>>> = Arc::default();
    let sink = stamps.clone();
    let t0 = Instant::now();
    let r = post_json_stream(
        addr,
        "/x",
        "{}",
        Duration::from_secs(5),
        1 << 20,
        &mut |_, b| {
            sink.lock()
                .unwrap()
                .push((String::from_utf8_lossy(b).into_owned(), Instant::now()));
        },
    );
    assert_eq!(r.unwrap(), 200);
    let got = stamps.lock().unwrap();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].0, "first\n");
    assert!(
        got[0].1 - t0 < Duration::from_millis(300),
        "first piece was held back"
    );
    assert!(
        got[1].1 - got[0].1 >= Duration::from_millis(300),
        "second piece came after the pause"
    );
}

#[test]
fn content_length_and_until_close_bodies_stream_too() {
    let srv = FakeHttp::serve(vec![Behavior::Raw(http_response(200, "plain body"))]);
    let (r, pieces) = stream(srv.addr, 1 << 20);
    assert_eq!(
        (r.unwrap(), pieces.concat()),
        (200, "plain body".to_string())
    );

    let srv = FakeHttp::serve(vec![Behavior::Raw(
        b"HTTP/1.1 200 OK\r\n\r\nuntil close".to_vec(),
    )]);
    let (r, pieces) = stream(srv.addr, 1 << 20);
    assert_eq!(
        (r.unwrap(), pieces.concat()),
        (200, "until close".to_string())
    );

    // An empty body is fine and delivers nothing.
    let srv = FakeHttp::serve(vec![Behavior::Raw(http_response(204, ""))]);
    let (r, pieces) = stream(srv.addr, 1 << 20);
    assert_eq!(r.unwrap(), 204);
    assert!(pieces.is_empty());
}

#[test]
fn the_status_comes_with_every_piece() {
    let srv = FakeHttp::serve(vec![Behavior::Raw(chunked(404, &["{\"error\":\"nope\"}"]))]);
    let mut seen = Vec::new();
    let r = post_json_stream(
        srv.addr,
        "/x",
        "{}",
        Duration::from_secs(5),
        1 << 20,
        &mut |st, _| seen.push(st),
    );
    assert_eq!(r.unwrap(), 404);
    assert_eq!(seen, vec![404]);
}

#[test]
fn a_body_that_ends_early_is_an_error_not_a_short_success() {
    let mut cut = chunked(200, &["abc"]);
    cut.truncate(cut.len() - 5); // drop the terminating zero chunk
    let srv = FakeHttp::serve(vec![Behavior::Raw(cut)]);
    let (r, pieces) = stream(srv.addr, 1 << 20);
    assert!(matches!(r, Err(HttpError::Malformed(m)) if m.contains("ended early")));
    assert_eq!(
        pieces.concat(),
        "abc",
        "what arrived before the cut is still delivered"
    );

    let srv = FakeHttp::serve(vec![Behavior::Raw(
        b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nshort".to_vec(),
    )]);
    let (r, _) = stream(srv.addr, 1 << 20);
    assert!(matches!(r, Err(HttpError::Malformed(_))));

    let srv = FakeHttp::serve(vec![Behavior::Raw(
        b"HTTP/1.1 200 OK\r\nTransfer-Enc".to_vec(),
    )]);
    let (r, _) = stream(srv.addr, 1 << 20);
    assert!(matches!(r, Err(HttpError::Malformed(_))));
}

#[test]
fn bad_framing_is_rejected() {
    for raw in [
        &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\nabc\r\n0\r\n\r\n"[..],
        &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabcXX0\r\n\r\n"[..],
        &b"HTTP/1.0 nope\r\n\r\n"[..],
        &b"SMTP/1.1 200 OK\r\n\r\nx"[..],
        &b"HTTP/1.1 200 OK\r\nContent-Length: x\r\n\r\n"[..],
    ] {
        let srv = FakeHttp::serve(vec![Behavior::Raw(raw.to_vec())]);
        let (r, _) = stream(srv.addr, 1 << 20);
        assert!(
            matches!(r, Err(HttpError::Malformed(_))),
            "{:?}: {r:?}",
            String::from_utf8_lossy(raw)
        );
    }
}

#[test]
fn streaming_keeps_the_deadline_the_size_cap_and_the_loopback_rule() {
    let srv = FakeHttp::serve(vec![Behavior::Hang]);
    let t = Instant::now();
    let r = post_json_stream(
        srv.addr,
        "/x",
        "{}",
        Duration::from_millis(300),
        1 << 20,
        &mut |_, _| {},
    );
    assert!(matches!(r, Err(HttpError::Timeout)));
    assert!(t.elapsed() < Duration::from_secs(3));

    let srv = FakeHttp::serve(vec![Behavior::Raw(chunked(200, &[&"x".repeat(5000)]))]);
    let (r, _) = stream(srv.addr, 1000);
    assert!(matches!(r, Err(HttpError::TooLarge)));

    let remote: SocketAddr = "203.0.113.5:11434".parse().unwrap();
    let r = post_json_stream(
        remote,
        "/x",
        "{}",
        Duration::from_secs(1),
        1000,
        &mut |_, _| panic!("sent"),
    );
    assert!(matches!(r, Err(HttpError::NotLoopback)));
    let r = post_json_stream(
        srv.addr,
        "no-slash",
        "{}",
        Duration::from_secs(1),
        1000,
        &mut |_, _| {},
    );
    assert!(matches!(r, Err(HttpError::InvalidRequest(_))));
}
