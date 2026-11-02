#!/bin/sh
# local installation uses the normal build cache, not release archives.
set -eu
[ "$(uname -s)" = Darwin ] || {
    echo 'local app install requires macOS' >&2
    exit 1
}
root=$(CDPATH= cd -- "${0%/*}/../.." && pwd)
bin=${BINDIR:-"$HOME/.cargo/bin"}
apps=${APPDIR:-"$HOME/Applications"}
mkdir -p "$bin" "$apps"
bin=$(CDPATH= cd -- "$bin" && pwd)
apps=$(CDPATH= cd -- "$apps" && pwd)
[ -x "$bin/ev" ] || {
    echo 'install the standalone ev first' >&2
    exit 1
}
stage=$(mktemp -d "$apps/.ev-install.XXXXXX")
wrapper=
cleanup() {
    rm -rf "$stage"
    if [ -n "$wrapper" ]; then rm -f "$wrapper"; fi
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
wrapper=$(mktemp "$bin/.ev-view-install.XXXXXX")
app=$stage/ev.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
install -m 755 "${VIEW_BIN:-$root/target/release/ev-view}" "$app/Contents/MacOS/ev-view"
cp "$root/packaging/macos/Info.plist" "$app/Contents/Info.plist"
cp "$root/packaging/macos/ev.icns" "$app/Contents/Resources/"
# generated shell literals must preserve spaces, quotes, and dollar signs.
quote() { printf "'%s'" "$(printf '%s' "$1" | sed "s/'/'\\\\''/g")"; }
{
    printf '#!/bin/sh\nset -eu\n'
    printf 'PATH=${PATH:-/usr/bin:/bin}:/opt/homebrew/bin:/usr/local/bin:$HOME/.cargo/bin:$HOME/.local/bin\nexport PATH\nexec '
    quote "$bin/ev"
    printf ' view --exec "$@"\n'
} >"$app/Contents/MacOS/ev-launch"
chmod 755 "$app/Contents/MacOS/ev-launch"
{
    printf '#!/bin/sh\nset -eu\napp='
    quote "$apps/ev.app"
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
} >"$wrapper"
chmod 755 "$wrapper"
codesign --force --sign - "$app/Contents/MacOS/ev-view"
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
# stage on the destination filesystem; retain the previous app until verified.
if [ -e "$apps/ev.app" ]; then mv "$apps/ev.app" "$stage/previous.app"; fi
if ! mv "$app" "$apps/ev.app"; then
    if [ -e "$stage/previous.app" ]; then mv "$stage/previous.app" "$apps/ev.app"; fi
    exit 1
fi
mv -f "$wrapper" "$bin/ev-view"
/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$apps/ev.app"
printf 'installed %s and %s\n' "$apps/ev.app" "$bin/ev-view"
