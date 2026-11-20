#!/bin/sh
# Requires Linux, rustc, a C compiler and libEGL.so.1 + libOpenGL.so.0.
set -eu
if [ "$#" -ne 1 ]; then echo "usage: sh $0 PACKET_DIR" >&2; exit 2; fi
input=$(realpath "$1")
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT HUP INT TERM
"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -O2 -c egl.c -o "$tmp/egl.o"
"${RUSTC:-rustc}" --edition 2024 -D warnings -O series.rs -o "$tmp/series" \
  -C "link-arg=$tmp/egl.o" -C link-arg=-l:libEGL.so.1 -C link-arg=-l:libOpenGL.so.0
"$tmp/series" "$input"
