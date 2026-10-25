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
without an effort suffix. Measured calls show the boundary
between waiting for first output and streaming; older, inferred calls remain
unsplit. Usage and cost in operation details describe the whole call, not an
estimated share of a slice.

Long gaps between turns are folded visually. Range previews and the active-range
chip use real UTC timestamps. Graph widths are aggregate work, not timestamps;
switch to Chart to choose another time slice. Background shell lanes connect
recorded observations, with markers for observed status and completion; they do
not prove exact spawn/exit times or current liveness. They do not add to busy or
graph time.

![Native timeline focused on synthetic nested tool activity](images/ev-view-timeline-slice.png)

For a disconnected synthetic replay, see [the timeline demo](terminal-demo.md#timeline-replay).
