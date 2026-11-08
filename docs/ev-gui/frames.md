# Frames

A frame is the drawing and input-dispatch data that ev-gui, ev's user
interface framework, builds for one window. Understanding when a frame
changes helps you diagnose stale views, redraws, and idle work. Read the
[ev-gui overview](README.md), [App and entities](app-and-entities.md), and
[Elements](elements.md) first.

## Mental model

Invalidation marks a window or view dirty: it needs another draw. A draw
rebuilds the root view's element tree, reusing cached output where possible,
and produces a scene of drawing primitives. Presenting sends that scene to
the platform to show.

The frame clock is a per-window stream of display refresh callbacks. Each
callback decides whether to draw, present, or stop the clock. Keeping it
running briefly between updates avoids restart latency without requiring
another draw or presentation.

A hitbox is an element's pointer-sensitive region; hit testing finds the
hitboxes under the pointer.

A `Window` in [window.rs](../../crates/ev-gui/src/window.rs) holds two `Frame`
values: `rendered_frame` serves input dispatch; `next_frame` is being built.
They swap after drawing, then the old frame is cleared for reuse.
`DrawPhase` tracks the window's current phase. During `Prepaint`, elements
request layout, learn their bounds, and insert hitboxes. During `Paint`,
they emit drawing primitives and register input listeners. `Focus` covers
the frame swap and focus listeners; `None` means no draw is running. Read
[Elements](elements.md) for the phases and
[Pitfalls and invariants](#pitfalls-and-invariants) for their constraints.

## One frame, end to end

Each window has a `WindowInvalidator` holding its `dirty` flag and entities
to redraw. When its last frame read an entity and the window is not drawing,
notifying that entity leads to a draw on the frame clock:

```mermaid
sequenceDiagram
    participant A as App
    participant I as WindowInvalidator
    participant L as Frame clock
    participant W as Window
    participant P as Platform window
    A->>I: invalidate_view(entity)
    I->>I: Record dirty entity and set dirty
    I->>L: wake, restart if paused
    L->>W: Run frame callback on main queue
    W->>W: Mark view and ancestors dirty
    W->>W: Prepaint and paint into next_frame
    W->>W: Swap frames and clear old frame
    W->>A: record_entities_accessed
    W->>P: Present rendered_frame.scene
    W-->>L: Keep clock briefly after draw
```

## From notify to a dirty window

`Context::notify` calls `App::notify(entity_id)` in
[app.rs](../../crates/ev-gui/src/app.rs). The app keeps
`window_invalidators_by_entity`: for each entity, the windows whose last
frame accessed it. After every draw, `Window::record_entities_accessed`
updates this map from accesses that `EntityMap` records on reads, updates,
and inserts in [entity_map.rs](../../crates/ev-gui/src/app/entity_map.rs).
Releasing an entity or closing a window removes its entries.

- If no window accessed the entity, `notify` queues `Effect::Notify` for
  observers without scheduling a redraw.
- Otherwise, each window's `WindowInvalidator::invalidate_view` adds the
  entity to its dirty set. Outside drawing, it also sets `dirty`, queues
  `Effect::Notify`, and calls `wake` to restart a paused frame clock.
- During drawing, invalidation records the entity for the next draw but
  schedules no frame and queues no `Effect::Notify` for that window. A
  `notify` from `render` does not by itself cause another frame.

| Other ways in | Effect |
| --- | --- |
| `Window::refresh` | Sets `dirty` and `refreshing`, bypassing every view cache on the next frame; does nothing while drawing. |
| `App::refresh_windows`, `bind_keys`, `clear_key_bindings` | Queue `Effect::RefreshWindows`, which marks every window dirty and refreshing. |
| `Window::repaint_view` (crate-private) | Marks one view and its ancestors dirty without `refreshing`; does nothing while drawing. |
| `Window::on_next_frame` | Queues a callback for the start of the next frame callback and wakes the clock. |
| `Window::request_animation_frame` | Queues an `on_next_frame` callback that notifies the current view. |

When the platform window resizes or moves, `bounds_changed` refreshes it if
size, scale factor, or display changed. Otherwise, a changed pointer position
in the window dispatches a synthetic `MouseMove`, updating hover and tooltips.
Activation runs the same check.

`MouseExited` and drag start refresh the window. Drag moves reuse caches
to move the preview. Each frame drawn while a drag is active omits
per-hitbox cursor requests and hover styles but keeps drag-over styles and
the drag's window-wide cursor, if set. Every window may hold such a frame,
so any end of a drag (a drop, a mouse up, Escape, or files leaving the window)
refreshes all windows.

`focus`, `blur`, and window activation redraw views that read focus or
activation, and the views of elements that lost or gained focus.

When an element's hover style flips, its mouse move listener notifies only
the view that painted it. A hover that changes only the cursor notifies
nothing: the cursor follows the last frame's hit test.

## The frame clock

On macOS, `CVDisplayLink`, a system timer synchronized with display refresh,
supplies callbacks in
[display_link.rs](../../crates/ev-gui/src/platform/mac/display_link.rs).
Its background Core Video thread signals a Grand Central Dispatch source
that schedules `step` on the main thread in
[mac/window.rs](../../crates/ev-gui/src/platform/mac/window.rs).

`step` calls the callback registered by `Window::new`, passing
`RequestFrameOptions`. Its `steady_refresh` field identifies a fixed-rate
display; `reduced_power` reports the system's power and thermal constraints.
Read [Platform](platform.md) for how macOS obtains these fields.

The callback returns whether the clock should run. On false, `step` pauses
the link; `frame_requester`, stored by `WindowInvalidator::set_wake`, restarts
it. Input arriving while paused also runs `step` immediately through
`frame_if_idle`, without waiting for the restarted link's callback.

Two AppKit (macOS window-system) events run the callback synchronously:
a layer redraw request (`display_layer`) and a window becoming key (receiving
keyboard input) after its first activation (`windowDidBecomeKey:`).

```mermaid
stateDiagram-v2
    Running --> Running: callback returns true
    Running --> Paused: callback returns false
    Paused --> Running: wake from invalidation, queued callback, or input
```

The frame callback:

1. Runs callbacks queued by `on_next_frame`.
2. Builds `InputFrames` from activity, display options, and input age; read
   [Input frames](#input-frames) for the policy.
3. If dirty, calls `Window::draw`, presents, and frees the drawn elements.
4. Otherwise, presents the existing scene if `needs_present` (a drawn frame
   has not been shown yet), `InputFrames::present`, or a glyph fade (text
   fading in over 160 ms) requests it. Under reduced power, fade-only frames
   present every other refresh.
5. Calls `complete_frame`, then returns true to keep the clock running if
   the window is dirty, callbacks wait, a present is pending, input is
   recent, glyphs fade, or the last draw is within `DRAW_GRACE` (250 ms).
   Draw grace avoids restarting the clock between streamed updates.

The graphics processing unit (GPU) computes glyph fades from appearance
time, so presenting the same scene advances them without another draw.
`FADE_MS` in [reveal.rs](../../crates/ev-gui/src/reveal.rs) sets the duration.

## Input frames

`InputFrames::new(active, steady_refresh, age, reduced_power)` in
[input_frames.rs](../../crates/ev-gui/src/window/input_frames.rs) separates
clock activity from presentation. `Window::dispatch_event` stamps
`last_input_timestamp` and calls `wake` on every event.

- `keep_clock_running` is true while input is under 1 s old, avoiding
  restarts between wheel events. Inactive windows keep this grace too:
  macOS scrolls the window under the pointer even without focus.
- `present` is true only for an active window with input under 1 s old,
  variable-rate display refresh, and `reduced_power` false. This keeps the
  refresh rate from dropping by presenting unchanged scenes during input.

## Inside Window::draw

1. `invalidate_entities` passes each dirty entity to `mark_view_dirty`,
   which walks `DispatchTree::view_path` to mark the view and its ancestors.
2. Clears the accessed-entity set, `dirty`, and requested autoscroll. Takes
   the platform's text input handler, the target for input method editor
   (IME) composition, back into `rendered_frame`.
3. In phase `Prepaint`, `draw_roots` prepaints the root,
   [deferred draws](#deferred-draws), and the drag preview. It publishes
   [tooltip owners](#tooltips)' bounds and hitbox IDs, then hit tests
   `next_frame` to cancel pending tooltips of unhovered owners. Without a
   drag, it prepaints the tooltip and hit tests again to cover it.
4. In phase `Paint`, paints the root, deferred draws, and either the drag
   preview or the tooltip.
5. Hands the last input handler to the platform, clears the layout engine,
   finishes the text system frame, and calls `Frame::finish` to carry over
   element state accessed by this frame.
6. In phase `Focus`, swaps the frames, clears `next_frame`, fires focus
   listeners if focus paths or activation changed, and records accessed
   entities. Resets the cursor and sets `needs_present`.

`draw` returns the `#[must_use]` `ArenaClearNeeded`. Elements live in a
thread-local arena that must be cleared before the next draw. The frame
callback clears it after `present`. A key event that finds a dirty window
draws and clears at once without presenting; `needs_present` makes the next
refresh show that frame.

## The Frame struct

| Field | Written in | Read by |
| --- | --- | --- |
| `hitboxes`, `tooltip_requests`, `deferred_draws` | Prepaint | Hit testing, tooltip, and deferred passes |
| `dispatch_tree` | Prepaint and paint | Key and action dispatch, focus paths |
| `focus` | Prepaint | Focus paths and focus listeners |
| `mouse_listeners`, `cursor_styles`, `input_handlers` | Paint | Mouse dispatch, cursor, IME |
| `scene` | Paint | The renderer; read [Rendering](rendering.md) |
| `tab_stops` | Paint | `focus_next` |
| `element_states`, `accessed_element_states` | Prepaint and paint | `with_element_state` |

## View caching

Caching is opt-in: an unchanged view reuses output instead of rendering and
laying out its subtree again. `AnyView::cached(style)` gives it one layout
node in `request_layout`; the style must size it independently of children.
Implementation: [view.rs](../../crates/ev-gui/src/view.rs).

Prepaint reuses output when bounds, content mask (clipping region), and
inherited text style match `ViewCacheKey`, the view is not dirty, and
`window.refreshing` is false. A miss renders, lays out as its own root, and
prepaints with `refreshing` set, forcing nested cached views to render too.

On a hit, `reuse_prepaint` and `reuse_paint` carry forward the view's
geometry, dispatch data, element state, text layouts, and scene output.
Cached state stores output ranges in the frame, delimited by
`PrepaintStateIndex` and `PaintIndex`. Reuse moves listeners, input handlers,
and tooltip requests out of the old frame instead of copying them.
Scene output can be a sealed chunk outside painting layers; read
[Rendering](rendering.md) for chunks, layers, and scene ordering.

### Cached dependency tracking

A cache hit skips rendering, so `extend_accessed` adds back the entities
read on the last render, keeping this window in
`window_invalidators_by_entity` for those entities. Read
[From notify to a dirty window](#from-notify-to-a-dirty-window). On a miss,
`App::detect_accessed_entities` captures rendering, layout, and prepaint
accesses into `AnyViewState`. It starts empty, so the view records its own
reads even if earlier code already read that entity. A `Drop` guard restores
the frame's combined set, including on unwind.
[cached_dependency_tests.rs](../../crates/ev-gui/src/window/cached_dependency_tests.rs)
tests notifications through cache hits, including earlier reads.

## Hitboxes and hit testing

`Window::insert_hitbox(bounds, behavior)` records bounds and the current
content mask during prepaint. `Frame::hit_test` scans from last inserted
(topmost) to first, keeping hitboxes whose clipped bounds contain the point.
The scan is linear in the number of hitboxes and follows these rules:

- `HitboxBehavior::BlockMouse` (`occlude()`) stops the scan.
- `BlockMouseExceptScroll` (`block_mouse_except_scroll()`) hides hover
  from hitboxes under it, but the scan continues so they still scroll.

`Hitbox::is_hovered` includes hits through the first
`BlockMouseExceptScroll` hitbox; `should_handle_scroll` checks all hits.
Drawing tests `next_frame`; mouse events test `rendered_frame`. The last
cursor style with a hovered hitbox wins, unless `set_window_cursor_style`
sets a window-wide request, as during drags.

## Deferred draws

`Window::defer_draw(element, offset, priority)` stores an element and its
drawing context during prepaint. Deferred elements draw after the root in
ascending priority, with higher values on top; caches reuse their ranges.
Read [Lists and animation](lists-and-animation.md) for `deferred()` and
[Elements](elements.md) for the restriction on nested deferred elements.

## Tooltips

An element's `.tooltip(..)` keeps `ActiveTooltip` in element state in
[div.rs](../../crates/ev-gui/src/elements/div.rs). A hover starts a
500 ms task (`TOOLTIP_SHOW_DELAY`) that builds the view and repaints its owner.
The next prepaint calls `set_tooltip`; `prepaint_tooltip` places the last
visible request 1 px from the pointer, adjusting at window edges.

`TooltipRequest::Owner` records clipped bounds and hitbox ID. `draw_roots`
publishes them, cancels pending shows for unhovered owners, and rechecks
visibility even without mouse events, including removed, hidden, clipped,
or occluded owners. Tests also cover cached owners, moves, and re-hover delays
in [tooltip_tests.rs](../../crates/ev-gui/src/window/tooltip_tests.rs).

## Prompts

Prompts are native dialogs. `Window::prompt` asks the platform window to
show a message and answer buttons, then returns a receiver for the chosen
answer's index.

## Pitfalls and invariants

- Notifying a plain entity (not a view) dirties the window but no view, so
  cached readers can stay stale. Have each view observe the entity and
  notify itself.
- `debug_assert!` enforces phases only in debug builds. `with_content_mask`,
  `with_element_state`, and `current_view` work in prepaint and paint.
- Listeners registered during paint go to `next_frame`; dispatch reads
  `rendered_frame`. A listener sees input only after its frame is drawn.
- `DispatchNodeId` values are not stable across frames.
- Key events draw first when dirty so dispatch sees the latest tree; mouse
  events use the last drawn frame. An Escape ending a drag skips that draw
  and reaches no key listener.
