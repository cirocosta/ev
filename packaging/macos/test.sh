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
    plutil -lint packaging/macos/Info.plist
    [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' packaging/macos/Info.plist)" = ev-launch ]
    [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' packaging/macos/Info.plist)" = dev.ev.view ]
    [ "$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' packaging/macos/Info.plist)" = 14.0 ]
    pass 'bundle plist identity, executable and minimum system version'
}

test_launcher() {
    local macos="$work/app with spaces/Contents/MacOS" status=0
    mkdir -p "$macos"
    cp packaging/macos/ev-launch "$macos/"
    cat >"$macos/ev" <<'STUB'
#!/bin/sh
printf '%s\n' "$@"
printf '%s\n' "${EV_LOGIN_PATH-unset}" >"$0.login-path"
exit 37
STUB
    chmod +x "$macos/ev"
    PATH=/nonexistent "$macos/ev-launch" 'a b' '--flag' >"$work/args" || status=$?
    [ "$status" = 37 ]
    printf '%s\n' view --exec 'a b' --flag >"$work/expected"
    cmp "$work/expected" "$work/args"
    pass 'launcher forwards arguments and exit status without PATH tools'
    # the bundle layout's own route for a monitoring window: the same exec
    # launch, with the target untouched.
    PATH=/nonexistent "$macos/ev-launch" monitor --machine alpha --root /src/ev \
        --repo example/ev --number 42 >"$work/args" || status=$?
    [ "$status" = 37 ]
    printf '%s\n' view --exec monitor --machine alpha --root /src/ev --repo example/ev \
        --number 42 >"$work/expected"
    cmp "$work/expected" "$work/args"
    pass 'launcher forwards a monitor target to the bundled viewer'
    [ "$(cat "$macos/ev.login-path")" = 1 ]
    PATH=/nonexistent EV_LOGIN_PATH=0 "$macos/ev-launch" >/dev/null || status=$?
    [ "$(cat "$macos/ev.login-path")" = 0 ]
    pass 'launcher asks for the login PATH unless the launch already decided'
}

test_bundle_inputs() {
    reject 'invalid bundle version' env MACOS_VERSION=../bad packaging/macos/bundle.sh
    reject 'invalid bundle build' env MACOS_BUILD=1.2 packaging/macos/bundle.sh
    reject 'empty bundle version' env MACOS_VERSION= packaging/macos/bundle.sh
    reject 'multiline bundle version' env MACOS_VERSION="0.1.0
bad" packaging/macos/bundle.sh
}

# The install layout's ev-view wrapper is the route a window launch takes: it
# hands the arguments to Launch Services. The test keeps the generated script
# as shipped, except that a stub open records the call, so nothing is installed
# and no app starts.
test_install_wrapper() {
    local app="$work/fixture/ev.app" open="$work/bin/open" args="$work/open-args"
    mkdir -p "$app" "$work/bin"
    sed '/^main "\$@"$/d' packaging/macos/install.sh >"$work/install-functions.sh"
    # shellcheck disable=SC1091
    . "$work/install-functions.sh"
    write_wrapper "$app" >"$work/wrapper"
    sed "s|/usr/bin/open|$open|" "$work/wrapper" >"$work/wrapper-test"
    chmod 755 "$work/wrapper-test"
    cat >"$open" <<'STUB'
#!/bin/sh
printf '%s\n' "$@"
STUB
    chmod 755 "$open"
    HOME=/fixture/home EV_STATE=/fixture/state EV_HOME=/fixture/ev \
        CODEX_HOME=/fixture/codex PATH=/fixture/bin \
        "$work/wrapper-test" monitor --machine alpha --root /src/ev \
        --repo example/ev --number 42 >"$args"
    printf '%s\n' \
        -n -a "$app" \
        --env HOME=/fixture/home \
        --env EV_STATE=/fixture/state \
        --env EV_HOME=/fixture/ev \
        --env CODEX_HOME=/fixture/codex \
        --env PATH=/fixture/bin \
        --env EV_LOGIN_PATH=0 \
        --args monitor --machine alpha --root /src/ev --repo example/ev --number 42 \
        >"$work/open-expected"
    cmp "$work/open-expected" "$args"
    pass 'the installed wrapper hands a monitor to Launch Services with its files'
    grep -q 'exec /usr/bin/open -n -a' packaging/macos/install.sh
    pass 'the shipped wrapper names the system open'
}

# EV_TEST_MACOS_APP names a built app to verify, such as dist/ev.app.
test_built_app() {
    local manifest bundle_dir
    codesign --verify --deep --strict --verbose=2 "$EV_TEST_MACOS_APP"
    for manifest in "$EV_TEST_MACOS_APP"/Contents/MacOS/ev-workers/*/manifest.json; do
        [ -f "$manifest" ] || continue
        bundle_dir=${manifest%/manifest.json}
        cargo run --quiet --release -p ev-remote --bin ev-worker-bundle -- --verify \
            "$EV_TEST_MACOS_APP/Contents/MacOS" "${bundle_dir##*/}"
    done
    pass 'signed app and any bundled immutable portable workers verify'
}

main() {
    local file root
    root=$(CDPATH= cd -- "${0%/*}/../.." && pwd)
    cd "$root"
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT HUP INT TERM
    for file in packaging/macos/*.sh packaging/macos/ev-launch; do sh -n "$file"; done
    pass 'shell syntax (not runtime coverage)'
    test_plist
    test_launcher
    test_install_wrapper
    test_bundle_inputs
    if [ -n "${EV_TEST_MACOS_APP-}" ]; then test_built_app; fi
    echo 'PASS all local packaging tests (no GUI launch in this suite)'
}

main "$@"
