# Lisp code-mode measurements

Measured on 2026-10-24, macOS arm64 / Apple M2, Go 1.27.2. These are initial
measurements, not a claim that Lisp is the fastest orchestration language.

## Real sessions

Two rounds used the public SDK harness in [code-mode evaluation](code-mode-evaluation.md)
against a separate scratch-built ev server. Each round ran 12 actual Codex
sessions: three deterministic tasks, native and Lisp arms, two repetitions, with
counterbalanced order. Provider/model: `codex` / `gpt-6.1-sol`, effort `low`.
Server build: `dev-39441922-1792795864031409475`. Final review subsequently
redacted data-bearing error operands, added ordinary-event validation fast
paths, and preserved nested shell IDs during reload/fork. Those post-measurement
refinements are covered by regression tests, not by rerunning these paid sessions.
All 24 recorded real-session journals also replayed successfully through the final
Go fold, with their 24 nested audit messages retained and no unresolved calls.
Companions, decisions, memory, and Tailscale were disabled. Go/Rust checks and
microbenchmarks completed before the sessions; viewer performance work ran after
them. No personal server or installed binary was replaced.

The native arm could use efficient shell/Python processing. The Lisp arm had to
acquire the same data through a nested `cat records.json`, process it in Lisp,
and return only the requested answer. The tool catalog was identical in both
arms, including `codemode`; this does **not** measure catalog overhead against a
pre-feature build. All generated Lisp sources were inspected: successful programs
actually filter/project/count the data, and shell only acquires the fixture.

### Corrected prompt: second round

The first prompt unnecessarily supplied sum-calculation instructions to the
small task, which only asks for identifiers. That defect was corrected and a
regression test added. The runtime and server build did not change. The second
round began at `2026-10-24T00:59:46.555723+02:00`.

Every second-round session was correct and structurally compliant. All completed
on the first code attempt: no failed tool results or repair attempts. Each used
two model requests, one outer tool call, and (for Lisp) one nested acquisition.

| Task | Native times (s) | Lisp times (s) | Native median (s) | Lisp median (s) |
| --- | --- | --- | --- | --- |
| IDs from 24 rows | 4.412, 4.004 | 4.592, 5.643 | 4.208 | 5.118 |
| Count/sum from 240 rows | 4.578, 5.040 | 4.639, 5.581 | 4.809 | 5.110 |
| Count/sum from 1,200 rows | 6.364, 5.132 | 4.514, 5.881 | 5.748 | 5.198 |

Token counts below include both model requests in each session. Cached input is
a subset of input, not an additional charge; output includes any reported reasoning.
These are token counts, not currency costs.

| Task/arm | Input tokens, trials 1 / 2 | Cached input, trials 1 / 2 | Output tokens, trials 1 / 2 |
| --- | --- | --- | --- |
| Small/native | 10,329 / 10,321 | 4,992 / 4,992 | 90 / 90 |
| Small/Lisp | 10,732 / 10,730 | 5,248 / 5,120 | 131 / 131 |
| Medium/native | 10,360 / 10,360 | 4,992 / 5,120 | 119 / 119 |
| Medium/Lisp | 10,935 / 10,913 | 0 / 5,376 | 218 / 198 |
| Large/native | 10,365 / 10,360 | 5,120 / 8,576 | 126 / 119 |
| Large/Lisp | 10,933 / 10,913 | 8,960 / 5,248 | 218 / 198 |

Across the six sessions per arm, native used 62,095 input / 663 output tokens;
Lisp used 65,156 input / 1,094 output tokens. Descriptive pooled median latency
was 4.809 s native versus 5.110 s Lisp. This is a small, heterogeneous sample;
per-task results and cache differences matter more than that pooled number.

Recorded outer tool execution was 7–26 ms for Lisp (including nested acquisition
and audit work), versus 37–138 ms for native shell/Python. The two model requests
per session totaled 3.822–6.315 seconds across arms. Nested tool timings are
already contained in the Lisp outer run and must not be added again. Lisp saved
local execution time in these trials, but that did not produce a consistent
end-to-end win: model time dominated.

### First round: retain the failures

The first round began at `2026-10-24T00:56:29.003811+02:00`. All 12 sessions
ultimately returned correct, compliant answers, but both small Lisp sessions
needed syntax/scope repairs. Those failed compilations ran no nested acquisition
or effects. They are not omitted from the latency/token totals.

| Task | Native times (s) | Lisp times (s) | Lisp failed attempts / model requests, trials 1 / 2 |
| --- | --- | --- | --- |
| Small | 4.677, 4.267 | 25.163, 9.896 | 3 failures / 5 requests; 1 failure / 3 requests |
| Medium | 4.801, 4.581 | 4.705, 4.366 | 0 / 2; 0 / 2 |
| Large | 4.491, 4.970 | 5.540, 6.847 | 0 / 2; 0 / 2 |

Totals: native 62,064 input / 680 output tokens and 12 model requests; Lisp
89,680 input / 2,058 output tokens and 16 requests. The prompt defect prevents
attributing the small-task difference to Lisp syntax alone. It still illustrates
how repair round trips can overwhelm interpreter-level savings.

Private raw reports, including sources and journal events, remain at
`/private/tmp/ev-lisp.hEDctU/codemode-report.json` and
`/private/tmp/ev-lisp.hEDctU/codemode-report-v2.json`. They contain provider replay
material and are deliberately not checked in. All 24 sessions were archived, no
shells remained, and the scratch server was stopped after evaluation.

## Interpreter microbenchmarks

Run separately, without concurrent builds/tests:

```sh
go test -v ./internal/lisp -run '^$' \
  -bench 'Benchmark(CompileArithmetic|RunArithmetic|CompileRunArithmetic|Transform)$' \
  -benchmem -count=3 -benchtime=300ms
```

Median of three runs. Transformation baselines both decode generic JSON, filter
score > 90, project IDs, and JSON-encode the result; Lisp additionally enforces
its work budgets and tool boundary. Direct Go is a lower-level baseline, not a
competing model-generated orchestration language.

| Workload | Median time | Bytes/op | Allocations/op |
| --- | --- | --- | --- |
| Compile arithmetic | 0.875 µs | 1,424 | 20 |
| Execute compiled arithmetic, including JSON output | 0.301 µs | 192 | 7 |
| Compile + execute arithmetic | 1.221 µs | 1,617 | 27 |
| Transform 10 objects, direct Go | 7.552 µs | 4,980 | 119 |
| Transform 10 objects, compiled Lisp | 9.903 µs | 5,686 | 129 |
| Transform 1,000 objects, direct Go | 0.731 ms | 481,332 | 11,114 |
| Transform 1,000 objects, compiled Lisp | 0.938 ms | 495,404 | 11,117 |
| Compile + transform 1,000 objects, Lisp | 0.950 ms | 498,383 | 11,152 |

No Starlark, Lua, or JavaScript interpreter was benchmarked in this run.

## Ordinary event-fold performance

The Go fold's parent-close validation initially scanned open calls on every native
result. That regression was removed; ordinary results now avoid full-history work
both before and after a completed code-mode invocation.

`BenchmarkOrdinaryToolFold` folds 500 native calls (1,000 messages), optionally
preceded by one completed code-mode invocation. Median of three 300 ms runs:

| Fixture | Time per complete fold | Bytes/op | Allocations/op |
| --- | --- | --- | --- |
| Native calls only | 0.258 ms | 1,121,659 | 53 |
| Completed code mode, then native calls | 0.264 ms | 1,124,300 | 61 |

Reproduce from `sdk/go` with `go test -v ./event -run '^$'
-bench '^BenchmarkOrdinaryToolFold$' -benchmem -count=3 -benchtime=300ms`.
These are fold-only benchmarks, not server or UI latency measurements.

## Viewer performance: remaining gate failure

The initial full `make view-perf` run was not green. An untouched control archived
from commit `157de39087cab5240029d97e189f9c6180d70893` also failed several of the
stored suite's gates. This does **not** explain away every treatment failure.
No baseline or budget was raised.

The first audit implementation added roughly 10,000 allocations to ordinary
large-session loading. Lazy canonical-ID tracking removed those extra allocations;
empty audit maps also skip provenance lookups. Final focused release measurements
ran without the runner's high-load warning, against the same fixtures and stored
baseline. The control passed these four selected cases; the treatment still failed
`session.open`'s instruction gate:

| Case | Control p95 (ms) | Final p95 (ms) | Allocations, both | Control instructions (thousands) | Final instructions (thousands) |
| --- | --- | --- | --- | --- | --- |
| `model.load` | 13.426 | 14.134 | 211,066 | 166,515 | 170,035 |
| `session.open` | 10.582 | 10.473 | 16,398 | 100,393 | 101,928 |
| `session.replayed` | 12.629 | 12.754 | 17,894 | 115,111 | 116,625 |
| `session.open_300k` | 26.823 | 26.546 | 63,967 | 231,167 | 230,629 |

`session.open` is 11.1% above the stored 91,767k-instruction baseline and 1.5%
above this control. Its unchanged gate permits 10% over the stored baseline. This
is a remaining performance-budget miss, even though measured latency and allocation
counts are close to control. The full viewer performance suite is **not certified
green**. Go formatting/lint/race tests across all three modules and Rust workspace
Clippy/tests passed after the final code changes.

These are existing viewer fixtures, not real code-mode session measurements. In
particular, `long_log` repeats structured IDs without rewriting IDs embedded in
JSON result-text strings; it is not comprehensive retained-shell-index coverage.

## Interpretation and next comparison

- The custom language is usable in real native sessions, not just scripted tests.
- This suite does not show a consistent end-to-end Lisp win. It used more tokens
  than the strong native shell/Python baseline. Large-task latency reversed order
  between repetitions, so it is not evidence of a reliable large-task speedup.
- The interpreter cost is tiny beside model latency. Generated source length,
  repair attempts, tool/result contracts, and avoided model round trips are the
  more promising optimization targets.
- Native Python already reduces these filesystem fixtures outside model context.
  The suite therefore does not exercise the strongest reason for code mode:
  composing harness-only capabilities such as MCP, subagents, or classifiers.
- Keep ordinary tools available. Before calling any language best overall, repeat
  this protocol with the same approval-aware broker across languages, add genuine
  harness-only dependent workflows, and include parallel-native baselines. Report
  correctness and failures as well as latency, tokens, cache behavior, and host
  resource usage. Do not replace a language based only on evaluator nanoseconds.
