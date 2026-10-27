# Frames

This page follows one window frame from `cx.notify()` to the screen: what
marks a window dirty, when it draws, what `Window::draw` does, how two
`Frame` buffers swap, how cached views skip work, and where hitboxes,
deferred draws, tooltips and prompts fit. The code is mostly in
[window.rs](../../crates/ev-gui/src/window.rs) and
[view.rs](../../crates/ev-gui/src/view.rs). Read [elements.md](elements.md)
for the element phases and [app-and-entities.md](app-and-entities.md) for
entities and effects first.

## Mental model

ev-gui redraws in immediate mode: each frame rebuilds the element tree from
the root view. Speed comes from caches that let a frame copy parts of the
previous one instead of rebuilding them.

A `Window` holds two `Frame` values. `rendered_frame` is what the screen
shows; mouse and key dispatch read it. `next_frame` is being built. When
drawing ends they swap, and the old one is cleared for reuse. Every
listener, hitbox and key context lives in one frame: a handler painted in
frame N handles input that arrives between frames N and N+1.
`DrawPhase` (`None`, `Prepaint`, `Paint`, `Focus`) records where drawing is;
`Prepaint` covers `request_layout` too. See [invariants](#invariants-and-pitfalls).

## From notify to a dirty window

`Context::notify` calls `App::notify(entity_id)`
([app.rs](../../crates/ev-gui/src/app.rs)). The app keeps
`window_invalidators_by_entity`: for each entity, the windows whose last
frame read it. That map is rebuilt after every draw by
`Window::record_entities_accessed`, from the set `EntityMap` fills on every
`read`, `update` (a lease) and `insert`
([entity_map.rs](../../crates/ev-gui/src/app/entity_map.rs)).

- If no window read the entity, `notify` only queues `Effect::Notify`, which
  runs `observe` callbacks when effects flush. No window redraws.
- Otherwise each window's `WindowInvalidator::invalidate_view` adds the
  entity to its dirty set. If the window is not drawing, it also sets
  `dirty`, queues `Effect::Notify`, and calls `wake` to restart a paused
  frame clock.
- If the window is drawing, the entity is recorded for the next draw, but
  no frame is scheduled and no `Effect::Notify` is queued. A `notify` from
  `render` does not by itself cause another frame.

| Other ways in | Effect |
| --- | --- |
| `Window::refresh` | sets `dirty` and `refreshing`: the next frame bypasses every view cache; does nothing while drawing |
| `App::refresh_windows`, `bind_keys`, `clear_key_bindings` | queue `Effect::RefreshWindows`, which marks every window dirty and refreshing |
| `Window::repaint_view` (crate-private, ev) | marks one view and its ancestors dirty without `refreshing`; does nothing while drawing |
| `Window::on_next_frame` | queues a callback run at the start of the next frame callback |
| `Window::request_animation_frame` | `on_next_frame` that notifies the current view |

`focus`, `blur`, window activation, the window's own hover status,
`MouseExited` and drag moves all `refresh`, so they redraw every view,
cached or not. When an element's hover flips, its mouse move listener
only notifies the view that painted it, which is cheaper.

## The frame clock

On macOS the clock is a `CVDisplayLink`
([display_link.rs](../../crates/ev-gui/src/platform/mac/display_link.rs)).
Its callback runs on a Core Video thread and only merges data into a
dispatch source on the main queue, whose handler is `step` in
[platform/mac/window.rs](../../crates/ev-gui/src/platform/mac/window.rs).
All frame work therefore runs on the main thread. `step` calls the
callback that `Window::new` registered with `on_request_frame`, passing
`steady_refresh`: true when the screen's shortest and longest refresh
intervals match, that is, not a variable-rate (ProMotion) display.

The callback returns whether the window still wants frames. On false,
`step` stops the link and marks it paused; the `frame_requester` closure,
stored by `WindowInvalidator::set_wake`, restarts it. `display_layer` and
a repeat `windowDidBecomeKey:` run the callback synchronously, and input
that arrives while paused calls `step` at once (`frame_if_idle`), so the
first click or key after idle is not a refresh late.

### What the frame callback does

1. Runs callbacks queued by `on_next_frame`.
2. Builds `InputFrames` from window activity and input age (below).
3. If the invalidator is dirty, or `force_render` is set: `Window::draw`,
   then `present`, then clears the element arena.
4. Otherwise presents the existing scene again if `require_presentation`,
   `needs_present`, `InputFrames::present` or a glyph fade asks for it.
5. Calls `complete_frame` and returns true (keep the clock) while dirty,
   callbacks wait, a present is pending, input is recent, the last draw
   was within `DRAW_GRACE`, or glyphs fade.

### Input frames

[input_frames.rs](../../crates/ev-gui/src/window/input_frames.rs) is ev's
policy for keeping the clock alive. `Window::dispatch_event` stamps
`last_input_timestamp` and calls `wake` on every event.
`InputFrames::new(active, steady_refresh, age)` yields:

- `keep_clock_running = age < 1s`: restarting the display link between
  wheel events loses frame cadence. This holds for inactive windows too,
  since macOS scrolls the window under the pointer.
- `present = active && age < 1s && !steady_refresh`: on variable-rate
  displays, presenting unchanged scenes during input keeps the refresh
  rate from dropping.

`DRAW_GRACE` (250 ms) keeps the clock running after every draw (`draw`
stamps `last_draw_timestamp`), so streamed updates share one clock;
`clock_tests` and `draw_clock_tests` assert this.

Glyph fades ([reveal.rs](../../crates/ev-gui/src/reveal.rs)) last
`FADE_MS` (160 ms) and are computed on the GPU, so they only re-present.

## One frame, end to end

```mermaid
sequenceDiagram
    participant H as Handler
    participant A as App
    participant I as WindowInvalidator
    participant L as DisplayLink
    participant W as Window
    participant P as Platform window
    H->>A: cx.notify()
    A->>I: invalidate_view(entity)
    I->>I: dirty_views.insert, dirty = true
    I->>L: wake, start if paused
    A->>A: flush effects, run observers
    L->>W: step on main queue, frame callback
    W->>W: draw: invalidate_entities, mark_view_dirty
    W->>W: draw_roots: prepaint, then paint into next_frame
    W->>W: swap rendered_frame and next_frame
    W->>A: record_entities_accessed
    W->>P: present: draw rendered_frame.scene
    W->>L: keep true for DRAW_GRACE, later idle frame returns false
```

## Inside Window::draw

1. `invalidate_entities` turns each entity in the invalidator's dirty set
   into dirty views with `mark_view_dirty`, which walks
   `DispatchTree::view_path` and marks the view and every ancestor view.
2. Clears the accessed-entity set, `dirty`, and the requested autoscroll.
   Takes the platform's current input handler back into `rendered_frame`.
3. `draw_roots`, in phase `Prepaint`: prepaints the root view, the
   inspector (debug builds only), then deferred draws in priority order,
   then the prompt if one is shown, else the active drag preview. It
   publishes tooltip owner snapshots, computes `mouse_hit_test` against
   `next_frame`, prepaints the tooltip, and computes the hit test again.
4. Phase `Paint`: paints the root, inspector, deferred draws, then one of
   prompt, drag preview or tooltip.
5. Hands the last focused input handler to the platform, clears the
   layout engine, finishes the text system frame, and calls
   `Frame::finish`, which carries over element state that this frame read.
6. Phase `Focus`: swaps the frames, clears `next_frame`, fires focus
   listeners if the focus path or window activation changed, then
   `record_entities_accessed`.

`draw` returns the `#[must_use]` `ArenaClearNeeded`: elements live in a
thread-local arena that the caller clears only after `present`.

## The Frame struct

| Field | Written in | Read by |
| --- | --- | --- |
| `hitboxes`, `tooltip_requests`, `deferred_draws` | prepaint | hit testing, tooltip and deferred passes |
| `dispatch_tree`, `focus` | prepaint and paint | key and action dispatch, focus paths |
| `mouse_listeners`, `cursor_styles`, `input_handlers` | paint | mouse dispatch, cursor, IME |
| `scene` | paint | the renderer, see [rendering.md](rendering.md) |
| `tab_stops`, `window_control_hitboxes` | paint | `focus_next`, platform hit tests |
| `element_states`, `accessed_element_states` | both | `with_element_state` |

`PrepaintStateIndex` and `PaintIndex` snapshot each vector's length; a
pair of them is a range of output that a later frame can copy.

## View caching

`AnyView::cached(style)` marks a view as cacheable. In `request_layout` a
cached view does not render; it asks for one layout node with `style`, so
the parent's layout does not depend on the view's contents. The style must
size the view without its children.

In `prepaint`, the cached view reuses its last output when all hold:

- bounds, content mask and text style equal the stored `ViewCacheKey`,
- the view is not in `window.dirty_views`,
- `window.refreshing` is false.

On a hit, `reuse_prepaint` copies hitboxes, tooltip requests, element
state keys, line layouts, deferred draws and the dispatch subtree from
`rendered_frame`, and `reuse_paint` copies cursor styles, input handlers,
mouse listeners, tab stops and the scene range. Outside a layer, that
range is one sealed chunk `paint_chunk` recorded on the miss, added back
with one bounds-tree insert; inside a layer `begin_chunk` declines, and
`replay` inserts each primitive again. Listeners and input handlers are moved,
not cloned, which is why those vectors hold `Option`s.

On a miss, the view renders, lays out as its own root and prepaints with
`refreshing` set, so cached views nested inside it render fresh too.
Caching is disabled while the inspector is picking.

### Cached dependency tracking

A cache hit runs no `render`, so it reads no entities. Without help, the
next `record_entities_accessed` would drop those entities from the window
and a later `notify` on them would not redraw. On a miss the view's render
runs inside `App::detect_accessed_entities`, and the captured set is
stored in `AnyViewState`. On a hit, `extend_accessed` adds it back.

ev fixed the capture (commit 87adcb54). Diffing the frame's set before
and after the render missed entities read earlier in the frame. Now the
render runs against an empty set and a `Drop` guard merges the prior set
back, also on unwind.
[The tests](../../crates/ev-gui/src/window/cached_dependency_tests.rs)
cover both cases: a cached `Parent` holds a `Child`; after cache hits,
`Child` must still be registered and its `notify` must repaint "new".

What dirties a cached view:

- `notify` on the view or on any view below it, via `view_path`.
- `Window::refresh`, or any `Effect::RefreshWindows`.
- A change in its bounds, content mask or inherited text style.

`notify` on a plain entity that is not a view marks the window dirty but
no view, so a cached view that reads it is reused. Have the view
`cx.observe` the entity and notify itself.

## Hitboxes and hit testing

`Window::insert_hitbox(bounds, behavior)` runs in prepaint and records the
bounds with the current content mask. `Frame::hit_test` walks hitboxes
from last inserted (topmost) to first, keeping those whose clipped bounds
contain the point:

- `HitboxBehavior::BlockMouse` (`occlude()`) stops the walk.
- `BlockMouseExceptScroll` (`block_mouse_except_scroll()`) ends the
  hovered prefix but lets the walk continue for scrolling.

`Hitbox::is_hovered` checks the hovered prefix; `should_handle_scroll`
checks the whole list. The window recomputes `mouse_hit_test` during draw
and on each mouse event against `rendered_frame`. The cursor is the last
registered style whose hitbox is hovered, unless a window-wide request
from `set_window_cursor_style` (used during drags) exists, which wins.

Hit testing is that linear scan; it does not use
[bounds_tree.rs](../../crates/ev-gui/src/bounds_tree.rs). `BoundsTree`
serves the `Scene`, giving each primitive a draw order one above the
highest order it overlaps (`insert_spanning` places a sealed chunk).

## Deferred draws

`Window::defer_draw(element, offset, priority)`, called in prepaint, saves
the element with its view, dispatch parent, element id and text style
stacks. After the root, deferred elements prepaint and paint in ascending
`priority`, on top of the tree; they cannot defer again (an assert). In a
reused cached view their ranges are replayed. `deferred()` builds on this,
see [lists-and-animation.md](lists-and-animation.md).

## Tooltips

An element with `.tooltip(..)` keeps an `ActiveTooltip` in its element
state ([div.rs](../../crates/ev-gui/src/elements/div.rs)). A mouse move
over its hitbox starts a task that waits `TOOLTIP_SHOW_DELAY` (500 ms),
builds the view and calls `repaint_view` on the owner. The owner's next
prepaint calls `set_tooltip`, and `prepaint_tooltip` lays out the last
visible request at the mouse plus one pixel, flipped at window edges.
Hoverable tooltips hide `HOVERABLE_TOOLTIP_HIDE_DELAY` (500 ms) after the
pointer leaves both.

ev adds `TooltipRequest::Owner`. Each prepaint pushes a snapshot of the
owner's visible clipped bounds and hitbox id. `draw_roots` publishes the
snapshots, then cancels any pending show whose owner is no longer
hovered, so a tooltip never appears for an owner that was removed,
hidden, clipped or covered by an occluding view, with or without mouse
events. [tooltip_tests.rs](../../crates/ev-gui/src/window/tooltip_tests.rs)
covers these, plus cached owners, window moves and re-hover delays.

## Prompts

With `PromptBuilder::Default`, `Window::prompt` tries a native dialog
first; `PromptBuilder::Custom` never does
([prompts.rs](../../crates/ev-gui/src/window/prompts.rs)). A custom
prompt is a view drawn as a second root after deferred draws; while it
shows, no drag preview or tooltip draws. `PromptHandle::with_view`
focuses it and restores the previous focus on `PromptResponse`. Only one
prompt shows: a later `prompt` replaces it, and a re-entrant call from
inside the builder panics.

## Invariants and pitfalls

- Phase checks are `debug_assert!`s, active only in debug builds:
  - prepaint: `request_layout`, `layout_bounds`, `insert_hitbox`,
    `set_focus_handle`, `set_view_id`, `defer_draw`, `with_element_offset`,
    `request_autoscroll`, and `set_tooltip` (its doc says paint).
  - paint: `paint_quad`, `paint_path`, `paint_svg`, `paint_layer`,
    `on_mouse_event`, `on_key_event`, `on_modifiers_changed`,
    `handle_input`, `set_key_context`, `insert_window_control_hitbox`.
  - either: `with_content_mask`, `with_element_state`, `current_view`.
- Listeners registered during paint go to `next_frame`; dispatch reads
  `rendered_frame`. A listener sees input only after its frame is drawn.
- `DispatchNodeId`s are not stable across frames.
- Key events draw first when the window is dirty, so dispatch sees the
  latest tree; mouse events use the last drawn frame.
