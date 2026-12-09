#!/bin/sh
# private fixtures exercise make install of the macOS app and its generated
# launchers without Launch Services or a GUI.
set -eu

write_fixtures() {
    mkdir -p "$work/source/packaging/macos" "$work/source/scripts" "$work/commands" "$work/bin with 'quote" "$work/apps with 'quote"
    cp "$root/Makefile" "$work/source/Makefile"
    cp "$root/scripts/install.sh" "$work/source/scripts/"
    fixture=$work/source/packaging/macos
    cp "$root/packaging/macos/Info.plist" "$root/packaging/macos/ev.icns" "$root/packaging/macos/signing.sh" "$fixture/"
    sed "s|/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister|lsregister|; s|/usr/bin/open|$work/commands/open|" "$root/packaging/macos/install.sh" >"$fixture/install.sh"
    chmod +x "$fixture/install.sh"
    cat >"$work/commands/cargo" <<'EOF'
#!/bin/sh
set -eu
case " $* " in
    *' -p ev-desk '*) output=ev-view ;;
    *' -p ev-cli '*) output=ev ;;
    *) exit 91 ;;
esac
mkdir -p "$CARGO_TARGET_DIR/release"
cp "$TEST_ROOT/viewer" "$CARGO_TARGET_DIR/release/$output"
EOF
    cat >"$work/commands/mktemp" <<'EOF'
#!/bin/sh
if [ "${FAIL_WRAPPER_TEMP-}" = 1 ]; then
    case "$*" in *.ev-view-install.*) exit 98 ;; esac
fi
exec "$TEST_REAL_MKTEMP" "$@"
EOF
    set_platform Darwin
    cat >"$work/commands/security" <<'EOF'
#!/bin/sh
printf '     0 valid identities found\n'
EOF
    cat >"$work/commands/codesign" <<'EOF'
#!/bin/sh
[ "${FAIL_SIGN-}" != 1 ] || exit 1
printf '%s\n' "$*" >>"$TEST_ROOT/codesign-args"
EOF
    cat >"$work/commands/lsregister" <<'EOF'
#!/bin/sh
printf '%s\n' "$@" > "$TEST_ROOT/registration"
EOF
    cat >"$work/commands/open" <<'EOF'
#!/bin/sh
printf '%s\n' "$@" > "$TEST_ROOT/open-args"
EOF
    cat >"$work/viewer" <<'EOF'
#!/bin/sh
printf '%s\n' "$@"
exit 37
EOF
    # EV_TEST_VIEWER names a built viewer to install instead of the stub, as
    # the proof that the real binary survives the bundle and runs from it.
    if [ -n "${EV_TEST_VIEWER-}" ]; then cp "$EV_TEST_VIEWER" "$work/viewer"; fi
    chmod +x "$work/commands/"* "$work/viewer"
}

set_platform() {
    printf '#!/bin/sh\nprintf "%s\\n"\n' "$1" >"$work/commands/uname"
    chmod +x "$work/commands/uname"
}

# stands in for the installed ev to record how the app launches it.
write_recording_cli() {
    cat >"$BINDIR/ev" <<'EOF'
#!/bin/sh
printf '%s\n' "$@" > "$TEST_ROOT/cli-args"
printf '%s\n' "$PATH" > "$TEST_ROOT/path"
printf '%s\n' "${EV_LOGIN_PATH-unset}" > "$TEST_ROOT/login-path"
EOF
    chmod +x "$BINDIR/ev"
}

test_default_darwin_install() {
    : >"$work/codesign-args"
    (cd "$work/source" && make -s install) 2>"$work/install-stderr"
    grep -Fq 'warning: signing ad hoc' "$work/install-stderr"
    grep -Fq 'make signing-setup once on this Mac' "$work/install-stderr"
    [ -x "$APPDIR/ev.app/Contents/MacOS/ev-view" ]
    # the bundled viewer is the binary make built (the crate ev-desk's ev-view),
    # and the bundle declares the macOS the new renderer needs.
    cmp "$work/viewer" "$APPDIR/ev.app/Contents/MacOS/ev-view"
    [ "$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$APPDIR/ev.app/Contents/Info.plist")" = 14.0 ]
    grep -Fx "$APPDIR/ev.app" "$work/registration"
    # an unconfigured identity signs ad hoc, and the viewer keeps the bundle id.
    grep -Fq -- '--force --sign - --identifier dev.ev.view ' "$work/codesign-args"
    [ "$(grep -Fc -- '--force --sign - ' "$work/codesign-args")" = 2 ]
    grep -Fq -- '--verify --deep --strict ' "$work/codesign-args"
    write_recording_cli
    echo 'PASS default Darwin make install publishes signed artifacts and registers exact quoted path'
}

# a configured identity is used as given, and a missing one fails before the
# installed app is replaced.
test_signing_identity() {
    local apps="$work/apps signed" identity='ev Local Code Signing'
    cat >"$work/commands/security" <<'EOF'
#!/bin/sh
printf '  1) AAAA1111 "%s"\n     1 valid identities found\n' 'ev Local Code Signing'
EOF
    chmod +x "$work/commands/security"
    : >"$work/codesign-args"
    (cd "$work/source" && SECURITY="$work/commands/security" SIGN_IDENTITY="$identity" APPDIR="$apps" make -s local-app-install)
    [ -x "$apps/ev.app/Contents/MacOS/ev-view" ]
    grep -Fq -- '--sign AAAA1111 --identifier dev.ev.view ' "$work/codesign-args"
    [ "$(grep -Fc -- '--sign AAAA1111 ' "$work/codesign-args")" = 2 ]
    grep -Fq -- '--verify --deep --strict ' "$work/codesign-args"
    echo 'PASS a configured signing identity signs the viewer with the bundle identifier'
    printf previous >"$apps/ev.app/Contents/Resources/previous"
    cat >"$work/commands/security" <<'EOF'
#!/bin/sh
printf '     0 valid identities found\n'
EOF
    chmod +x "$work/commands/security"
    if (cd "$work/source" && SECURITY="$work/commands/security" SIGN_IDENTITY="$identity" APPDIR="$apps" make -s local-app-install) 2>/dev/null; then
        echo 'FAIL a missing configured signing identity was accepted' >&2
        exit 1
    fi
    [ "$(cat "$apps/ev.app/Contents/Resources/previous")" = previous ]
    echo 'PASS a missing configured signing identity fails before replacing the app'
}

test_automatic_signing_identity() {
    local apps="$work/apps automatic"
    cat >"$work/commands/security" <<'EOF'
#!/bin/sh
printf '  1) AAAA1111 "ev Local Code Signing"\n     1 valid identities found\n'
EOF
    : >"$work/codesign-args"
    (cd "$work/source" && SIGN_IDENTITY= APPDIR="$apps" make -s local-app-install)
    grep -Fq -- '--sign AAAA1111 --identifier dev.ev.view ' "$work/codesign-args"
    echo 'PASS a fresh checkout discovers the stable local signing identity'
    cat >"$work/commands/security" <<'EOF'
#!/bin/sh
exit 5
EOF
    : >"$work/codesign-args"
    (cd "$work/source" && APPDIR="$apps" make -s local-app-install SIGN_IDENTITY=-)
    grep -Fq -- '--force --sign - --identifier dev.ev.view ' "$work/codesign-args"
    echo 'PASS explicit ad-hoc signing overrides automatic discovery'
    printf previous >"$apps/ev.app/Contents/Resources/previous"
    cat >"$work/commands/security" <<'EOF'
#!/bin/sh
printf '  1) AAAA1111 "ev Local Code Signing"\n  2) BBBB2222 "ev Local Code Signing"\n     2 valid identities found\n'
EOF
    if (cd "$work/source" && SIGN_IDENTITY= APPDIR="$apps" make -s local-app-install); then
        echo 'FAIL ambiguous default signing identity was accepted' >&2
        exit 1
    fi
    [ "$(cat "$apps/ev.app/Contents/Resources/previous")" = previous ]
    echo 'PASS ambiguous default identity preserves the previous app'
    printf 'SIGN_IDENTITY := AAAA1111\n' >"$work/source/.signing.local.mk"
    : >"$work/codesign-args"
    (cd "$work/source" && APPDIR="$apps" make -s local-app-install)
    grep -Fq -- '--sign AAAA1111 --identifier dev.ev.view ' "$work/codesign-args"
    rm "$work/source/.signing.local.mk"
    echo 'PASS a checkout fingerprint pin overrides ambiguous default names'
    printf previous >"$apps/ev.app/Contents/Resources/previous"
    cat >"$work/commands/security" <<'EOF'
#!/bin/sh
exit 5
EOF
    if (cd "$work/source" && SIGN_IDENTITY= APPDIR="$apps" make -s local-app-install); then
        echo 'FAIL keychain lookup failure fell back to ad-hoc signing' >&2
        exit 1
    fi
    [ "$(cat "$apps/ev.app/Contents/Resources/previous")" = previous ]
    echo 'PASS keychain lookup failure preserves the previous app'
    cat >"$work/commands/security" <<'EOF'
#!/bin/sh
printf '     0 valid identities found\n'
EOF
}

test_gui_wrapper() {
    HOME="$work/home" EV_STATE=relative-state EV_HOME=relative-home CODEX_HOME=relative-codex "$BINDIR/ev-view" open 'a b'
    grep -Fx "EV_STATE=$PWD/relative-state" "$work/open-args"
    grep -Fx "$APPDIR/ev.app" "$work/open-args"
    grep -Fx 'a b' "$work/open-args"
    grep -Fx 'EV_LOGIN_PATH=0' "$work/open-args"
    echo 'PASS GUI wrapper forwards arguments and absolute environment through exact app'
}

test_foreground_commands() {
    local command status
    for command in sessions dump perf; do
        status=0
        "$BINDIR/ev-view" "$command" 'a b' >"$work/raw-args" || status=$?
        [ "$status" = 37 ]
        printf '%s\na b\n' "$command" >"$work/expected"
        cmp "$work/expected" "$work/raw-args"
        echo "PASS $command keeps foreground output and status"
    done
    status=0
    EV_VIEW_EXEC=1 "$BINDIR/ev-view" open 'a b' >"$work/raw-args" || status=$?
    [ "$status" = 37 ]
    echo 'PASS --exec marker bypasses Launch Services recursion'
}

test_bundle_executable() {
    local app="$APPDIR/ev.app"
    # Launch Services starts the signed viewer itself: no launcher, and the
    # standalone CLI is not in the app's exec chain.
    [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$app/Contents/Info.plist")" = ev-view ]
    [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$app/Contents/Info.plist")" = dev.ev.view ]
    [ ! -e "$app/Contents/MacOS/ev-launch" ]
    set -- "$app/Contents/MacOS"/*
    [ "$#" = 1 ] && [ "$1" = "$app/Contents/MacOS/ev-view" ]
    # the shared plist keeps the archive's launcher.
    [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$root/packaging/macos/Info.plist")" = ev-launch ]
    echo 'PASS the signed viewer is the bundle executable'
    # the viewer starts the server through the CLI this install put in BINDIR,
    # quoted path and all, not whichever ev comes first on PATH.
    printf '%s\n' "$BINDIR/ev" >"$work/expected"
    cmp "$work/expected" "$app/Contents/Resources/ev-cli"
    echo 'PASS the bundle names the installed CLI for its server start'
    # the bundle runs the viewer directly: arguments and status are its own.
    status=0
    PATH=/usr/bin:/bin "$app/Contents/MacOS/ev-view" open 'a b' >"$work/raw-args" || status=$?
    [ "$status" = 37 ]
    printf 'open\na b\n' >"$work/expected"
    cmp "$work/expected" "$work/raw-args"
    [ ! -e "$work/cli-args" ]
    echo 'PASS Launch Services arguments reach the viewer without the CLI'
}

# only with EV_TEST_VIEWER: the installed binary starts and runs a command
# that needs neither a window nor a server (a file dump) from the bundle.
test_real_viewer() {
    [ -n "${EV_TEST_VIEWER-}" ] || return 0
    local scratch="$work/real-viewer"
    mkdir -p "$scratch"
    env -i HOME="$scratch/home" EV_STATE="$scratch/state" EV_HOME="$scratch/ev" CODEX_HOME="$scratch/codex" \
        "$APPDIR/ev.app/Contents/MacOS/ev-view" dump "$root/crates/ev-protocol/tests/fixtures/shell.jsonl" >"$scratch/dump"
    [ -s "$scratch/dump" ]
    echo 'PASS the bundled viewer binary runs a command from inside the bundle'
}

previous_install_intact() {
    [ "$(cat "$APPDIR/ev.app/Contents/Resources/previous")" = previous ]
    cmp "$BINDIR/ev-view" "$work/previous-wrapper"
}

test_failed_install_preserves_previous() {
    printf previous >"$APPDIR/ev.app/Contents/Resources/previous"
    cp "$BINDIR/ev-view" "$work/previous-wrapper"
    if FAIL_WRAPPER_TEMP=1 sh "$fixture/install.sh"; then
        echo 'FAIL wrapper staging failure accepted' >&2
        exit 1
    fi
    set -- "$APPDIR"/.ev-install.*
    [ ! -e "$1" ]
    previous_install_intact
    echo 'PASS wrapper staging failure removes temporary app staging and preserves installation'
    if FAIL_SIGN=1 sh "$fixture/install.sh"; then
        echo 'FAIL signing failure accepted' >&2
        exit 1
    fi
    previous_install_intact
    echo 'PASS signing failure preserves previous app and wrapper'
}

test_cli_only() {
    (cd "$work/source" && make -s install INSTALL_VIEW= BINDIR="$work/cli-only" APPDIR="$work/no-app")
    [ -x "$work/cli-only/ev" ] && [ ! -e "$work/no-app" ] && [ ! -e "$work/cli-only/ev-view" ]
    echo 'PASS CLI-only opt-out has no app effects'
    set_platform Linux
    (cd "$work/source" && make -s install BINDIR="$work/linux" APPDIR="$work/no-linux-app")
    [ -x "$work/linux/ev" ] && [ ! -e "$work/no-linux-app" ] && [ ! -e "$work/linux/ev-view" ]
    echo 'PASS default Linux install remains CLI-only'
    set_platform Darwin
}

# environment values are data, not recipe shell source.
test_literal_appdir() {
    APPDIR="$work/"'apps $literal "quoted"' export APPDIR
    (cd "$work/source" && make -s local-app-install)
    [ -x "$APPDIR/ev.app/Contents/MacOS/ev-view" ]
    echo 'PASS Make passes literal dollars and double quotes in APPDIR unchanged'
}

main() {
    root=$(CDPATH= cd -- "${0%/*}/../.." && pwd)
    work=$(mktemp -d "${TMPDIR:-/tmp}/ev-app-test.XXXXXX")
    work=$(CDPATH= cd -- "$work" && pwd)
    trap 'rm -rf "$work"' EXIT HUP INT TERM
    TEST_REAL_MKTEMP=$(command -v mktemp)
    export TEST_REAL_MKTEMP
    write_fixtures
    export TEST_ROOT=$work PATH="$work/commands:$PATH" BINDIR="$work/bin with 'quote" APPDIR="$work/apps with 'quote" VIEW_BIN="$work/viewer"
    export CARGO_TARGET_DIR="$work/build cache" SECURITY="$work/commands/security" SIGN_IDENTITY=
    test_default_darwin_install
    if [ -n "${EV_TEST_VIEWER-}" ]; then
        # the stub's argument recording does not apply to a real viewer.
        test_real_viewer
        return
    fi
    test_gui_wrapper
    test_foreground_commands
    test_bundle_executable
    test_failed_install_preserves_previous
    test_signing_identity
    test_automatic_signing_identity
    test_cli_only
    test_literal_appdir
}

main "$@"
