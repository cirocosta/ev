#!/usr/bin/env bash
set -euo pipefail
p=$1
repo=$2
target=$3
platform=$4
cd "$repo"
[[ $(git rev-parse HEAD) == 6ed7708dfe62cc0ebd1e99dfdd09793b73b66e70 ]]
[[ -f "$p/$platform-base-probe" ]]
git restore --worktree crates/ev-session/src/context.rs
git checkout -q --detach ec93c021a82064f10998b30ec0ac86dad81fb5ae
python3 - "$p/context-probe.rs" "$p/identity-probe.rs" <<'PY'
from pathlib import Path
import sys
p=Path("crates/ev-session/src/context.rs");s=p.read_text();assert s.rstrip().endswith("}")
i=s.rfind("}")
p.write_text(s[:i]+Path(sys.argv[1]).read_text()+Path(sys.argv[2]).read_text()+s[i:])
PY
git rev-parse HEAD
if [[ "$platform" == mac ]]; then
    shasum -a256 "$p/context-probe.rs" "$p/identity-probe.rs"
    CARGO_TARGET_DIR="$target" CARGO_BUILD_JOBS=3 CARGO_INCREMENTAL=0 cargo test --locked --release -p ev-session --features perf --lib --no-run >"$p/$platform-head-build.log" 2>&1
else
    sha256sum "$p/context-probe.rs" "$p/identity-probe.rs"
    export PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR="$target" CARGO_BUILD_JOBS=3 CARGO_INCREMENTAL=0
    nice -n 8 taskset -c 6-8 cargo test --locked --release -p ev-session --features perf --lib --no-run >"$p/$platform-head-build.log" 2>&1
fi
tail -8 "$p/$platform-head-build.log"
b=$(sed -n 's/.*Executable unittests.*(\(.*\))/\1/p' "$p/$platform-head-build.log")
"$b" --list | grep matched_prepare_context_probe
"$b" --list | grep captured_skill_identity_controls
cp "$b" "$p/$platform-head-probe"
if [[ "$platform" == mac ]]; then shasum -a256 "$p/$platform-base-probe" "$p/$platform-head-probe"; else sha256sum "$p/$platform-base-probe" "$p/$platform-head-probe"; fi
if cmp -s "$p/$platform-base-probe" "$p/$platform-head-probe"; then echo "ERROR identical binaries"; exit 2; fi
git restore --worktree crates/ev-session/src/context.rs
test -z "$(git status --short)"
e="$p/$platform-fixture-env"
mkdir -p "$e"/{home,ev,codex,tmp,config}
function clean_run() {
    local revision=$1; shift
    local runner=()
    if [[ "$platform" == xps ]]; then runner=(taskset -c 4); fi
    env -i HOME="$e/home" EV_HOME="$e/ev" CODEX_HOME="$e/codex" TMPDIR="$e/tmp" XDG_CONFIG_HOME="$e/config" PATH=/usr/bin:/bin EV_CONTEXT_SCENARIO="${scenario:-plain-warm}" EV_CONTEXT_REPS=2000 "${runner[@]}" "$p/$platform-$revision-probe" "$@"
}
for revision in base head; do
    clean_run "$revision" context::tests --test-threads=1 >"$p/$platform-tests-$revision.log" 2>&1
    tail -8 "$p/$platform-tests-$revision.log"
done
if [[ "$platform" == xps ]]; then
    echo "TIMING_READY: awaiting quiet-slot approval"
    for ((waited=0; waited<300; waited++)); do
        [[ -f "$p/timing-approved" ]] && break
        sleep 1
    done
    [[ -f "$p/timing-approved" ]]
fi
for revision in base head head base; do
    for scenario in plain-first plain-warm skill-1048576; do
        echo "=== $revision $scenario ==="
        clean_run "$revision" --ignored --exact context::tests::matched_prepare_context_probe --nocapture --test-threads=1
    done
done
