# EV #2338 item G: retired per-tool worker cleanup

## Source and non-goals

Audit baseline `88286f054cc345add8c0b2c40b88e451d8904648`; final source base `a31119a61d5e788b5f4bafc78c623edf3b3677f9`; candidate `c70040db68e30a875d0050abad842bb9cbc614db` (`f0772d004d41717309010bd7d822d65e676f3c3c` tree). Sole production ToolSet assembly never set runner/server options; all references were tests or implementation-only. Delete old per-tool JSON transport and path remapping, preserve actual remote full-server worker bundles, existing CLI refusal of unsupported old worker command, local tool admission and native path resolution, shell lifecycle and journal coordination. Source audit shows zero remaining deprecated API references and identical current merge tree. Not a request to change capabilities, authority, deployment, or storage.

## Tests and precise revision scope

XPS Ubuntu/Linux x86_64, locked offline, exact pre-B candidate `e5cf76f62228072b8fe30123a09e93f3cde73cf8`: 227 ev-tools (1 ignored), 19 listing, 7 shell lifecycle, 19 runtime codemode. Rebased B-integrated candidate `085a66b169642bdb5e7021e107f1f0c25a4d0c04`: same tests repeated, plus 48 volume tests. Log includes initial zero-match `tests::volumes` filter; corrected explicitly with `volumes::tests` and separate log (48 pass). F1 changed Swift-only after XPS runs (crates subtree proven identical at `ab7775a8025b401b50003765386ddf3c78961816`). Final `c70040db` differs solely by a semicolon in unit-return method, caught by strict Mac release Clippy and rerun. Exact final Mac arm64 233 ev-tools lib tests passed (1 ignored), strict release ev-tools library Clippy passed. No warning suppression. Mac probe binary SHA was byte-identical before/after semicolon. Local symlink approval and structured shell full-buffer tests passed on both machines; single count sample catalog regression preserved via monomorphized closure. `cargo fmt --all --check` / `git diff --check` PASS after temporary harness removed.

Commands:

```sh
cargo test --locked --offline -p ev-tools --lib
cargo test --locked --offline -p ev-session --lib tests::listing
cargo test --locked --offline -p ev-session --lib shell_lifecycle
cargo test --locked --offline -p ev-session --lib runtime::codemode
cargo test --locked --offline -p ev-session --lib volumes::tests
cargo test --locked --release -p ev-tools --lib
cargo clippy --locked --release -p ev-tools --lib -- -D warnings
```

## Matched release probe

Copy `toolset_dispatch_bench.rs` (provided) to `crates/ev-tools/examples/` in each separate checkout; compile both `cargo build --locked --release -p ev-tools --example toolset_dispatch_bench`, copy each resulting executable to distinct `bin/base` and `bin/head`; fixture is `printf 'one\ntwo\n' > fixture/file; ln -s file fixture/link`. Same source harness, same Mac, root path, warmed fixture, no competing builds/benchmarks, alternating AB/BA six pairs. Execute `python3 run-bench.py ROOT` with layout above. Probe logs and SHA256 for distinct binaries (byte-identical head before/after semicolon) in `source-audit.log`. Every checksum matched for each workload; tests separately assert exact approval text and structured results. Timing is CPU/wall-clock microbenchmark, not native display latency. No material regression observed; no speedup claim for small deltas within observed range.

| Workload | Base median | Head median |
|---|---:|---:|
| classify local mutation / definite failure | 1.874 ns | 1.799 ns |
| edit approval effect, 50% symlink | 3.925 µs | 3.862 µs |
| local plan dispatch | 174.639 ns | 176.480 ns |
| local structured read | 23.539 µs | 23.486 µs |
| cancelled tool | 44.379 ns | 44.513 ns |

`size_of::<ToolSet>()`: 304→264 bytes (−40 bytes, −13.16% in the observed arm64 Rust build; no RSS claim). Executable size not claimed to shrink.

## EV Profiler

Existing standalone profiler built from `cirocosta/ev-profiler` 384f3fc42b9363c68314bda3465e528fc5cad42a. `ev-profiler record profile-$v --time-limit 15s -- bin/$v fixture 1500000 effect`; summary, top by total, diff with module alias base=head. Actual base 6.13s recorded/6096 samples, head 6.04s/6023 samples; checksum both 122250000. Dominant native filesystem operations retained: getattrlist 56.05%→54.86%, lstat20.16%→20.79%, readlink10.74%→11.64%. Raw exported sampled XML compressed, only the targeted benchmark processes; no full Instruments system trace. The data can be queried with standalone EV Profiler (`summary profile-base-samples.xml.gz`, `top ... --sort total`). Statistical sample weights are not measured CPU durations. No UI frame/FPS, live remote, or deployment claims.
