# #2339 evidence

- Exact branch head: a017838ea0e229fdd7465328933312881dbcb86e.
- Initial base: 88286f054cc345add8c0b2c40b88e451d8904648.
- Candidate after #2337 and Swift-only #2340: c2cb2b27a1ad404f99d6345c77b261d773dcc805; tree 97e4bcc78fa54aad37b8a40fe2e4dfbd29a895e9; Rust subtree 8e1b6d7f09d4b861d7f74df3e4f729257a962402.
- Mac initial branch exact scope, release builds `cargo test --locked --offline --release -j2 -p ev-protocol -p ev-client -- --test-threads=1`; `cargo test --locked --offline --release -p ev-live --test live archives:: -- --test-threads=1`; `cargo test --locked --offline --release -p ev-desk --test desk feed_turn_rows:: -- --test-threads=1`. All pass.
- Bench build: matched built-in message_fold release benchmark (`cargo bench --locked --offline --bench message_fold -p ev-protocol -j2 --no-run`), separately compiled binaries saved. A first baseline build incorrectly reused shared target artifacts (same binary hash; discarded). Forced baseline build by touching base protocol files and independently verified distinct hashes before measurements. No measurements yet.
- These are CPU and scripted interaction tests. No physical-frame/FPS claim.
b87309bcd088e151c32e17f510016bdd72fec446f0f41fb6c99d4711947518e7  /tmp/dot-ev2338-c.JBCweJ/message-fold-base
d2e5b46171330f9f3e2e2c6dae0687baee48b9593a338cdfb2e91760517feb1e  /tmp/dot-ev2338-c.JBCweJ/message-fold-head

## Current integrated tree verification

XPS debug (exact integrated source archive c2cb2b27):
```
cargo test --locked --offline -p ev-protocol -p ev-client -- --test-threads=1
cargo test --locked --offline -p ev-session --lib identity_names_the_volume_copies_this_session_owns -- --test-threads=1
cargo test --locked --offline -p ev-session --lib volumes::tests -- --test-threads=1
cargo test --locked --offline -p ev-server --lib -- --test-threads=1
cargo check --locked --offline -p ev-desk --features linux-preview
```
Results: client 247/3 ignored +5 integration; protocol 177+189+1; current session identity 1; volume tests 48; server 422/8 ignored; Linux native-preview compile all passed. No failures.

SHA256 of the integrated source archive's protocol event and peer test sources independently matched between Mac and XPS:
```
8101046e646022923edc7e3b1cebb5e0cd5d9b227194730c036348495a3adad6  crates/ev-protocol/src/event.rs
1a25eacda188603cd198b194e191fb0d8ef2e888f055804255f1d3cf914c200e  crates/ev-session/src/peers/tests.rs
```

## Matched release replay measurements (Mac mini, arm64)

Same built-in benchmark, two saved exact revision binaries above; 6 alternating AB/BA pairs, 20 replays per fixture per process. Each pair executes one revision then the other. Full raw JSONL and /usr/bin/time -l outputs in perf/. Median per-pair relative change and median across process medians (ms):

| Case | Base | Head | Paired median delta | Range of paired deltas |
|---|---:|---:|---:|---:|
| 400-turn session (4001 events) | 4.389 | 4.498 | +1.71% | -1.36% to +6.51% |
| opaque provider replay (66 events) | 1.294 | 1.249 | -2.62% | -14.64% to +5.13% |

Peak RSS process median 689,684,480 → 689,520,640 bytes, approximately unchanged. The small deltas are not a measured win or a guarantee of no regressions beyond this workload; there may have been a brief separate metadata-only disk inventory during an unknown pair, no cleanup ran. No frame timing inference.

## EV Profiler verification

Actual native Time Profiler captures of both benchmark binaries, with EV_MESSAGE_FOLD_ITERATIONS=64 and `ev-profiler record DIR --time-limit 8s -- BINARY`; raw Instruments time-profile XML gzipped and summary/top JSON included. Diff used `ev-profiler diff BEFORE AFTER --alias message-fold-base=message-fold-head --cost total --limit 20` to match module names. Base 827 samples over 872ms recorded; head 988 samples over 1.06s. Weighted shares (not measured function durations): AuthoritativeState::apply 51.75%→49.80%; prepare_event 7.98%→4.86%; retain 33.01%→31.07%. Absolute capture weight differs; do not claim a speedup from these shares. Instrumentation timings separately recorded; repeated uninstrumented measurements are the appropriate bounded comparison.

Initial strict lint found one formatting-only warning (explicit unit-pattern): authority/text.rs uses `retired_workspace_base: _` rather than `()`. The append-only fix is head 2b9e7b846b23f324ef178e870a040447bd7443fa. Local integration on a31119a61d5e788b5f4bafc78c623edf3b3677f9 is 2a734b5a5024baf3482375ef3a041d936c23e411, tree 032808893514047d7e77ca92e624a30c7c33243a; precisely one unit-pattern token change from the tested c2cb2b2 tree. The source file SHA256 on both Mac and XPS is c3161ca3a72dcaf565086202b1062fff0f52d5d3e60eb8e52db1a3e2d880a01c. Tests and replay profiles above measure a017838/c2cb2b2 before the lint-only token change; no runtime behavior or performance gain implied by this correction.

After final unit-pattern fix, strict Clippy on candidate 2a734b5 passed:
`cargo clippy --locked --offline -p ev-protocol -p ev-client -p ev-live -p ev-session -p ev-tools --all-targets -- -D warnings`. Protocol tests rerun: 177 unit, 189 integration, 1 doc pass.

After G #2341 landed on main e7380622ef395b80a32d9bc4f3bc7b180798cc81, both C commits cherry-picked cleanly (no conflicts or remote history rewrite): integration candidate f0bc38469e74f701390c4ea9670419aae01e439a, tree 316c721bd05bfb2c8a0073c4bb8ceccf4909bedd. Delta from 2a734b5 is exactly six G source paths; checksummed changed files and verified deleted files on XPS against Mac candidate in g-integration-sha256.txt. Targeted integration verification follows.

Latest integration f0bc384 all tests green:
- strict Clippy all-targets protocol/client/live/session/tools, no warnings, 12.14s
- current `session_self` volume-identity 1/1; `volumes::tests` 48/48; `listing::` 18/18
- server retired-contract refusal regressions 3/3; archive receipt preservation control 1/1
- Linux Desk preview compile check passed
- all prior full protocol/client/server tests and Mac scripted native-platform checks listed above. No performance claim beyond the measured branch workload.

The XPS task checkout was disposable; all changed G files matched the integration candidate, compiler cache was task-owned/shared only. Mac task-owned C target (530 MiB) removed after preserving logs and saved benchmark binaries; no shared or active targets removed by this lane.
