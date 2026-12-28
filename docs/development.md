# Development, benchmarks, and roadmap

## Dependencies

Direct dependencies, pinned in [Cargo.lock](../Cargo.lock):

| Crate | Why |
| --- | --- |
| `rusqlite` (bundled SQLite) | scan history, file index, and repository notes storage |
| `serde_json` | parsing the JSON that `gh` returns, with size limits and a depth limit |
| `libc` | one call, to kill a whole process group when a child times out |

Everything else, including the config parser and argument parsing, is plain
standard library.

## Safety

See [SECURITY.md](../SECURITY.md) for the exact guarantees and which are
enforced today.

## Measuring resource use

```bash
scripts/measure.sh 200        # 200 repos, default parallelism
scripts/measure.sh 200 1      # same, one at a time
scripts/measure-index.sh 50000
scripts/measure-watch.sh 600 10
```

`scripts/measure.sh` creates throwaway repositories, runs `ares repos`, and
prints wall time and peak memory. Numbers depend on your machine, so measure
locally. Most of the time is spent starting one `git` process per repository,
which is why `max_parallel` helps.

`scripts/measure-index.sh 50000` creates a synthetic 50,000-file tree (mixing
`.rs` files, allowlisted `README_*.md` docs, and duplicate `.txt` files) in a
temporary directory and measures idle, indexing, search, and duplicate checks:

| Operation | Wall time | Peak RSS |
| --- | --- | --- |
| `ares version` (idle) | 0.00 s | 3,664 KB (~3.6 MB) |
| `ares index` (initial, 50,000 files) | 2.27 s | 15,636 KB (~15.3 MB) |
| `ares index` (incremental, no changes) | 0.34 s | 14,008 KB (~13.7 MB) |
| `ares files search` | 0.01 s | 7,600 KB (~7.4 MB) |
| `ares files duplicates` | 0.08 s | 10,604 KB (~10.4 MB) |

`scripts/measure-watch.sh 600 10` runs `ares watch --interval 5` over
10 minutes (`600.0 s`, 3 scan cycles over 5 throwaway repositories, 61 samples
every 10 s):

| Metric | Measured value |
| --- | --- |
| Median idle RSS (`VmRSS`) | 6,308 KB (~6.2 MB; range 6,288 to 6,416 KB) |
| Peak RSS (`VmHWM`) | 6,416 KB (~6.3 MB) |
| Total CPU time (user + sys + child `git`) | 0.060 s over 600.0 s (0.0100% avg) |
| Database size | 57,344 bytes |

## Development

Requires Rust 1.89 or newer (`rust-version = "1.89"` in [Cargo.toml](../Cargo.toml)),
`git`, and a C compiler such as `gcc`.

```bash
cargo build
cargo test
```

The test suite creates throwaway repositories in temporary directories and uses
local fakes for `gh` and Ollama, so it requires no network access.

Before committing, run the checks that CI enforces on `ubuntu-latest`
([.github/workflows/ci.yml](../.github/workflows/ci.yml)):

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

CI also builds and runs `cargo test` on the minimum supported Rust version
(1.89.0) and runs `cargo audit` as a non-blocking check.

## Roadmap

- [x] Phase 1: core
  - [x] Repo discovery, Git status parsing, read-only runner
  - [x] Config file, CLI, report voices
  - [x] Shared output styling (`NO_COLOR`, TTY, ASCII fallback, sanitize-before-colour)
  - [x] No-args offline `ares` "today" view and per-repository `ares note`
  - [x] Shell completions (`bash`, `zsh`, `fish`) and `ares man`
  - [x] Resource measurement scripts
  - [x] SQLite storage (scan history, schema migrations, standalone notes)
  - [x] Basic file indexing, FTS5 doc search, and duplicate detection
- [x] Phase 2: GitHub awareness
  - [x] Identify GitHub repositories from local remotes
  - [x] Pull requests, issues, CI status (default + recent non-default failing branches), last push (through your `gh` login)
  - [x] Compare your last fetch with GitHub (fetch needed, diverged, rewritten)
  - [x] Bounded parallel `gh` requests and stderr progress
  - [x] Stale-repository detection (`ares stale`)
  - [x] Recent commits (`ares recent`)
  - [x] Notifications (`ares notifications`)
- [ ] Phase 3: AI layer (local Ollama, optional Groq)
  - [x] Verified facts with stable ids
  - [x] Exact payload and `ares ask --dry-run`
  - [x] Local Ollama backend with streaming verification
  - [x] Checking that answers cite real facts (incl. unnamed-repo & claim-kind checks)
  - [x] Deterministic attention ranking (instant list, `--explain` for Ollama wording)
  - [x] Recognise clones of other accounts' projects (`[github] accounts`)
  - [ ] Optional Groq backend (off by default; see [ADR 0001](decisions/0001-cloud-backend.md))
- [ ] Phase 4: background service and incremental monitoring
  - [x] Background loop (`ares watch`, offline only) and systemd user service (`ares service`)
  - [ ] Incremental monitoring
- [ ] Phase 5: advanced intelligence

## Known limitations

- Bare repositories are not detected.
- Paths are decoded as UTF-8 lossily, so names with invalid bytes show
  replacement characters.
- The fetch comparison covers the default branch only, and is only as fresh as
  your last `git fetch`. Branches other than the default are not compared.
- CI checks cover the latest run on the default branch plus failing latest runs
  on non-default branches within 30 days (from the newest 30 runs, skipping
  `pull_request` events). Open issues are unknown (`?`) when a repository has
  100 or more open pull requests.
- GitHub request limits apply. A run over many repositories uses up to four
  requests per repository.
- `changes` compares two point-in-time scans (the newest two, or oldest vs
  newest inside `--since DAYS`) rather than every intermediate transition;
  use `ares history` to see dirty duration streaks and branch changes across
  the window, and `ares stale` to measure commit inactivity.
- Paths are stored lossily as UTF-8 in the database as well.
- Only Linux has been tested.

## License

MIT. See [LICENSE](../LICENSE).
