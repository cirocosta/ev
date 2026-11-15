#!/usr/bin/env bash
# Old viewer -> new viewer -> old viewer on one state directory, to prove
# that switching a checkout to the new viewer does not strand the state the
# viewer of `main` reads. Everything is in a scratch directory under /tmp: a
# scratch server from this checkout, its own EV_STATE, EV_HOME, CODEX_HOME
# and HOME. No server or state of yours is touched.
#
#   scripts/desk-state-roundtrip.sh [--skip-build] [--keep]
#
# A: the OLD viewer (the pinned commit of docs/ev-desk/reference, built by
#    scripts/parity-capture.sh --reference-only) opens two sessions in tabs,
#    leaves a draft, and quits with Cmd-Q.
# B: the NEW viewer (this checkout) restores that, opens a third session,
#    and quits.
# C: the OLD viewer starts again on the result and quits.
# Every view-* file is snapshotted after each phase and compared as JSON:
# a path that vanished, changed or appeared is listed with its class. The
# run fails when the new viewer drops or alters what the old one wrote
# (anything outside the lists in classify below), when the old viewer
# prints an error or fails to restore the tabs and the draft after B.
#
# macOS only. Cmd-Q reaches each viewer through System Events, so the
# terminal needs Accessibility; the script moves no pointer and types into
# the old viewer's composer once, by posting to the HID tap with the viewer
# active (scripts/parity-input.swift). Leave the machine alone while it runs.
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

REFERENCE=$(tr -d '[:space:]' <"$ROOT/docs/ev-desk/reference")
OLD=${EV_PARITY_REF:-$ROOT/target/parity-ref}/$REFERENCE/target/release/ev-view
NEW=$TARGET/release/ev-view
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
    "$ROOT/scripts/parity-capture.sh" --reference-only
    (cd "$ROOT" && cargo build --release -p ev-cli -p ev-desk >&2)
fi
for b in "$OLD" "$NEW" "$EV"; do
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

# ---- A: the old viewer writes real state -------------------------------

log "A: the old viewer ($REFERENCE) opens two tabs and leaves a draft"
launch old-a "$OLD"
"$OLD" open "$A" # a second launch: handed to the running viewer
sleep 2
"$OLD" open "$B"
sleep 2
screencapture -l "$WID" -o -x "$W/a.png"
# the composer of the active tab, at the 1440x900 default window
"$W/input" click "$VPID" 716 820
"$W/input" type "$VPID" "A draft the old viewer wrote before the new one ran."
sleep 3
screencapture -l "$WID" -o -x "$W/a-draft.png"
quit_viewer
snapshot a

# ---- B: the new viewer restores it, changes it -------------------------

log "B: the new viewer restores A and opens a third session"
launch new-b "$NEW"
sleep 3
screencapture -l "$WID" -o -x "$W/b-restored.png"
"$NEW" open "$C"
sleep 4
screencapture -l "$WID" -o -x "$W/b-opened.png"
quit_viewer
snapshot b

# ---- C: the old viewer again --------------------------------------------

log "C: the old viewer starts on what B left"
launch old-c "$OLD"
sleep 4
screencapture -l "$WID" -o -x "$W/c.png"
quit_viewer
snapshot c

stop_pid "$SERVER_PID"
SERVER_PID=

# ---- compare -----------------------------------------------------------

FAILED=0
python3 -I - "$W" "$A" "$B" "$C" <<'PY' || FAILED=1
import json
import pathlib
import sys

work = pathlib.Path(sys.argv[1])
a_id, b_id, c_id = sys.argv[2:5]
snap = work / "snap"
failures = []


def files(phase):
    root = snap / phase
    return {p.relative_to(root).as_posix(): p for p in sorted(root.rglob("*")) if p.is_file()}


def load(path):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return None


def walk(old, new, at, out):
    if isinstance(old, dict) and isinstance(new, dict):
        for key in sorted(set(old) | set(new)):
            if key not in new:
                out.append(("dropped", f"{at}/{key}", json.dumps(old[key])[:70], ""))
            elif key not in old:
                out.append(("added", f"{at}/{key}", "", json.dumps(new[key])[:70]))
            else:
                walk(old[key], new[key], f"{at}/{key}", out)
    elif isinstance(old, list) and isinstance(new, list) and len(old) == len(new):
        for i, (x, y) in enumerate(zip(old, new)):
            walk(x, y, f"{at}[{i}]", out)
    elif old != new:
        out.append(("changed", at, json.dumps(old)[:70], json.dumps(new)[:70]))


def compare(before, after):
    rows = []
    fb, fa = files(before), files(after)
    for name in sorted(set(fb) | set(fa)):
        if name.startswith("logs/"):
            continue
        if name not in fa:
            rows.append((name, "file dropped", "", "", ""))
        elif name not in fb:
            rows.append((name, "file added", "", "", ""))
        else:
            diffs = []
            walk(load(fb[name]), load(fa[name]), "", diffs)
            rows.extend((name, *d) for d in diffs)
    return rows


# what the new viewer is allowed to change in the old schema, and to add
ALLOWED_ADDED = {
    # its own per-session folds and anchors, under its own key
    ("view-workbench/workbench.json", "/content/state/sessions"),
    # the layout record it writes at start (the old viewer writes it on change)
    ("view-layout.json", "file added"),
}
for label, (b, a) in {"A to B (old, then new)": ("a", "b"), "B to C (new, then old)": ("b", "c")}.items():
    print(f"\n== {label}")
    rows = compare(b, a)
    for name, kind, path, old, new in rows:
        print(f"  {name}: {kind} {path} {old} -> {new}")
    if label.startswith("A"):
        for name, kind, path, old, new in rows:
            if kind == "file added" and (name, "file added") in ALLOWED_ADDED:
                continue
            if kind == "added" and (name, path) in ALLOWED_ADDED:
                continue
            # the seen marks and the tabs change as the viewer is used
            if name == "view-seen.json" and path.startswith("/sessions/"):
                continue
            # opening a tab changes the tab list and what is active and focused
            if name == "view-workbench/workbench.json" and path.startswith(
                (
                    "/content/state/workbench/columns[0]/tabs",
                    "/content/state/workbench/columns[0]/active",
                    "/content/state/workbench/focused",
                )
            ):
                continue
            if name == "view-workbench/workbench.json" and path.startswith("/content/state/surfaces"):
                continue
            failures.append(f"A to B: {name} {kind} {path}")

# what the old viewer restored in C must be what A and B left
def tabs(phase):
    wb = load(snap / phase / "view-workbench" / "workbench.json")
    cols = wb["content"]["state"]["workbench"]["columns"]
    return [t[1] for c in cols for t in c["tabs"] if isinstance(t, list)]

def drafts(phase):
    wb = load(snap / phase / "view-workbench" / "workbench.json")
    return wb["content"].get("drafts", {})

print("\n== tabs and drafts")
for phase in "abc":
    print(f"  {phase}: tabs {[t[:8] for t in tabs(phase)]}; drafts {json.dumps(drafts(phase))[:90]}")
if tabs("a")[:2] != [a_id, b_id] and set(tabs("a")) != {a_id, b_id}:
    failures.append("A: the old viewer did not write both tabs")
if not set(tabs("a")) <= set(tabs("b")):
    failures.append("B: the new viewer dropped a tab the old one wrote")
if c_id not in tabs("b"):
    failures.append("B: the new viewer's third tab was not written")
if set(tabs("b")) != set(tabs("c")):
    failures.append("C: the old viewer did not keep the tabs the new viewer wrote")
if not drafts("a"):
    failures.append("A: the old viewer wrote no draft (the click or typing missed the composer)")
for phase in "bc":
    if drafts(phase) != drafts("a"):
        failures.append(f"{phase.upper()}: the draft the old viewer wrote changed")
placement = snap / "c" / "view-placement.json"
if (snap / "a" / "view-placement.json").read_text() != (placement.read_text() if placement.exists() else None):
    failures.append("view-placement.json was changed")

print()
for line in failures:
    print("FAIL:", line)
sys.exit(1 if failures else 0)
PY

for log in old-a old-c; do
    if grep -Eiq 'error|panic|cannot|invalid|parse' "$W/$log.log"; then
        log "FAIL: $log printed an error:"
        cat "$W/$log.log" >&2
        FAILED=1
    fi
done
if [ -s "$STATE/logs/view.log" ] && grep -q . "$STATE/logs/view.log"; then
    log "FAIL: a panic log was written:"
    cat "$STATE/logs/view.log" >&2
    FAILED=1
fi
mkdir -p "${EV_ROUNDTRIP_OUT:-$TARGET/desk-roundtrip}"
cp "$W"/*.png "${EV_ROUNDTRIP_OUT:-$TARGET/desk-roundtrip}/" 2>/dev/null || true
log "captures: ${EV_ROUNDTRIP_OUT:-$TARGET/desk-roundtrip}"
if [ $FAILED = 0 ]; then log "PASS"; else log "FAILED"; fi
exit $FAILED
