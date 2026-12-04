#!/usr/bin/env bash
# Headless n9-comp stand: two screenshots plus a short RSS/cpu sample.
# Usage: scripts/headless-stand.sh COMP CLIENT SHOTCHECK SHOTS_DIR
set -euo pipefail
set -m

if [[ $# -ne 4 ]]; then
    echo "usage: $0 /path/to/n9-comp /path/to/n9-miniclient /path/to/n9-shotcheck /path/to/shots-dir" >&2
    exit 2
fi

COMP=$1
CLIENT=$2
CHECK=$3
SHOTS=$4
COMP_PID=""

mkdir -p "$SHOTS"

kill_descendants() {
    local pid=$1 sig=$2
    local child kids
    kids=$(ps -o pid= --ppid "$pid" 2>/dev/null || true)
    for child in $kids; do
        kill_descendants "$child" "$sig"
    done
    kill "-$sig" "$pid" 2>/dev/null || true
}

cleanup() {
    local pid="${COMP_PID:-}"
    if [[ -z "$pid" ]]; then
        return 0
    fi
    COMP_PID=""
    kill_descendants "$pid" TERM || true
    kill -TERM -- "-$pid" 2>/dev/null || true
    sleep 0.2
    kill_descendants "$pid" KILL || true
    kill -KILL -- "-$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
}
trap cleanup EXIT

run_prefix() {
    if command -v nice >/dev/null 2>&1; then
        nice -n 19 "$@"
    else
        "$@"
    fi
}

run_shot() {
    local png=$1 mode=$2 expect=$3
    local rc=0
    run_prefix timeout 30 "$COMP" --headless \
        --screenshot "$png" --after-ms 1200 -c "$CLIENT $mode" || rc=$?
    if [[ "$rc" -ne 0 ]]; then
        echo "n9-comp exited $rc for $mode" >&2
        return "$rc"
    fi
    "$CHECK" "$png" "$expect"
}

status=0
if ! run_shot "$SHOTS/01-layers.png" scene layers; then
    status=1
fi
if ! run_shot "$SHOTS/02-callui.png" lock-call callui; then
    status=1
fi

if command -v nice >/dev/null 2>&1; then
    nice -n 19 "$COMP" --headless -c "$CLIENT scene" &
else
    "$COMP" --headless -c "$CLIENT scene" &
fi
COMP_PID=$!

sleep 2

sample_once() {
    local rss cpu
    rss=$(ps -o rss= -p "$COMP_PID" 2>/dev/null | tr -d '[:space:]' || true)
    cpu=$(ps -o pcpu= -p "$COMP_PID" 2>/dev/null | tr -d '[:space:]' || true)
    if [[ -z "$rss" || -z "$cpu" ]]; then
        echo "n9-comp pid $COMP_PID is not running" >&2
        return 1
    fi
    printf '%s %s\n' "$rss" "$cpu"
}

if ! s1=$(sample_once); then
    exit 1
fi
sleep 1
if ! s2=$(sample_once); then
    exit 1
fi
sleep 1
if ! s3=$(sample_once); then
    exit 1
fi

r1=${s1%% *}
c1=${s1##* }
r2=${s2%% *}
c2=${s2##* }
r3=${s3%% *}
c3=${s3##* }

{
    printf 'rss-kb: %s %s %s\n' "$r1" "$r2" "$r3"
    printf 'cpu: %s %s %s\n' "$c1" "$c2" "$c3"
    printf 'idle-cpu: %s\n' "$c2"
} >"$SHOTS/bench.txt"

cleanup
exit "$status"
