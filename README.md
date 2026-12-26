# EV #2338 H4: required network session event lineage

Exact integrated candidate `b958dff090151ecde5fe3e3e68a1e338d8dd56f5` (tree `7ade9206d814e82697c50fb7c08f82983ac377c9`) on main `51ca7c8687e80ad125235dbf4b3e0c9693f9b52b`.

Scope: require network event-response identity and remove unnamed-server mode. Keep valid named cursor comparison, unpinned caller, reset/recovery, offline unbound cache reading, and generic response headers. No per-record logic change, no latency/FPS claim. The tests use disposable local fixtures and no user sessions or provider accounts.

## Mac native

Mac18,5 / macOS 27.2.1; rustc 1.99.1. Locked release tests. Client/Swift compiled at 8ebd85bf above H2; server/CLI/live at 2a82adaa (same client/Swift/production source; two additional server test fixtures corrected). Shared target contamination on the earlier H1 build was discarded: exact H2 source files/manifests were touched and compiled anew with the exclusive target. The passing test binary identity for client/server is recorded.

- EvKit 512 passed in 24 suites. Actual stub network responses without/malformed identity fail before replay and preserve cached records. The same new isolated admission test failed on exact H1 production Follow.swift (old behavior accepted missing lineage), then passed on candidate after restoration.
- Rust client 250 passed, 3 ignored.
- Server 419 passed, 8 ignored (full suite; includes both loaded/dormant and full/compact stream header checks, missing attachment rejection, and named remote voice).
- CLI binary unit tests 604 passed, 2 ignored.
- EV live lib 308 passed, 1 ignored.
- EV live client suite first passed 63 and failed 1 explicit legacy-only route-migration expectation. The test was corrected to assert current named same-life continuation, including old-route invalidation and no missing/repeated event. The corrected exact test suite passed on XPS below; not rerun on Mac, whose target was released for other work.

## Linux XPS exact integrated target

Linux x86_64, rustc 1.99.1, locked offline debug tests. Transferred exact archive of integrated source with final client test-only update and touched Rust source/manifests. All **2,344** tracked file SHA256 values matched between the local integrated worktree and XPS scratch copy (manifest SHA256 6ed043fbd3bd298809fc049071c256d1773db36664301733229cb8f6c3520280). Client tests ran before the final *only* EV live integration fixture correction; their crate source is unchanged. Tested the full current source for remaining tests.

- Client 251 passed, 3 ignored (Linux-specific tests included).
- Server stream 34 passed; server voice 12 passed.
- CLI bin 603 passed, 3 ignored.
- EV live lib 308 passed, 1 ignored.
- EV live client integration 64 passed (includes corrected named route-migration expectation).

```sh
# Mac
swift test --package-path apps/ios/EvKit --scratch-path BUILD
cargo test --locked --release -p ev-client --lib -- --test-threads=4
cargo test --locked --release -p ev-server --lib -- --test-threads=4
cargo test --locked --release -p ev-cli --bin ev -- --test-threads=4
cargo test --locked --release -p ev-live --lib -- --test-threads=4
# XPS
cargo test --locked --offline -p ev-client --lib -- --test-threads=4
cargo test --locked --offline -p ev-server --lib stream::tests -- --test-threads=4
cargo test --locked --offline -p ev-server --lib voice::tests -- --test-threads=4
cargo test --locked --offline -p ev-cli --bin ev -- --test-threads=4
cargo test --locked --offline -p ev-live --lib -- --test-threads=4
cargo test --locked --offline -p ev-live --test client -- --test-threads=4
cargo fmt --all --check
```

Limitations: CLI PTY app integration fixtures were updated to emit the required header, but the PTY test executable was not run here. EvKit package tests, not the hosted iOS app. Mac full suite preceded unrelated H3 store cleanup; XPS targeted server and full client/CLI/live suites test the integrated tree. No physical UI presentation or performance claim. No new strict Clippy build in this run (shared targets released to the next active maintenance lane).
