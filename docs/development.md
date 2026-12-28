# Development

## Requirements

Rust `1.89` or newer (`rust-version = "1.89"` in [Cargo.toml](../Cargo.toml)),
`git`, and a C compiler such as `gcc`.

## Dependencies

Direct dependencies, pinned in [Cargo.lock](../Cargo.lock):

| Crate | Purpose |
| --- | --- |
| `rusqlite` (bundled SQLite) | scan history, file index, repository notes, and alert state |
| `serde_json` | parsing `gh` JSON output with size and depth limits |
| `libc` | killing a child process group on timeout |

Everything else uses the Rust standard library.

## Build and check

```bash
cargo build
scripts/check.sh
```

`scripts/check.sh` runs `cargo fmt --check`,
`cargo clippy --all-targets -- -D warnings`, and `cargo test`, stopping at the
first failure. The test suite uses temporary repositories and local fakes for
`gh`, Ollama, and `notify-send`, so it needs no network access.

CI ([.github/workflows/ci.yml](../.github/workflows/ci.yml)) runs the same
checks on `ubuntu-latest`, tests on Rust `1.89.0`, and runs `cargo audit` as a
non-blocking step.

## Safety

See [SECURITY.md](../SECURITY.md) for enforced guarantees and remaining risks.

## Known limitations

- Bare repositories are not detected.
- Paths are decoded and stored as lossy UTF-8.
- Fetch comparison covers the default branch only and relies on the last local
  `git fetch`.
- CI checks cover the latest run on the default branch plus failing latest runs
  on non-default branches within 30 days (from the newest 30 runs, skipping
  `pull_request` events). Open issues show `?` when a repository has 100 or
  more open pull requests.
- GitHub runs up to four GET requests per repository.
- `changes` compares two point-in-time scans; use `history` for streaks and
  branch changes across a window, and `stale` for commit inactivity.
- `[alerts] unpushed_days` counts from when ARES first saw the unpushed work,
  not from the commit date.
- Only Linux has been tested.

## License

MIT. See [LICENSE](../LICENSE).
