#!/usr/bin/env bash
# Restart the current viewer on one scratch state directory. The first run
# opens two sessions and saves a draft; the second restores them and opens
# another session. The script compares both workbench snapshots.
#
#   scripts/desk-state-roundtrip.sh [--skip-build] [--keep]
#
# macOS only. The terminal needs Accessibility for the composer input and
# Cmd-Q and Screen Recording for the window captures. Leave the machine
# alone while it runs. No personal server or state directory is used.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
W=/tmp/ev-roundtrip-$$
KEEP=0
SKIP_BUILD=0
for arg in "$@"; do
    case $arg in
    --keep) KEEP=1 ;;
    --skip-build) SKIP_BUILD=1 ;;
    *)
        echo "usage: scripts/desk-state-roundtrip.sh [--skip-build] [--keep]" >&2
        exit 2
        ;;
    esac
done
[ "$(uname)" = Darwin ] || {
    echo "desk-state-roundtrip: macOS only" >&2
    exit 2
}

VIEW=$TARGET/release/ev-view
EV=$TARGET/release/ev
STATE=$W/state
SERVER_PID=
VPID=

log() { echo "roundtrip: $*" >&2; }

stop_pid() {
    local pid=$1 n=0
    [ -n "$pid" ] || return 0
    kill "$pid" 2>/dev/null || return 0
    while kill -0 "$pid" 2>/dev/null && [ $n -lt 50 ]; do
        sleep 0.1
        n=$((n + 1))
    done
    kill -9 "$pid" 2>/dev/null || true
}

cleanup() {
    stop_pid "$VPID"
    stop_pid "$SERVER_PID"
    if [ "$KEEP" = 0 ]; then rm -rf "$W"; else echo "scratch kept: $W" >&2; fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM

if [ "$SKIP_BUILD" = 0 ]; then
    (cd "$ROOT" && cargo build --release -p ev-cli -p ev-desk >&2)
fi
for b in "$VIEW" "$EV"; do
    [ -x "$b" ] || {
        log "missing $b"
        exit 1
    }
done

mkdir -p "$W/state/sessions" "$W/ev" "$W/codex" "$W/home" "$W/snap"
chmod 700 "$W" "$STATE" "$W/state/sessions" "$W/ev" "$W/codex"
printf '%s\n' '{"tailscale": false}' >"$W/ev/settings.json"
chmod 600 "$W/ev/settings.json"
swiftc -O "$ROOT/scripts/parity-capture.swift" -o "$W/tools" 2>&1 | grep -v '^$' >&2 || true
swiftc -O "$ROOT/scripts/parity-input.swift" -o "$W/input" 2>&1 | grep -v '^$' >&2 || true
[ -x "$W/tools" ] && [ -x "$W/input" ] || {
    log "cannot build the swift helpers"
    exit 1
}

# the same scratch environment for every process; the viewers' own theme,
# sounds and dictation are fixed so that a run does not make noise
export EV_STATE=$STATE EV_HOME=$W/ev CODEX_HOME=$W/codex HOME=$W/home
export EV_VIEW_THEME=light EV_VIEW_SOUNDS=0 EV_VIEW_DICTATION=0

A=$(python3 -I "$ROOT/scripts/parity-journals.py" composer "$STATE/sessions")
B=$(python3 -I "$ROOT/scripts/parity-journals.py" dense "$STATE/sessions")
C=$(python3 -I "$ROOT/scripts/parity-journals.py" answer "$STATE/sessions")
# a record the new viewer has no code for: it must come out untouched
printf '%s\n' '{"projects":{"atlas":"local"}}' >"$STATE/view-placement.json"

"$EV" serve --tailscale=false >"$W/server.log" 2>&1 &
SERVER_PID=$!
n=0
until curl -sf --unix-socket "$STATE/ev.sock" -H 'X-Ev-Client: roundtrip' http://localhost/v1/info >/dev/null 2>&1; do
    n=$((n + 1))
    [ $n -lt 150 ] || {
        log "the scratch server did not start; see $W/server.log"
        exit 1
    }
    sleep 0.2
done

WID=
wait_window() { # PID
    local line n=0
    while [ $n -lt 80 ]; do
        line=$("$W/tools" windows "$1" | sort -k2,2n | tail -1)
        if [ -n "$line" ]; then
            read -r WID _ <<<"$line"
            return 0
        fi
        n=$((n + 1))
        sleep 0.25
    done
    return 1
}

# Cmd-Q through System Events: the viewer's own quit path, which writes its
# records before it exits
quit_viewer() {
    local n=0
    osascript -e 'tell application "System Events"' \
        -e "set frontmost of (first process whose unix id is $VPID) to true" \
        -e 'delay 0.5' -e 'keystroke "q" using command down' -e 'end tell' >/dev/null
    while kill -0 "$VPID" 2>/dev/null && [ $n -lt 100 ]; do
        sleep 0.1
        n=$((n + 1))
    done
    if kill -0 "$VPID" 2>/dev/null; then
        log "the viewer did not quit on Cmd-Q"
        return 1
    fi
    wait "$VPID" 2>/dev/null || true
    VPID=
}

launch() { # NAME BINARY
    "$2" >"$W/$1.log" 2>&1 &
    VPID=$!
    wait_window "$VPID" || {
        log "$1: no window; see $W/$1.log"
        exit 1
    }
}

snapshot() { # NAME
    local dir=$W/snap/$1
    mkdir -p "$dir"
    # logs/ exists only after a panic
    (cd "$STATE" && { find view-* logs -type f 2>/dev/null || true; } | while read -r f; do
        mkdir -p "$dir/$(dirname "$f")"
        cp "$f" "$dir/$f"
    done)
}

# ---- write current-format state ---------------------------------------

DRAFT='A draft that must survive restarting the viewer.'
log "A: open two tabs and leave a draft"
launch first "$VIEW"
"$VIEW" open "$A"
sleep 2
"$VIEW" open "$B"
sleep 2
"$W/input" click "$VPID" 716 820
"$W/input" type "$VPID" "$DRAFT"
sleep 3
screencapture -l "$WID" -o -x "$W/a-draft.png"
quit_viewer
snapshot a

log "B: restart, restore the tabs and draft, and open a third tab"
launch restarted "$VIEW"
sleep 3
screencapture -l "$WID" -o -x "$W/b-restored.png"
"$VIEW" open "$C"
sleep 4
quit_viewer
snapshot b

stop_pid "$SERVER_PID"
SERVER_PID=

python3 -I - "$W/snap" "$A" "$B" "$C" "$DRAFT" <<'PY'
import hashlib
import json
import pathlib
import sys

snap = pathlib.Path(sys.argv[1])
a, b, c, expected = sys.argv[2:]

def workbench(phase):
    root = snap / phase / 'view-workbench'
    content = json.loads((root / 'workbench.json').read_text())['content']
    tabs = {tuple(t) for col in content['state']['workbench']['columns']
            for t in col['tabs'] if isinstance(t, list)}
    drafts = {}
    for key, draft in content.get('drafts', {}).items():
        if 'Inline' in draft:
            drafts[key] = draft['Inline']
        else:
            digest = draft['Payload']
            assert len(digest) == 64 and all(x in '0123456789abcdef' for x in digest), digest
            payload = (root / 'draft-payloads' / digest).read_bytes()
            assert hashlib.sha256(payload).hexdigest() == digest
            drafts[key] = payload.decode('utf-8')
    return tabs, drafts

before, drafts = workbench('a')
after, drafts_after = workbench('b')
assert {sid for _, sid in before} == {a, b}, before
assert before <= after and {sid for _, sid in after} == {a, b, c}, after
assert any(key.endswith('/' + b) and text == expected for key, text in drafts.items()), drafts
assert drafts_after == drafts, (drafts, drafts_after)
assert (snap / 'a/view-placement.json').read_bytes() == (snap / 'b/view-placement.json').read_bytes()
print('tabs and draft survived the restart')
PY

if [ -s "$STATE/logs/view.log" ]; then
    log "FAIL: a panic log was written"
    cat "$STATE/logs/view.log" >&2
    exit 1
fi
mkdir -p "${EV_ROUNDTRIP_OUT:-$TARGET/desk-roundtrip}"
cp "$W"/*.png "${EV_ROUNDTRIP_OUT:-$TARGET/desk-roundtrip}/"
log "captures: ${EV_ROUNDTRIP_OUT:-$TARGET/desk-roundtrip}"
