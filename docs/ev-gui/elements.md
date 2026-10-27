# Elements

This page explains how ev-gui turns view state into pixels: the difference
between `Render`, `RenderOnce` and `IntoElement`, the three phases of the
`Element` trait, how elements keep state across frames, how `div()` works
inside, and where to go to write your own element.

Each frame, the window asks the root view for a fresh element tree, lays it
out, paints it, and drops it. Elements live for one frame; anything that must
last lives in entities ([app-and-entities.md](app-and-entities.md)) or in
element state keyed by id.

## Views, components and elements

The traits in [element.rs](../../crates/ev-gui/src/element.rs):

| Trait | Signature | Use it for |
| --- | --- | --- |
| `Render` | `fn render(&mut self, &mut Window, &mut Context<Self>) -> impl IntoElement` | A view: state in an `Entity<V>`, rendered when its window draws, unless cached |
| `RenderOnce` | `fn render(self, &mut Window, &mut App) -> impl IntoElement` | A component: plain data consumed into elements |
| `IntoElement` | `fn into_element(self) -> Self::Element` | Anything that can become an `Element` |
| `Element` | `request_layout`, `prepaint`, `paint` | The low-level layout and paint protocol |

A view is an `Entity<V>` where `V: Render`, and `Entity<V>` itself implements
`Element` in [view.rs](../../crates/ev-gui/src/view.rs). Its `request_layout`
calls `view.render(window, cx)` and requests layout for the result. So a child
view renders lazily, when layout reaches it, not when the parent's `render`
runs.

A component implements `RenderOnce` and uses `#[derive(IntoElement)]`. The
derive in
[derive_into_element.rs](../../crates/ev-gui-macros/src/derive_into_element.rs)
sets `type Element = gpui::Component<Self>`, a hidden wrapper whose
`request_layout` consumes the struct, calls `render`, and lays out the result.
`Original` in [sessions.rs](../../crates/ev-view/src/cards/sessions.rs) is a
real one. Choose a view when the UI owns changing state and calls
`cx.notify()`; choose a component when the UI is a function of data you
already hold. A component costs no entity and keeps the builder chain intact.

`&'static str`, `String` and `SharedString` render as text
([text.rs](../../crates/ev-gui/src/elements/text.rs)), so
`.child("Raw output")` works. `Empty` renders nothing.

## Type erasure: AnyElement and AnyView

Containers store children as `AnyElement`. `AnyElement::new` bump-allocates a
`Drawable<E>` in the per-thread `ELEMENT_ARENA`
([window.rs](../../crates/ev-gui/src/window.rs)), cleared after each frame by
`ArenaClearNeeded::clear`; `downcast_mut` recovers the concrete type.

`AnyView` is a type-erased `Entity<V: Render>`: the entity plus a `render`
function pointer. Its extra feature is caching. `AnyView::cached(style)` makes
the view replay last frame's prepaint and paint output when the view was not
notified, its bounds, content mask and text style are unchanged, and the
window is not refreshing. Caching is off while the debug inspector is
picking, so the hit test sees every hitbox. ev caches panes this way in
[pane.rs](../../crates/ev-view/src/session/pane.rs); [frames.md](frames.md)
covers the reuse mechanics.

## The Element trait

`Element` has two associated types, five required methods and a provided
`into_any`; the [custom element guide](custom-elements.md) shows full
signatures. `id()` returns an optional `ElementId`, `source_location()` feeds
the debug inspector, and the three phases each receive an optional
`GlobalElementId`, an inspector id, `&mut Window` and `&mut App`:

- `request_layout` returns a `LayoutId` and a `RequestLayoutState`.
- `prepaint` gets `bounds` and that state, and returns a `PrepaintState`.
- `paint` gets the bounds and both states.

`Div` keeps child `LayoutId`s in `DivFrameState` and passes an
`Option<Hitbox>` from prepaint to paint. `Drawable<E>` calls the phases in
order: `request_layout`, optionally `layout_as_root`, `prepaint`, `paint`.
Its `ElementDrawPhase` state machine panics on any other order, such as
"must call request_layout only once".

```mermaid
stateDiagram-v2
    [*] --> Start
    Start --> RequestLayout: request_layout
    RequestLayout --> LayoutComputed: layout_as_root
    RequestLayout --> Prepaint: prepaint
    LayoutComputed --> Prepaint: prepaint
    Prepaint --> Painted: paint
    Painted --> [*]
```

A container calls each phase on its child `AnyElement`s inside its own
matching phase; children read their bounds from the layout engine.

## One frame, phase by phase

`Window::draw` calls `draw_roots`. It lays out the root `AnyView` (views
render, taffy solves sizes), prepaints it (bounds, hitboxes, scroll, focus),
then prepaints deferred draws, the prompt or drag preview and the tooltip.
It hit-tests the mouse against every hitbox, then paints, overlays last
([frames.md](frames.md#inside-windowdraw) lists every step).

```mermaid
flowchart TD
    A["Window::draw"] --> B["root.prepaint_as_root"]
    B --> C["request_layout: render views, build taffy nodes"]
    C --> D["compute_layout: taffy solves sizes"]
    D --> E["prepaint: bounds, hitboxes, scroll, focus"]
    E --> F["prepaint deferred draws, prompt or drag, tooltip"]
    F --> G["hit test the mouse against all hitboxes"]
    G --> H["paint: quads, text, listeners, cursors"]
    H --> I["paint deferred draws and overlays"]
    I --> J["swap next_frame into rendered_frame"]
```

The window's invalidator tracks the phase, and window methods debug-assert
where they may run (release builds do not check). `request_layout` and
`prepaint` both run under `DrawPhase::Prepaint`. `insert_hitbox`, `defer_draw`
and `with_element_offset` are prepaint-only; `paint_quad`, `on_mouse_event` and
`set_cursor_style` are paint-only; `with_element_state` and `with_content_mask`
work in both.

### Why three phases

- **Layout needs the whole tree first.** A flex child's size depends on its
  siblings and parent, so no element knows its bounds until every node exists
  and taffy has run. `request_layout` describes; `compute_layout` solves.
- **Hover needs every hitbox before anyone paints.** An element drawn later
  can cover one drawn earlier. `draw_roots` computes `mouse_hit_test` after
  all prepaint work, deferred draws and tooltips included, and before paint.
  So `hitbox.is_hovered(window)` in `paint` is correct for this frame.
- **Caching needs clean boundaries.** Prepaint output (hitboxes, tooltips,
  element states) and paint output (primitives, listeners) are recorded in
  separate ranges, so a cached `AnyView` replays each with `reuse_prepaint`
  and `reuse_paint` instead of rerunning its subtree.

## Identity and element state

Identity across frames comes from ids. `ElementId`
([window.rs](../../crates/ev-gui/src/window.rs)) converts from `&'static str`,
`usize`, `SharedString` and tuples like `(&'static str, usize)`. When `id()`
returns `Some`, `Drawable` pushes it on the window's `ElementIdStack` and
passes a `GlobalElementId` to all three phases. In ev that is a 64-bit hash of
the id path from the root, mixed per level with a splitmix64 finalizer, so it
is `Copy` and eight bytes; upstream gpui keeps the id path itself. An id must
be unique among the children of the nearest ancestor that has an id. Views push
`ElementId::View(entity_id)`, so each view is its own namespace.

`Window::with_element_state::<S, R>(global_id, f)` passes `f` the value of type
`S` stored under `(global_id, TypeId::of::<S>())`, or `None` the first time,
and stores the `S` that `f` returns. The window looks in `next_frame`, then
`rendered_frame`. When a frame finishes, only states accessed in it carry over.
That is how a scroll offset or pressed state follows an element while it keeps
appearing. `window.use_keyed_state(key, cx, init)` builds on it: it returns an
`Entity<S>` kept in element state and notifies the current view when that
entity changes. `window.use_state(cx, init)` keys the same by the caller's
source location (`#[track_caller]`), so do not call it in a loop.

## Div in depth

`div()` in [div.rs](../../crates/ev-gui/src/elements/div.rs) returns a `Div`:
an `Interactivity`, a `SmallVec` of children, an optional
`on_children_prepainted` listener and an optional image cache. Most behavior
lives in `Interactivity`, which `Svg` and `Img` reuse. Traits supply the
builder API. `Styled` writes to `interactivity.base_style`, a
`Box<StyleRefinement>` ([layout-and-style.md](layout-and-style.md)).
`ParentElement` adds `child` and `children`. `InteractiveElement` adds
features that need no memory: `hover`, `track_focus`, `key_context`,
`on_mouse_down`, `on_key_down`, `on_action`, `occlude` and more. `.id(..)`
returns `Stateful<Div>`, which adds `StatefulInteractiveElement`: `on_click`,
`on_hover`, `tooltip`, `active`, `on_drag`, `focusable`, `overflow_scroll`.

The split is a type-level rule: features that remember things across frames
require an id, so `div().on_click(..)` does not compile. A click needs the
mouse-down from an earlier event, a scroll container needs its offset, a
tooltip needs its timer; all live in `InteractiveElementState` under the
`GlobalElementId`. Hover styles need no id because they read this frame's hit
test. What `Div` does per phase:

1. **request_layout** loads `InteractiveElementState` (focus handle, scroll
   offset), computes the style, pushes its text style so children inherit
   it, and requests layout for itself over its children's `LayoutId`s.
2. **prepaint** unions child bounds into a content size, clamps the scroll
   offset, inserts a hitbox when `should_insert_hitbox` needs one (listener,
   hover style, cursor, group, scroll or focus), and prepaints the children
   under the scroll offset and overflow mask.
3. **paint** recomputes the style with the hitbox, so `hover`, `active` and
   `focus` refinements apply; registers listeners; sets the cursor; and
   paints shadows and background, then the children, then the border.

In ev, listeners sit in an `Option<Box<Handlers>>` made on first use, since
most elements register none and every builder call moves the element.

## Other built-in elements

| Element | Constructor | What it does |
| --- | --- | --- |
| `Canvas<T>` | `canvas(prepaint, paint)` | Closures for one-off drawing without a new type; `Styled` |
| `Img` | `img(source)` | Loads an `ImageSource`; `object_fit`, `with_loading`, `with_fallback` via `StyledImage` |
| `Svg` | `svg().path(..)` | Paints an SVG asset as a mask in its own `text_color` (none set, nothing paints) |
| text | `"str"`, `StyledText::new` | Shaped, wrapped text; `StyledText` adds runs and highlights |
| `InteractiveText` | `InteractiveText::new(id, styled)` | Text with per-range `on_click`, plus `on_hover` and `tooltip` by index |
| `Surface` | `surface(source)` | Paints a macOS `CVPixelBuffer`, with `object_fit` |
| `Anchored` | `anchored()` | Positions children absolutely and flips or snaps them inside the window |
| `Deferred` | `deferred(child)` | Lays out in place but paints after the main tree, by `priority` |

`Deferred` is how popovers land on top: its `prepaint` hands the child to
`window.defer_draw`, and `draw_roots` draws deferred children after the root,
by priority. `list`, `uniform_list` and `with_animation` are in
[lists-and-animation.md](lists-and-animation.md), text in [text.md](text.md).

## Writing a custom element

Write an element when builders cannot express what you need: custom drawing,
fewer layout nodes, or a wrapper around another element's phases.
[custom-elements.md](custom-elements.md) walks through three, phase by phase.

## Pitfalls and invariants

- Element state is keyed by id path and type, so two elements with the same
  id under one parent share state. Calling `with_element_state` for the same
  id and type inside its own closure panics as reentrant.
- A `RenderOnce` component pushes its type name as an id, so ids inside two
  sibling instances of one component collide unless the instances get
  distinct ids from outside.
- `Window::refresh` redraws everything and bypasses view caching; prefer
  `cx.notify` on the entity that changed. Inside ev-gui, the crate-private
  `Window::repaint_view` repaints one view and its ancestors and reuses
  every other cached view; tooltips use it for state only an element holds.
