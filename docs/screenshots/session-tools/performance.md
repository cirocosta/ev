# Viewer performance evidence

Both full runs exited 1 against the unchanged historical baseline. This is not a
passing `view-perf` result. The measurements below do not establish a speedup.

The feature build and archived base `2fc76c39027f42f2504b14ba3cda31f1cd0ea44f`
were rebuilt with the pinned Rust toolchain, release profile, and `perf` feature on
the same Apple M4 Pro macOS 26.7 desktop. Each run used separate private HOME,
EV_HOME, EV_STATE, and Cargo target paths. The harness ran one warm-up round plus
five measured rounds. Neither run was marked UNVERIFIED; both had 0% samples on
efficiency cores. No baseline, budget, or harness source was changed.

The baseline SHA-256 remained
`6d070fb47b6fb2ec15a49aaff4b56f88e291abf22127484b2e45ff2ab11b6c90`.

## Focused paired follow-up

The full runs suggested higher instructions for feature `session.open` and
`session.replayed`. A sequential focused base/head experiment contradicted the
hypothesis that this increase would reproduce above 10%. `session.open` was
+1.1% instructions and `session.replayed` +0.4% against the rebuilt base. Both
focused runs still failed the historical `session.open` instruction gate.

| Case                     | Base p95 (ms) | Feature p95 (ms) | Base / feature allocations | Base / feature kinstr | Instruction delta |
| ------------------------ | ------------- | ---------------- | -------------------------- | --------------------- | ----------------- |
| `session.open`           | 9.460         | 9.661            | 16398 / 16398              | 113777 / 115005       | +1.1%             |
| `session.replayed`       | 10.869        | 11.162           | 17894 / 17894              | 130024 / 130533       | +0.4%             |
| `transcript.first_frame` | 13.102        | 12.656           | 7867 / 7867                | 142379 / 142355       | -0.0%             |
| `session.open_300k`      | 21.510        | 20.370           | 63965 / 63965              | 249585 / 249518       | -0.0%             |

Full-run first-frame timings and some instruction counts varied with workload
order. These focused measurements narrow those observations; they do not turn
either full-suite failure into a pass.

## Full-run selected cases

| Case                      | Base p95 (ms) | Feature p95 (ms) | Base / feature allocations | Base / feature kinstr |
| ------------------------- | ------------- | ---------------- | -------------------------- | --------------------- |
| `model.load`              | 12.000        | 12.776           | 211066 / 211066            | 161855 / 164062       |
| `session.open`            | 9.404         | 10.341           | 16398 / 16398              | 93819 / 116017        |
| `session.decode`          | 67.644        | 29.537           | 272030 / 272030            | 494631 / 508070       |
| `session.replayed`        | 11.374        | 11.772           | 17894 / 17894              | 109763 / 131337       |
| `session.first_frame`     | 17.962        | 18.733           | 8151 / 8151                | 150900 / 150879       |
| `transcript.first_frame`  | 14.433        | 19.342           | 7867 / 7867                | 143115 / 144188       |
| `mcp.collapsed`           | 0.277         | 0.279            | 920 / 920                  | 4012 / 4010           |
| `mcp.expanded`            | 0.534         | 0.548            | 1295 / 1295                | 5673 / 5675           |
| `delegation.update`       | 0.176         | 0.179            | 68 / 68                    | 3469 / 3488           |
| `delegation.long`         | 0.090         | 0.090            | 20 / 20                    | 1505 / 1504           |
| `session.compacting`      | 0.158         | 0.141            | 93 / 93                    | 1923 / 1911           |
| `session.settle_25k`      | 4.934         | 4.915            | 3307 / 3307                | 104209 / 104043       |
| `memory.page_first_frame` | 13.254        | 11.704           | 6540 / 6540                | 83326 / 83454         |
| `routines.editor`         | 1.254         | 1.237            | 4932 / 4932                | 20471 / 20435         |
| `explorer.flatten`        | 1.673         | 1.672            | 81932 / 81932              | 45336 / 45343         |

The complete outputs retain every case, historical-baseline comparison, failure,
and platform warning:

- [Feature, all 146 cases](performance-head.txt)
- [Rebuilt base, all 146 cases](performance-base.txt)
- [Focused base](performance-focused-base.txt)
- [Focused feature](performance-focused-head.txt)

The base also reproduces the allocation failures in MCP, compaction, image
chips, notices, and the routines editor, and instruction failures in delegation,
diff relayout, sidebar first frame, memory, and explorer flattening. The historical
baseline spans earlier hardware/OS and revisions. Reconciling it remains separate
work; the evidence here does not excuse or hide its failing gate.

The ordinary suite does not contain a peer-mail frame benchmark. Its new peer
row is covered by GPUI layout tests and the real scratch viewer captures, not by
a claimed measured peer-mail latency.
