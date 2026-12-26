#!/usr/bin/env bash
set -euo pipefail
x=$1
cd "$x/repo"
export PATH="$HOME/.cargo/bin:$PATH" CARGO_TARGET_DIR="$x/target" CARGO_BUILD_JOBS=3 CARGO_INCREMENTAL=0
python3 - <<'PY'
from pathlib import Path
p=Path("crates/ev-session/src/linked_status.rs")
s=p.read_text()
assert s.count("&& current_parent(&inner, parent, incarnation, lineage)") == 1
p.write_text(s.replace("&& current_parent(&inner, parent, incarnation, lineage)", "&& true"))
PY
set +e
nice -n 8 taskset -c 6-8 cargo test --locked -p ev-session --lib linked_observation_rejects_cancelled_owned_worker_and_stale_final_parent >"$x/mutant-final.log" 2>&1
rc=$?
set -e
echo "mutation-final-exit=$rc"
tail -25 "$x/mutant-final.log"
[[ $rc == 101 ]]
grep -q 'left: ObservedRunning' "$x/mutant-final.log"
sha256sum "$x/target/debug/deps/ev_session-908029845809e6a7" "$x/mutant-final.log"
git restore --worktree crates/ev-session/src/linked_status.rs
python3 - <<'PY'
from pathlib import Path
p=Path("crates/ev-server/src/api.rs")
s=p.read_text()
old='''&& (matches!(route.handler, Handler::SessionPage)
                    || route.path == routes::LINKED_STATUS_PATH)'''
assert s.count(old)==1
p.write_text(s.replace(old,'&& matches!(route.handler, Handler::SessionPage)'))
PY
set +e
nice -n 8 taskset -c 6-8 cargo test --locked -p ev-server --lib linked_status_contract_and_bounds >"$x/mutant-duplicate.log" 2>&1
rc=$?
set -e
echo "mutation-duplicate-exit=$rc"
tail -25 "$x/mutant-duplicate.log"
[[ $rc == 101 ]]
grep -q 'left: 200' "$x/mutant-duplicate.log"
sha256sum "$x/target/debug/deps/ev_server-c0cc0b1da140da49" "$x/mutant-duplicate.log"
git restore --worktree crates/ev-server/src/api.rs
git diff --exit-code
git write-tree
