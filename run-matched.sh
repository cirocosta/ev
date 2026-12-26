#!/usr/bin/env bash
set -euo pipefail
x=$1
cd "$x/repo"
export PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR="$x/target" CARGO_BUILD_JOBS=3 CARGO_INCREMENTAL=0
[[ $(git rev-parse HEAD) == b94a881350537f1901edb899800ba31ac71104c7 ]]
[[ -f "$x/base-probe" ]]
git restore --worktree crates/ev-session/src/context.rs
git checkout --quiet --detach a01d171c1fbe3abed23e461e6aa2b5f1a0ea54b8
python3 - "$x/context-probe.rs" <<'PY'
from pathlib import Path
import sys
p=Path("crates/ev-session/src/context.rs")
s=p.read_text()
assert s.rstrip().endswith("}")
i=s.rfind("}")
p.write_text(s[:i]+Path(sys.argv[1]).read_text()+s[i:])
PY
sha256sum "$x/context-probe.rs"
git rev-parse HEAD
nice -n 8 taskset -c 6-8 cargo test --locked --release -p ev-session --features perf --lib --no-run >"$x/head-build.log" 2>&1
tail -8 "$x/head-build.log"
b=$(sed -n 's/.*Executable unittests.*(\(.*\))/\1/p' "$x/head-build.log")
"$b" --list | grep matched_prepare_context_probe
cp "$b" "$x/head-probe"
sha256sum "$x/base-probe" "$x/head-probe"
if cmp -s "$x/base-probe" "$x/head-probe"; then echo "ERROR: identical binaries"; exit 2; fi
mkdir -p "$x/fixture-env"/{home,ev,codex,tmp,config}
# Use only fixture-specific empty home/config and no inherited credentials.
for direction in base head head base; do
    for scenario in plain-first plain-warm skill-4096 skill-65536 skill-1048576; do
        echo "=== $direction $scenario ==="
        env -i HOME="$x/fixture-env/home" EV_HOME="$x/fixture-env/ev" CODEX_HOME="$x/fixture-env/codex" TMPDIR="$x/fixture-env/tmp" XDG_CONFIG_HOME="$x/fixture-env/config" PATH=/usr/bin:/bin EV_CONTEXT_SCENARIO="$scenario" EV_CONTEXT_REPS=2000 taskset -c 4 "$x/$direction-probe" --ignored --exact context::tests::matched_prepare_context_probe --nocapture --test-threads=1
    done
done
