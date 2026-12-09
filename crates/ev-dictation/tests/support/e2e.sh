#!/bin/bash
# End-to-end checks against the real desktop: posts the dictation hotkey, feeds
# a spoken WAV instead of the microphone, and reads what TextEdit received.
#
# It takes over focus, opens scratch TextEdit documents (closed unsaved) and
# starts a scratch ev-view, so it needs Accessibility for the terminal, a
# network, and a codex login. Do not type while it runs. It is not part of
# `make test`; run it by hand with a built viewer:
#
#   cargo build -p ev-desk
#   crates/ev-dictation/tests/support/e2e.sh target/debug/ev-view
#
# Every case reads the capsule's own log line for its state, so a failure names
# the phase that broke.
#
# usage: tests/support/e2e.sh path/to/ev-view
set -u
viewer=${1:?usage: e2e.sh path/to/ev-view}
log=$HOME/Library/Logs/ev-dictation.log
work=$(mktemp -d)
speech=$work/speech.wav
pid=
trap 'kill "$pid" 2>/dev/null; wait "$pid" 2>/dev/null; rm -rf "$work"' EXIT

swiftc -o "$work/keys" "$(dirname "$0")/keys.swift" || exit 1
keys=$work/keys
say -o "$speech" --data-format=LEI16@24000 \
    "The quick brown fox jumps over the lazy dog. Then it takes a long nap in the warm afternoon sun."

failures=0
check() { # check <name> <condition...>
    local name=$1
    shift
    if "$@"; then echo "ok   $name"; else
        echo "FAIL $name"
        failures=$((failures + 1))
    fi
}
text() { osascript -e 'tell application "TextEdit" to get text of front document'; }
new_document() {
    osascript -e 'tell application "TextEdit" to activate' \
        -e 'tell application "TextEdit" to make new document' >/dev/null
    sleep 1
}
close_document() { osascript -e 'tell application "TextEdit" to close front document saving no'; }

# dictation is an opt-in setting, and only a save applies it. The scratch home
# keeps the run out of the real one.
mkdir -p "$work/home" "$work/state"
chmod 700 "$work/home"
printf '%s\n' '{"dictation": true}' >"$work/home/settings.json"
chmod 600 "$work/home/settings.json"

: >"$log"
EV_HOME=$work/home EV_STATE=$work/state EV_DICTATION_DEBUG=1 EV_DICTATION_INPUT="$speech" "$viewer" &
pid=$!
sleep 5

# live: text appears while holding, and ends as the full transcript.
new_document
"$keys" press
sleep 2
partial=$(text)
sleep 4.5
"$keys" release
sleep 4
final=$(text)
check "live preview typed while holding" test -n "$partial" -a ${#partial} -lt ${#final}
check "final transcript typed" grep -q "afternoon sun" <<<"$final"
check "capture cues logged" grep -q "dictation stopped" "$log"
close_document

# escape: erases only what the dictation typed.
new_document
osascript -e 'tell application "System Events" to keystroke "keep. "'
before=$(text)
"$keys" press
sleep 3
"$keys" escape
"$keys" release
sleep 2
check "escape restores prior text" test "$before" = "$(text)"
close_document

# focus: switching apps stops typing into either app.
new_document
"$keys" press
sleep 2
osascript -e 'tell application "Finder" to activate'
sleep 3
"$keys" release
sleep 2
check "focus change stops typing" test -z "$(grep "afternoon" <<<"$(text)")"
check "focus change reported" grep -q "focus moved" "$log"
close_document

# re-press: cancelling and pressing again starts a fresh session each time.
new_document
for _ in 1 2 3; do
    "$keys" press
    sleep 1
    "$keys" escape
    "$keys" release
    "$keys" press
    sleep 1
    "$keys" escape
    "$keys" release
    sleep 0.5
done
check "re-press never reports busy" test "$(grep -c "already active" "$log")" = 0
close_document

# composer: ev's own focused field receives the transcript, since ev-view hosts
# the tap. The window opens with its composer focused.
osascript -e 'tell application "System Events" to set frontmost of (first process whose unix id is '"$pid"') to true'
sleep 1
"$keys" press
sleep 2
"$keys" release
sleep 4
check "composer receives the transcript" grep -q "afternoon sun" <<<"$("$keys" focused-text)"

echo "$failures failed"
exit $((failures > 0))
