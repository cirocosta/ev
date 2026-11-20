#!/bin/sh
# Requires Linux, rustc, a C compiler and libEGL.so.1 + libOpenGL.so.0.
set -eu
if [ "$#" -ne 1 ]; then echo "usage: sh $0 /path/to/output.ppm" >&2; exit 2; fi
out=$(realpath -m "$1")
cd "$(dirname "$0")"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT HUP INT TERM
"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -O2 -c egl.c -o "$tmp/egl.o"
"${RUSTC:-rustc}" --edition 2024 -D warnings -O main.rs -o "$tmp/probe" \
  -C "link-arg=$tmp/egl.o" -C link-arg=-l:libEGL.so.1 -C link-arg=-l:libOpenGL.so.0
"$tmp/probe" "$out"
