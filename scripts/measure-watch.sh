#!/usr/bin/env bash
# Measure ARES watch idle RSS and CPU over 10 minutes (default 600 s) with
# the shortest allowed interval (--interval 5 minutes) and isolated XDG dirs.
#
# Usage: scripts/measure-watch.sh [DURATION_SECS] [SAMPLE_SECS]
set -euo pipefail

DURATION="${1:-600}"
SAMPLE_SECS="${2:-10}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"

cargo build --release --offline --locked --manifest-path "$ROOT/Cargo.toml" >/dev/null 2>&1
BIN="$ROOT/target/release/ares"

TMP="$(mktemp -d)"
PID=""
cleanup() {
  if [ -n "$PID" ] && kill -0 "$PID" 2>/dev/null; then
    kill "$PID" 2>/dev/null || true
    wait "$PID" 2>/dev/null || true
  fi
  rm -rf "$TMP"
}
trap cleanup EXIT

export HOME="$TMP/home"
export XDG_DATA_HOME="$TMP/xdg-data"
export XDG_CONFIG_HOME="$TMP/xdg-config"
mkdir -p "$HOME" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME/ares" "$TMP/roots"
: > "$XDG_CONFIG_HOME/ares/config.toml"

for n in 1 2 3 4 5; do
  R="$TMP/roots/repo-$n"
  git init -q -b main "$R"
  printf 'hello %s\n' "$n" > "$R/README.md"
  git -C "$R" add README.md
  GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 \
    git -C "$R" -c user.name=Test -c user.email=test@example.com \
    -c commit.gpgsign=false commit -q -m "init"
done

"$BIN" watch --interval 5 --root "$TMP/roots" >"$TMP/watch.out" 2>"$TMP/watch.err" &
PID="$!"

# Allow initial scan cycle to complete before sampling idle sleep.
sleep 2

python3 - "$PID" "$DURATION" "$SAMPLE_SECS" <<'PY'
import os, statistics, sys, time

pid = int(sys.argv[1])
duration = int(sys.argv[2])
step = max(1, int(sys.argv[3]))
clk_tck = os.sysconf("SC_CLK_TCK")

def read_metrics():
    rss_kb = hwm_kb = None
    with open(f"/proc/{pid}/status", "r", encoding="utf-8") as f:
        for line in f:
            if line.startswith("VmRSS:"):
                rss_kb = int(line.split()[1])
            elif line.startswith("VmHWM:"):
                hwm_kb = int(line.split()[1])
    with open(f"/proc/{pid}/stat", "r", encoding="utf-8") as f:
        raw = f.read()
    # Field 2 (comm) may contain spaces inside parentheses; skip past last ')'.
    fields = raw[raw.rfind(")") + 2:].split()
    utime = int(fields[11])
    stime = int(fields[12])
    cutime = int(fields[13])
    cstime = int(fields[14])
    cpu_secs = (utime + stime + cutime + cstime) / clk_tck
    return rss_kb, hwm_kb, cpu_secs

samples_rss = []
peak_hwm = 0
start = time.monotonic()
last_cpu = 0.0

while True:
    elapsed = time.monotonic() - start
    try:
        rss_kb, hwm_kb, cpu_secs = read_metrics()
    except FileNotFoundError:
        break
    if rss_kb is not None:
        samples_rss.append(rss_kb)
    if hwm_kb is not None and hwm_kb > peak_hwm:
        peak_hwm = hwm_kb
    last_cpu = cpu_secs
    if elapsed >= duration:
        break
    time.sleep(min(step, max(0.5, duration - elapsed)))

total_elapsed = max(0.001, time.monotonic() - start)
cpu_pct = (last_cpu / total_elapsed) * 100.0
med_rss = int(statistics.median(samples_rss)) if samples_rss else 0
min_rss = min(samples_rss) if samples_rss else 0
max_rss = max(samples_rss) if samples_rss else 0
print(f"duration:     {total_elapsed:.1f} s ({len(samples_rss)} samples)")
print(f"idle RSS med: {med_rss} KB (min {min_rss} KB, max {max_rss} KB)")
print(f"peak RSS HWM: {peak_hwm} KB")
print(f"CPU time:     {last_cpu:.3f} s ({cpu_pct:.4f}% avg)")
PY

kill "$PID" 2>/dev/null || true
wait "$PID" 2>/dev/null || true
PID=""

echo "cycles run:   $(wc -l < "$TMP/watch.out" | tr -d ' ')"
echo "errors:       $(wc -l < "$TMP/watch.err" | tr -d ' ')"
echo "db size:      $(stat -c %s "$XDG_DATA_HOME/ares/ares.db") bytes"
