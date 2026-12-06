#!/bin/sh
set -eu

if [ "$#" -ne 1 ]; then
    echo 'usage: sh verification/ev-open/reproduce.sh OUTPUT_DIRECTORY' >&2
    exit 2
fi
mkdir -p "$1"
output=$(CDPATH= cd -- "$1" && pwd)
if [ -n "$(ls -A "$output")" ]; then
    echo 'the output directory must be empty' >&2
    exit 2
fi
root=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
cd "$root"
source=crates/ev-desk/src/auto/offscreen.rs
git diff --quiet HEAD -- "$source" || {
    echo "start with a clean $source" >&2
    exit 1
}
original=$(mktemp)
cp "$source" "$original"
trap 'cp "$original" "$source"; rm -f "$original"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM
python3 - "$source" <<'PY'
from pathlib import Path
import sys

source = Path(sys.argv[1])
text = source.read_text()
old = "            desk.sidebar_open = false;"
new = "            if desk.local.is_none() {\n                desk.sidebar_open = false;\n            }"
assert text.count(old) == 1
capture = Path("verification/ev-open/capture-test.rs").read_text()
source.write_text(text.replace(old, new) + "\n" + capture)
PY
EV_LOCAL_CAPTURE="$output" cargo test -p ev-desk --all-features --lib \
    auto::offscreen::local_open_rendered_evidence -- --exact --nocapture
