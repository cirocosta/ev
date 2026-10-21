#!/bin/sh
set -eu
command -v rsvg-convert >/dev/null 2>&1 || { echo 'install librsvg (brew install librsvg) to regenerate the icon' >&2; exit 1; }
root=$(CDPATH= cd -- "${0%/*}/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT HUP INT TERM
mkdir "$work/ev.iconset"
for size in 16 32 128 256 512; do
    rsvg-convert -w "$size" -h "$size" "$root/packaging/macos/ev.svg" -o "$work/ev.iconset/icon_${size}x${size}.png"
    double=$((size * 2))
    rsvg-convert -w "$double" -h "$double" "$root/packaging/macos/ev.svg" -o "$work/ev.iconset/icon_${size}x${size}@2x.png"
done
iconutil -c icns "$work/ev.iconset" -o "$work/ev.icns"
rsvg-convert -w 256 -h 256 "$root/packaging/macos/ev.svg" -o "$work/ev-icon.png"
cp "$work/ev.icns" "$root/packaging/macos/ev.icns"
cp "$work/ev-icon.png" "$root/docs/images/ev-icon.png"
