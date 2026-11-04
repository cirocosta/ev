#!/bin/sh
# run only in a disposable Linux desktop/container; never uses the user's display.
set -eu

cleanup() {
    if [ -n "$openbox_pid" ]; then kill "$openbox_pid" 2>/dev/null || true; fi
    kill "$xvfb_pid" 2>/dev/null || true
}

wait_for_display() {
    local attempt=0
    until xdpyinfo >/dev/null 2>&1; do
        attempt=$((attempt + 1))
        [ "$attempt" -lt 100 ] || exit 1
        sleep 0.05
    done
    kill -0 "$xvfb_pid"
}

main() {
    local toolkit
    if [ "${1-}" != --session ]; then
        exec dbus-run-session -- sh "$0" --session
    fi
    export DISPLAY=:93 XDG_SESSION_TYPE=x11 NO_AT_BRIDGE=0
    export GTK_MODULES=atk-bridge QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1 QT_ACCESSIBILITY=1
    export EV_COMPUTER_HELPER="${CARGO_TARGET_DIR:-target}/debug/ev"
    Xvfb "$DISPLAY" -screen 0 1280x1024x24 -nolisten tcp &
    xvfb_pid=$!
    openbox_pid=
    trap cleanup EXIT HUP INT TERM
    wait_for_display
    export EV_COMPUTER_OWNED_X11=1
    cargo test -p ev-computer --lib lock_keys_enable_for_owned_workflow -- --ignored --nocapture --test-threads=1
    openbox >/dev/null 2>&1 &
    openbox_pid=$!
    for toolkit in gtk qt; do
        export EV_COMPUTER_FIXTURE="$toolkit"
        export EV_COMPUTER_LIVE_ARTIFACTS="${EV_COMPUTER_LINUX_ARTIFACTS:-/tmp/ev-computer-live}/$toolkit"
        cargo test -p ev-tools --test live_computer -- --ignored --nocapture --test-threads=1
    done
}

main "$@"
