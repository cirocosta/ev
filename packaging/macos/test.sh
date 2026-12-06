#!/bin/sh
set -eu

pass() {
    echo "PASS $*"
}

reject() {
    local name="$1"
    shift
    if "$@" >"$work/stdout" 2>"$work/stderr"; then
        echo "FAIL $name: unexpectedly succeeded" >&2
        exit 1
    fi
    pass "$name"
}

test_plist() {
    local plist="$1"
    plutil -lint "$plist"
    [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$plist")" = ev-view ]
    [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$plist")" = dev.ev.view ]
    [ "$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$plist")" = 14.0 ]
    pass 'bundle plist identity, executable and minimum system version'
}

test_bundle_inputs() {
    reject 'invalid bundle version' env MACOS_VERSION=../bad packaging/macos/bundle.sh
    reject 'invalid bundle build' env MACOS_BUILD=1.2 packaging/macos/bundle.sh
    reject 'empty bundle version' env MACOS_VERSION= packaging/macos/bundle.sh
    reject 'multiline bundle version' env MACOS_VERSION="0.1.0
bad" packaging/macos/bundle.sh
}

# EV_TEST_MACOS_APP names a signed app, installed or from the archive.
test_built_app() {
    local app="$1" manifest bundle_dir cli
    test_plist "$app/Contents/Info.plist"
    [ -x "$app/Contents/MacOS/ev-view" ]
    [ ! -e "$app/Contents/MacOS/ev-launch" ]
    if [ -e "$app/Contents/Resources/ev-cli" ]; then
        cli=$(cat "$app/Contents/Resources/ev-cli")
    else
        cli="$app/Contents/MacOS/ev"
    fi
    [ -x "$cli" ]
    codesign --verify --deep --strict --verbose=2 "$app"
    for manifest in "$app"/Contents/MacOS/ev-workers/*/manifest.json; do
        [ -f "$manifest" ] || continue
        bundle_dir=${manifest%/manifest.json}
        cargo run --quiet --release -p ev-remote --bin ev-worker-bundle -- --verify \
            "$app/Contents/MacOS" "${bundle_dir##*/}"
    done
    pass 'signed app and any bundled immutable portable workers verify'
}

main() {
    local file root
    root=$(CDPATH= cd -- "${0%/*}/../.." && pwd)
    cd "$root"
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT HUP INT TERM
    for file in packaging/macos/*.sh; do sh -n "$file"; done
    pass 'shell syntax'
    test_plist packaging/macos/Info.plist
    test_bundle_inputs
    if [ -n "${EV_TEST_MACOS_APP-}" ]; then test_built_app "$EV_TEST_MACOS_APP"; fi
    echo 'PASS all local packaging tests (no GUI launch in this suite)'
}

main "$@"
