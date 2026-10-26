# Execution timeline

Use `/timeline` to inspect recorded execution. **Chart** places work in
chronological order. **Graph** adds call time within the same selected range;
parallel calls can contribute more aggregate time than elapsed time.

- Drag across the chart to preview a time slice; release to focus it. Brush again
  to narrow the range. **Back** returns to the previous range or graph frame;
  **Reset** restores the whole session and follows new recorded activity.
- The panel fits its rows by default. Drag the bottom divider for more room;
  double-click it to restore automatic height. Deep charts scroll vertically,
  leaving room for the transcript and composer.
- Hover for details, or select a span to keep its command or path, status,
  duration, and recorded facts open. **Zoom** or a double-click focuses a span.
  **Show in transcript** opens its source; selecting alone does not move the
  transcript. Child activity offers **Show parent call**.

Code-mode tools nest under their program. Model labels use the recorded model name,
without an effort suffix. **Subagent details** defaults off; turn it on to show
followed child turns beneath their launching calls. Collapsing details changes
placement only, not totals, the graph, or the shared axis. Measured calls show
the boundary between waiting for first output and streaming; older, inferred calls remain
unsplit. Usage and cost in operation details describe the whole call, not an
estimated share of a slice.

Long gaps without recorded activity are folded visually. Range previews and the
active-range chip use real UTC timestamps. Graph widths are aggregate work, not timestamps;
switch to Chart to choose another time slice.

The compact **Processes** section shares the chart axis and packs overlapping
lifetimes into separate lanes. It includes followed children even with subagent
details collapsed. Process time does not add to Slice busy, tools, or graph time.

- Native local shells with lifecycle evidence show measured start and exit,
  independently of tool results or later polls. The measured endpoint is start
  plus monotonic elapsed duration, not the exit event's wall time. Details retain
  the detected-exit wall time and exit code (including negative signal codes).
  These are server-captured elapsed measurements through shell-leader exit
  detection, not kernel-exact timestamps or proof that every descendant exited.
- Start, exit, stop request, and tracking-loss markers are labeled separately
  from shorter poll-observation ticks. A completed process is treated as a
  requested stop only if the request precedes detected exit; an unexpected
  nonzero exit is shown as failure.
- Unresolved processes stop at their last trustworthy running evidence (or
  start). Their end is explicitly unknown/offline, not confirmed running now.
  Tracking loss has its own marker; coverage never extends to a restart merely
  because tracking was lost then. No process lane continuously extends to now.
- Legacy, pod, and remote shell logs without lifecycle evidence retain explicitly
  observed first-to-last coverage. This is not an exact lifetime or proof of
  present liveness. Completed foreground shells are not duplicated unless they
  were observed as background work; lifecycle-only and before-result work remains
  visible.

Select a process, its launch, a poll, or lifecycle marker to outline related
activity quietly; the selected item has a stronger outline. Relationships use
source-session and originating-call identity, never timestamp proximity. Returned
process handles disambiguate reused call IDs; ambiguous origins without a handle
remain unlinked rather than guessing. **Show in transcript** on a process opens
its known launch; on a poll it opens that poll.
Child activity retains **Show parent call** fallback. Markers support **Zoom**
without adding permanent connector lines.

![Native timeline focused on synthetic nested tool activity](images/ev-view-timeline-slice.png)

For a disconnected synthetic replay, see [the timeline demo](terminal-demo.md#timeline-replay).
