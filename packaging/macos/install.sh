#!/bin/sh
# local installation uses the normal build cache, not release archives.
set -eu

die() {
    echo "$1" >&2
    exit 1
}

# Match the generated header and hash every line after the app assignment.
# The four bodies were shipped by 7e539183c, ddf248a2f, d6c32d05d and 23b6e31f2.
remove_managed_shim() {
    local shim="$1" digest
    [ -f "$shim" ] && [ ! -L "$shim" ] || return 0
    [ "$(sed -n '1,2p' "$shim")" = "$(printf '#!/bin/sh\nset -eu')" ] || return 0
    case "$(sed -n '3p' "$shim")" in
    "app='/"*"/ev.app'") ;;
    *) return 0 ;;
    esac
    digest=$(sed '1,3d' "$shim" | /usr/bin/shasum -a 256)
    case "${digest%% *}" in
    cd3a5214427c082de4f0db0ceef9d01b6c4bd358a991dcaf281797b9a8ea43ee | \
        6d625e5c66c055fa2f29066268a6517f5442bd0b6ed3b12d361c38bd65494ef4 | \
        45bedc80430cb5a1fbd0628b72d169df8b09a18ffc64452d5078e942537bb556 | \
        5a75170d28faba2658665af67e7c2935c18a3807f607415ec77406e115bf6cad) rm -f "$shim" ;;
    esac
}

cleanup() {
    rm -rf "$stage"
    if [ -n "$locator" ]; then rm -f "$locator"; fi
}

# signing_identity ROOT: resolve a stable local default or an explicit override.
# a missing default may sign ad hoc; an invalid override or lookup fails closed.
signing_identity() {
    "$1/packaging/macos/signing.sh" resolve "${SIGN_IDENTITY-}" ||
        die 'could not resolve signing identity'
}

# stage_app ROOT APP CLI: assemble and sign the bundle without touching the install.
stage_app() {
    local root="$1" app="$2" cli="$3"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    install -m 755 "${VIEW_BIN:-$root/target/release/ev-view}" "$app/Contents/MacOS/ev-view"
    cp "$root/packaging/macos/Info.plist" "$app/Contents/Info.plist"
    cp "$root/packaging/macos/ev.icns" "$app/Contents/Resources/"
    # the viewer starts the server through this CLI, not the first ev on PATH.
    printf '%s\n' "$cli" >"$app/Contents/Resources/ev-cli"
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
    [ ! -d "$bin/.ev-app" ] || die "app locator is a directory: $bin/.ev-app"
    sign=$(signing_identity "$root")
    stage=$(mktemp -d "$apps/.ev-install.XXXXXX")
    locator=
    trap cleanup EXIT
    trap 'exit 129' HUP
    trap 'exit 130' INT
    trap 'exit 143' TERM
    locator=$(mktemp "$bin/.ev-app-install.XXXXXX")
    printf '%s\n' "$apps/ev.app" >"$locator"
    chmod 644 "$locator"
    stage_app "$root" "$stage/ev.app" "$bin/ev"
    publish_app "$stage/ev.app" "$apps/ev.app"
    if ! mv -f "$locator" "$bin/.ev-app"; then
        mv "$apps/ev.app" "$stage/failed.app"
        if [ -e "$stage/previous.app" ]; then mv "$stage/previous.app" "$apps/ev.app"; fi
        exit 1
    fi
    remove_managed_shim "$bin/ev-view"
    /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$apps/ev.app"
    printf 'installed %s\n' "$apps/ev.app"
}

main "$@"
