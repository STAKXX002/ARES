#!/usr/bin/env bash
# Run formatting, lints, and tests, stopping at the first failure.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
