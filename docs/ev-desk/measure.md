# Measuring ev-desk

See [ev-desk architecture](README.md#measuring-ev-gauge) for the benchmark
harness and cases.

## Native selection timing

On macOS, run the same drag in the Desk showcase with the trace off and on.
Use the same visible display and window size for both runs.

```sh
cargo build --release -p ev-desk --features perf
EV_DESK_SELECTION_MEASURE=off target/release/ev-view showcase
EV_DESK_SELECTION_MEASURE=on target/release/ev-view showcase
```

The fixture drags across history while a second visible pane follows its
streaming tail. Both runs verify the exact selected text and report frame
cadence and CPU cost. The trace also matches each new painted selection to
its earliest reported Metal presentation. It counts effective inputs that
never produced a new paint separately from missing drawable reports. The
timing starts on the synthetic input producer and ends at Metal's drawable
timestamp. It omits hardware input, window-server input delivery and scanout
measurement. Set `EV_DESK_SELECTION_MEASURE_STAY=1` to leave the window open
after the report for a visual check.

Set `EV_DESK_SELECTION_EDGE=top` in both runs to start lower in the feed,
then hold the pointer above the viewport until the selection reaches the
top. This run checks the final scroll position and exact selected text.
The trace separately reports display gaps and application-to-display
time for extents changed by autoscroll during the stationary hold.

The trace also shows time spent acquiring a drawable, creating the command
buffer, encoding commands, and calling commit. Waiting for the atlas batch
lock is part of atlas time. For a resize transaction, the wait for scheduling
is measured separately. Commit entry to reported display includes GPU
execution and display scheduling.

To measure a file completion during the same drag, set
`EV_DESK_SELECTION_MAIL=hold` for the control or
`EV_DESK_SELECTION_MAIL=deliver` for the pressure run. Both stage the same
hidden text tab. The pressure run releases a synthetic 1 MB file through the
usual Desk inbox halfway through input. The report verifies the version, byte
count, and adoption during the drag, and shows costs for the adopting frame.

From the checkout, set `EV_DESK_SELECTION_PERSIST=hold` or `write` to add a
private seeded workbench. Both modes use fresh records under
`.agi.local/selection-persist`. The write case changes a hidden draft twice and
verifies successful background enqueues during the drag. The report checks
the final draft on disk before quit flushes any records. Combine this option
with the file reply options to exercise both workloads in one window.

## Native live-resize timing

Use the same macOS release build with `perf` enabled. Start a
window with a streaming feed, then drag its native window edge after
the command prints `ready`.

```sh
EV_DESK_WINDOW=1000x650 EV_DESK_RESIZE_MEASURE=on target/release/ev-view showcase
```

The default trial checks the settled size after at least three geometry
frames. A short gesture can end before the first frame draws its new size.
Repeat the gesture if the command asks for another resize.

For continuous tracking, add `EV_DESK_RESIZE_TRIAL=continuous` and keep
`EV_DESK_RESIZE_MEASURE=on`. Drag an edge slowly, pause with the button
held while output advances, then release. The trial requires at least
three geometry frames from one native gesture with Metal presentation
timestamps before release, and feed progress at a held size. It reports
tracking presentation gaps separately from the settled presentation.

Use `EV_DESK_RESIZE_MEASURE=off` for frame timing without the detailed
draw trace, and `EV_DESK_RESIZE_MEASURE_STAY=1` to inspect the final window.

## Native covered capture and reveal

Run this in the [toolkit repository](https://github.com/cirocosta/ev-ui).

```sh
cargo run --locked --release -p ev-ui --features perf --example covered_capture
```

The probe opens a larger window over its own test window, updates three
paint markers under cover, and requests one offscreen capture. It checks
the final marker's BGRA bytes and the screen trace for all three covered
updates. It closes the cover with the producer stopped and checks the
first Metal-reported presentation against the last marker built.
Set `EV_COVERED_CAPTURE_STAY=1` to inspect that one visible submission.

## Workbench divider release replay

The headless cases `divider_wrap::` and
`feed_pan::zoomed_inline_detail_follows_the_divider_clip_without_rebuilding_the_row`
exercise the real Desk with a scripted host. They do not measure Metal
presentation or provide native screenshots. Use a visible Mac for those:

```sh
cargo build --locked --release -p ev-desk --features perf
EV_DESK_WINDOW=1500x780 target/release/ev-view showcase \
  --sessions 40 --follows 2 --replay 300 --events 50 --summary-changes 0
```

The showcase uses seed 1 and rich synthetic history. Stop live output or use
frozen history for comparisons. Put the two transcripts side by side, with a
long wrapped answer and a Mermaid or code header in each pane. Scroll each to
a reading row away from the tail. Save the checkout SHA, window/pane sizes,
scale, display refresh rate, and the two initial row anchors. Take native
screenshots at rest, held with the left pane narrowed by about 100 points, and
after mouse-up. Check the visible header's right-edge control, including its
hit target, as well as the wrap.

For the cold run, start fresh and first release at a pair of widths never
presented before. For the warm control, move out and back to the initial,
already prepared widths before releasing. Use the `perf` draw
collector in `ev-ui::selection_measure` and join the recorded pane paint
metadata by draw serial. Time from mouse-up in the host clock to the first
Metal-reported presentation with both panes at the final width and no
missing or wrong-width visible chunk. Count intermediate held and mixed
presentations separately. Record anchor row/offset, inline and pool prepares,
and missing presentation timestamps. A geometry update is not a presentation.

For the inline Mermaid control, zoom the inline diagram before pressing the
divider (do not open the modal). With the overview ready and a detail load
gated, move a little within one demand set, across a tile boundary, then back.
Release the load with the pointer still held and stationary. Record Metal gaps,
row drift, tile admission/retirement and load counts separately. The overview
should remain visible; newly ready detail should appear without more input.
The deterministic headless fixture uses a 1700×760 window and divider offsets
of −1, −105 and −1 points; on the Mac, choose offsets from the observed tile
boundary rather than assuming identical font metrics.

## Measuring layout

Spacing is declared in `theme.rs`, `chrome/metrics.rs` and the padding,
gap and inset calls across `ev-desk`. The [component gallery](component-gallery.md)
compares real widgets. These showcase options work on any pose and cost
nothing when off.

- `EV_DESK_LAYOUT=DIR` writes `DIR/<pose>.json` for each pose: the laid-out
  tree after the pose settled. Per node: index, parent, kind, label,
  rectangle in window points, padding, gap, direction, flags (`hit`,
  `focus`, `clip`, `scroll`, `float`), and for text its content (cut to
  80 characters), first baseline, font size, line height and line count.
  See the [toolkit dump format](https://github.com/cirocosta/ev-ui/blob/103e204ef4479bc197c03302c5ed0a6834b9c069/crates/ev-ui/src/dump.rs).
  Virtual lists (the feed, the sidebar's session list) draw retained
  rows, not nodes. While a pose is dumped or guided, each list reports
  what it showed, and the dump lists it after the table's nodes. Such a
  node has `surface` (the index of the node the list fills) and its own
  `kind`: `row` (parent: the surface node; `name` is the kind of the row
  and the first 80 characters of its text), and, with the row as parent,
  `text` (one painted line: `rect`, `baseline`, `size`, `line_height`; the
  content is in the row's name), `box` (a background or rule), `icon` and
  `image`. Children of a row are sorted from top to bottom, and only what
  reaches the list's viewport is listed. The tab strip, the palette and
  the other lists made of nodes need none of this.
- `EV_DESK_GUIDES=boxes,padding,gaps,baselines,grid,lefts` (or `1` for all)
  paints guides over the pose: container outlines, padding as a green
  tint, the space between siblings as an orange tint, text baselines as
  red hairlines, blue ticks at the left edge of each text line inside a
  list's rows (`lefts`), and rulers along the top and left with ticks
  every 4 points and labels every 40 (the left ones are written one digit
  under the other, so the ruler is 7 points wide). List one name to see one thing at a time.

```sh
EV_DESK_SHOTS=dense-feed EV_DESK_LAYOUT=/tmp/dumps EV_DESK_GUIDES=1 \
  cargo run --release -p ev-desk -- showcase --auto --screenshot /tmp/shots
```

`scripts/desk-layout.py` (standard library; run it with `python3 -I`)
measures the dumps:

| Command | Shows | Example |
| --- | --- | --- |
| `gaps <dump>` | Each distinct padding, gap and sibling distance, with counts and node names | `python3 -I scripts/desk-layout.py gaps /tmp/dumps/dense-feed.json` |
| `edges <dump>` | Distinct left and right edges of text and boxes; an edge within 3 points of a more common one, and baselines in one row that differ by 3 or less | `... edges /tmp/dumps/dense-feed.json` |
| `scale <dump>` | Off-scale declared padding and gaps, with node names | `... scale /tmp/dumps/home.json` |
| `diff <a> <b>` | Nodes that moved or resized between two dumps | `... diff before/home.json after/home.json` |
| `rhythm <dump>` | The distances between consecutive blocks of each virtual list: between rows, and between the blocks of a row | `... rhythm /tmp/dumps/01-feed-light.json` |
| `lefts <dump> --within X,Y,W,H` | The distinct x where text or icons start in a region, from the leftmost or `--origin X`, with counts | `... lefts /tmp/dumps/01-feed-light.json --within 272,75,848,689` |
| `all <dir>` | Per-pose counts for distinct spacings, off-scale authored values and measured distances, near-miss edges and baselines | `... all /tmp/dumps` |
| `selftest` | Checks the script on `scripts/fixtures/` | `python3 -I scripts/desk-layout.py selftest` |

Use `--scale` with a comma-separated list to override the [default](design-system.md#layout-and-type).
The `off:dist` count in `all` covers measured sibling distances, including
centering and spacers. Review off-scale authored values in context.

## Comparing pane workloads

Compare one-pane scroll, stream, resize and catch-up before and after a
change. Also measure two visible feeds while one scrolls and the other
streams, divider dragging with cold rich content, and offscreen sources
after settling. Record CPU percentiles, allocations, placeholders and
frame cadence; count attributable wakes separately. Keep the machine,
profile, display, input and geometry the same for paired runs. Offscreen
frame times alone do not establish physical input latency.
