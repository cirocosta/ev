#!/usr/bin/env bash
# Paired captures of the old viewer (ev-view) and the new one (ev-desk) on
# the same session, from their real on-screen windows, for a visual parity
# review. The scenarios are in docs/ev-desk/captures/scenarios.toml; the
# output is a directory per scenario and system appearance, and index.md.
# Select Light or Dark in macOS before running; use separate output directories
# to keep both runs. Neither viewer's appearance is overridden.
#
#   scripts/parity-capture.sh --out DIR [--only ID]... [--skip-build]
#                             [--no-motion] [--keep]
#   scripts/parity-capture.sh --reference-only
#
# --reference-only builds (or reuses) the old viewer of the pin and exits.
#
# The OLD viewer is the one at the commit pinned in docs/ev-desk/reference,
# built once from `git archive` of that commit into
# ${EV_PARITY_REF:-target/parity-ref}/HASH/ with its own target directory
# (release profile, only the ev-view binary), and reused while the pin
# is unchanged; a new pin builds a new directory. The NEW viewer is built
# from the working tree.
#
# macOS only; the terminal needs Screen Recording (for screencapture) and
# Accessibility (to resize windows and to post input).
#
# THIS MOVES THE REAL POINTER AND TYPES INTO THE ACTIVE APPLICATION.
# Before each capture the pointer is parked in the bottom-right corner of
# the main display, over neither viewer window (a resting pointer made a
# hover chip appear in one capture); a scenario with `steps` clicks, types
# or hovers through scripts/parity-input.swift, which posts to the HID
# event tap with the viewer active (events posted to a process id never
# reach the window). The pointer returns to where it was when the run
# ends. Leave the machine alone while it runs. Everything runs against a scratch
# server in /tmp/ev-pairs-PID: its own EV_STATE, EV_HOME, CODEX_HOME and
# HOME, so neither viewer can reach a personal server or hand its launch
# to a running viewer (the instance identity holds the socket path).
# Nothing but a viewer's own window is captured, by window id.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
MANIFEST=$ROOT/docs/ev-desk/captures/scenarios.toml
TARGET=${CARGO_TARGET_DIR:-$ROOT/target}
BIN=$TARGET/release
REFERENCE=$(tr -d '[:space:]' <"$ROOT/docs/ev-desk/reference")
REF_DIR=${EV_PARITY_REF:-$ROOT/target/parity-ref}/$REFERENCE
OLD_BIN=$REF_DIR/target/release/ev-view
W=${EV_PAIRS_WORK:-/tmp/ev-pairs-$$}
STATE=$W/state
TOOLS=$W/parity-tools
INPUT=$W/parity-input
POINTER=
OUT=
SKIP_BUILD=0
REFERENCE_ONLY=0
MOTION=1
KEEP=0
ONLY=()
FAILED=0

usage() {
    echo "usage: scripts/parity-capture.sh --out DIR [--only ID]... [--skip-build] [--no-motion] [--keep]" >&2
    exit 2
}

while [ $# -gt 0 ]; do
    case $1 in
    --out)
        [ $# -ge 2 ] || usage
        OUT=$2
        shift 2
        ;;
    --only)
        [ $# -ge 2 ] || usage
        ONLY+=("$2")
        shift 2
        ;;
    --reference-only)
        REFERENCE_ONLY=1
        shift
        ;;
    --skip-build)
        SKIP_BUILD=1
        shift
        ;;
    --no-motion)
        MOTION=0
        shift
        ;;
    --keep)
        KEEP=1
        shift
        ;;
    *) usage ;;
    esac
done
[ -n "$OUT" ] || [ "$REFERENCE_ONLY" = 1 ] || usage
[ "$(uname)" = Darwin ] || {
    echo "parity-capture: macOS only" >&2
    exit 2
}

VPID=
SERVER_PID=
MOCK_PID=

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
    if [ -n "$POINTER" ]; then "$INPUT" warp $POINTER 2>/dev/null || true; fi
    stop_pid "$VPID"
    stop_pid "$SERVER_PID"
    stop_pid "$MOCK_PID"
    if [ "$KEEP" = 0 ]; then rm -rf "$W"; else echo "scratch kept: $W" >&2; fi
}
trap cleanup EXIT
trap 'exit 130' INT TERM

log() { echo "parity-capture: $*" >&2; }

system_theme() {
    if [ "$(defaults read -g AppleInterfaceStyle 2>/dev/null || true)" = Dark ]; then
        echo dark
    else
        echo light
    fi
}

api() { curl -sf --unix-socket "$STATE/ev.sock" -H 'X-Ev-Client: parity-capture' "$@"; }

# ---- build -------------------------------------------------------------

# the old viewer from the pinned commit: an export of the commit, not a
# worktree, so there is nothing to prune. The stamp is written last, so
# an interrupted export or build is redone, not trusted.
build_reference() {
    local stamp=$REF_DIR/.built
    if [ -x "$OLD_BIN" ] && [ "$(cat "$stamp" 2>/dev/null)" = "$REFERENCE" ]; then
        log "reference $REFERENCE reused: $REF_DIR (old viewer $OLD_BIN)"
        return 0
    fi
    git -C "$ROOT" cat-file -e "$REFERENCE^{commit}" 2>/dev/null || {
        log "the pinned commit $REFERENCE is not in this repository; fetch it"
        return 1
    }
    rm -rf "$REF_DIR"
    mkdir -p "$REF_DIR"
    git -C "$ROOT" archive "$REFERENCE" | tar -x -C "$REF_DIR"
    log "reference $REFERENCE exported to $REF_DIR; building ev-view (release)"
    (cd "$REF_DIR" && CARGO_TARGET_DIR=$REF_DIR/target cargo build --release -p ev-view >&2)
    [ -x "$OLD_BIN" ] || {
        log "the reference build produced no $OLD_BIN"
        return 1
    }
    printf '%s\n' "$REFERENCE" >"$stamp"
    log "reference $REFERENCE built: $OLD_BIN"
}

if [ "$REFERENCE_ONLY" = 1 ]; then
    build_reference
    exit $?
fi
mkdir -p "$W" "$OUT"
chmod 700 "$W"
if [ "$SKIP_BUILD" = 0 ]; then
    build_reference || exit 1
    log "building ev and the new ev-view (crate ev-desk, release) from the working tree into $TARGET"
    (cd "$ROOT" && cargo build --release -p ev-cli -p ev-desk >&2)
fi
for b in "$BIN/ev" "$BIN/ev-view" "$OLD_BIN"; do
    [ -x "$b" ] || {
        log "missing $b"
        exit 1
    }
done
swiftc -O "$ROOT/scripts/parity-capture.swift" -o "$TOOLS" 2>&1 | grep -v '^$' >&2 || true
[ -x "$TOOLS" ] || {
    log "cannot build the swift helper"
    exit 1
}
swiftc -O "$ROOT/scripts/parity-input.swift" -o "$INPUT" 2>&1 | grep -v '^$' >&2 || true
[ -x "$INPUT" ] || {
    log "cannot build the input helper"
    exit 1
}
POINTER=$("$INPUT" where)

# ---- manifest ----------------------------------------------------------

# one tab-separated line a scenario, "-" for an empty field, and one "M"
# line for the motion settings
manifest() {
    python3 -I - "$MANIFEST" <<'PY'
import sys
import tomllib

with open(sys.argv[1], "rb") as f:
    m = tomllib.load(f)
d = m.get("defaults", {})


def cell(v):
    return str(v) if v not in (None, "") else "-"


mo = m.get("motion", {})
print("\t".join(["M"] + [cell(mo.get(k)) for k in
      ("fps", "skip", "seconds", "resize", "resize_at")]))
for s in m["scenario"]:
    journal = s.get("journal", "")
    opened = s.get("open", "session" if journal else "none")
    themes = ",".join(s.get("themes", d.get("themes", ["light", "dark"])))
    print("\t".join(["S", cell(s["id"]), cell(s["title"]), cell(journal), opened,
          cell(s.get("size", d.get("size", "1440x900"))), themes,
          cell(s.get("after")), cell(s.get("manual")),
          cell("|".join(s.get("steps_old", []))),
          cell("|".join(s.get("steps_new", []))), cell(s.get("pose"))]))
PY
}

journal_id() {
    python3 -I -c 'import json,sys; print(json.loads(open(sys.argv[1]).readline())["session"]["id"])' "$1"
}

# ---- scratch server ----------------------------------------------------

setup_state() {
    mkdir -p "$STATE/sessions" "$W/home-server" "$W/codex" "$W/work/atlas"
    chmod 700 "$STATE" "$STATE/sessions" "$W/home-server" "$W/codex"
    printf '%s\n' '{"tailscale": false}' >"$W/home-server/settings.json"
    chmod 600 "$W/home-server/settings.json"
    mkdir -p "$W/hh-server"
}

install_journal() { # SOURCE -> prints the session id
    local source=$1 file
    case $source in
    gen:*)
        python3 -I "$ROOT/scripts/parity-journals.py" "${source#gen:}" "$STATE/sessions"
        return
        ;;
    fixture:*)
        file=$ROOT/${source#fixture:}
        ;;
    *)
        return 1
        ;;
    esac
    local id
    id=$(journal_id "$file")
    cp "$file" "$STATE/sessions/$id.jsonl"
    chmod 600 "$STATE/sessions/$id.jsonl"
    echo "$id"
}

start_server() {
    EV_STATE=$STATE EV_HOME=$W/home-server CODEX_HOME=$W/codex HOME=$W/hh-server \
        "$BIN/ev" serve --tailscale=false >>"$W/server.log" 2>&1 &
    SERVER_PID=$!
    local n=0
    until api http://localhost/v1/info >/dev/null 2>&1; do
        n=$((n + 1))
        [ $n -lt 150 ] || {
            log "the scratch server did not start; see $W/server.log"
            exit 1
        }
        sleep 0.2
    done
}

stop_server() {
    stop_pid "$SERVER_PID"
    SERVER_PID=
}

start_mock() {
    python3 -I "$ROOT/scripts/parity-mock-chat.py" "$W/mock.port" >/dev/null 2>&1 &
    MOCK_PID=$!
    local n=0
    until [ -s "$W/mock.port" ]; do
        n=$((n + 1))
        [ $n -lt 50 ] || exit 1
        sleep 0.1
    done
}

configure_provider() {
    local port revision
    port=$(cat "$W/mock.port")
    api http://localhost/v1/providers/settings |
        python3 -I -c '
import json, sys
s = json.load(sys.stdin)
cfg = s["config"]
cfg["connections"].append({"id": "local", "name": "Local", "adapter": "chat",
    "base_url": "http://127.0.0.1:" + sys.argv[1] + "/v1", "models": ["mock"]})
print(json.dumps({"revision": s["revision"], "config": cfg}))' "$port" |
        api -X PUT --data @- http://localhost/v1/providers/settings >/dev/null
    revision=$(api http://localhost/v1/providers/settings |
        python3 -I -c 'import json,sys; print(json.load(sys.stdin)["revision"])')
    printf '{"revision":"%s","source":"key","key":"unused"}' "$revision" |
        api -X PUT --data @- http://localhost/v1/providers/local/credentials >/dev/null
}

# a session on the scripted provider that stops at a decision
live_session() { # KIND (approval|question) -> prints the session id
    local kind=$1 id prompt n=0
    id=$(openssl rand -hex 16)
    case $kind in
    approval) prompt="Clean up the staging stack, then rerun the race tests for the ledger package." ;;
    question) prompt="Before you change anything, ask me which retry policy the import job should keep." ;;
    esac
    api -d "{\"id\":\"$id\",\"cwd\":\"$W/work/atlas\",\"permissions\":\"ask\",\"provider\":\"local\",\"model\":\"mock\"}" \
        http://localhost/v1/sessions >/dev/null
    api -d '{"type":"control.claim"}' "http://localhost/v1/sessions/$id/commands" >/dev/null
    api -d "{\"type\":\"input.submit\",\"id\":\"$(openssl rand -hex 16)\",\"mode\":\"queue\",\"text\":\"$prompt\"}" \
        "http://localhost/v1/sessions/$id/commands" >/dev/null
    until api "http://localhost/v1/sessions/$id" | grep -q "\"$kind\":{"; do
        n=$((n + 1))
        [ $n -lt 100 ] || {
            log "the $kind session did not reach its decision"
            return 1
        }
        sleep 0.2
    done
    echo "$id"
}

# ---- windows -----------------------------------------------------------

WID=
WW=
WH=

# the largest window of the process: sets WID, WW, WH
find_window() { # PID
    local line n=0
    while [ $n -lt 80 ]; do
        line=$("$TOOLS" windows "$1" | sort -k2,2n | tail -1)
        if [ -n "$line" ]; then
            read -r WID WW WH <<<"$line"
            return 0
        fi
        n=$((n + 1))
        sleep 0.25
    done
    return 1
}

fit_window() { # PID WIDTHxHEIGHT: resizes through accessibility when needed
    local want_w=${2%x*} want_h=${2#*x} n=0
    find_window "$1" || return 1
    [ "$WW" = "$want_w" ] && [ "$WH" = "$want_h" ] && return 0
    "$TOOLS" resize "$1" "$want_w" "$want_h"
    while [ $n -lt 40 ]; do
        sleep 0.25
        find_window "$1" || return 1
        [ "$WW" = "$want_w" ] && [ "$WH" = "$want_h" ] && return 0
        n=$((n + 1))
    done
    log "window of $1 is ${WW}x${WH}, not $2"
    return 1
}

# capture until two captures a second apart are identical (a caret or an
# animation that never settles keeps the last one)
capture_stable() { # FILE
    local f=$1 i=0
    sleep 3
    screencapture -l "$WID" -o -x "$f"
    while [ $i -lt 12 ]; do
        sleep 1
        screencapture -l "$WID" -o -x "$f.next"
        if cmp -s "$f" "$f.next"; then
            rm -f "$f.next"
            return 0
        fi
        mv "$f.next" "$f"
        i=$((i + 1))
    done
    log "$f did not settle; kept the last capture"
}

# ---- viewers -----------------------------------------------------------

# starts a viewer with its own HOME, EV_HOME and records, on the scratch
# server: sets VPID
launch_viewer() { # OLD|NEW SIZE ARGS...
    local which=$1 size=$2 vh binary pose=
    # the pose is the new viewer's: the old one is captured as it is
    [ "$which" = new ] && [ "${POSE:--}" != - ] && pose=$POSE
    shift 2
    rm -rf "$STATE"/view-* "$STATE"/viewer-*
    vh=$W/home-$which
    rm -rf "$vh"
    mkdir -p "$vh/ev" "$vh/h"
    chmod 700 "$vh" "$vh/ev"
    printf '%s\n' '{"tailscale": false, "notification_sounds": false, "dictation": false}' >"$vh/ev/settings.json"
    chmod 600 "$vh/ev/settings.json"
    case $which in
    old) binary=$OLD_BIN ;;
    new) binary=$BIN/ev-view ;;
    esac
    EV_STATE=$STATE EV_HOME=$vh/ev CODEX_HOME=$W/codex HOME=$vh/h \
        EV_DESK_WINDOW=$size EV_DESK_POSE=$pose \
        "$binary" "$@" >"$W/$which.log" 2>&1 &
    VPID=$!
}

quit_viewer() {
    stop_pid "$VPID"
    VPID=
}

# runs the steps of a scenario against the viewer VPID: "click X Y [N]",
# "type TEXT" (a backslash n is Return), "key NAME", "hover X Y" and
# "wait SECONDS", with X Y in points from the top-left of the window
# (title bar included, as in the capture)
run_steps() { # STEPS (separated by |)
    local step verb rest
    [ -n "$1" ] || return 0
    while IFS= read -r step; do
        verb=${step%% *}
        rest=${step#"$verb"}
        rest=${rest# }
        case $verb in
        click) "$INPUT" click "$VPID" $rest ;;
        hover) "$INPUT" hover "$VPID" $rest ;;
        key) "$INPUT" key "$VPID" "$rest" ;;
        type) "$INPUT" type "$VPID" "$rest" ;;
        wait) sleep "$rest" ;;
        *)
            log "unknown step: $step"
            return 1
            ;;
        esac
        sleep 0.4
    done <<<"${1//|/$'\n'}"
}

# one capture of one viewer: FILE
capture_viewer() { # OLD|NEW SIZE AFTER FILE ARGS...
    local which=$1 size=$2 after=$3 file=$4 steps=
    case $which in old) steps=$STEPS_OLD ;; new) steps=$STEPS_NEW ;; esac
    shift 4
    if [ -n "$CUR_SID" ] && [ -f "$W/pristine/$CUR_SID.jsonl" ]; then
        # the other viewer's typed turns are not part of this capture
        stop_server
        cp "$W/pristine/$CUR_SID.jsonl" "$STATE/sessions/$CUR_SID.jsonl"
        start_server
    fi
    launch_viewer "$which" "$size" "$@"
    if ! fit_window "$VPID" "$size"; then
        log "$which: no window of $size; see $W/$which.log"
        quit_viewer
        return 1
    fi
    if [ "$after" = disconnect ]; then
        sleep 4
        stop_server
        sleep 3
    fi
    "$INPUT" park
    run_steps "${steps#-}" || log "$which: steps failed"
    capture_stable "$file"
    quit_viewer
    if [ "$after" = disconnect ]; then start_server; fi
}

# ---- index -------------------------------------------------------------

REV=$(git -C "$ROOT" rev-parse HEAD)
if [ -n "$(git -C "$ROOT" status --porcelain --untracked-files=no -- crates scripts Cargo.toml Cargo.lock)" ]; then
    REV="$REV (working tree modified)"
fi
INDEX_BODY=$W/index-body.md
: >"$INDEX_BODY"

selected() { # ID
    [ ${#ONLY[@]} -eq 0 ] && return 0
    local x
    for x in "${ONLY[@]}"; do [ "$x" = "$1" ] && return 0; done
    return 1
}

# ---- run ---------------------------------------------------------------

setup_state
declare -A SESSION
M_FPS= M_SKIP= M_SECONDS= M_RESIZE= M_RESIZE_AT=
STEPS_OLD= STEPS_NEW= CUR_SID=
ROWS=$W/rows.tsv
manifest >"$ROWS"

# journals first: the server lists what it finds when it starts
while IFS=$'\t' read -r kind id title journal opened size themes after manual steps_old steps_new pose; do
    [ "$kind" = S ] || continue
    selected "$id" || continue
    case $journal in
    gen:* | fixture:*)
        SESSION[$id]=$(install_journal "$journal")
        # a scenario that types sends turns to the server, which append
        # to the journal: keep a pristine copy for each capture to start from
        if [ "$steps_old$steps_new" != -- ]; then
            mkdir -p "$W/pristine"
            cp "$STATE/sessions/${SESSION[$id]}.jsonl" "$W/pristine/"
        fi
        ;;
    esac
done <"$ROWS"

start_server
need_live=0
while IFS=$'\t' read -r kind id title journal rest; do
    [ "$kind" = S ] || continue
    selected "$id" || continue
    case $journal in live:*) need_live=1 ;; esac
done <"$ROWS"
if [ $need_live = 1 ]; then
    start_mock
    configure_provider
    while IFS=$'\t' read -r kind id title journal rest; do
        [ "$kind" = S ] || continue
        selected "$id" || continue
        case $journal in live:*) SESSION[$id]=$(live_session "${journal#live:}") ;; esac
    done <"$ROWS"
fi

APPEARANCE=$(system_theme)
while IFS=$'\t' read -r kind id title journal opened size themes after manual steps_old steps_new pose; do
    if [ "$kind" = M ]; then
        M_FPS=$id M_SKIP=$title M_SECONDS=$journal M_RESIZE=$opened M_RESIZE_AT=$size
        continue
    fi
    selected "$id" || continue
    STEPS_OLD=$steps_old STEPS_NEW=$steps_new
    {
        echo
        echo "## $title"
        echo
        echo "- scenario: \`$id\`"
    } >>"$INDEX_BODY"
    if [ "$manual" != - ]; then
        {
            echo "- status: manual (no scripted steps for this scenario)"
            echo "- steps: $manual"
        } >>"$INDEX_BODY"
        continue
    fi
    sid=${SESSION[$id]:-}
    CUR_SID=$sid
    POSE=$pose
    case $opened in
    session) args=(open "$sid") ;;
    missing)
        sid=ffffffffffffffffffffffffffffffff
        args=(open "$sid")
        ;;
    *) args=() ;;
    esac
    case $journal in
    "-") src="none" ;;
    live:*) src="live session on the scripted provider ($journal)" ;;
    *) src="\`${journal#*:}\` ($journal)" ;;
    esac
    {
        echo "- journal: $src"
        [ "$pose" = - ] || echo "- new viewer pose: \`$pose\` (the old viewer is captured as it is)"
        echo "- session: \`${sid:-none}\`"
        echo "- window: $size points, scale 2 (captured $((${size%x*} * 2))x$((${size#*x} * 2)) pixels)"
        echo "- old viewer commit: \`$REFERENCE\` (ev-view, from docs/ev-desk/reference)"
        echo "- new viewer commit: \`$REV\` (ev-view from crate ev-desk, built from this checkout)"
    } >>"$INDEX_BODY"
    for theme in "$APPEARANCE"; do
        case ,$themes, in
        *,$theme,*) ;;
        *)
            echo "- $theme: not requested by this scenario" >>"$INDEX_BODY"
            continue
            ;;
        esac
        if [ "$(system_theme)" != "$theme" ]; then
            log "system appearance changed; rerun with Light or Dark selected"
            exit 1
        fi
        dir=$OUT/$id/$theme
        mkdir -p "$dir"
        status=captured
        {
            capture_viewer old "$size" "${after/#-/}" "$dir/old.png" ${args[@]+"${args[@]}"} &&
                capture_viewer new "$size" "${after/#-/}" "$dir/new.png" ${args[@]+"${args[@]}"}
        } || status="FAILED: a viewer did not draw its window"
        if [ "$status" = captured ] && [ "$(system_theme)" != "$theme" ]; then
            status="FAILED: system appearance changed during capture"
        fi
        if [ "$status" = captured ]; then
            od=$("$TOOLS" size "$dir/old.png")
            nd=$("$TOOLS" size "$dir/new.png")
            if [ "$od" != "$nd" ]; then
                status="FAILED: window sizes differ (old $od, new $nd pixels)"
            else
                "$TOOLS" pair "$dir/old.png" "$dir/new.png" "$dir/pair.png" \
                    "OLD ev-view (pinned) - $id - $theme" "NEW ev-view (ev-desk) - $id - $theme"
            fi
        fi
        [ "$status" = captured ] || FAILED=1
        {
            echo "- $theme: $status"
            if [ "$status" = captured ]; then
                echo "  - images: \`$id/$theme/old.png\`, \`$id/$theme/new.png\`, \`$id/$theme/pair.png\` (${nd// / x } pixels each)"
            fi
        } >>"$INDEX_BODY"
        log "$id $theme: $status"
    done
done <"$ROWS"

stop_server
stop_pid "$MOCK_PID"
MOCK_PID=

# ---- motion (the new viewer only) --------------------------------------

MOTION_NOTE="not run"
if [ "$MOTION" = 1 ] && [ ${#ONLY[@]} -eq 0 ]; then
    frames=$W/motion
    rm -rf "$frames"
    mkdir -p "$frames"
    launch_viewer new 1440x900 showcase --auto
    if find_window "$VPID"; then
        sleep "$M_SKIP"
        find_window "$VPID" || true
        (
            sleep "$M_RESIZE_AT"
            "$TOOLS" resize "$VPID" "${M_RESIZE%x*}" "${M_RESIZE#*x}"
            sleep 2
            "$TOOLS" resize "$VPID" "$WW" "$WH"
        ) &
        resizer=$!
        rate=$("$TOOLS" burst "$WID" "$M_FPS" "$M_SECONDS" "$frames")
        wait "$resizer" || true
        quit_viewer
        mkdir -p "$OUT/motion"
        "$TOOLS" movie "$OUT/motion/new.mov" "${rate%.*}" "$frames"/*.png
        bytes=$(stat -f %z "$OUT/motion/new.mov")
        count=$(ls "$frames" | wc -l | tr -d ' ')
        MOTION_NOTE="\`motion/new.mov\`: $count frames of the new viewer (\`ev-view showcase --auto\`) captured by window id at $rate frames per second (asked for $M_FPS), $M_SECONDS s from ${M_SKIP} s after the window appeared, a resize to $M_RESIZE at ${M_RESIZE_AT} s and back; $bytes bytes"
        if [ "$bytes" -gt 8388608 ]; then
            MOTION_NOTE="$MOTION_NOTE (FAILED: over 8 MiB)"
            FAILED=1
        fi
    else
        quit_viewer
        MOTION_NOTE="FAILED: the showcase window did not open"
        FAILED=1
    fi
fi

# ---- index.md ----------------------------------------------------------

{
    echo "# Paired captures: ev-view (old) and ev-desk (new)"
    echo
    echo "Generated by \`scripts/parity-capture.sh\` from \`docs/ev-desk/captures/scenarios.toml\`."
    echo "Each image is one viewer window, captured by window id with \`screencapture -l\`."
    echo "System appearance: $APPEARANCE. Neither viewer's appearance was overridden."
    echo "Both viewers ran on a scratch server and state. Old viewer: the pinned reference commit \`$REFERENCE\`. New viewer: \`$REV\`."
    echo
    echo "Motion: $MOTION_NOTE"
    cat "$INDEX_BODY"
    if [ -f "$OUT/differences.md" ]; then
        echo
        cat "$OUT/differences.md"
    fi
} >"$OUT/index.md.new"
mv "$OUT/index.md.new" "$OUT/index.md"
log "wrote $OUT/index.md"
exit $FAILED
