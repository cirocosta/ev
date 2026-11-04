#!/bin/sh
# generates local release preparation only; no artifacts or tap are published.
set -eu

fail() {
    echo "cask: $*" >&2
    exit 1
}

# check_inputs ZIP VERSION ARCH URL: reject values before they reach the Ruby output.
check_inputs() {
    local zip="$1" version="$2" arch="$3" url="$4"
    case "$version" in *[!0-9.]*) fail 'version must contain only digits and dots' ;; esac
    [ "$(printf '%s' "$url" | tr -d '\r\n')" = "$url" ] || fail 'URL must be a single line'
    printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' || fail 'version must be three numeric components'
    case "$arch" in arm64 | x86_64) ;; *) fail 'architecture must be arm64 or x86_64' ;; esac
    [ "${zip##*/}" = "ev-$version-macos-$arch.zip" ] || fail 'ZIP filename must match version and architecture'
    [ -f "$zip" ] || fail 'ZIP does not exist'
    printf '%s\n' "$url" | grep -Eq '^https://[A-Za-z0-9][A-Za-z0-9.-]*(:[0-9]+)?/[A-Za-z0-9._~/%?=&+:#@-]+$' || fail 'provide an HTTPS artifact URL without whitespace or Ruby escapes'
}

# check_archive ZIP VERSION: the bundle inside must match what the cask declares.
check_archive() {
    local zip="$1" version="$2" plist
    unzip -tq "$zip" >/dev/null || fail 'ZIP is not a valid archive'
    unzip -Z1 "$zip" | grep -Fxq 'ev.app/Contents/Info.plist' || fail 'ZIP must contain ev.app'
    plist="$work/Info.plist"
    unzip -p "$zip" ev.app/Contents/Info.plist >"$plist"
    [ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist")" = "$version" ] || fail 'bundle version does not match the cask version'
    [ "$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$plist")" = 13.0 ] || fail 'bundle minimum macOS does not match the cask'
}

main() {
    [ "$#" -eq 4 ] || fail 'usage: cask.sh ZIP VERSION ARCH HTTPS_URL'
    local zip="$1" version="$2" arch="$3" url="$4" sha cpu
    check_inputs "$zip" "$version" "$arch" "$url"
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT HUP INT TERM
    check_archive "$zip" "$version"
    sha=$(shasum -a 256 "$zip" | awk '{print $1}')
    case "$arch" in arm64) cpu=arm ;; x86_64) cpu=intel ;; esac
    cat <<CASK
# Local preparation only: publish and verify the artifact before using this cask.
# Only arm64 has been tested; x86_64 requires native build and runtime validation.
cask "ev" do
  version "$version"
  sha256 "$sha"

  url "$url"
  name "ev"
  desc "Native session viewer and CLI"
  homepage "https://github.com/cirocosta/ev"

  depends_on arch: :$cpu
  depends_on macos: ">= :ventura"

  app "ev.app"
  binary "#{appdir}/ev.app/Contents/MacOS/ev"
  binary "#{appdir}/ev.app/Contents/MacOS/ev-view"
end
CASK
}

main "$@"
