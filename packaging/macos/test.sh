#!/bin/sh
set -eu
root=$(CDPATH= cd -- "${0%/*}/../.." && pwd)
cd "$root"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT HUP INT TERM
pass() { echo "PASS $*"; }
reject() {
    name=$1
    shift
    if "$@" >"$work/stdout" 2>"$work/stderr"; then
        echo "FAIL $name: unexpectedly succeeded" >&2
        exit 1
    fi
    pass "$name"
}
for file in packaging/macos/*.sh packaging/macos/ev-launch; do sh -n "$file"; done
pass 'shell syntax (not runtime coverage)'
plutil -lint packaging/macos/Info.plist
[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' packaging/macos/Info.plist)" = ev-launch ]
[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' packaging/macos/Info.plist)" = dev.ev.view ]
pass 'bundle plist identity and executable'
mkdir -p "$work/app with spaces/Contents/MacOS"
cp packaging/macos/ev-launch "$work/app with spaces/Contents/MacOS/"
cat >"$work/app with spaces/Contents/MacOS/ev" <<'STUB'
#!/bin/sh
printf '%s\n' "$@"
exit 37
STUB
chmod +x "$work/app with spaces/Contents/MacOS/ev"
status=0
PATH=/nonexistent "$work/app with spaces/Contents/MacOS/ev-launch" 'a b' '--flag' >"$work/args" || status=$?
[ "$status" = 37 ]
printf '%s\n' view --exec 'a b' --flag >"$work/expected"
cmp "$work/expected" "$work/args"
pass 'launcher forwards arguments and exit status without PATH tools'
reject 'invalid bundle version' env MACOS_VERSION=../bad packaging/macos/bundle.sh
reject 'invalid bundle build' env MACOS_BUILD=1.2 packaging/macos/bundle.sh
reject 'empty bundle version' env MACOS_VERSION= packaging/macos/bundle.sh
reject 'multiline bundle version' env MACOS_VERSION="0.1.0
bad" packaging/macos/bundle.sh
reject 'missing cask arguments' packaging/macos/cask.sh
reject 'invalid cask version' packaging/macos/cask.sh missing ../bad arm64 https://example.com/ev.zip
reject 'invalid cask architecture' packaging/macos/cask.sh missing 0.1.0 universal https://example.com/ev.zip
reject 'mismatched cask archive' packaging/macos/cask.sh missing 0.1.0 arm64 https://example.com/ev.zip
zip="$work/ev-0.1.0-macos-arm64.zip"
reject 'missing cask archive' packaging/macos/cask.sh "$zip" 0.1.0 arm64 https://example.com/ev.zip
printf invalid >"$zip"
reject 'HTTP cask URL' packaging/macos/cask.sh "$zip" 0.1.0 arm64 http://example.com/ev.zip
reject 'Ruby injection URL' packaging/macos/cask.sh "$zip" 0.1.0 arm64 'https://example.com/#{exit}.zip'
reject 'multiline cask URL' packaging/macos/cask.sh "$zip" 0.1.0 arm64 'https://example.com/ev.zip
bad'
reject 'invalid ZIP contents' packaging/macos/cask.sh "$zip" 0.1.0 arm64 https://example.com/ev.zip
rm "$zip"
mkdir -p "$work/archive/ev.app/Contents"
cp packaging/macos/Info.plist "$work/archive/ev.app/Contents/"
ditto -c -k --keepParent "$work/archive/ev.app" "$zip"
packaging/macos/cask.sh "$zip" 0.1.0 arm64 https://example.com/ev.zip >"$work/ev.rb"
sha=$(shasum -a 256 "$zip" | awk '{print $1}')
grep -Fq "sha256 \"$sha\"" "$work/ev.rb"
grep -Fq 'depends_on arch: :arm' "$work/ev.rb"
grep -Fq 'binary "#{appdir}/ev.app/Contents/MacOS/ev-view"' "$work/ev.rb"
if command -v ruby >/dev/null 2>&1; then ruby -c "$work/ev.rb"; fi
pass 'cask generator hashes exact ZIP and emits Ruby app and binary declarations'
intel="$work/ev-0.1.0-macos-x86_64.zip"
cp "$zip" "$intel"
packaging/macos/cask.sh "$intel" 0.1.0 x86_64 https://example.com/ev.zip >"$work/intel.rb"
grep -Fq 'depends_on arch: :intel' "$work/intel.rb"
pass 'Intel cask declaration (metadata fixture, not an Intel runtime test)'
/usr/libexec/PlistBuddy -c 'Set :CFBundleShortVersionString 0.2.0' "$work/archive/ev.app/Contents/Info.plist"
rm "$zip"
ditto -c -k --keepParent "$work/archive/ev.app" "$zip"
reject 'mismatched bundle version' packaging/macos/cask.sh "$zip" 0.1.0 arm64 https://example.com/ev.zip
/usr/libexec/PlistBuddy -c 'Set :CFBundleShortVersionString 0.1.0' "$work/archive/ev.app/Contents/Info.plist"
/usr/libexec/PlistBuddy -c 'Set :LSMinimumSystemVersion 14.0' "$work/archive/ev.app/Contents/Info.plist"
rm "$zip"
ditto -c -k --keepParent "$work/archive/ev.app" "$zip"
reject 'mismatched bundle OS floor' packaging/macos/cask.sh "$zip" 0.1.0 arm64 https://example.com/ev.zip
if [ -n "${EV_TEST_MACOS_APP-}" ]; then
    codesign --verify --deep --strict --verbose=2 "$EV_TEST_MACOS_APP"
    for manifest in "$EV_TEST_MACOS_APP"/Contents/MacOS/ev-workers/*/manifest.json; do
        [ -f "$manifest" ] || continue
        bundle_dir=${manifest%/manifest.json}
        cargo run --quiet --release -p ev-remote --bin ev-worker-bundle -- --verify \
            "$EV_TEST_MACOS_APP/Contents/MacOS" "${bundle_dir##*/}"
    done
    pass 'signed app and any bundled immutable portable workers verify'
fi
echo 'PASS all local packaging tests (no GUI launch in this suite)'
