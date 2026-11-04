#!/bin/sh
# local, ad-hoc signed archive; not notarized or ready for public distribution.
set -eu
fail() {
    echo "bundle: $*" >&2
    exit 1
}
version=${MACOS_VERSION-0.1.0}
build=${MACOS_BUILD-1}
case "$version" in *[!0-9.]*) fail 'MACOS_VERSION must contain only digits and dots' ;; esac
case "$build" in *[!0-9]*) fail 'MACOS_BUILD must contain only digits' ;; esac
printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || fail 'MACOS_VERSION must be three numeric components'
printf '%s\n' "$build" | grep -Eq '^[1-9][0-9]*$' || fail 'MACOS_BUILD must be a positive integer'
[ "$(uname -s)" = Darwin ] || fail 'run on macOS'
arch=$(uname -m)
case "$arch" in arm64 | x86_64) ;; *) fail "unsupported native architecture: $arch" ;; esac
root=$(CDPATH= cd -- "${0%/*}/../.." && pwd)
cd "$root"
viewer=${VIEW_BIN-target/dist/ev-view}
mkdir -p dist
work=$(mktemp -d "$root/dist/.macos.XXXXXX")
trap 'rm -rf "$work"' EXIT HUP INT TERM
# install only into private staging, never into the user install directory.
make install INSTALL_VIEW= BINDIR="$work/bin"
make validate-install BINDIR="$work/bin"
cli=$work/bin/ev
validator=$work/bin/ev-validate
for binary in "$cli" "$validator" "$viewer"; do
    [ -f "$binary" ] || fail "missing $binary; run make macos-app"
    [ "$(lipo -archs "$binary")" = "$arch" ] || fail "$binary must contain only the native $arch slice"
    # all bundled binaries must support the declared deployment target.
    minimum=$(otool -l "$binary" | awk '/LC_BUILD_VERSION/ { build=1 } build && /minos/ { print $2; exit } /LC_VERSION_MIN_MACOSX/ { legacy=1 } legacy && /version/ { print $2; exit }')
    [ -n "$minimum" ] || fail "cannot read $binary deployment target"
    awk -v version="$minimum" 'BEGIN { split(version, v, "."); exit !(v[1] < 13 || (v[1] == 13 && v[2] == 0 && v[3] == 0)) }' || fail "$binary requires macOS $minimum; update the plist, cask, and release checks"
    if otool -L "$binary" | sed '1d' | awk '{print $1}' | grep -Ev '^(/usr/lib/|/System/Library/)'; then
        fail "$binary links a non-system library; bundle dependencies explicitly before shipping"
    fi
done
[ -f packaging/macos/ev.icns ] || fail 'missing packaging/macos/ev.icns; run make macos-icon'
app=$work/ev.app
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$cli" "$validator" "$viewer" packaging/macos/ev-launch "$app/Contents/MacOS/"
# macOS treats directories in MacOS as nested code, including Linux workers.
# seal the immutable bundle as resources and expose it beside the CLI.
if [ -d "$work/bin/ev-workers" ]; then
    cp -R "$work/bin/ev-workers" "$app/Contents/Resources/"
    ln -s ../Resources/ev-workers "$app/Contents/MacOS/ev-workers"
fi
chmod 755 "$app/Contents/MacOS/ev" "$app/Contents/MacOS/ev-validate" "$app/Contents/MacOS/ev-view" "$app/Contents/MacOS/ev-launch"
# worker bytes are bound by the manifest; do not re-sign or mutate them.
cp packaging/macos/Info.plist "$app/Contents/Info.plist"
cp packaging/macos/ev.icns "$app/Contents/Resources/"
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $version" "$app/Contents/Info.plist"
/usr/libexec/PlistBuddy -c "Set :CFBundleVersion $build" "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
for binary in ev ev-view ev-validate; do
    codesign --force --sign - "$app/Contents/MacOS/$binary"
done
codesign --force --sign - "$app"
codesign --verify --deep --strict --verbose=2 "$app"
archive="ev-$version-macos-$arch.zip"
ditto -c -k --sequesterRsrc --keepParent "$app" "$work/$archive"
# replace the previous local bundle only after signing and archiving succeed.
rm -rf dist/ev.app
mv "$app" dist/ev.app
mv -f "$work/$archive" "dist/$archive"
echo "created $root/dist/ev.app and $root/dist/$archive (ad-hoc signed, not notarized)"
