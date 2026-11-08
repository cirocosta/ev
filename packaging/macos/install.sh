#!/bin/sh
# local installation uses the normal build cache, not release archives.
set -eu

die() {
    echo "$1" >&2
    exit 1
}

# generated shell literals must preserve spaces, quotes, and dollar signs.
quote() {
    printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"
}

# write_launcher CLI: the bundle executable, run by Launch Services with a bare PATH.
write_launcher() {
    printf '#!/bin/sh\nset -eu\n'
    printf 'PATH=${PATH:-/usr/bin:/bin}:/opt/homebrew/bin:/usr/local/bin:$HOME/.cargo/bin:$HOME/.local/bin\nexport PATH\nexec '
    quote "$1"
    printf ' view --exec "$@"\n'
}

# write_wrapper APP: the ev-view command beside ev, which opens that exact app.
write_wrapper() {
    printf '#!/bin/sh\nset -eu\napp='
    quote "$1"
    cat <<'WRAPPER'

case "${EV_VIEW_EXEC-}: ${1-}" in
    '1: '*|': sessions'|': dump'|': perf') exec "$app/Contents/MacOS/ev-view" "$@" ;;
esac
# Launch Services changes cwd; resolve relative overrides in the caller first.
: "${HOME:?HOME is required}"
case "$HOME" in /*) ;; *) HOME=$PWD/$HOME ;; esac
EV_STATE=${EV_STATE:-$HOME/.local/state/ev}
EV_HOME=${EV_HOME:-$HOME/.ev}
CODEX_HOME=${CODEX_HOME:-$HOME/.codex}
case "$EV_STATE" in /*) ;; *) EV_STATE=$PWD/$EV_STATE ;; esac
case "$EV_HOME" in /*) ;; *) EV_HOME=$PWD/$EV_HOME ;; esac
case "$CODEX_HOME" in /*) ;; *) CODEX_HOME=$PWD/$CODEX_HOME ;; esac
exec /usr/bin/open -n -a "$app" --env "HOME=$HOME" --env "EV_STATE=$EV_STATE" --env "EV_HOME=$EV_HOME" --env "CODEX_HOME=$CODEX_HOME" --env "PATH=${PATH-}" --args "$@"
WRAPPER
}

cleanup() {
    rm -rf "$stage"
    if [ -n "$wrapper" ]; then rm -f "$wrapper"; fi
}

# signing_identity ROOT: the certificate to sign with. A configured identity must
# exist before anything is replaced; without one, sign ad hoc and warn, so a plain
# make install keeps working. The check prints the pinned certificate hash.
signing_identity() {
    case "${SIGN_IDENTITY-}" in
    '' | -)
        echo 'warning: signing ad hoc; Accessibility and Microphone grants can be lost after a rebuild.' >&2
        echo 'warning: run make signing-setup once to keep them across installs.' >&2
        printf '%s' '-'
        ;;
    *)
        "$1/packaging/macos/signing.sh" check "$SIGN_IDENTITY" ||
            die "configured signing identity is unavailable: $SIGN_IDENTITY"
        ;;
    esac
}

# stage_app ROOT APP CLI: assemble and sign the bundle without touching the install.
stage_app() {
    local root="$1" app="$2" cli="$3"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    install -m 755 "${VIEW_BIN:-$root/target/release/ev-view}" "$app/Contents/MacOS/ev-view"
    cp "$root/packaging/macos/Info.plist" "$app/Contents/Info.plist"
    cp "$root/packaging/macos/ev.icns" "$app/Contents/Resources/"
    write_launcher "$cli" >"$app/Contents/MacOS/ev-launch"
    chmod 755 "$app/Contents/MacOS/ev-launch"
    # the final image after the launcher's execs is ev-view, so it carries the
    # bundle identifier; a privacy grant then binds to one identity, not two.
    codesign --force --sign "$sign" --identifier dev.ev.view "$app/Contents/MacOS/ev-view"
    codesign --force --sign "$sign" "$app"
    codesign --verify --deep --strict "$app"
}

# stage on the destination filesystem; retain the previous app until verified.
publish_app() {
    local app="$1" installed="$2"
    if [ -e "$installed" ]; then mv "$installed" "$stage/previous.app"; fi
    if ! mv "$app" "$installed"; then
        if [ -e "$stage/previous.app" ]; then mv "$stage/previous.app" "$installed"; fi
        exit 1
    fi
}

main() {
    local root bin apps
    [ "$(uname -s)" = Darwin ] || die 'local app install requires macOS'
    root=$(CDPATH= cd -- "${0%/*}/../.." && pwd)
    bin=${BINDIR:-"$HOME/.cargo/bin"}
    apps=${APPDIR:-"$HOME/Applications"}
    mkdir -p "$bin" "$apps"
    bin=$(CDPATH= cd -- "$bin" && pwd)
    apps=$(CDPATH= cd -- "$apps" && pwd)
    [ -x "$bin/ev" ] || die 'install the standalone ev first'
    sign=$(signing_identity "$root")
    stage=$(mktemp -d "$apps/.ev-install.XXXXXX")
    wrapper=
    trap cleanup EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    wrapper=$(mktemp "$bin/.ev-view-install.XXXXXX")
    write_wrapper "$apps/ev.app" >"$wrapper"
    chmod 755 "$wrapper"
    stage_app "$root" "$stage/ev.app" "$bin/ev"
    publish_app "$stage/ev.app" "$apps/ev.app"
    mv -f "$wrapper" "$bin/ev-view"
    /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$apps/ev.app"
    printf 'installed %s and %s\n' "$apps/ev.app" "$bin/ev-view"
}

main "$@"
