#!/usr/bin/env bash
# Install or update ARES safely. Safe to run repeatedly.
#
# Usage: scripts/install.sh [--service]
set -euo pipefail

WITH_SERVICE=0
for arg in "$@"; do
    case "$arg" in
        --service) WITH_SERVICE=1 ;;
        -h|--help)
            echo "Usage: scripts/install.sh [--service]"
            exit 0
            ;;
        *)
            echo "install.sh: unknown option '$arg'" >&2
            echo "Usage: scripts/install.sh [--service]" >&2
            exit 2
            ;;
    esac
done

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cargo install --path "$ROOT" --locked

CARGO_BIN_DIR="${CARGO_HOME:-$HOME/.cargo}/bin"
if [ -x "$CARGO_BIN_DIR/ares" ]; then
    ARES_BIN="$CARGO_BIN_DIR/ares"
elif command -v ares >/dev/null 2>&1; then
    ARES_BIN="$(command -v ares)"
else
    echo "install.sh: could not find installed 'ares' binary (check $CARGO_BIN_DIR on PATH)" >&2
    exit 1
fi

CONFIG_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/ares"
CONFIG_PATH="$CONFIG_DIR/config.toml"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/ares"

trim() {
    local s="$1"
    s="${s#"${s%%[![:space:]]*}"}"
    s="${s%"${s##*[![:space:]]}"}"
    printf '%s' "$s"
}

toml_escape() {
    local s="$1"
    s="${s//\\/\\\\}"
    s="${s//\"/\\\"}"
    printf '%s' "$s"
}

if [ -L "$CONFIG_DIR" ] || [ -L "$CONFIG_PATH" ]; then
    echo "install.sh: refusing to touch symlink at $CONFIG_PATH" >&2
    exit 1
fi

if [ -e "$CONFIG_PATH" ]; then
    echo "Keeping existing config: $CONFIG_PATH"
elif [ ! -t 0 ]; then
    echo "No config found at $CONFIG_PATH (non-interactive shell; skipping creation)."
    echo "Create it with [scan] roots = [\"~/code\"] before running 'ares'."
else
    while true; do
        printf 'Enter scan folders as a comma-separated list (absolute or ~/..., blank to skip): '
        IFS= read -r raw_input || raw_input=""
        trimmed_input="$(trim "$raw_input")"
        if [ -z "$trimmed_input" ]; then
            echo "Skipped creating $CONFIG_PATH."
            break
        fi

        IFS=',' read -r -a raw_parts <<< "$trimmed_input"
        valid=1
        entries=()
        for part in "${raw_parts[@]}"; do
            p="$(trim "$part")"
            if [ -z "$p" ]; then
                continue
            fi
            case "$p" in
                /*|'~/'*)
                    escaped="$(toml_escape "$p")"
                    entries+=("\"$escaped\"")
                    ;;
                *)
                    echo "Invalid path '$p': must be absolute (/...) or start with '~/'" >&2
                    valid=0
                    break
                    ;;
            esac
        done

        if [ "$valid" -eq 0 ]; then
            continue
        fi
        if [ "${#entries[@]}" -eq 0 ]; then
            echo "Skipped creating $CONFIG_PATH."
            break
        fi

        if [ ! -e "$CONFIG_DIR" ]; then
            (umask 077 && mkdir -p -- "$CONFIG_DIR")
        fi

        joined=""
        for e in "${entries[@]}"; do
            if [ -z "$joined" ]; then
                joined="$e"
            else
                joined="$joined, $e"
            fi
        done

        (umask 077 && printf '[scan]\nroots = [%s]\n' "$joined" > "$CONFIG_PATH")
        if ! "$ARES_BIN" --config "$CONFIG_PATH" config >/dev/null; then
            rm -f -- "$CONFIG_PATH"
            echo "install.sh: generated config failed validation; removed $CONFIG_PATH" >&2
            exit 1
        fi
        echo "Wrote config: $CONFIG_PATH"
        break
    done
fi

if [ "$WITH_SERVICE" -eq 1 ]; then
    if ! command -v systemctl >/dev/null 2>&1; then
        echo "install.sh: systemctl not found; cannot install service" >&2
        exit 1
    fi
    if [ -L "$DATA_DIR" ]; then
        echo "install.sh: refusing to use symlink data directory $DATA_DIR" >&2
        exit 1
    fi
    if [ ! -e "$DATA_DIR" ]; then
        (umask 077 && mkdir -p -- "$DATA_DIR")
    fi
    "$ARES_BIN" service install --yes
    systemctl --user daemon-reload
    systemctl --user enable ares.service
    systemctl --user restart ares.service
    echo "Service enabled and restarted: ares.service"
elif command -v systemctl >/dev/null 2>&1; then
    if systemctl --user is-active --quiet ares.service; then
        systemctl --user restart ares.service
        echo "Restarted running service: ares.service"
    fi
fi
