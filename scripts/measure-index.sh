#!/usr/bin/env bash
# Measure ARES wall time and peak memory on a synthetic 50,000-file tree.
#
# Usage: scripts/measure-index.sh [NUM_FILES]
# Default: 50000 files across 500 directories, with isolated XDG dirs.
set -euo pipefail

N="${1:-50000}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cargo build --release --manifest-path "$ROOT/Cargo.toml" >/dev/null 2>&1
BIN="$ROOT/target/release/ares"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

export XDG_DATA_HOME="$TMP/xdg-data"
export XDG_CONFIG_HOME="$TMP/xdg-config"
mkdir -p "$XDG_DATA_HOME" "$XDG_CONFIG_HOME/ares"
: > "$XDG_CONFIG_HOME/ares/config.toml"

TREE="$TMP/tree"
python3 - "$TREE" "$N" <<'PY'
import os, sys

tree = sys.argv[1]
n = int(sys.argv[2])
dirs = max(1, n // 100)
for d in range(dirs):
    os.makedirs(os.path.join(tree, f"pkg_{d:04d}"), exist_ok=True)
for i in range(n):
    d = os.path.join(tree, f"pkg_{i % dirs:04d}")
    if i % 50 == 0:
        path = os.path.join(d, f"README_{i}.md")
        body = f"# Package {i}\nSearchable documentation token_{i % 25}.\n"
    elif i % 100 == 1:
        path = os.path.join(d, f"dup_{i}.txt")
        body = "shared-duplicate-payload-for-size-hash-check\n"
    else:
        path = os.path.join(d, f"mod_{i}.rs")
        body = f"pub fn f_{i}() -> usize {{ {i} }}\n"
    with open(path, "w", encoding="utf-8") as f:
        f.write(body)
PY

echo "files:        $N"
echo "binary size:  $(stat -c %s "$BIN") bytes"

measure() {
  local label="$1"
  shift
  echo "--- $label ---"
  if [ -x /usr/bin/time ]; then
    /usr/bin/time -f "wall time:    %e s\npeak RSS:     %M KB" "$@" >/dev/null
  else
    time "$@" >/dev/null
  fi
}

measure "idle (version)" "$BIN" version
measure "initial index" "$BIN" index --root "$TREE"
measure "incremental index (no changes)" "$BIN" index --root "$TREE"
measure "files search" "$BIN" files search token_7 --limit 20
measure "files duplicates" "$BIN" files duplicates
echo "db size:      $(stat -c %s "$XDG_DATA_HOME/ares/ares.db") bytes"
