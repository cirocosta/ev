# Lists, scrolling, overlays, and animation

The ev-gui library is ev's Rust UI framework. It provides scrolling
containers, lists that render only nearby rows, overlays, and animated
elements to keep long content responsive and control what redraws. Read
[ev-gui overview](README.md), [Elements](elements.md), and [Frames](frames.md)
first for the framework, element phases, and view invalidation.

## Mental model

Elements use `request_layout` to build layout nodes, `prepaint` to record
bounds, and `paint` to emit drawing commands. A scrolling `div` lays out all
its children. A virtualized list constructs only rows near its viewport,
the visible area of the container. Choose by row height:

| Element | Row heights | Your closure gets | State you hold |
| --- | --- | --- | --- |
| `div().id(..).overflow_y_scroll()` | any | nothing; you add every child | optional `ScrollHandle` |
| `uniform_list` | all equal | a `Range<usize>` of row indices | optional `UniformListScrollHandle` |
| `list` | each its own | one row index at a time | a `ListState` |

## Scrolling in a div

`Interactivity` holds a `div`'s input and scroll state. Call `.id(...)` to
retain scroll state under an element ID, then `overflow_x_scroll()` or
`overflow_y_scroll()` from `StatefulInteractiveElement` in
[div.rs](../../crates/ev-gui/src/elements/div.rs). The scroll offset is a
shared `Point<Pixels>` in element state under that ID, or in a `ScrollHandle`
you pass to `track_scroll(&handle)`. The offset measures from the container's
top left to its first child, growing more negative as you scroll down.

Prepaint clamps the offset to its scrollable range, rounding the maximum
to 2 decimal places to absorb floating-point layout drift. A tracked handle
records container bounds, maximum offset, and child bounds, and applies
pending scroll requests. Paint registers a wheel listener on the
container's hitbox, its pointer-sensitive region; see
[Frames](frames.md#hitboxes-and-hit-testing). When the hitbox should handle
the scroll, the listener applies the delta as the event bubbles up from
the innermost element and notifies the view if the offset changes.
[Input](input.md) covers dispatch phases.

`ScrollHandle` offers `offset()`, `set_offset()`, `max_offset()`,
`scroll_to_bottom()`, and `scroll_to_item(ix)`. `set_offset` changes stored
state immediately; `scroll_to_*` requests apply in prepaint.
`scroll_to_item(ix)` counts only the container's direct children. To reach
an element nested deeper, attach
`.anchor_scroll(Some(ScrollAnchor::for_handle(handle)))` to record its
origin. Call `anchor.scroll_to(window, cx)` to scroll there on the next frame.

## Equal-height rows with uniform_list

`uniform_list` measures row 0 and treats every row as that size. In
[uniform_list.rs](../../crates/ev-gui/src/elements/uniform_list.rs), content
height is `item_height * item_count` plus padding. Prepaint divides the
scroll offset by row height to find the visible range. For a nonempty list,
it calls your closure with `0..1` to measure row 0, then with the visible range.

This excerpt from [changing.rs](../../crates/ev-view/src/session/changing.rs)
constructs changed-file rows in the viewer, ev's macOS desktop app built on
ev-gui; read [Viewer overview](../ev-view/README.md).

```rust
let rows = uniform_list("changed-files", model.rows.len(), move |range, _, _| {
    range
        .map(|ix| file_row(&rows_model, ix, selected, &rows_view))
        .collect::<Vec<_>>()
})
.track_scroll(self.changing.scroll.clone())
.size_full();
```

`UniformListScrollHandle::scroll_to_item(ix, ScrollStrategy::Center)`
scrolls only if the row is not fully visible. Row 0 renders twice when it
is visible; `request_layout` renders no row. Keep measurement cheap.

## Variable-height rows with list

`list` in [list.rs](../../crates/ev-gui/src/elements/list.rs) keeps row
heights and scroll position in `ListState`. Create the state once with
`ListState::new(item_count, alignment, overdraw)`, then pass a clone to
`list(state, render_item)` each frame. The viewer's feed, the surface that
shows a session's events, starts with
`ListState::new(0, ListAlignment::Top, px(400.))` in
[session.rs](../../crates/ev-view/src/session.rs). The state holds:

- A sum tree, `SumTree<ListItem>`, that caches row counts and heights per
  subtree. Each row is `Unmeasured` with an estimated height or `Measured`
  with a size. See [The sum tree](#the-sum-tree).
- A scroll top stored as `Option<ListOffset>`: `Some` holds `item_ix` and
  `offset_in_item`; `None` means the start for top or end for bottom alignment.
- Overdraw: space above and below the viewport where rows with unknown
  heights are measured but not painted.

### What happens in a frame

`ListSizingBehavior::Auto` (the default) sizes the list from its style and
lays out rows only in prepaint. Use `with_sizing_behavior` to select
`ListSizingBehavior::Infer`, which also lays out rows in `request_layout`
to size the list to its content within the available space.

`window.request_autoscroll(bounds)` lets a row's descendant ask to be scrolled
into view during prepaint (autoscroll). For bounds outside the viewport,
the list adjusts its scroll top and retries prepaint once. `Window::transact`
in [window.rs](../../crates/ev-gui/src/window.rs) wraps each attempt. A retry
discards the first attempt's hitboxes, tooltip requests, deferred draws,
dispatch nodes, accessed element states, and text layouts.

```mermaid
flowchart TD
    A["Width changed?"] -->|yes| B["Invalidate all cached row sizes"]
    A -->|no| C["Lay out visible rows and unmeasured overdraw"]
    B -->|then| C
    C -->|viewport underfilled| D["Lay out earlier rows and move the top up"]
    C -->|viewport filled| E["Write changed measurements to the sum tree"]
    D -->|then| E
    E -->|then| F["Prepaint visible rows"]
    F -->|autoscroll request outside viewport| G["Roll back and retry once at the new top"]
    G -->|retry complete| H["Paint rows and register the wheel listener"]
    F -->|no retry needed| H
```

Each prepaint renders and measures visible rows. Overdraw rows reuse heights
unless unmeasured or needed to keep a row's top fixed after incoming updates.

### Telling the list about changes

Rows outside the viewport must not change height without `splice` or
`reset`, because the list relies on their cached measurements.

- `splice(old_range, count)` replaces a range with `count` unmeasured rows.
  A scroll top inside the range moves to its start; one after it shifts by
  the change in row count.
- `reset(count)` invalidates measured sizes and resets scroll position.
  Until the next prepaint, wheel events are dropped. Otherwise, the listener
  applies each delta to the current position, preserving input between frames.

For passive updates, such as incoming events rather than navigation, use
`splice_preserving_item_top(range, count, old_item, new_item, top)`.
`old_item` and `new_item` are one retained row's indices before and after the
splice; `top`, an optional `ListOffset`, restores a logical scroll position.
If that row's top was visible, layout attempts to keep it at the same
vertical position on screen. While correction is pending, prepaint lays out
rows from the scroll top through that row, even past the overdraw. If the
reader is partway through a row taller than the viewport, its top is not
visible; the scroll top keeps its offset within the row instead.
`scroll_anchor_item()` inspects a pending correction; `cancel_scroll_anchor()`
drops it. Do not use this correction for explicit disclosure or navigation.

`SessionView::layout_from` in
[listing.rs](../../crates/ev-view/src/session/listing.rs) rebuilds the feed's
rows as `(Row, u64)` pairs: a row and a hash of its rendered shape. It trims
the prefix and suffix that match previous rows and passes only the changed
range to `splice_rows`. That function normally calls `splice`, then
`scroll_to` if the scroll top was inside a surviving row or a reply still
arriving, to keep the reader's place. For passive updates not at the feed's
end, with no search or jump pending, it uses `splice_preserving_item_top`
if it finds a retained row. See [Feed](../ev-view/feed.md) for the row model.

`scroll_by(px)`, `scroll_to(ListOffset)`, and `scroll_to_reveal_item(ix)`
move the list; `logical_scroll_top()` reads its position. `bounds_for_item(ix)`
returns bounds only for measured rows at or after the scroll top.

## The sum tree

A sum tree maps row indices to pixel offsets and back. `SumTree<T>` in
[mod.rs](../../crates/ev-gui/src/sum_tree/mod.rs) is a B+ tree: leaves hold
items, and internal nodes summarize subtrees. Nodes hold at most
`2 * TREE_BASE` entries; `TREE_BASE` is 6, or 2 in ev-gui's unit-test builds.
Nodes use `Arc`, so clones and edits can share untouched subtrees.

`ListItemSummary { count, height }` summarizes a row. A cursor walks the
tree in row order. It seeks by a `Dimension`, a quantity accumulated from
summaries, skipping whole subtrees. The list uses `Count` for rows and
`Height` for pixels; `Dimensions<Count, Height>` tracks both. This
illustrative tree has 6 rows, with 3 per leaf:

```mermaid
flowchart TD
    R["root: count 6, height 140 px"] -->|first subtree| A["leaf A: count 3, height 80 px"]
    R -->|second subtree| B["leaf B: count 3, height 60 px"]
    A -->|contains| A0["row 0: 20 px"]
    A -->|contains| A1["row 1: 40 px"]
    A -->|contains| A2["row 2: 20 px"]
    B -->|contains| B0["row 3: 30 px"]
    B -->|contains| B1["row 4: 10 px"]
    B -->|contains| B2["row 5: 20 px"]
```

Seeking `Height(px(95.))`, the cursor skips leaf A using its summary, carrying
count 3 and height 80 px. Row 3 spans 80 px to 110 px, so the result is
`ListOffset { item_ix: 3, offset_in_item: px(15.) }`. It visits no rows in A.
`ListState::scroll_by` seeks by count to get the current pixel offset, adds
the distance, then seeks by height for the new row and offset. Each seek
takes a `Bias`: `Bias::Right` resolves a row boundary to the following row.

`ListState::splice` takes the prefix with a cursor's `slice`, then calls
`slice` again to take the replaced range. It adds replacements to the prefix
tree with `extend`, then joins the cursor's `suffix()` with `append`.
Replacements estimate heights from the replaced range; equal row counts keep
each old height as an estimate. Layout must measure the exact sizes again.

## Overlays: deferred and anchored

`deferred(child)` draws above siblings while keeping the child in layout
where you place it. During prepaint, its implementation in
[deferred.rs](../../crates/ev-gui/src/elements/deferred.rs) calls
`window.defer_draw(child, element_offset, priority)`. The window saves the
ID stack, text style stack, current view, and parent dispatch node: the
parent's place in the keyboard-dispatch tree. That saved node lets a
deferred menu match its parent's key bindings; see
[Input](input.md#keymaps-and-key-contexts). After the root, the window draws
deferred elements in stable priority order, higher on top. The active
drag, or else a tooltip, paints last. Prompts are native dialogs, not
elements painted in the window; see [Prompts](frames.md#prompts).

`anchored` in [anchored.rs](../../crates/ev-gui/src/elements/anchored.rs)
is absolutely positioned. In prepaint, it measures its children and places
`anchor(Corner)` at its origin or at `position(point)` in window
coordinates. The default `SwitchAnchor` mode tries flipping corners on an
overflowing axis, then slides any remaining overflow toward the window
bounds. `snap_to_window()` skips flipping;
`snap_to_window_with_margin(edges)` applies margins when correcting
overflow. Children larger than the window cannot fit entirely. The final
offset rounds to whole pixels.

This excerpt adapted from [composer.rs](../../crates/ev-view/src/composer.rs)
opens a menu upward from its anchor:

```rust
deferred(
    anchored()
        .anchor(Corner::BottomLeft)
        .snap_to_window()
        .child(model_menu(choice)),
)
```

The diagram-preview modal uses `.with_priority(10)` to place its scrim,
the backdrop covering underlying content, above lower-priority popups in
[modal.rs](../../crates/ev-view-document/src/file_preview/modal.rs).

## Animation

`Animation::new(duration)` in
[animation.rs](../../crates/ev-gui/src/elements/animation.rs) runs once with
linear progress. `.repeat()` loops; `.with_easing(f)` transforms progress
with a function such as `ease_out_quint()`.

`AnimationExt` provides `with_animation` for every `IntoElement`:
`element.with_animation(id, animation, |element, delta| ...)`. Its
`request_layout` reads a start `Instant` from element state, divides elapsed
time by duration, wraps or clamps progress, applies easing, and passes it to
your closure. Until done, it calls `window.request_animation_frame()`.

The next-frame notification marks the current view and its ancestors dirty,
so they render again. See [Frames](frames.md) for frame scheduling.

- Keep an animated element in a small view, ideally a cached one.
- Remove a repeating animation when it stops conveying useful information;
  it keeps requesting redraws while rendered.
- Keep the same element ID to continue an animation; changing its identity
  starts fresh state. See [Elements](elements.md#identity-and-element-state).
- Animation uses `Instant::now()`, not the executor clock. A test's
  `advance_clock` does not advance it.

Text arriving in pieces, such as a model reply in the feed, fades in on the
graphics processing unit (GPU) instead. `StyledText::reveal(Rc<Reveal>)` uses
byte arrival times from `animation_clock()` to stamp glyphs. The shader fades
them over `FADE_MS`, 160 ms, without rerendering views just to advance the
fade. See [reveal.rs](../../crates/ev-gui/src/reveal.rs) and [Text](text.md).

## How the viewer drives animations

Use `ev_view_ui::perf::animate(element, id, animation, animator)` in
[perf.rs](../../crates/ev-view-ui/src/perf.rs) for viewer animations. Its
counter feeds the [idle check](testing.md#a-real-example-the-idle-check),
a headless test that fails when an idle window draws or requests frames.
The wrapper increments `perf::counters().animated` when the animation
repeats or its eased progress is below 1. A one-shot at eased progress 1
draws its state without incrementing that counter. For work spread across
frames rather than an element animation, use `perf::next_frame(window, view)`:
it notifies `view` on the next frame to redraw it, counting that frame too.

The `animations_are_counted` source test in
[idle.rs](../../crates/ev-view/src/root/idle.rs) fails on lines containing
`with_animation(` or `request_animation_frame(` under `crates/ev-view/src`,
unless the line starts with `//` after whitespace or the file is `idle.rs`.
It does not scan other viewer crates.

## Pitfalls and invariants

- Report off-screen height changes with `splice` or `reset`; otherwise
  `list` retains stale measurements.
- A width change invalidates all cached row sizes. Layout remeasures rows
  near the viewport, not the entire collection at once.
- Unequal `uniform_list` row heights cause overlaps or gaps.
- Call `defer_draw` only in prepaint.
- Do not nest `deferred` inside a deferred child: it panics. See
  [Elements](elements.md#other-built-in-elements).
- Give `anchored` children no margin: it measures their layout bounds.
