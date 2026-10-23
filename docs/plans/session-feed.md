# Session feed refinement experiment

## Problem

The transcript combines an outer activity rule, disclosure and mark slots, then
extra rules/indents for plans and expanded runs. Small batches become opaque
summaries; large memory-write batches do not group at all. Computer calls show
raw JSON, and verbose category inventories compete with status and links.

## Experiment

Work on one branch. Compare flat, always-grouped, and adaptive presentations
using synthetic sparse and busy sessions rendered with real viewer cards.
Keep preview tooling behind the existing `perf` feature; no servers or model
access are needed. Label synthetic content explicitly.

Recommended adaptive policy for this iteration:

- One to three eligible calls stay individual; four or more fold to a summary.
- Preserve existing narrative, first-plan, question, approval, image, and
  delegated-session boundaries. Later plan updates do not split a batch.
- Include successful memory writes in grouping, avoiding pages of deletions.
- Failed/interrupted calls and failed test results remain individual.
- Preserve explicit expansion, reveal/search, and parent/child parity.
  When a fourth call arrives, keep an inspected or top-visible call exposed.
  Preserve its scroll offset across Item/Nested changes, including child feeds.
  Explicit group collapse remains authoritative. Expanded chunks stay open if
  a newly failed call splits their run.
- Do not change durable events or protocol folding.

Alignment:

- Keep the prose edge and a quiet activity inset.
- Use shared disclosure + mark slots for activity headers.
- Align plan goal and step text with its title, without another tree level.
- Remove redundant inner rules from plans and expanded runs; the outer guide
  already connects them. Keep meaningful output/test/diff guides.
- Let titles shrink before trailing status or links; keep large-batch category
  summaries concise. Show human-readable computer actions, not window-handle JSON.
- Render successful memory writes as wrapping prose without a filled code box;
  keep IDs secondary and original output separately expandable. Memory search
  keeps its existing output, including per-result identities and scope.

## Review and recommendation

Compared flat, always-grouped, and adaptive density treatments conceptually;
implemented the adaptive treatment and exercised expanded/collapsed activity in
an offline native preview. Always-flat is easy to scan for a few calls but
recreates the pages of memory deletions in the supplied examples. Always-grouped
is quiet but conceals even a two-file investigation. Recommend the adaptive
four-call threshold as an experimental default, not a measured optimum.

The native preview uses actual transcript folding, cards, and interactions:

```sh
cd view
cargo build --release -p ev-view --features perf
EV_STATE=/tmp/ev-feed-preview-state target/release/ev-view feed-preview
```

Its Sparse/Busy switch uses synthetic data only. The command is absent from
ordinary builds. It does not need a server or modify real session/memory stores.

Independent design and code reviews were completed. Findings about child
regrouping, repeated legacy shell JSON parsing, and memory search metadata were
resolved and re-reviewed. Failure classification reuses the existing ToolCache;
no protocol, backend event, or baseline changes are needed.

Verification on macOS arm64:

- `make view-check`: formatting and all-target/all-feature clippy passed.
- `cargo test --workspace --features ev-view/perf`: passed; the viewer alone
  reported 1,292 passing tests and 25 intentionally ignored checks.
- Native preview: inspected sparse reads, memory batching, expanded memory prose,
  computer verbs, failure visibility, delegation links, and group disclosure.
- Native preview at 1,120 px and 640 px window widths: plan/step alignment,
  memory wrapping, sparse/busy switching, group disclosure, and original-output
  disclosure checked. Light appearance exercised; dark appearance not checked.

### Performance: not cleared for merge

`make view-perf` was attempted, but aborted in the untouched file-editor benchmark
at `file_editor/perf.rs` (`current revision must have syntax spans`). A focused
16-case feed run completed at load 20.55 and flagged allocation/instruction
regressions. After removing unnecessary non-shell cache lookups and adding a
no-inspection regrouping fast path, the affected eight cases were rerun for all
five measurement rounds. That run still exited 1 at load 8.35 (quiet threshold 3).

The table compares the repository baseline with the final focused run, not a
matched base-commit build. Times are provisional under load; allocation and
instruction gate failures remain real follow-up work, not excused by load.
No budgets or baseline entries were changed.

| Case | Baseline p95 | Trial p95 | Allocations/sample | Allocation change | Instruction change |
| --- | ---: | ---: | ---: | ---: | ---: |
| mcp.expanded | 0.668 ms | 0.881 ms | 1,283 | +6.1% | -34.4% |
| session.open | 10.119 ms | 12.483 ms | 16,398 | +0.2% | +9.8% |
| session.replayed | 14.123 ms | 18.020 ms | 19,749 | +1.1% | +10.7% |
| model.update.open | 1.263 ms | 1.456 ms | 33 | -2.9% | +5.7% |
| session.status.open | 0.500 ms | 0.828 ms | 1,160 | +2.3% | +3.0% |
| transcript.scroll | 0.554 ms | 0.641 ms | 1,198 | -12.6% | -5.4% |
| transcript.toggle | 0.928 ms | 1.097 ms | 2,581 | -6.3% | -3.1% |
| session.open_300k | 25.128 ms | 29.327 ms | 63,967 | -0.3% | -1.6% |

Remaining gates: allocations in `mcp.expanded`, `session.replayed`, and
`session.status.open`; instructions in `session.replayed`. The new policy
intentionally renders more standalone small batches and failures, so a matched
control is needed to separate additional visible UI from avoidable overhead.
The branch is for design review, not performance-certified release. Next step:
quiet matched-control measurements and reducing/explaining those costs before
merging; repair the unrelated harness failure separately.

## Verification

Cover density boundaries, live growth, failure visibility, memory batching,
event boundaries, reveal/search, fold toggling, and cached height invalidation.
Render and interact with real GPUI previews at wide/narrow sizes. Run viewer
formatting, clippy, tests, and performance checks. Obtain independent design
and code reviews. Push one branch and present screenshots/static SVGs with
observed tradeoffs and a recommendation; never label mockups as captures.
