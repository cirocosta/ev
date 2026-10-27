# Lists, scrolling, overlays, and animation

You will learn how scrolling containers, `uniform_list`, the variable-height
`list` and its sum tree, the `deferred` and `anchored` overlays, and
`with_animation` work, and why ev-view routes every animation through
`ev_view_ui::perf::animate`. It assumes the element phases from
[elements.md](elements.md) and dirty views from [frames.md](frames.md).

## Why lists need their own elements

A scrolling `div` lays out and paints every child each frame it draws. That
suits a menu, not a transcript of thousands of rows. List elements render
only rows near the viewport.

| Element | Row heights | Your closure gets | State you hold |
| --- | --- | --- | --- |
| `div().id(..).overflow_y_scroll()` | any | nothing; you add every child | optional `ScrollHandle` |
| `uniform_list` | all equal | a `Range<usize>` of visible rows | optional `UniformListScrollHandle` |
| `list` | each its own | one row index at a time | a `ListState` |

## Scrolling in a div

Scrolling lives in `Interactivity`, so it needs a stateful element: call
`.id(...)`, then `overflow_scroll()`, `overflow_x_scroll()` or
`overflow_y_scroll()` from `StatefulInteractiveElement`
([div.rs](../../crates/ev-gui/src/elements/div.rs)). The offset is an
`Rc<RefCell<Point<Pixels>>>` kept in element state under the id, or in the
`ScrollHandle` you pass to `track_scroll(&handle)`. It is the distance from
the container's top left to its first child, so it grows more negative as
you scroll down.

- In prepaint, `clamp_scroll_position` clamps the offset to content size
  minus bounds, rounded to two decimals because taffy's floats drift. A
  tracked handle records `bounds`, `max_offset` and every child's bounds,
  then applies a pending `scroll_to_item`.
- In paint, `paint_scroll_listener` registers a `ScrollWheelEvent` listener
  that, in the bubble phase and only if `hitbox.should_handle_scroll(window)`,
  adds the delta and calls `cx.notify(current_view)` when the offset moved.

`ScrollHandle` offers `offset()`, `set_offset()`, `max_offset()`,
`scroll_to_bottom()`, `scroll_to_item(ix)`, `scroll_to_top_of_item(ix)`, and
`top_item()`, `bottom_item()`, `logical_scroll_top()`, which binary-search
last frame's child bounds. `set_offset` takes effect at once; the
`scroll_to_*` requests apply in the next prepaint. For a
deeper descendant, `.anchor_scroll(Some(ScrollAnchor::for_handle(handle)))`
records its origin, and `anchor.scroll_to(window, cx)` scrolls to it next
frame.

## uniform_list

[uniform_list.rs](../../crates/ev-gui/src/elements/uniform_list.rs) skips
taffy for its rows. It renders one row (index 0, or the one named by
`with_width_from_item`), lays it out, and treats every row as that size:
content height is `item_height * item_count` plus padding, and the visible
range is the scroll offset divided by the row height. Only that range
reaches your closure.

```rust
// from crates/ev-view/src/session/changing.rs
let rows = uniform_list("changed-files", model.rows.len(), move |range, _, _| {
    range
        .map(|ix| file_row(&rows_model, ix, selected, &rows_view))
        .collect::<Vec<_>>()
})
.track_scroll(self.changing.scroll.clone())
.size_full();
```

`UniformListScrollHandle::scroll_to_item(ix, ScrollStrategy::Center)`
scrolls only if the row is not fully visible; `scroll_to_item_strict`
always moves it. `y_flipped(true)` puts row 0 at the bottom, and
`with_decoration` paints extras such as indent guides. The measured row
renders in both `request_layout` and `prepaint`, so keep it cheap.

## list: variable-height rows

[list.rs](../../crates/ev-gui/src/elements/list.rs) backs ev-view's session
feed, sidebar, archives and file preview.

### Mental model

Your view owns a `ListState` (an `Rc<RefCell<StateInner>>`) and passes a
clone to `list(state, render_item)` each frame, so you can steer it between
frames. It holds:

- `items: SumTree<ListItem>`: one entry per row, `Unmeasured` or
  `Measured { size }`, each with an optional `FocusHandle`.
- `logical_scroll_top: Option<ListOffset>`: a row index plus
  `offset_in_item`. `None` means the start for `ListAlignment::Top` and
  pinned to the end for `ListAlignment::Bottom`.
- `overdraw`: pixels above and below the viewport whose rows are measured,
  not painted, so scrolling does not pop.

It knows row counts and heights, never your data, and anchors its position
to a row, so rows inserted above the viewport do not move the reader.

### What happens in a frame

```mermaid
flowchart TD
    A["prepaint: width changed?"] -->|yes| B["mark every row Unmeasured"]
    A -->|no| C["walk rows from the scroll top"]
    B --> C
    C --> D["render visible rows; measure overdraw rows without a height"]
    D --> E["short of the viewport? render rows above, move the top up"]
    E --> F["splice measured sizes back into the sum tree"]
    F --> G["prepaint visible rows"]
    G -->|"a row requested autoscroll"| H["roll back, retry once at the new top"]
    G --> I["paint visible rows, register the wheel listener"]
    H --> I
```

Visible rows always go through your closure and `layout_as_root`; overdraw
rows reuse cached heights. An off-screen row that holds focus (added with
`splice_focusable`) is rendered too, so keyboard input keeps working.
Prepaint runs inside `window.transact`, which truncates the failed
attempt's hitboxes, tooltips, deferred draws and dispatch nodes when a
row's `window.request_autoscroll(bounds)` forces a retry.

The wheel listener adds up deltas that arrive between frames. After
`reset`, wheel events are dropped until the next prepaint.

### Telling the list about changes

Cached heights are right only if you report changes: rows outside the
viewport must not change height without `splice` or `reset`.

- `splice(old_range, count)` replaces rows with `count` unmeasured ones. A
  scroll top inside `old_range` moves to its start; one after it shifts by
  the difference in row count (`count` minus the range's length).
  `splice_focusable` also takes focus handles.
- `reset(count)` forgets every height and the scroll position.

`SessionView::splice` in
[listing.rs](../../crates/ev-view/src/session/listing.rs) diffs rows by a
`(Row, u64 shape)` key, splices only the changed range, then calls
`scroll_to` so a reader inside a row that stayed, or inside the streaming
tail, keeps their place. The rest of the API:

- `scroll_by(px)`, `scroll_to(ListOffset)`, `scroll_to_reveal_item(ix)`,
  `logical_scroll_top()`, `bounds_for_item(ix)` (measured rows at or after
  the scroll top), and scrollbar helpers such as `scrollbar_drag_started()`.
- `measure_all()` measures every row on the first layout: a correct
  scrollbar, at a cost proportional to the row count.
- `set_scroll_handler` runs while the list's `RefCell` is mutably borrowed,
  so touching the same `ListState` inside it panics; ev-view's feed uses
  `cx.defer` ([session.rs](../../crates/ev-view/src/session.rs)).

## The sum tree

The list asks "which row is at pixel y?" and "how many pixels precede row
i?", and edits replace ranges of rows. A `Vec` of heights answers in O(n); a
prefix-sum array answers fast but is rebuilt after a middle insert. A sum
tree does both in time proportional to its height.

`SumTree<T>` ([sum_tree.rs](../../crates/ev-gui-sum-tree/src/sum_tree.rs),
vendored from Zed's `gpui_sum_tree` 0.2.2) is a B+ tree. Leaves hold items,
and every node stores the `Summary` of its subtree: its items' summaries
added up. A node holds up to `2 * TREE_BASE` children (`TREE_BASE` is 6; 2
in the crate's own tests). Nodes sit behind `Arc`, so cloning a tree is a
reference count, and `slice`, `append` and `extend` share untouched
subtrees.

A list item's summary is `ListItemSummary { count, rendered_count,
unrendered_count, height, has_focus_handles }`. A `Dimension` is a quantity
accumulated from summaries that a cursor can seek by: the list defines
`Count` (rows) and `Height` (pixels), and `Dimensions<Count, Height>` tracks
both. An illustrative tree of six rows, three per leaf:

```mermaid
flowchart TD
    R["root: count 6, height 140"]
    A["leaf A: count 3, height 80"]
    B["leaf B: count 3, height 60"]
    R --> A
    R --> B
    A --> A0["row 0: 20px"]
    A --> A1["row 1: 40px"]
    A --> A2["row 2: 20px"]
    B --> B0["row 3: 30px"]
    B --> B1["row 4: 10px"]
    B --> B2["row 5: 20px"]
```

Seeking `Height(95)`, the cursor sees leaf A's height 80 does not reach 95,
skips the leaf, and carries count 3 and height 80. In leaf B, row 3 spans 80
to 110, so the answer is `ListOffset { item_ix: 3, offset_in_item: 15 }`.
Rows 0 to 2 were never visited. `ListState::scroll_by` is exactly this:
seek `Count(item_ix)` to get the pixel top, add the distance, seek `Height`,
and read `cursor.start().count` and `.height` back.

`Bias::Right` attaches a position on a boundary to the item after it.
Splicing is `slice` to the range start, `seek_forward` past its end,
`extend`, then `append` the `suffix()`. Summaries also prune: the `filter`
cursor skips subtrees whose `has_focus_handles` is false. The tab order in
[tab_stop.rs](../../crates/ev-gui/src/tab_stop.rs) uses the same crate.

## Overlays: deferred and anchored

Menus and modals must draw above their siblings and stay inside the window.
`deferred(child)` ([deferred.rs](../../crates/ev-gui/src/elements/deferred.rs))
keeps the child in layout where you wrote it, but its prepaint calls
`window.defer_draw(child, element_offset, priority)`. The window
([window.rs](../../crates/ev-gui/src/window.rs)) saves the id stack, text
style stack and parent dispatch node, then after the root draws deferred
elements in a stable sort by `priority`, higher on top; prompts, drags and
tooltips follow. The saved dispatch node keeps a menu's key dispatch inside
its owner's key contexts.

`anchored()` ([anchored.rs](../../crates/ev-gui/src/elements/anchored.rs))
is absolutely positioned. In prepaint it measures its children, puts
`anchor(Corner)` at its own origin or at `position(point)`, and fits the
window: `SwitchAnchor` (default) flips corners on an overflowing axis,
`snap_to_window()` slides inside, `snap_to_window_with_margin(edges)` keeps a
margin. `position_mode(AnchoredPositionMode::Local)` makes `position`
relative to the parent. The offset is rounded to whole pixels.

```rust
// adapted from crates/ev-view/src/composer.rs: opens upward from its button
deferred(
    anchored()
        .anchor(Corner::BottomLeft)
        .snap_to_window()
        .child(model_menu(choice)),
)
```

Modals add `.with_priority(10)` so their scrim covers other popovers
([modal.rs](../../crates/ev-view-document/src/file_preview/modal.rs)).

## Animation

In [animation.rs](../../crates/ev-gui/src/elements/animation.rs),
`Animation::new(duration)` runs once, linearly; `.repeat()` loops;
`.with_easing(f)` takes any `Fn(f32) -> f32`, such as `ease_in_out`,
`ease_out_quint()`, `bounce(f)` or `pulsating_between(min, max)`.

`element.with_animation(id, animation, |element, delta| ...)`, from
`AnimationExt` on every `IntoElement`, wraps the element in an
`AnimationElement`. Its `request_layout` reads an `AnimationState` (start
`Instant`, animation index) from element state under the id, computes
`elapsed / duration`, wraps or clamps it, eases it, and lets your closure
restyle the element. `with_animations` chains several. Until done, it calls
`window.request_animation_frame()`.

That call is the cost. It schedules `cx.notify(current_view)` for the next
frame, which marks the view and every ancestor view dirty, so each animation
frame renders them again. It also keeps the display link running, which
ev-gui stops in idle windows (see [performance.md](performance.md)). So:

- Keep an animated element in a small view, ideally a cached one.
- A `repeat()` animation never ends: remove it when it stops meaning
  something, or the window draws at the display rate forever.
- State is keyed by the id: the same id each frame continues, a new id
  restarts, and an id that stops rendering loses its state.
- Time is `Instant::now()`, not the executor clock: `advance_clock` in a
  test does not advance an animation.

Streaming text has a GPU path instead: `StyledText::reveal(Rc<Reveal>)`
stamps each glyph with when its bytes appeared on `animation_clock()`, and
the sprite shader fades it in over `FADE_MS` (160 ms)
([reveal.rs](../../crates/ev-gui/src/reveal.rs)). While a fade runs, the
window presents frames again without rendering or painting anything anew.

## How ev-view drives animations

`ev_view_ui::perf::animate(element, id, animation, animator)` in
[perf.rs](../../crates/ev-view-ui/src/perf.rs) behaves like
`with_animation` but counts each frame the animation asks for in
`perf::counters().animated`; a finished one-shot animation draws its end
without counting. `perf::next_frame(window, view)` does the same for work
spread over frames.

```rust
// from crates/ev-view/src/notify/toasts.rs
crate::perf::animate(
    card,
    gpui::ElementId::Name(format!("toast-in/{}", t.id).into()),
    Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()),
    |card, delta| card.opacity(delta).relative().top(px(10. * (1. - delta))),
)
```

The counters feed the idle check in
[idle.rs](../../crates/ev-view/src/root/idle.rs) (see
[testing.md](testing.md#a-real-example-the-idle-check)): an idle headless
window must draw nothing. Its source scan `animations_are_counted` fails if
a file under `crates/ev-view/src` other than `idle.rs` calls
`with_animation(`, `with_animations(` or `request_animation_frame(`. Its
`perf.rs` exemption matches nothing there (`perf.rs` is in `ev-view-ui`),
and no other viewer crate is scanned, so calls there go unnoticed.

## Pitfalls and invariants

- A `list` row that changes height off screen without `splice` leaves stale
  heights. A width change remeasures from scratch, so resizes cost more
  than scrolls. `uniform_list` rows of other heights overlap or gap.
- `defer_draw` runs only in prepaint; a `deferred` inside a `deferred`
  panics ("cannot call defer_draw during deferred drawing"). Give
  `anchored` children no margin: it measures their layout bounds.
