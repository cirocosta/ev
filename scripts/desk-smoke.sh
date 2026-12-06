#!/usr/bin/env bash
# Exercise the installed Desk app and CLI on a scratch server: open the main
# window, hand it an existing session, create and resume a directory session,
# list sessions, then quit and relaunch to find the tabs again.
#
#   scripts/desk-smoke.sh [--skip-build] [--out DIR] [--keep]
#
# A turn needs a model provider, so sending, steering, stopping and
# answering are not here: docs/ev-desk/README.md lists the window tests
# that cover them against the fake server.
#
# Everything is in /tmp/ev-smoke-PID: a server from this checkout with its
# own app install, EV_STATE, EV_HOME, CODEX_HOME and HOME, removed at exit.
# macOS only. System Events sends Cmd-Q and screencapture captures the window.
# The terminal needs Accessibility and Screen Recording. The captures go to
# --out (default target/desk-smoke).
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
W=/tmp/ev-smoke-$$
OUT=$TARGET/desk-smoke
KEEP=0
SKIP_BUILD=0
while [ $# -gt 0 ]; do
    case $1 in
    --keep) KEEP=1 ;;
    --skip-build) SKIP_BUILD=1 ;;
    --out)
        [ $# -ge 2 ] || {
            echo "usage: scripts/desk-smoke.sh [--skip-build] [--out DIR] [--keep]" >&2
            exit 2
        }
        OUT=$2
        shift
        ;;
    *)
        echo "usage: scripts/desk-smoke.sh [--skip-build] [--out DIR] [--keep]" >&2
        exit 2
        ;;
    esac
    shift
done
[ "$(uname)" = Darwin ] || {
    echo "desk-smoke: macOS only" >&2
    exit 2
}

EV=$W/bin/ev
STATE=$W/state
SERVER_PID=
VPID=

log() { echo "smoke: $*" >&2; }
fail() {
    log "FAIL: $*"
    exit 1
}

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
for b in "$TARGET/release/ev" "$TARGET/release/ev-view"; do
    [ -x "$b" ] || fail "missing $b; build without --skip-build"
done

mkdir -p "$STATE/sessions" "$W/bin" "$W/ev" "$W/codex" "$W/home" "$W/work/atlas" "$W/work/created" "$OUT"
chmod 700 "$W" "$STATE" "$STATE/sessions" "$W/ev" "$W/codex"
install -m 755 "$TARGET/release/ev" "$EV"
BINDIR="$W/bin" APPDIR="$W/apps" SIGN_IDENTITY=- VIEW_BIN="$TARGET/release/ev-view" \
    "$ROOT/packaging/macos/install.sh" >&2
printf '%s\n' '{"tailscale": false, "notification_sounds": false, "dictation": false}' >"$W/ev/settings.json"
chmod 600 "$W/ev/settings.json"
swiftc -O "$ROOT/scripts/parity-capture.swift" -o "$W/tools" 2>&1 | grep -v '^$' >&2 || true
[ -x "$W/tools" ] || fail "cannot build the swift helper"

# one scratch environment for the server, the CLI and the viewer it starts
export EV_STATE=$STATE EV_HOME=$W/ev CODEX_HOME=$W/codex HOME=$W/home

A=$(python3 -I "$ROOT/scripts/parity-journals.py" composer "$STATE/sessions")
B=$(python3 -I "$ROOT/scripts/parity-journals.py" dense "$STATE/sessions")

# ---- 1. a server on a scratch socket -----------------------------------

"$EV" serve --tailscale=false >"$W/server.log" 2>&1 &
SERVER_PID=$!
n=0
until curl -sf --unix-socket "$STATE/ev.sock" -H 'X-Ev-Client: desk-smoke' http://localhost/v1/info >/dev/null 2>&1; do
    n=$((n + 1))
    [ $n -lt 150 ] || fail "the scratch server did not start; see $W/server.log"
    sleep 0.2
done
log "1 ok: the scratch server answers on $STATE/ev.sock"

# ---- helpers -----------------------------------------------------------

# the viewer `ev open` started: the holder of this state's instance lock
viewer_pid() {
    local lock pid n=0
    while [ $n -lt 100 ]; do
        for lock in "$STATE"/viewer-*.lock; do
            [ -e "$lock" ] || continue
            pid=$(lsof -t "$lock" 2>/dev/null | head -1 || true)
            if [ -n "$pid" ]; then
                echo "$pid"
                return 0
            fi
        done
        n=$((n + 1))
        sleep 0.2
    done
    return 1
}

WID=
find_window() { # PID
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

quit_viewer() {
    local n=0
    osascript -e 'tell application "System Events"' \
        -e "set frontmost of (first process whose unix id is $VPID) to true" \
        -e 'delay 0.5' -e 'keystroke "q" using command down' -e 'end tell' >/dev/null
    while kill -0 "$VPID" 2>/dev/null && [ $n -lt 100 ]; do
        sleep 0.1
        n=$((n + 1))
    done
    kill -0 "$VPID" 2>/dev/null && fail "the viewer did not quit on Cmd-Q"
    VPID=
}

# the session keys in the tabs the viewer persisted, in order
tabs() {
    python3 -I - "$STATE/view-workbench/workbench.json" <<'PY'
import json, sys
try:
    wb = json.load(open(sys.argv[1]))
except (OSError, ValueError):
    sys.exit(0)
for column in wb["content"]["state"]["workbench"]["columns"]:
    for tab in column["tabs"]:
        if isinstance(tab, list):
            print(tab[1])
PY
}

wait_tab() { # ID SECONDS
    local n=0
    while [ $n -lt $(($2 * 5)) ]; do
        tabs | grep -qx "$1" && return 0
        n=$((n + 1))
        sleep 0.2
    done
    return 1
}

# ---- 2. launch as a user does ------------------------------------------

"$EV" open
VPID=$(viewer_pid) || fail "ev open started no viewer; see $STATE/logs/view.log"
find_window "$VPID" || fail "the viewer has no window"
sleep 3
screencapture -l "$WID" -o -x "$OUT/1-launch.png"
log "2 ok: ev open started pid $VPID; window $WID captured to $OUT/1-launch.png"

# ---- 3. ev desk session ID: a second launch ---------------------------

"$EV" desk session "$A"
wait_tab "$A" 15 || fail "ev desk session $A did not open a tab"
sleep 2
screencapture -l "$WID" -o -x "$OUT/2-open.png"
log "3 ok: ev desk session handed $A to the running viewer; its tab is recorded ($OUT/2-open.png)"
[ "$(viewer_pid)" = "$VPID" ] || fail "a second viewer started instead of the handoff"

# ---- 4. ev desk start DIR: create and open ----------------------------

created=$("$EV" desk start "$W/work/created")
echo "$created" >&2
CREATED=$(printf '%s\n' "$created" | awk '/^ev session /{print $3}')
[ -n "$CREATED" ] || fail "ev desk start DIR printed no session id"
if wait_tab "$CREATED" 30; then
    sleep 2
    screencapture -l "$WID" -o -x "$OUT/3-directory.png"
    log "4 ok: ev desk start DIR created $CREATED and its tab is recorded ($OUT/3-directory.png)"
else
    screencapture -l "$WID" -o -x "$OUT/3-directory.png"
    log "4 NOT OK: ev desk start DIR created $CREATED but no tab for it appeared within 30 s ($OUT/3-directory.png)"
    SESSION_TAB_MISSING=1
fi

# ---- 5. resume the created session and list sessions ------------------

listing_before=$("$EV" desk sessions)
resumed=$("$EV" desk start "$W/work/created" --resume "${CREATED:0:12}")
RESUMED=$(printf '%s\n' "$resumed" | awk '/^ev session /{print $3}')
[ "$RESUMED" = "$CREATED" ] || fail "ev desk start --resume returned $RESUMED rather than $CREATED"
listing=$("$EV" desk sessions)
echo "$listing" >&2
for id in "$A" "$B" "$CREATED"; do
    printf '%s\n' "$listing" | awk '{print $2}' | grep -qx "${id:0:12}" || fail "ev desk sessions does not list $id"
done
session_keys() { awk '{print $1, $2}' | sort; }
[ "$(session_keys <<<"$listing_before")" = "$(session_keys <<<"$listing")" ] ||
    fail "ev desk start --resume changed the session list"
log "5 ok: --resume returned $CREATED, and ev desk sessions lists the same three sessions"

# ---- 6. quit and relaunch ----------------------------------------------

before=$(tabs)
quit_viewer
log "6a ok: the viewer quit on Cmd-Q"
"$EV" open
VPID=$(viewer_pid) || fail "the relaunch started no viewer"
find_window "$VPID" || fail "the relaunched viewer has no window"
sleep 3
screencapture -l "$WID" -o -x "$OUT/4-relaunch.png"
quit_viewer
after=$(tabs)
[ -n "$before" ] || fail "no tabs were recorded before the quit"
[ "$before" = "$after" ] || fail "tabs before the quit and after the relaunch differ: [$before] [$after]"
log "6b ok: the relaunch restored the tabs ($(printf '%s\n' "$before" | wc -l | tr -d ' ')); capture $OUT/4-relaunch.png"

stop_pid "$SERVER_PID"
SERVER_PID=
if [ "${SESSION_TAB_MISSING-0}" = 1 ]; then
    fail "step 4: the directory session did not open as a tab"
fi
log "PASS"
