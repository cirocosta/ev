# Session profiler: Breakdown

Breakdown answers **where did this session spend time?** Chart answers **when did it happen, and what overlapped?** Both use the selected journal range. Neither is a CPU sampler.

| Surface | Encoding | Question |
| --- | --- | --- |
| Breakdown | Root at the bottom, depth upwards, width = attributed activity milliseconds; duplicate paths merge | Which operation or wait dominates? |
| Chart | Real time along the x-axis; concurrent spans have separate rows | When did a slowdown occur? What ran at the same time? |
| Selection | Scope, inclusive and exclusive attribution, observed window and transcript jump where there is a unique target | What does this box represent? |

The references are [Gregg's flame graph](https://www.brendangregg.com/flamegraphs.html) for weighted stacks, [Chrome DevTools' timeline and activity views](https://developer.chrome.com/docs/devtools/performance/reference#view-activities-in-a-table) for scope and attribution, and [Perfetto's tracks and flows](https://perfetto.dev/docs/getting-started/converting) for keeping overlapping activities separate. A stack is a causal ownership path, not simply coincident spans. Parallel branches contribute separately to activity time; the observed session window is reported separately. Unattributed gaps are not silently assigned to a model, tool, or subprocess.

A shell invocation is the harness-observed boundary, not process CPU time. When process start and measured exit duration are correlated by lifecycle identity, they can be shown separately from dispatch and result observation; missing or lost tracking stays unknown. Open spans are estimates at the snapshot clock. Archived sessions without the required facts must not gain invented timings.

```mermaid
flowchart LR
    J[Journal timing and causal IDs] --> W[Receipt-checked profiler worker]
    W --> P[Immutable weighted stacks and presentation rows]
    P --> U[Desk: viewport clipping, pick, zoom, draw]
    J --> C[Chronological Chart]
```

For verification, replay serial calls, overlapping subagents, and an
interrupted operation. Check clipped ranges, stack widths, stale results
after changing sessions or ranges, and pointer and keyboard navigation.
The capture recipes below verify what Desk draws. Measure native frame
cadence separately on a Mac.

## Implementation

**Hot paths** folds identical operation paths across turns. **By turn** keeps each turn as an independent frame. The chronological **Chart** still shows wall-clock order and overlap; narrowing it scopes the profile. A repeated aggregate gets no transcript jump unless all of its contributions have the same destination in the owner journal. Breakdown follows direct subagents automatically, using receipt-checked child journals. Chart’s subagent toggle applies only to the chronological view; this does not reconstruct a critical path or imply synchronized clocks beyond existing EV timing.

- Model requests split at a valid recorded first-output offset. Zero means no recorded streamed output, so it does not create a phase.
- A shell call splits into *before process start*, *process lifetime*, and *after measured exit* only when exactly one matching completed lifecycle is inside its observed invocation. An open, lost, ambiguous, or out-of-bounds lifecycle leaves the observed call unsplit. Time outside the process is not labeled CPU, transport, or queue time without evidence.
- Whole-window elapsed time can exceed the activity in the graph when there are gaps between turns. Overlapping work can make the reverse true. Unattributed time within a turn is explicit in Hot paths and is the unfilled part of the turn in By turn.
- The existing cancellable receipt worker folds and flattens; the UI holds an immutable profile, looks up selected IDs, and declares only visible bars. Per-depth width bins allow viewport lookup without walking invisible spans. Each of up to nine depths admits at most 48 legible frames; zooming into a frame increases resolution. When small frames are hidden, Inspect small frames divides the activity-weight range into sections. Previous section, Next section and Zoom out navigate those sections, even when the underlying events overlap in time. No full trace is sorted, parsed or flattened on the UI thread. Temporary aggregate data is dropped in the worker, and the outgoing snapshot uses the existing retirement path.
- The [Chromium flame chart data provider](https://github.com/ChromeDevTools/devtools-frontend/blob/main/front_end/panels/timeline/TimelineFlameChartDataProvider.ts#L1051-L1067) keeps time and duration data outside the paint loop. Its chronology and EV's weight-space are different data. [DevTools' table implementations](https://github.com/ChromeDevTools/devtools-frontend/blob/main/front_end/panels/timeline/TimelineTreeView.ts) show bottom-up and event-log views, which EV's profiler does not provide.

## Historical Linux captures

The [Linux captures](session-profiler-proof/README.md) were made at the revision
named in that report. They used an in-tree diagnostic renderer that predates
the external draw backend and is no longer available in this checkout.

## Offscreen Metal replay

On macOS, replay the overlapping calls and matching shell previews through
Desk's scripted offscreen Metal presenter, without opening a window:

```sh
EV_PROFILER_CAPTURE="$PWD/.agi.local/profiler-evidence" \
  cargo test -p ev-desk --lib auto::profiler_capture::real_journal_profiler_captures -- --exact --ignored --nocapture
```

The test writes PNGs and layout JSON, selects a frame in each half of the
weight-space profile, and checks the shell transcript targets. The journals
are synthetic; this check does not measure native window presentation or FPS.
