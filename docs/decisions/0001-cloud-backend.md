# ADR 0001: Optional Cloud Backend (Groq) for `ares ask`

- Status: Proposed (awaiting decision; no implementation code written)
- Date: 2026-12-04

## Context

`ares ask` currently talks only to a local Ollama server via plain HTTP/1.1 in
[src/ai/http.rs](../../src/ai/http.rs). That client explicitly rejects any
non-loopback IP address (`addr.ip().is_loopback()`) before opening a TCP socket
and has no TLS support. Calling a hosted model API such as Groq requires
outbound HTTPS with certificate verification.

Any cloud backend must remain **off by default** and uphold ARES's invariants:
no new dependency without approval, read-only toward user files, untrusted I/O
bounded and stripped of terminal controls, API keys never logged or stored, and
only numbered, aliased facts leaving the machine.

## The HTTPS Problem: Option (a) vs Option (b)

Because plain HTTP over the internet would expose both the API key and facts in
transit, external calls require TLS 1.2 or newer. Below is a comparison of the
two candidate designs.

### Option (a): Closed `curl` subprocess with stdin `--config -`

ARES invokes the system `curl` binary (for example `/usr/bin/curl`) through a
closed enum with a fixed argument list, disabling redirects and retries, pinning
HTTPS, and passing both the `Authorization: Bearer ...` header and request JSON
on stdin via `--config -` (or header via `--config -` and payload via a bounded
stdin/pipe mechanism without touching disk or argv). Note that `src/proc.rs`
currently binds child stdin to `Stdio::null()`, so Option (a) requires adding a
bounded stdin-writer helper in `proc.rs`.

### Option (b): Minimal TLS-capable HTTP crate in Rust

ARES adds a Rust HTTP client crate with TLS support (such as `ureq` backed by
`rustls`, or `ureq` with `native-tls`) and removes the loopback restriction
only inside a dedicated cloud transport module.

### Comparison

| Dimension | Option (a): `curl --config -` subprocess | Option (b): TLS crate (`ureq` + `rustls` or `native-tls`) |
| --- | --- | --- |
| **New dependencies and crate count** | **0** new Cargo dependencies. Keeps ARES at 3 direct dependencies (`serde_json`, `libc`, `rusqlite`) and **31** packages in `Cargo.lock`. | **1** direct dependency plus **~15 to 25+** transitive crates (`rustls`, `webpki-roots`, `ring` or `aws-lc-rs`, URL/charset helpers) with `rustls`; fewer Rust crates with `native-tls`, plus `openssl-sys` and system `libssl-dev` headers on Ubuntu. |
| **Binary size** | Effectively unchanged from current stripped release binary (**3,227,504 bytes**, ~3.1 MiB), adding only small runner and consent logic. | Increases release binary noticeably: `rustls` + embedded crypto typically adds ~0.5 to 2+ MiB; `native-tls` adds less because it links system `libssl`. |
| **Supply-chain risk** | Relies on Ubuntu's packaged `curl` / `libcurl` / OpenSSL (`curl 8.18.0`, `OpenSSL 3.5.5` on this host), which receive distro security patches independently. Exposes risk of `PATH` shadowing (mitigable by resolving/requiring `/usr/bin/curl` or rejecting non-standard paths) and shared-library surface (`libcurl` protocols restricted via `--proto =https`). | Expands `Cargo.lock` and `cargo audit` surface to third-party crypto and TLS crates (`rustls`/`ring`/`aws-lc-rs`), may raise MSRV depending on crate version, and pins a static root store (`webpki-roots`) inside ARES that requires rebuilding ARES on CA/TLS advisories. |
| **How the API key is protected** | Key lives in ARES memory from env, then is written only to `curl`'s stdin pipe via `--config -` (never on argv visible in `/proc/<pid>/cmdline`, never in child env `/proc/<pid>/environ`, never written to a file). Must strip proxy/TLS override env vars (`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `CURL_CA_BUNDLE`, `SSLKEYLOGFILE`) and omit verbose flags (`-v`). | Key remains inside ARES's own process memory and goes directly into the encrypted TLS write buffer; never crosses a pipe to another local process, avoiding local `curl` wrapper or `LD_PRELOAD` risks in user env, while remaining in process RAM until zeroized/dropped. |
| **Testability without network** | High and uniform with `src/gh/`: swap the `curl` binary path in `Env` with a scripted `FakeCurl` in `TempDir`. Tests verify exact argv, cleared env, exact stdin config/payload, error codes, redaction, timeouts, and size caps completely offline. | Harder cleanly: `https://` integration tests either require generating test CA/server certs for a localhost TLS listener or a `#[cfg(test)]` plain-HTTP bypass that diverges from production TLS verification paths. |
| **Failure modes** | `curl` missing (`ENOENT`), distro `curl` flag differences, verbose stderr echoing headers if misused (prevented by fixed `-sS --fail-with-body`), proxy env hijack (prevented by clearing env vars), potential stdin pipe deadlock if `proc.rs` does not feed stdin carefully. | `libssl-dev` build failures (`native-tls`), MSRV incompatibility (`rustls` / `aws-lc-rs` C/CMake requirements), stale bundled root certificates, and non-trivial `curl` vs Rust TLS proxy/CA parity edge cases on corporate/Ubuntu machines. |

## Consent and Security Design

Regardless of transport choice, the Groq backend is **off by default** and
enforces six guardrails:

1. **Key from environment only**: Read the key exclusively from a dedicated
   environment variable (proposed: `ARES_GROQ_API_KEY`). Refuse to parse or
   store any `api_key` field in `config.toml` (`ConfigError`), never write it to
   SQLite, and extend `redact()` in `src/redact.rs` to scrub Groq token patterns
   (`gsk_` prefix plus minimum secret length, alongside GitHub `ghp_` prefixes)
   and scrub the exact live secret string from all captured stdout/stderr before
   display.
2. **Explicit per-run flag**: Activated only by an explicit per-run CLI option
   (for example `ares ask --cloud groq ...`). No setting in `config.toml` can
   turn on cloud transmission silently.
3. **Two-step confirmation showing payload size and destination**: Before making
   any connection, display the exact destination host and path
   (`https://api.groq.com/openai/v1/chat/completions`), selected model, fact and
   omitted-fact counts, exact payload byte size, and notice that repository
   names are aliased (`R1`, `R2`, ...). Require either an interactive `"yes"`
   prompt confirmation on a TTY or a second explicit non-interactive CLI flag
   (for example `--yes` / `--confirm-cloud`). Non-TTY runs without that second
   flag must abort cleanly without touching the network.
4. **Forced name aliasing**: Every cloud request must construct the payload with
   `payload::Options { alias: true }` unconditionally, even if the user did not
   pass `--alias`. Real repository names are restored strictly locally on
   verified output via `answer::de_alias`.
5. **Host allowlist**: Pin the destination URL to the fixed allowlisted Groq
   HTTPS endpoint (`https://api.groq.com/openai/v1/chat/completions`), enforcing
   `--proto =https --tlsv1.2 --max-redirs 0` (no arbitrary base URL option in
   config or CLI) and stripping proxy/TLS environment overrides.
6. **No silent retries**: Configure single-attempt execution (`--retry 0` in
   `curl`, or no retry loop in Rust). On timeout, HTTP error, or malformed
   response, report the redacted error and exit or fall back to local measured
   facts without resending the payload.

## Data Sent and Output Trust

- **What is sent**: Only the prompt assembled by `src/ai/payload.rs`
  (`MAX_PAYLOAD_BYTES = 24 KiB`), containing fixed instruction rules, the
  sanitized question (`MAX_QUESTION = 300`), and numbered measured fact lines
  with aliased repository subjects (`"repo":"R1"`). Never file contents, file
  paths, commit messages, notification titles, branch names, remote URLs, git/gh
  stderr, or raw repository directory names.
- **What the model's reply is trusted for**: Nothing beyond text for a human
  to read, never executed as commands or code. The reply goes through the exact
  same `src/ai/answer.rs` parser and checker (`Statement::text` bounded by
  `MAX_TEXT`, every number and `R<n>` repo reference checked against cited
  `F<n>` facts, `de_alias` applied locally after checks, all terminal C0/C1/bidi
  controls stripped via `redact::clean_terminal`), falling back to local
  measured facts (`render_facts`) whenever no statement passes verification.

## Test Plan

All tests run offline without touching `api.groq.com` by substituting a scripted
fake (`FakeCurl`, mirroring `FakeGh` in `src/tests/util.rs`) at the process
boundary:

- **Process boundary & key hygiene**: Inspect `Command::get_args()` and
  `Command::get_envs()` plus captured stdin in `FakeCurl` to assert the API key
  appears only in stdin (`--config -`), never in argv, env vars, or disk files,
  and that `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, `CURL_CA_BUNDLE`, and
  `SSLKEYLOGFILE` are removed. Verify echoed keys in simulated HTTP 401/429/500
  stderr or body responses are redacted by `redact()`.
- **Consent enforcement**: Verify `ares ask --cloud groq` without `--yes` (in
  non-TTY) prints destination, model, and exact payload byte size, exits with a
  non-zero error, and makes zero `FakeCurl` calls. Verify `--dry-run --cloud
  groq` shows the exact aliased payload with zero network calls. Verify missing
  `ARES_GROQ_API_KEY` fails before confirmation or spawning `curl`. Verify any
  credential key in `config.toml` fails validation.
- **Forced aliasing**: Verify that `ares ask --cloud groq --yes` without
  `--alias` still replaces every repository directory name with `R1`, `R2`, ...
  inside the payload captured by `FakeCurl`, while showing real repository names
  locally after `answer::check` and `de_alias`.
- **Untrusted response handling & no retries**: Verify HTTP 401/403/429/500,
  timeouts, oversized responses (> cap), C0/C1/bidi control sequences, invalid
  JSON, uncited numbers, wrong-repo hallucinations, and truncated streams fail
  safely or fall back to local measured facts, with `FakeCurl` called at most
  once (zero retries).

### What Cannot Be Tested Without the Real Service

- Live TLS handshake, cipher suite negotiation, and certificate validation
  against `api.groq.com`.
- Live Groq API request schema compatibility (`response_format` JSON schema vs
  `json_object` support across Groq model IDs), SSE/chat-completions framing
  edge cases, and live `finish_reason` truncation behavior.
- Live Groq quota, token-limit, and rate-limit error payloads.

## Recommendation

Adopt **Option (a): shell out to `curl` through a closed enum with a fixed
argument list and `--config -` on stdin**.

Reasons:

1. **Preserves ARES's zero-dependency posture**: Keeps `Cargo.toml` at 3 direct
   dependencies (`rusqlite`, `serde_json`, `libc`) and `Cargo.lock` at 31
   crates, avoiding 15 to 25+ TLS/crypto transitive dependencies, `rustls` MSRV
   churn, or `libssl-dev` compile-time requirements.
2. **Simpler security maintenance and smaller binary**: Keeps the release binary
   near ~3.1 MiB and delegates TLS/CA store patching to Ubuntu's OpenSSL/curl
   security updates rather than requiring an ARES rebuild for every TLS CVE.
3. **Matches ARES's existing architecture and test harness**: Mirrors
   `src/gh/runner.rs` (`gh`) + `FakeGh`, keeping the entire test suite offline,
   fast, and deterministic while testing the exact process boundary.
4. **Reversible**: Because transport sits behind a small backend trait/module,
   switching to a pure-Rust TLS client (`rustls`) later only swaps the single
   request helper if ARES ever needs static binaries without system `curl`.
