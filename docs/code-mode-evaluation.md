# Code mode evaluation

This page records how [code mode](code-mode.md) was measured: interpreter
microbenchmarks, the cost to sessions that never use it, and paid sessions with
real models. A fast interpreter alone does not make agent work faster; model
requests dominate wall time.

## Interpreter

`cargo run --release -p ev-tools --example codemode_bench [WORKLOAD] [RUNS]`
runs programs over synthetic rows that a fake tool returns as JSON. Each row has
five fields, including a nested array.

| Workload | Program |
| --- | --- |
| `filter_sum_1200` | Parse 1,200 rows, filter by status, sum amounts. |
| `parse_10k` | Parse 10,000 rows and count them. |
| `project_1200` | Map 1,200 rows to two-field objects; encode about 36 KB. |
| `top_1200` | Sort 1,200 rows by amount and keep ten ids. |
| `group_1200` | Count and total rows per status. |
| `compute` | Nested reductions with arithmetic only, about 96,000 ops. |

Hardware counters came from `perf stat` in an Incus VM (Intel Skylake vPMU,
Ubuntu, Linux 7.0) because the host denies them. Each count is per run: the
difference between a 120-run and a 20-run invocation, divided by 100, so setup
cancels. The first column is the first working version; the second is this
change.

| Workload | Instructions before | after | Cycles before | after |
| --- | ---: | ---: | ---: | ---: |
| `filter_sum_1200` | 12.84 M | 8.38 M | 5.04 M | 3.42 M |
| `parse_10k` | 98.64 M | 59.46 M | 40.89 M | 22.94 M |
| `project_1200` | 15.50 M | 10.76 M | 5.63 M | 4.01 M |
| `top_1200` | 12.94 M | 7.96 M | 5.00 M | 2.99 M |
| `group_1200` | 17.56 M | 13.60 M | 7.52 M | 6.43 M |
| `compute` | 5.72 M | 5.07 M | 2.50 M | 1.89 M |

On the host (one pinned CPU, median of 300 runs, three alternating rounds), the
same versions took 7.5 ms and 5.3 ms for `parse_10k`, 1.0 ms and 0.71 ms for
`filter_sum_1200`, and 519 µs and about 410 µs for `compute`.

Changes kept:

- JSON parsing builds each collection once at its final size from shared
  stacks, interns repeated keys and short strings in a direct-mapped table, and
  reuses the sorted order of repeated object shapes. Strings are scanned eight
  bytes at a time, and short decimals use the exact fast path.
- Loops charge steps at their back edges instead of counting every op.
- Scalars are released without calling drop glue; rare ops sit outside the
  dispatch loop.

Changes measured and reverted: a zero-sized parser error type (1.4% fewer
instructions, cycles unchanged). Parsing dominates every data workload, at about
60 instructions per input byte; the dispatch loop costs about 50 instructions per
op, mostly 24-byte value moves.

## Sessions that do not use code mode

Nested calls are separate event kinds, so folds of ordinary journals gain only a
few match arms and admission guards. A replay of a synthetic 30,000-event journal
(3,000 turns of shell calls) measured instructions per replay in the same VM,
three alternating rounds:

| Fold | Main | This change |
| --- | ---: | ---: |
| `AuthoritativeState` | 598.9-599.4 M | 600.0-600.4 M |
| `Transcript` | 146.1-146.6 M | 146.4-146.8 M |

An earlier version stored the parent call on each transcript tool item. That grew
the largest item variant from 240 to 256 bytes and cost 8% of transcript
instructions; the transcript now keeps a separate index. The desktop viewer's
frame benchmarks need a display and were not run.

## Real sessions

[scripts/codemode_eval.py](../scripts/codemode_eval.py) starts one private server
per arm and runs `ev ask` with `--effort low` and full access on four tasks with
deterministic data, checking each answer exactly:

| Task | Data | Question |
| --- | --- | --- |
| `ledger` | 1,200 JSON rows | Paid count, total, and top 3 customers. |
| `regions` | 24 files of 50 rows | Revenue per region, sorted. |
| `logs` | 6,000 log lines | The two services with the most errors. |
| `small` | 24 rows | Ids with a score above 90. |

### Final build

These runs used the branch's final build (system prompt section, search data,
whole-file program reads, `sum`, and the lenient reader), unprompted, with two
data seeds per task, against the `control` runs below:

| Mode | Model | Control correct | Final correct | Control median | Final median | Input tokens, control / final |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| Full access | gpt-6.1-sol | 8/8 | 8/8 | 10.0 s | 7.7 s | 108,444 / 117,799 |
| Full access | gpt-6-luna | 8/8 | 8/8 | 6.3 s | 5.8 s | 288,240 / 148,590 |
| Ask | gpt-6.1-sol | 2/8 | 8/8 | 9.0 s | 9.1 s | 336,508 / 127,988 |
| Ask | gpt-6-luna | 0/8 | 7/8 | 4.7 s | 7.0 s | 114,234 / 442,908 |

In ask mode, control's fast sessions mostly gave up after a declined shell
command; the code-mode sessions kept working through read-only programs. The
sections below record how the build got there.

### Earlier builds

Arms: `control` is the main build without code mode; `codemode` is this change;
`hinted` adds "Prefer the codemode tool" to the prompt. Each model ran each task
twice per arm, 2026-10-24, on the Codex adapter. Control ran once; the code-mode
arms ran twice, before and after the review fixes, and the second run is shown.
`small` is scored as a set because "ascending" was ambiguous for ids like `r12`.

| Model | Arm | Correct | Median wall | Median requests | Input tokens | Programs | Nested calls |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| gpt-6.1-sol | control | 8/8 | 10.0 s | 4.0 | 108,444 | 0 | 0 |
| gpt-6.1-sol | codemode | 8/8 | 10.1 s | 4.0 | 117,387 | 0 | 0 |
| gpt-6.1-sol | hinted | 8/8 | 11.4 s | 4.0 | 127,755 | 19 | 41 |
| gpt-6-luna | control | 8/8 | 6.3 s | 4.5 | 288,240 | 0 | 0 |
| gpt-6-luna | codemode | 8/8 | 6.4 s | 4.0 | 337,972 | 2 | 2 |
| gpt-6-luna | hinted | 8/8 | 5.2 s | 3.0 | 148,288 | 12 | 11 |

Unprompted, both models rarely chose code mode, so the `codemode` arm matches
control within noise. When asked to prefer it, the effect depends on the task:
on `ledger`, hinted runs took 3.4 s and 2 requests with gpt-6-luna (control 6.0 s,
4.5) and 7.7 s with gpt-6.1-sol (control 10.8 s). On the 24-row `small` task,
hinted gpt-6.1-sol took 8.7 s against 3.6 s. The first hinted run measured 8.6 s
for gpt-6.1-sol overall, so run-to-run variance is large at two sessions per cell;
these numbers do not establish a general speedup.

A later commit added a short code-mode section to the native system prompt.
In 16 unhinted sessions on that build (`prompted`), gpt-6.1-sol wrote 8 programs
with none failing; gpt-6-luna wrote 1 and mostly used shell scripts. All 16 were
correct, and medians matched control: 10.0 s and 4.0 requests for gpt-6.1-sol,
6.7 s and 4.5 requests for gpt-6-luna. Both models usually spent one or two calls
learning the data's shape, as they did before a shell script in control. These
tasks run with full access; in `ask` mode, shell commands need approval and a
program's file reads do not.

### Ask mode

`--permissions ask` measures that difference. `ev ask` declines every approval,
so shell commands fail in both arms and only read-only tools work. Control is the
main build; `prompted` is the build with the system prompt section and search
data (below). Each model ran each task twice per arm, on two data seeds:

| Model | Arm | Correct | Median wall | Input tokens | Programs |
| --- | --- | ---: | ---: | ---: | ---: |
| gpt-6.1-sol | control | 2/8 | 9.0 s | 336,508 | 0 |
| gpt-6.1-sol | prompted | 6/8 | 10.1 s | 134,124 | 9 |
| gpt-6-luna | control | 0/8 | 4.7 s | 114,234 | 0 |
| gpt-6-luna | prompted | 3/8 | 4.4 s | 98,651 | 4 |

Without shell access, control sessions read files piecewise or gave up. Most
failed `prompted` sessions also gave up after a declined shell command without
trying a program. The first ask-mode run found that `glob_files` gave programs
`null` data, so a model listed 24 file names by hand; search tools now return
matches as data, and object literals accept expressions such as `{"path": f}`.

A no-tool experiment then asked each model to write programs for six tasks.
gpt-6-luna's Lisp compiled 1 of 12 times and gpt-6.1-sol's 11 of 12; most luna
failures were Clojure-style `{"k" v}` maps. After the reader accepted those and a
few other harmless shorthands, the same outputs compiled 8 of 12 and 12 of 12
times. A JavaScript-like rendering of the same spec parsed comparably, but luna
reached for methods outside it, so the Lisp stayed.

Failed programs showed where the language met models. Their fixes are in this
change: flat multi-binding `let`, closing forms at the end of the source,
`group-by`, `assoc`, `get-or`, `round`, `reverse`, unary minus, JSON literals,
raw line breaks in strings, and errors that name the argument count or point to
`keys`. Remaining failures were model mistakes, such as returning raw file
contents over the 64 KiB result limit; each run recovered.

To repeat a comparison, build both binaries and pass `--run`; the script refuses
to start paid sessions without it:

```sh
uv run scripts/codemode_eval.py --arm control=/path/to/main/ev \
  --arm codemode=target/release/ev --models gpt-6.1-sol,gpt-6-luna \
  --repeat 2 --root /tmp/evcm --out /tmp/evcm/report.json --run
```

Server sockets live under `--root`, so keep that path short.
