use crate::ai::answer::{check, de_alias, parse as parse_answer};
use crate::ai::stream::StatementStream;
use crate::config::toml_lite::parse as parse_toml;
use crate::facts;
use crate::git::status::parse as parse_status;
use crate::github::parse_remote;
use crate::repo::{RepoReport, RepoState};
use crate::stale::StaleReport;
use std::path::Path;
use std::time::Instant;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn gen_range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }

    fn gen_str(&mut self, alphabet: &[&str], max_tokens: usize) -> String {
        let count = self.gen_range(max_tokens + 1);
        let mut out = String::new();
        for _ in 0..count {
            let tok = alphabet[self.gen_range(alphabet.len())];
            out.push_str(tok);
        }
        out
    }
}

fn sample_facts() -> facts::Facts {
    let rep = RepoReport::new(
        Path::new("/tmp/app-1"),
        Ok(RepoState {
            branch: Some("main".into()),
            detached: false,
            unborn: false,
            upstream: Some("origin/main".into()),
            ahead: Some(2),
            behind: Some(1),
            staged: 1,
            unstaged: 2,
            untracked: 0,
            conflicted: 0,
            changed_files: 3,
        }),
    );
    facts::build(&[rep], &StaleReport::default(), None)
}

#[test]
fn seeded_fuzz_toml_subset_parser_never_panics_or_hangs() {
    let mut rng = Rng::new(0x5a17_a9e5_0000_0001);
    let tokens = [
        "[",
        "]",
        "\"",
        "\\",
        "#",
        "=",
        ",",
        "\n",
        " ",
        "\t",
        "scan",
        "roots",
        "true",
        "false",
        "-1",
        "999999999999999999999999",
        "\\n",
        "\\x",
        "é",
        "🦀",
        "\u{202e}",
        "\0",
    ];
    let t0 = Instant::now();
    for _ in 0..1500 {
        let s = rng.gen_str(&tokens, 48);
        let _ = parse_toml(&s);
    }
    assert!(t0.elapsed().as_secs() < 5, "toml_lite fuzzer took too long");
}

#[test]
fn seeded_fuzz_git_status_parser_never_panics_or_hangs() {
    let mut rng = Rng::new(0x5a17_a9e5_0000_0002);
    let tokens = [
        "\0",
        "# branch.oid ",
        "# branch.head ",
        "# branch.upstream ",
        "# branch.ab +2 -1",
        "# unknown ",
        "1 ",
        "2 ",
        "u ",
        "? ",
        "! ",
        ".M ",
        "RM ",
        "UU ",
        "N.",
        "100644 ",
        "0 ",
        "R100 ",
        " ",
        "path/with spaces",
        "(detached)",
        "(initial)",
        "🦀",
        "\n",
    ];
    let t0 = Instant::now();
    for _ in 0..1500 {
        let s = rng.gen_str(&tokens, 48);
        let _ = parse_status(&s);
    }
    assert!(
        t0.elapsed().as_secs() < 5,
        "git status fuzzer took too long"
    );
}

#[test]
fn seeded_fuzz_github_url_parser_never_panics_or_hangs() {
    let mut rng = Rng::new(0x5a17_a9e5_0000_0003);
    let tokens = [
        "https://",
        "http://",
        "ssh://",
        "git://",
        "git+ssh://",
        "file://",
        "git@",
        "user:secret@",
        "github.com",
        "GITHUB.COM",
        "evil.com",
        ":",
        "/",
        ".git",
        "?",
        "#",
        "\\",
        "[",
        "]",
        "..",
        "-",
        "owner",
        "repo_1.2",
        " ",
        "\n",
        "\u{202e}",
        "é",
    ];
    let t0 = Instant::now();
    for _ in 0..1500 {
        let s = rng.gen_str(&tokens, 32);
        let _ = parse_remote(&s);
    }
    assert!(
        t0.elapsed().as_secs() < 5,
        "github url fuzzer took too long"
    );
}

#[test]
fn seeded_fuzz_statement_stream_and_answer_parser_never_panic_or_hang() {
    let mut rng = Rng::new(0x5a17_a9e5_0000_0004);
    let tokens = [
        "{",
        "}",
        "[",
        "]",
        "\"",
        ":",
        ",",
        "\\",
        "statements",
        "text",
        "cites",
        "F1",
        "F2",
        "F999",
        "R1",
        "R99",
        "app-1",
        "42",
        "```json\n",
        "```",
        "\n",
        " ",
        "\x1b[31m",
        "\u{009b}",
        "\u{202e}",
        "🦀",
        "\0",
    ];
    let facts = sample_facts();
    let t0 = Instant::now();
    for _ in 0..1500 {
        let mut stream = StatementStream::new();
        let mut full = String::new();
        let chunks = rng.gen_range(6) + 1;
        for _ in 0..chunks {
            let piece = rng.gen_str(&tokens, 16);
            let _ = stream.push(&piece);
            full.push_str(&piece);
        }
        if let Ok(stmts) = parse_answer(&full) {
            let _ = check(&stmts, &facts, false);
            let _ = check(&stmts, &facts, true);
        }
        let _ = de_alias(&full, &facts);
    }
    assert!(
        t0.elapsed().as_secs() < 5,
        "stream/answer fuzzer took too long"
    );
}

#[test]
fn seeded_raw_byte_noise_never_panics_any_parser() {
    let mut rng = Rng::new(0x5a17_a9e5_0000_0005);
    let facts = sample_facts();
    let t0 = Instant::now();
    for _ in 0..1000 {
        let len = rng.gen_range(256);
        let bytes: Vec<u8> = (0..len).map(|_| rng.next_u64() as u8).collect();
        let text = String::from_utf8_lossy(&bytes);
        let _ = parse_toml(&text);
        let _ = parse_status(&text);
        let _ = parse_remote(&text);
        let mut stream = StatementStream::new();
        let _ = stream.push(&text);
        if let Ok(stmts) = parse_answer(&text) {
            let _ = check(&stmts, &facts, false);
        }
        let _ = de_alias(&text, &facts);
    }
    assert!(t0.elapsed().as_secs() < 5, "raw-byte fuzzer took too long");
}
