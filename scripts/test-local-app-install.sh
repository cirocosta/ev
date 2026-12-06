#!/bin/sh
# private fixtures exercise local installs without Launch Services or a GUI.
set -eu

write_fixtures() {
    mkdir -p "$work/source/packaging/macos" "$work/source/scripts" "$work/commands" "$work/bin with 'quote" "$work/apps with 'quote"
    cp "$root/Makefile" "$work/source/Makefile"
    cp "$root/scripts/install.sh" "$work/source/scripts/"
    fixture=$work/source/packaging/macos
    cp "$root/packaging/macos/Info.plist" "$root/packaging/macos/ev.icns" "$root/packaging/macos/signing.sh" "$fixture/"
    sed "s|/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister|lsregister|" "$root/packaging/macos/install.sh" >"$fixture/install.sh"
    chmod +x "$fixture/install.sh"
    cat >"$work/commands/cargo" <<'EOF'
#!/bin/sh
set -eu
case " $* " in
    *' -p ev-desk --features linux-preview '*) output=ev-view; printf '%s\n' "$@" >"$TEST_ROOT/linux-build" ;;
    *' -p ev-desk '*) output=ev-view ;;
    *' -p ev-cli '*) output=ev ;;
    *) exit 91 ;;
esac
mkdir -p "$CARGO_TARGET_DIR/release"
case "$output" in
    ev) cp "$TEST_ROOT/cli" "$CARGO_TARGET_DIR/release/$output" ;;
    ev-view) cp "$TEST_ROOT/viewer" "$CARGO_TARGET_DIR/release/$output" ;;
esac
EOF
    cat >"$work/commands/mktemp" <<'EOF'
#!/bin/sh
if [ "${FAIL_LOCATOR_TEMP-}" = 1 ]; then
    case "$*" in *.ev-app-install.*) exit 98 ;; esac
fi
exec "$TEST_REAL_MKTEMP" "$@"
EOF
    cat >"$work/commands/mv" <<'EOF'
#!/bin/sh
if [ "${FAIL_LOCATOR_PUBLISH-}" = 1 ]; then
    for dst do :; done
    case "$dst" in */.ev-app) exit 97 ;; esac
fi
exec /bin/mv "$@"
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
    cat >"$work/viewer" <<'EOF'
#!/bin/sh
printf '%s\n' "$@"
exit 37
EOF
    cp "$work/viewer" "$work/cli"
    # optional built binaries verify an explicit foreground route through the bundle.
    if [ -n "${EV_TEST_VIEWER-}" ]; then cp "$EV_TEST_VIEWER" "$work/viewer"; fi
    if [ -n "${EV_TEST_CLI-}" ]; then cp "$EV_TEST_CLI" "$work/cli"; fi
    chmod +x "$work/commands/"* "$work/viewer" "$work/cli"
    write_legacy_shim
}

# fixed sample from the previous installer with a quoted app path.
write_legacy_shim() {
    cat >"$work/legacy-shim" <<'WRAPPER'
#!/bin/sh
set -eu
app='/opt/ev apps/with '\''quote/ev.app'
case "${EV_VIEW_EXEC-}: ${1-}" in
    '1: '*|': sessions'|': dump'|': perf') exec "$app/Contents/MacOS/ev-view" "$@" ;;
esac
# Launch Services changes cwd; resolve relative inputs in the caller first.
case "${1-}:$#" in
    review:1) set -- review "$PWD" ;;
    review:2) case "$2" in /*) ;; "") ;; *) set -- review "$PWD/$2" ;; esac ;;
esac
: "${HOME:?HOME is required}"
case "$HOME" in /*) ;; *) HOME=$PWD/$HOME ;; esac
EV_STATE=${EV_STATE:-$HOME/.local/state/ev}
EV_HOME=${EV_HOME:-$HOME/.ev}
CODEX_HOME=${CODEX_HOME:-$HOME/.codex}
case "$EV_STATE" in /*) ;; *) EV_STATE=$PWD/$EV_STATE ;; esac
case "$EV_HOME" in /*) ;; *) EV_HOME=$PWD/$EV_HOME ;; esac
case "$CODEX_HOME" in /*) ;; *) CODEX_HOME=$PWD/$CODEX_HOME ;; esac
# the caller's PATH is the one to use, so the app's server start must not ask
# the login shell for another.
exec /usr/bin/open -n -a "$app" --env "HOME=$HOME" --env "EV_STATE=$EV_STATE" --env "EV_HOME=$EV_HOME" --env "CODEX_HOME=$CODEX_HOME" --env "PATH=${PATH-}" --env EV_LOGIN_PATH=0 --args "$@"
WRAPPER
    chmod +x "$work/legacy-shim"
}

set_platform() {
    printf '#!/bin/sh\nprintf "%s\\n"\n' "$1" >"$work/commands/uname"
    chmod +x "$work/commands/uname"
}

test_default_darwin_install() {
    : >"$work/codesign-args"
    (cd "$work/source" && make -s install) 2>"$work/install-stderr"
    grep -Fq 'warning: signing ad hoc' "$work/install-stderr"
    grep -Fq 'make signing-setup once on this Mac' "$work/install-stderr"
    [ -x "$APPDIR/ev.app/Contents/MacOS/ev-view" ]
    cmp "$work/viewer" "$APPDIR/ev.app/Contents/MacOS/ev-view"
    cmp "$root/packaging/macos/Info.plist" "$APPDIR/ev.app/Contents/Info.plist"
    grep -Fx "$APPDIR/ev.app" "$work/registration"
    # an unconfigured identity signs ad hoc, and the viewer keeps the bundle id.
    grep -Fq -- '--force --sign - --identifier dev.ev.view ' "$work/codesign-args"
    [ "$(grep -Fc -- '--force --sign - ' "$work/codesign-args")" = 2 ]
    grep -Fq -- '--verify --deep --strict ' "$work/codesign-args"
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

test_bundle_executable() {
    local app="$APPDIR/ev.app"
    set -- "$app/Contents/MacOS"/*
    [ "$#" = 1 ]
    [ "$1" = "$app/Contents/MacOS/ev-view" ]
    [ ! -e "$BINDIR/ev-view" ]
    cmp "$work/cli" "$BINDIR/ev"
    printf '%s\n' "$app" >"$work/expected"
    cmp "$work/expected" "$BINDIR/.ev-app"
    printf '%s\n' "$BINDIR/ev" >"$work/expected"
    cmp "$work/expected" "$app/Contents/Resources/ev-cli"
    echo 'PASS the installed CLI and private app executable locate each other through metadata'
}

# a file dump follows the private app locator without opening a window or server.
test_real_commands() {
    local scratch="$work/real-viewer" journal="$root/crates/ev-protocol/tests/fixtures/shell.jsonl"
    mkdir -p "$scratch/home"
    if [ -n "${EV_TEST_CLI-}" ]; then
        set -- "$BINDIR/ev" desk dump
    else
        set -- "$APPDIR/ev.app/Contents/MacOS/ev-view" dump
    fi
    env -i HOME="$scratch/home" EV_STATE="$scratch/state" EV_HOME="$scratch/ev" CODEX_HOME="$scratch/codex" PATH=/usr/bin:/bin \
        "$@" "$journal" >"$scratch/dump"
    [ -s "$scratch/dump" ]
    [ ! -e "$scratch/state/ev.sock" ]
    echo 'PASS the built Desk binary dumps a journal from the installed bundle'
}

previous_install_intact() {
    [ "$(cat "$APPDIR/ev.app/Contents/Resources/previous")" = previous ]
    cmp "$BINDIR/.ev-app" "$work/previous-locator"
    cmp "$BINDIR/ev-view" "$work/legacy-shim"
    set -- "$APPDIR"/.ev-install.* "$BINDIR"/.ev-app-install.*
    [ ! -e "$1" ] && [ ! -e "$2" ]
}

test_failed_install_preserves_previous() {
    printf previous >"$APPDIR/ev.app/Contents/Resources/previous"
    cp "$BINDIR/.ev-app" "$work/previous-locator"
    cp "$work/legacy-shim" "$BINDIR/ev-view"
    if FAIL_LOCATOR_TEMP=1 sh "$fixture/install.sh"; then
        echo 'FAIL locator staging failure accepted' >&2
        exit 1
    fi
    previous_install_intact
    echo 'PASS locator staging failure removes temporary staging and preserves installation'
    if FAIL_SIGN=1 sh "$fixture/install.sh"; then
        echo 'FAIL signing failure accepted' >&2
        exit 1
    fi
    previous_install_intact
    echo 'PASS signing failure preserves the previous app, locator, and shim'
    if FAIL_LOCATOR_PUBLISH=1 sh "$fixture/install.sh"; then
        echo 'FAIL locator publish failure accepted' >&2
        exit 1
    fi
    previous_install_intact
    echo 'PASS locator publish failure rolls back the previous app'
}

test_shim_upgrade() {
    sh "$fixture/install.sh"
    [ ! -e "$BINDIR/ev-view" ]
    [ ! -e "$APPDIR/ev.app/Contents/Resources/previous" ]
    echo 'PASS upgrade publishes the new app and removes the managed shim'
    cp "$work/legacy-shim" "$work/custom-shim"
    printf '# locally maintained\n' >>"$work/custom-shim"
    cp "$work/custom-shim" "$BINDIR/ev-view"
    sh "$fixture/install.sh"
    cmp "$work/custom-shim" "$BINDIR/ev-view"
    rm "$BINDIR/ev-view"
    ln -s "$work/legacy-shim" "$BINDIR/ev-view"
    sh "$fixture/install.sh"
    [ -L "$BINDIR/ev-view" ]
    [ "$(readlink "$BINDIR/ev-view")" = "$work/legacy-shim" ]
    echo 'PASS upgrade preserves user-owned launchers and symlinks'
}

test_cli_only() {
    (cd "$work/source" && make -s install INSTALL_VIEW= BINDIR="$work/cli-only" APPDIR="$work/no-app")
    [ -x "$work/cli-only/ev" ]
    [ ! -e "$work/no-app" ]
    [ ! -e "$work/cli-only/ev-view" ]
    [ ! -e "$work/cli-only/.ev-app" ]
    echo 'PASS CLI-only opt-out has no app effects'
    set_platform Linux
    (cd "$work/source" && make -s install BINDIR="$work/linux" APPDIR="$work/no-linux-app")
    [ -x "$work/linux/ev" ]
    [ ! -e "$work/no-linux-app" ]
    [ ! -e "$work/linux/ev-view" ]
    [ ! -e "$work/linux/.ev-app" ]
    echo 'PASS default Linux install remains CLI-only'
    set_platform Darwin
}

test_linux_preview() {
    local prefix="$work/"'linux $literal "quoted"'
    set_platform Linux
    (cd "$work/source" && BINDIR="$prefix/bin" make -s linux-desk-install)
    grep -Fqx linux-preview "$work/linux-build"
    [ -x "$prefix/libexec/ev/ev-view" ]
    cmp "$work/viewer" "$prefix/libexec/ev/ev-view"
    [ ! -e "$prefix/bin/ev-view" ]
    echo 'PASS the Linux preview installs privately beside the CLI directory'
    set_platform Darwin
}

# environment values are data, not recipe shell source.
test_literal_appdir() {
    APPDIR="$work/"'apps $literal "quoted"' export APPDIR
    (cd "$work/source" && make -s local-app-install)
    [ -x "$APPDIR/ev.app/Contents/MacOS/ev-view" ]
    [ "$(cat "$BINDIR/.ev-app")" = "$APPDIR/ev.app" ]
    echo 'PASS Make passes literal dollars and double quotes in APPDIR unchanged'
}

main() {
    root=$(CDPATH= cd -- "${0%/*}/.." && pwd)
    work=$(mktemp -d "${TMPDIR:-/tmp}/ev-app-test.XXXXXX")
    work=$(CDPATH= cd -- "$work" && pwd)
    trap 'rm -rf "$work"' EXIT HUP INT TERM
    TEST_REAL_MKTEMP=$(command -v mktemp)
    export TEST_REAL_MKTEMP
    write_fixtures
    export TEST_ROOT=$work PATH="$work/commands:$PATH" BINDIR="$work/bin with 'quote" APPDIR="$work/apps with 'quote" VIEW_BIN="$work/viewer"
    export CARGO_TARGET_DIR="$work/build cache" SECURITY="$work/commands/security" SIGN_IDENTITY=
    test_default_darwin_install
    test_bundle_executable
    if [ -n "${EV_TEST_VIEWER-}" ]; then
        test_real_commands
    fi
    test_failed_install_preserves_previous
    test_shim_upgrade
    test_signing_identity
    test_automatic_signing_identity
    test_cli_only
    test_linux_preview
    test_literal_appdir
}

main "$@"
