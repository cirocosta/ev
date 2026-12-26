# EV #2338 H3: retire workspace replacement and live snapshot transaction

Audit baseline `1c2d6722578cf6443fd4c40ef8d5334f24e64f12`; no production callers for retired prepare/commit/replacement generation transaction or snapshot_dir. These existed only for removed pod/VM checkpoint/sync-back. Keep active bounded HTTP uploads, strict volume and checkout imports, strict archive export/trailer, current staged publication durability, copy, retirement and recovery, locks, and current `CreationOwnership` generation/xattr/metadata validation. The old final-generation witness is separate and no longer used. The unused `TYPE_WORKSPACE_BASE` constant had no caller; raw and typed refusal and diagnostic/fork behavior remain. No existing volume/workspace or production data was modified; all tests and benchmark use disposable fixtures.

Two commits: `eec67650e2dd918aaeecf979e37a47438cd4a145` removes dead replacement APIs; Mac release store tests 95 passed/4 ignored and strict clippy. `2b6adc8de698aacdf5a891b45a8f8085e59aa894` removes snapshot-only tolerant mode, retains strict export branches and tests deterministic growth/disappearance with no valid trailer. Mac exact release store tests repeated 95 passed/4 ignored including the new regression and active Git ordering control, protocol retired-workspace typed refusal 1 passed, strict release Clippy passed. After H1 landed, rebased to `86ba0ce0d040805cd0d62e0881e83ae6a85e9692`; both store/protocol subtrees remained exactly identical. No source-level claim of acceleration.

## Strict active export parity and matched timings

Benchmark Mac arm64 release base `1c2d672...` vs measured head `2b6adc8d...`, identical harness in each disposable checkout: copy `strict_export_bench.rs` to `crates/ev-store/examples/`, then `cargo build --locked --release -p ev-store --example strict_export_bench`; copy executable to distinct `bin/base` and `bin/head`. `python3 make-fixture.py ROOT/fixture` creates 512 four-KiB files in 16 directories, a relative link, a tiny synthetic Git ref/object layout and a skipped subtree. `python3 run-strict-bench.py ROOT` compares whole archives, warms each binary, runs six alternating AB/BA pairs, 50 export-to-sink operations each. Same fixture, host, no competing builds at timing. The complete archive bytes including END were exactly equal (2,373,135 bytes, SHA256 `edd189b1cfa0e5bd419b3ed25394985fa5e797f74ab4eea454e1cdd990a84a8f` for both on this fixture; regenerating the fixture may change metadata bytes, hence hash, but both revisions must still match). Median 4.123→4.133 ms/export (+0.25%), observed base range 4.099–4.142 ms, head 4.102–4.526 ms. No material regression and no speedup claim from this test. All path, data and trailer comparisons are exact via existing tests and cmp of full output.

Actual EV Profiler standalone at `384f3fc42b9363c68314bda3465e528fc5cad42a`: `ev-profiler record profile-$v --time-limit 15s -- bin/$v fixture 1000`; base 4.36s recorded/4352 samples, head 4.34s/4311 samples. Both dominated by native `__open` ~70%, `fstat` ~5.8%, `read` ~5%, consistent with identical work. Exported compressed XML samples include only benchmark processes; full traces never uploaded. Top/summary/aliased diff logs retained with checksums. Statistical weights are not measured CPU durations or physical frame latency. No production deployment/live remote acceptance.

The same growth/disappearance test was transplanted test-only into the unchanged baseline production strict export and passed (1/1); see `mac-strict-base-control.log`. This establishes acceptance parity, not a bug fix. Temporary test transplant was restored.

## Final integration

H2 landed `e343bf7483194fc5fcde79e383d5e365ca8ff9f5`; candidate rebased unpublished onto it at `fc4534494d2bd7539459e28663764265e3f87cec`, tree `3c84d85a5f93098c1aa9a6e80d9a5cbed85dd707`. Exact active store subtree matches Mac measured head; protocol H2 changed independent `git_review.rs`; full integrated protocol tests run on XPS. Exact source references, tree, toolchain, binary hashes in `source-audit.log`.

Exact integrated XPS locked/offline:

```sh
cargo test --locked --offline -p ev-store --lib
cargo test --locked --offline -p ev-protocol
cargo test --locked --offline -p ev-session --lib volumes::tests
cargo test --locked --offline -p ev-session --lib recovery
cargo test --locked --offline -p ev-server --lib volumes
```

Store 102 passed (6 ignored), protocol 178 unit +189 integration +1 doc, session 48 volume +12 recovery, server 4 volume tests passed (1 existing ignored). The real loopback HTTP transfer/truncation test and hard byte limit control pass. All fixture tests temp-only; no live data or migration. Logs include exact revision and test counts.

Exact integrated XPS `cargo fmt --all --check` and `cargo clippy --locked --offline -p ev-store -p ev-protocol --lib -- -D warnings` both passed; see `replacement-removed-lint.log`.
