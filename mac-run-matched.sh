#!/bin/bash
set -euo pipefail
p=$1
cd "$p/repo"
[[ $(git rev-parse HEAD) == b94a881350537f1901edb899800ba31ac71104c7 ]]
[[ -f "$p/mac-base-probe" ]]
git restore --worktree crates/ev-session/src/context.rs
git checkout -q --detach a01d171c1fbe3abed23e461e6aa2b5f1a0ea54b8
python3 - "$p/context-probe.rs" <<'PY'
from pathlib import Path
import sys
p=Path("crates/ev-session/src/context.rs")
s=p.read_text()
assert s.rstrip().endswith("}")
i=s.rfind("}")
p.write_text(s[:i]+Path(sys.argv[1]).read_text()+s[i:])
PY
git rev-parse HEAD
shasum -a256 "$p/context-probe.rs"
CARGO_TARGET_DIR="$p/mac-target" CARGO_BUILD_JOBS=3 CARGO_INCREMENTAL=0 cargo test --locked --release -p ev-session --features perf --lib --no-run >"$p/mac-head-build.log" 2>&1
tail -8 "$p/mac-head-build.log"
b=$(sed -n 's/.*Executable unittests.*(\(.*\))/\1/p' "$p/mac-head-build.log")
"$b" --list | grep matched_prepare_context_probe
cp "$b" "$p/mac-head-probe"
shasum -a256 "$p/mac-base-probe" "$p/mac-head-probe"
if cmp -s "$p/mac-base-probe" "$p/mac-head-probe"; then echo "ERROR: identical binaries"; exit 2; fi
git restore --worktree crates/ev-session/src/context.rs
git status --short
mkdir -p "$p/mac-fixture-env"/{home,ev,codex,tmp,config}
for direction in base head head base; do
    for scenario in plain-warm skill-1048576; do
        echo "=== $direction $scenario ==="
        env -i HOME="$p/mac-fixture-env/home" EV_HOME="$p/mac-fixture-env/ev" CODEX_HOME="$p/mac-fixture-env/codex" TMPDIR="$p/mac-fixture-env/tmp" XDG_CONFIG_HOME="$p/mac-fixture-env/config" PATH=/usr/bin:/bin EV_CONTEXT_SCENARIO="$scenario" EV_CONTEXT_REPS=2000 "$p/mac-$direction-probe" --ignored --exact context::tests::matched_prepare_context_probe --nocapture --test-threads=1
    done
done
