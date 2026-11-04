#!/bin/sh
set -eu

# render SIZE NAME: 32 px and below use the heavier small-size drawing.
render() {
    local svg="$root/packaging/macos/ev.svg"
    [ "$1" -gt 32 ] || svg=$root/packaging/macos/ev-small.svg
    rsvg-convert -w "$1" -h "$1" "$svg" -o "$2"
}

main() {
    local size
    command -v rsvg-convert >/dev/null 2>&1 || {
        echo 'install librsvg (brew install librsvg) to regenerate the icon' >&2
        exit 1
    }
    root=$(CDPATH= cd -- "${0%/*}/../.." && pwd)
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT HUP INT TERM
    mkdir "$work/ev.iconset"
    for size in 16 32 128 256 512; do
        render "$size" "$work/ev.iconset/icon_${size}x${size}.png"
        render $((size * 2)) "$work/ev.iconset/icon_${size}x${size}@2x.png"
    done
    iconutil -c icns "$work/ev.iconset" -o "$work/ev.icns"
    cp "$work/ev.icns" "$root/packaging/macos/ev.icns"
}

main "$@"
