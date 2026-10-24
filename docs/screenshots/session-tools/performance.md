# Viewer performance evidence

The integrated head and rebuilt main base both report historical-baseline gate
failures. **This is not a passing `view-perf` result. Keep delivery draft/not ready
on performance.** The base full run and both focused runs also contain load-related
UNVERIFIED timings. A quiet paired rerun remains blocked by the measured desktop
load; these results do not establish a speedup or clean timing equivalence.

## Build identity and method

The base is exact main `0a343a9cb0dc354a69d04f4c0aff268fc1fbadd0`, rebuilt from a
Git archive. Head is the integrated working tree of feature parent
`5dc7ad6665450652b2c349a6ca2dbad449ae721f` plus that main and reviewed fixes, not
feature parent alone. [`build.json`](build.json) pins 68 changed source hashes and
both viewer binaries. These outputs replace the pre-integration evidence against
base `2fc76c3`; none of its numbers are used below.

Both viewers were rebuilt with Rust 1.99.1, release profile, and the `perf` feature,
using separate Cargo targets on the same Apple M4 Pro macOS 26.7 arm64 desktop.
Each invocation used a fresh private HOME, EV_HOME, and EV_STATE. Runs were
sequential under the harness's global lock: full head, full base, focused base,
focused head. Each used one warm-up plus five measured rounds. The harness keeps
the best p95 round and minimum allocation/instruction counts independently; a row
need not describe a single round. `kinstr` is thousands of retired instructions
per sample; the paired deltas below use those printed, rounded counts. The
historical `base p95` and `change` columns in the raw outputs do not refer to this
rebuilt-main comparison.

The historical baseline SHA-256 remained
`6d070fb47b6fb2ec15a49aaff4b56f88e291abf22127484b2e45ff2ab11b6c90`
in both source trees. No baseline, budget, or harness source was changed for these
runs. No force or baseline-writing flag was used. All rows reported 0% samples on
efficiency cores. Both full runs emitted CoreAnalytics and AGX platform warnings;
the complete outputs preserve them.

## Run status and environment limitation

| Run                      | Cases | Measured rounds plus warm-up | Result                                                    |
| ------------------------ | ----- | ---------------------------- | --------------------------------------------------------- |
| Integrated head, full    | 147   | 147 s                        | Exit 1; historical gate FAIL; no load/UNVERIFIED marker   |
| Rebuilt main, full       | 147   | 152 s                        | Exit 1; historical gate FAIL and UNVERIFIED at load 67.74 |
| Rebuilt main, focused    | 7     | 6 s                          | Exit 1; historical gate FAIL and UNVERIFIED at load 32.90 |
| Integrated head, focused | 7     | 6 s                          | Exit 1; historical gate FAIL and UNVERIFIED at load 17.53 |

The root verification session observed the full-head exit status directly.
Focused elapsed times exclude each harness wait for load to fall. Full base
marked `composer.model_menu` and `memory.page_first_frame` UNVERIFIED; both focused
runs marked `composer.model_menu` UNVERIFIED. Load warnings affect timing
interpretation even for rows without that footer label. Allocation and instruction
gates still failed. This is an environment limitation, not permission to rewrite
the baseline or declare a pass.

## Focused paired follow-up

The full pair's only greater-than-1% head allocation increase was
`timeline.first_frame`: 70483 to 72701 (+3.1%). A bounded focused pair tested that
hypothesis with the same workload prefixes. It did not reproduce: allocations
were 81442 on base and 78225 on head (-4.0%). The shift between full and
focused counts also prevents treating a single pair as stable causal evidence.
No full-pair head instruction increase exceeded 10%. The previously published
pre-integration +1.1%/+0.4% session instruction comparisons are not current data.

| Case                      | Base p95 (ms) | Head p95 (ms) | Base / head allocations | Base / head kinstr | Instruction delta |
| ------------------------- | ------------- | ------------- | ----------------------- | ------------------ | ----------------- |
| `session.open`            | 9.198         | 9.252         | 16398 / 16398           | 113500 / 116227    | +2.4%             |
| `session.replayed`        | 12.748        | 12.669        | 19749 / 19749           | 155070 / 158687    | +2.3%             |
| `transcript.first_frame`  | 14.146        | 13.710        | 9931 / 9931             | 155073 / 155082    | +0.0%             |
| `session.open_300k`       | 20.728        | 20.208        | 64127 / 64127           | 252742 / 252339    | -0.2%             |
| `timeline.first_frame`    | 5.228         | 5.178         | 81442 / 78225           | 78912 / 79168      | +0.3%             |
| `composer.model_menu`     | 0.583         | 0.571         | 2887 / 2887             | 9846 / 9806        | -0.4%             |
| `memory.page_first_frame` | 8.825         | 8.751         | 6540 / 6540             | 80324 / 80054      | -0.3%             |

The focused session instruction differences are +2.4% for `session.open` and
+2.3% for `session.replayed`; their allocation counts match. These observations do
not turn historical failures into passes, resolve the load warning, or prove
real-world peer-message latency.

## Full-run selected cases

| Case                      | Base p95 (ms) | Head p95 (ms) | Base / head allocations | Base / head kinstr | Instruction delta |
| ------------------------- | ------------- | ------------- | ----------------------- | ------------------ | ----------------- |
| `model.load`              | 12.508        | 12.523        | 211066 / 211066         | 162250 / 164393    | +1.3%             |
| `session.open`            | 9.720         | 9.351         | 16398 / 16398           | 113891 / 116282    | +2.1%             |
| `session.decode`          | 30.074        | 29.582        | 272030 / 272030         | 505864 / 510610    | +0.9%             |
| `session.replayed`        | 13.514        | 13.411        | 19749 / 19749           | 155090 / 158328    | +2.1%             |
| `session.first_frame`     | 16.760        | 16.284        | 10505 / 10505           | 159693 / 160113    | +0.3%             |
| `transcript.first_frame`  | 16.150        | 16.530        | 9931 / 9931             | 156633 / 156978    | +0.2%             |
| `mcp.collapsed`           | 0.281         | 0.279         | 925 / 925               | 4054 / 4016        | -0.9%             |
| `mcp.expanded`            | 0.556         | 0.562         | 1306 / 1306             | 5765 / 5753        | -0.2%             |
| `delegation.update`       | 0.169         | 0.170         | 70 / 70                 | 3442 / 3457        | +0.4%             |
| `delegation.long`         | 0.091         | 0.105         | 20 / 20                 | 1461 / 1486        | +1.7%             |
| `session.compacting`      | 0.159         | 0.161         | 115 / 115               | 2196 / 2206        | +0.5%             |
| `session.settle_25k`      | 4.987         | 4.885         | 3307 / 3307             | 104128 / 104222    | +0.1%             |
| `timeline.first_frame`    | 5.283         | 5.169         | 70483 / 72701           | 70768 / 74090      | +4.7%             |
| `memory.page_first_frame` | 11.326        | 11.667        | 6540 / 6540             | 86335 / 86381      | +0.1%             |
| `routines.editor`         | 1.258         | 1.236         | 4932 / 4932             | 20530 / 20496      | -0.2%             |
| `explorer.flatten`        | 1.685         | 1.661         | 81932 / 81932           | 45349 / 45326      | -0.1%             |

Both rebuilt revisions reproduce historical allocation failures in MCP,
compaction, image chips, notices, and the routines editor, and instruction
failures in session opening/replay, delegation, diff relayout, sidebar first
frame, memory, and explorer flattening. The historical baseline spans earlier
hardware/OS and revisions. Reconciliation is separate work; these failures remain
visible and are not excused by the base comparison.

## Complete attached outputs

Every case, percentile, count, baseline comparison, gate failure, and warning is
retained, not a filtered summary:

- [Integrated head, all 147 cases](performance-head.txt)
- [Rebuilt main, all 147 cases](performance-base.txt)
- [Focused rebuilt main, all 7 cases](performance-focused-base.txt)
- [Focused integrated head, all 7 cases](performance-focused-head.txt)

The ordinary suite has no dedicated peer-mail frame benchmark. Its new peer row
is covered by GPUI layout tests and native scratch viewer captures, not measured
peer-mail latency. Screenshots are behavior/layout evidence, not performance
measurements.

## Reproduce

Build each revision from its own `view/` directory using separate private Cargo
targets:

```sh
export CARGO_TARGET_DIR="$(mktemp -d /tmp/ev-perf-target.XXXXXX)"
cargo build --release -p ev-view --features perf
```

On a quiet macOS desktop, run each resulting binary sequentially from its own
`view/` directory, with fresh private runtime state. Set `viewer` to that binary's
absolute path:

```sh
private=$(mktemp -d /tmp/ev-perf-runtime.XXXXXX)
mkdir -p "$private/home" "$private/config" "$private/state"
HOME="$private/home" EV_HOME="$private/config" EV_STATE="$private/state" "$viewer" perf
```

The focused pair used this exact suffix, in base-then-head order, with another
fresh private runtime directory and the same environment variables per invocation:

```sh
HOME="$private/home" EV_HOME="$private/config" EV_STATE="$private/state" "$viewer" perf session.open session.replayed transcript.first_frame timeline.first_frame composer.model_menu memory.page_first_frame
```

`session.open` is a prefix, so it also selects `session.open_300k`: seven cases in
total. Do not use `--force`, `--write-baseline`, or `--write-counts` to conceal a
failing or UNVERIFIED check.
