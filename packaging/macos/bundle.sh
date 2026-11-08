#!/bin/sh
# local, ad-hoc signed archive; not notarized or ready for public distribution.
set -eu

fail() {
    echo "bundle: $*" >&2
    exit 1
}

check_versions() {
    case "$version" in *[!0-9.]*) fail 'MACOS_VERSION must contain only digits and dots' ;; esac
    case "$build" in *[!0-9]*) fail 'MACOS_BUILD must contain only digits' ;; esac
    printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || fail 'MACOS_VERSION must be three numeric components'
    printf '%s\n' "$build" | grep -Eq '^[1-9][0-9]*$' || fail 'MACOS_BUILD must be a positive integer'
}

# check_binary PATH: native slice only, the declared deployment target, system libraries.
check_binary() {
    local binary="$1" minimum
    [ -f "$binary" ] || fail "missing $binary; run make macos-app"
    [ "$(lipo -archs "$binary")" = "$arch" ] || fail "$binary must contain only the native $arch slice"
    minimum=$(otool -l "$binary" | awk '/LC_BUILD_VERSION/ { build=1 } build && /minos/ { print $2; exit } /LC_VERSION_MIN_MACOSX/ { legacy=1 } legacy && /version/ { print $2; exit }')
    [ -n "$minimum" ] || fail "cannot read $binary deployment target"
    awk -v version="$minimum" 'BEGIN { split(version, v, "."); exit !(v[1] < 13 || (v[1] == 13 && v[2] == 0 && v[3] == 0)) }' || fail "$binary requires macOS $minimum; update the plist and release checks"
    if otool -L "$binary" | sed '1d' | awk '{print $1}' | grep -Ev '^(/usr/lib/|/System/Library/)'; then
        fail "$binary links a non-system library; bundle dependencies explicitly before shipping"
    fi
}

# assemble_app APP CLI VIEWER
assemble_app() {
    local app="$1" cli="$2" viewer="$3" binary
    local macos="$app/Contents/MacOS" plist="$app/Contents/Info.plist"
    [ -f packaging/macos/ev.icns ] || fail 'missing packaging/macos/ev.icns; run make macos-icon'
    mkdir -p "$macos" "$app/Contents/Resources"
    cp "$cli" "$viewer" packaging/macos/ev-launch "$macos/"
    # macOS treats directories in MacOS as nested code, including Linux workers.
    # seal the immutable bundle as resources and expose it beside the CLI.
    if [ -d "$work/bin/ev-workers" ]; then
        cp -R "$work/bin/ev-workers" "$app/Contents/Resources/"
        ln -s ../Resources/ev-workers "$macos/ev-workers"
    fi
    chmod 755 "$macos/ev" "$macos/ev-view" "$macos/ev-launch"
    # worker bytes are bound by the manifest; do not re-sign or mutate them.
    cp packaging/macos/Info.plist "$plist"
    cp packaging/macos/ev.icns "$app/Contents/Resources/"
    /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" "$plist"
    /usr/libexec/PlistBuddy -c "Set :CFBundleVersion $build" "$plist"
    plutil -lint "$plist"
    codesign --force --sign "$sign" "$macos/ev"
    codesign --force --sign "$sign" --identifier dev.ev.view "$macos/ev-view"
    codesign --force --sign "$sign" "$app"
    codesign --verify --deep --strict --verbose=2 "$app"
}

# signing_identity ROOT: a configured identity must exist; none means ad hoc.
signing_identity() {
    case "${SIGN_IDENTITY-}" in
    '' | -)
        echo 'bundle: signing ad hoc; privacy grants may not survive an update' >&2
        printf '%s' '-'
        ;;
    *)
        "$1/packaging/macos/signing.sh" check "$SIGN_IDENTITY" ||
            fail "configured signing identity is unavailable: $SIGN_IDENTITY"
        ;;
    esac
}

main() {
    local root viewer cli binary app archive
    version=${MACOS_VERSION-0.1.0}
    build=${MACOS_BUILD-1}
    check_versions
    [ "$(uname -s)" = Darwin ] || fail 'run on macOS'
    arch=$(uname -m)
    case "$arch" in arm64 | x86_64) ;; *) fail "unsupported native architecture: $arch" ;; esac
    root=$(CDPATH= cd -- "${0%/*}/../.." && pwd)
    cd "$root"
    sign=$(signing_identity "$root")
    viewer=${VIEW_BIN-target/dist/ev-view}
    mkdir -p dist
    work=$(mktemp -d "$root/dist/.macos.XXXXXX")
    trap 'rm -rf "$work"' EXIT HUP INT TERM
    # install only into private staging, never into the user install directory.
    make install INSTALL_VIEW= BINDIR="$work/bin"
    cli=$work/bin/ev
    for binary in "$cli" "$viewer"; do
        check_binary "$binary"
    done
    app=$work/ev.app
    assemble_app "$app" "$cli" "$viewer"
    archive="ev-$version-macos-$arch.zip"
    ditto -c -k --sequesterRsrc --keepParent "$app" "$work/$archive"
    # replace the previous local bundle only after signing and archiving succeed.
    rm -rf dist/ev.app
    mv "$app" dist/ev.app
    mv -f "$work/$archive" "dist/$archive"
    echo "created $root/dist/ev.app and $root/dist/$archive (signed with $sign, not notarized)"
}

main "$@"
