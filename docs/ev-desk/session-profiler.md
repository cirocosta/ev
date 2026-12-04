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

Verification: serial model and command, overlapping subagents, and a slow or interrupted operation. Use deterministic EV replay fixtures and Linux EV's normal rendering entry point. Check clipped ranges, stack-width conservation, stale result rejection after session/range changes, and pointer/keyboard exploration. Capture the actual application; record render/work counts separately from visual proof. Native macOS cadence requires a device run.
