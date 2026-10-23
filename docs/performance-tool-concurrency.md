# Native tool concurrency

This document records the pre-migration Go design and measurements. Paths below
refer to Git history before the Rust migration; they are not current build instructions.

The native loop keeps four active reads but allows sixteen outstanding results.
It schedules repeated consuming reads by resource, so a poll of one process does
not block unrelated reads. File paging also avoids allocating a slice for every
line when the caller requests only a small range.

The original implementation is commit `0a5b3d13ffc15933b6e0678ef8f64cf37b1f879c`.
Measurements below compare that implementation directly with the combined change
on Linux on October 23, 2026. They measure tool execution and session processing,
not provider generation latency or whole user tasks.

## Behavior

- The result window grows from eight to sixteen slots, independently of the
  unchanged four-worker limit. Active and completed-but-unrecorded calls occupy
  this bounded original-index window.
- A consuming resource remains owned until its result records successfully.
  With `poll(A), poll(B), poll(A), poll(C)`, C can overlap B, and the second A
  can start after the first A records while B is still running.
- Results still record in model-call order. Serial tools, mutation approvals,
  shell launches/stops, unknown tools and subagent boundaries retain their fences.
- Steering stops admission and closes undispatched holes before completed later
  results. Cancellation records failed/no-Run closures for work that never ran.
  Started observations are drained; recording failure cancels and joins workers.
- File reads retain whole-file UTF-8/NUL/size validation, total-line facts, range
  limits and exact output. Paging counts newlines and scans the requested range
  without building the full line slice. There is no shared file cache or changed
  observation policy.

The scheduler uses a fixed slot array and a resource ownership map. A general
dependency graph, lock-free queue or separate event-state representation was not
needed. See [read scheduling](https://github.com/cirocosta/ev/blob/0a343a9cb0dc354a69d04f4c0aff268fc1fbadd0/internal/agent/reads.go),
[batch boundaries](https://github.com/cirocosta/ev/blob/0a343a9cb0dc354a69d04f4c0aff268fc1fbadd0/internal/agent/agent.go), and
[file paging](https://github.com/cirocosta/ev/blob/0a343a9cb0dc354a69d04f4c0aff268fc1fbadd0/internal/tool/files.go).

## Results

Median reported batch time across five alternating baseline/candidate runs,
with five iterations per case. The ten-session value is mean per-session batch
latency within each run, not the completion time of the whole group.

| Workload | One session: original | One session: final | Ten sessions: original | Ten sessions: final |
| --- | ---: | ---: | ---: | ---: |
| Two delayed reads at indices 0 and 8 | 121.69 ms | 65.19 ms | 121.19 ms | 65.24 ms |
| Mixed process polls, including repeated A | 81.44 ms | 41.02 ms | 81.27 ms | 40.64 ms |
| First 100 lines of sixteen distinct 2 MiB files | 45.91 ms | 26.71 ms | 259.81 ms | 136.37 ms |
| 100 lines starting at line 150,000 | 49.23 ms | 27.25 ms | 279.50 ms | 150.45 ms |
| Independent waits | 81.20 ms | 81.19 ms | 82.42 ms | 82.34 ms |
| Repeated polls of one process | 81.38 ms | 81.40 ms | 82.61 ms | 82.21 ms |

The primary scheduling cases improve 46-50%. Large-file first and late pages
improve 42-48%. Allocated bytes for sixteen first-page reads fall from about
109 MB to 68 MB, a 38% reduction. Large-file reads are warmed, distinct files;
these results do not establish cold-storage performance.

A short-file full-turn control initially exceeded the predeclared 5% regression
threshold in the five-iteration screen. The planned five alternating pairs with
100 iterations did not reproduce it: one-session turn time was 3.34 ms original
and 3.31 ms final; ten-session group time was 19.08 ms and 18.91 ms. Batch time was
0.637 ms and 0.616 ms for one session, and 0.573 ms and 0.527 ms for ten sessions.

Five additional alternating process runs measured peak RSS for ten concurrent
large-file sessions. Median peak falls from 262 MiB to 208 MiB, about 20%.
Ranges are 234-312 MiB and 189-240 MiB. These process peaks include fixture setup,
runtime heap retention and GC; they are not retained-result sizes or a memory cap.

## Selection

Increasing the result window to sixteen captured the straggler improvement with
four workers. Thirty-two slots did not add a primary benefit in the evaluated
workload, so the smaller bound was retained. Resource lanes then halved the
mixed-poll fixture while preserving the same-resource control.

The scheduler-only candidate initially raised median peak RSS from 285 MiB to
322 MiB in a separate five-pair experiment, despite similar allocated bytes.
That led to the file-paging refinement. The final RSS numbers above use a fresh,
direct comparison against the original baseline; gains are not multiplied across
stages. The combined change resolves the observed memory tradeoff in this fixture.

Per-slot resource-key caching avoids repeatedly decoding blocked poll arguments.
No separate speedup is attributed to it. Higher worker limits, completion-order
event persistence, speculative execution, MCP ownership changes and shell-group
APIs remain outside this change.

## Method and checks

The [real-session benchmark](https://github.com/cirocosta/ev/blob/0a343a9cb0dc354a69d04f4c0aff268fc1fbadd0/internal/session/concurrency_bench_test.go) runs
the native loop, session mutex, event fold, journal and subscription publication.
Scripted providers supply deterministic calls and verify that the next request
contains every tool result in order. Delayed machine queries are simulated;
process polls and file reads use actual native tools. The poll fixture observes
sleeping processes with no output, so cancellation/output correctness is covered
separately by tests.

`batch-ns/session` measures from the scripted assistant response through entry
to the next model request. `ns/op` includes all submitted turns, including input
and turn-end syncs. Fixture setup and cleanup are untimed, and journals do not
accumulate across iterations. Baseline and candidate use identical test sources;
a Go build overlay restores the original three production files for the baseline.

Host: Intel i9-9900K, Linux x86-64, Go 1.27.1, GOMAXPROCS=4, affinity CPUs 2-5.
Journal and file fixtures use ext4 through a workspace-local TMPDIR. `/tmp` is
tmpfs on this host and was used only for live smoke tests. Builds, race tests,
profiles and other task agents' measurements did not overlap score runs. Global
host contention was not controlled. No p95 or hardware-counter claims are made.

`make fmt check test` passes. Tests cover result-window bounds, ring wrap,
resource release only after successful Record, serial fences, panic containment,
steering, cancellation, sparse holes, completed-tail preservation and reload.
Focused lane tests and the sparse Session cancellation/reload test passed ten
race-enabled repetitions. Paging output and facts match the prior split-based
oracle over boundary, CRLF, Unicode and long-file fixtures.

Independent design and code review found no remaining correctness issues. Private
scratch installs passed live gpt-6-luna checks on Linux and a remote Mac. Both
read sixteen files in one response and verified their sum. Recorded poll runs
showed A/B/A/C order, same-process observations remaining ordered, and B/C
overlap: about 500 ms on Linux and 501 ms on the Mac. The final paging build also
passed the sixteen-file live check on both machines. Shared servers and installed
production binaries were not changed; private servers and the SSH tunnel stopped
after verification.

Local reproduction scripts, original source overlays, raw samples, binary hashes,
profiles from the investigation, trial decisions and review notes are retained
under `.agi.local/concurrency/implementation/` in the task workspace. The final
comparison is `accepted-comparison.csv`; process memory samples are
`accepted-rss-samples.csv`; `accepted-reproduce.sh` rebuilds and reruns those
comparisons. These artifacts remain outside the tracked project.
