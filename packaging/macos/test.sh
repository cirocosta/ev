#!/bin/sh
set -eu

CASK_URL=https://example.com/ev.zip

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

# set_plist KEY VALUE: change the fixture bundle before archiving it again.
set_plist() {
    /usr/libexec/PlistBuddy -c "Set :$1 $2" "$work/archive/ev.app/Contents/Info.plist"
}

archive_fixture() {
    rm -f "$zip"
    ditto -c -k --keepParent "$work/archive/ev.app" "$zip"
}

test_plist() {
    plutil -lint packaging/macos/Info.plist
    [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' packaging/macos/Info.plist)" = ev-launch ]
    [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' packaging/macos/Info.plist)" = dev.ev.view ]
    pass 'bundle plist identity and executable'
}

test_launcher() {
    local macos="$work/app with spaces/Contents/MacOS" status=0
    mkdir -p "$macos"
    cp packaging/macos/ev-launch "$macos/"
    cat >"$macos/ev" <<'STUB'
#!/bin/sh
printf '%s\n' "$@"
exit 37
STUB
    chmod +x "$macos/ev"
    PATH=/nonexistent "$macos/ev-launch" 'a b' '--flag' >"$work/args" || status=$?
    [ "$status" = 37 ]
    printf '%s\n' view --exec 'a b' --flag >"$work/expected"
    cmp "$work/expected" "$work/args"
    pass 'launcher forwards arguments and exit status without PATH tools'
}

test_bundle_inputs() {
    reject 'invalid bundle version' env MACOS_VERSION=../bad packaging/macos/bundle.sh
    reject 'invalid bundle build' env MACOS_BUILD=1.2 packaging/macos/bundle.sh
    reject 'empty bundle version' env MACOS_VERSION= packaging/macos/bundle.sh
    reject 'multiline bundle version' env MACOS_VERSION="0.1.0
bad" packaging/macos/bundle.sh
}

test_cask_inputs() {
    reject 'missing cask arguments' packaging/macos/cask.sh
    reject 'invalid cask version' packaging/macos/cask.sh missing ../bad arm64 "$CASK_URL"
    reject 'invalid cask architecture' packaging/macos/cask.sh missing 0.1.0 universal "$CASK_URL"
    reject 'mismatched cask archive' packaging/macos/cask.sh missing 0.1.0 arm64 "$CASK_URL"
    reject 'missing cask archive' packaging/macos/cask.sh "$zip" 0.1.0 arm64 "$CASK_URL"
    printf invalid >"$zip"
    reject 'HTTP cask URL' packaging/macos/cask.sh "$zip" 0.1.0 arm64 http://example.com/ev.zip
    reject 'Ruby injection URL' packaging/macos/cask.sh "$zip" 0.1.0 arm64 'https://example.com/#{exit}.zip'
    reject 'multiline cask URL' packaging/macos/cask.sh "$zip" 0.1.0 arm64 'https://example.com/ev.zip
bad'
    reject 'invalid ZIP contents' packaging/macos/cask.sh "$zip" 0.1.0 arm64 "$CASK_URL"
}

test_cask_output() {
    local sha intel="$work/ev-0.1.0-macos-x86_64.zip"
    mkdir -p "$work/archive/ev.app/Contents"
    cp packaging/macos/Info.plist "$work/archive/ev.app/Contents/"
    archive_fixture
    packaging/macos/cask.sh "$zip" 0.1.0 arm64 "$CASK_URL" >"$work/ev.rb"
    sha=$(shasum -a 256 "$zip" | awk '{print $1}')
    grep -Fq "sha256 \"$sha\"" "$work/ev.rb"
    grep -Fq 'depends_on arch: :arm' "$work/ev.rb"
    grep -Fq 'binary "#{appdir}/ev.app/Contents/MacOS/ev-view"' "$work/ev.rb"
    if command -v ruby >/dev/null 2>&1; then ruby -c "$work/ev.rb"; fi
    pass 'cask generator hashes exact ZIP and emits Ruby app and binary declarations'
    cp "$zip" "$intel"
    packaging/macos/cask.sh "$intel" 0.1.0 x86_64 "$CASK_URL" >"$work/intel.rb"
    grep -Fq 'depends_on arch: :intel' "$work/intel.rb"
    pass 'Intel cask declaration (metadata fixture, not an Intel runtime test)'
}

test_cask_archive_mismatch() {
    set_plist CFBundleShortVersionString 0.2.0
    archive_fixture
    reject 'mismatched bundle version' packaging/macos/cask.sh "$zip" 0.1.0 arm64 "$CASK_URL"
    set_plist CFBundleShortVersionString 0.1.0
    set_plist LSMinimumSystemVersion 14.0
    archive_fixture
    reject 'mismatched bundle OS floor' packaging/macos/cask.sh "$zip" 0.1.0 arm64 "$CASK_URL"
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
    zip="$work/ev-0.1.0-macos-arm64.zip"
    for file in packaging/macos/*.sh packaging/macos/ev-launch; do sh -n "$file"; done
    pass 'shell syntax (not runtime coverage)'
    test_plist
    test_launcher
    test_bundle_inputs
    test_cask_inputs
    test_cask_output
    test_cask_archive_mismatch
    if [ -n "${EV_TEST_MACOS_APP-}" ]; then test_built_app; fi
    echo 'PASS all local packaging tests (no GUI launch in this suite)'
}

main "$@"
