# Elements

Elements are the short-lived objects that ev-gui, the user interface
framework behind ev's desktop viewer, builds on each draw to lay out and
paint a window. Understanding their lifecycle helps you choose between a
stateful view, a reusable component, and a custom element. Read the
[ev-gui overview](README.md) and [App and entities](app-and-entities.md) first.

## Mental model

A view holds application state in an entity, an `Entity<V>` handle to a value
of type `V`. Its `render` method describes the interface as an element tree.
Elements turn that description into layout nodes, hitboxes (regions used to
route mouse input), and drawing commands.

The window draws when something invalidates it, meaning that its contents
need updating. During a draw, the window builds an element tree and runs
three phases: `request_layout` builds layout nodes, `prepaint` records the
computed bounds and hitboxes, and `paint` emits drawing commands and
registers input listeners. A cached view is a view marked to reuse its
recorded prepaint and paint output instead of rendering its subtree.
Elements do not persist across draws; state that must survive belongs in
entities or in element state keyed by an identifier.
[Frames](frames.md) explains when drawing runs.

## Views, components, and elements

The traits in [element.rs](../../crates/ev-gui/src/element.rs) separate state,
composition, and drawing:

| Trait | Signature or methods | Use it for |
| --- | --- | --- |
| `Render` | `fn render(&mut self, &mut Window, &mut Context<Self>) -> impl IntoElement` | A view: state held in an `Entity<V>` |
| `RenderOnce` | `fn render(self, &mut Window, &mut App) -> impl IntoElement` | A component: plain data consumed into elements |
| `IntoElement` | `fn into_element(self) -> Self::Element` | A value that can become an `Element` |
| `Element` | `id`, `request_layout`, `prepaint`, `paint` | The low-level layout and paint protocol |

A view is an `Entity<V>` where `V: Render`. `Entity<V>` itself implements
`Element` in [view.rs](../../crates/ev-gui/src/view.rs). Its `request_layout`
calls the view's `render` and requests layout for the result. A child view
therefore renders when layout reaches it, not when its parent's `render`
runs.

A component implements `RenderOnce` and uses `#[derive(IntoElement)]`. The
macro in
[derive_into_element.rs](../../crates/ev-gui-macros/src/derive_into_element.rs)
wraps it in `Component<Self>`, whose `request_layout` consumes the component,
calls `render`, and lays out the result. `Original` in
[sessions.rs](../../crates/ev-view/src/cards/sessions.rs) is an example.
Choose a view when the interface owns changing state and calls `cx.notify()`;
choose a component to compose elements from data you already hold. A
component needs no entity of its own.

`&'static str`, `String`, and `SharedString` become text elements, so
`.child("Raw output")` works. `Empty` renders nothing.

## Type erasure: AnyElement and AnyView

Type erasure lets a container hold different concrete element types in one
collection. Containers store children as `AnyElement`.
`AnyElement::new` allocates a `Drawable<E>` in the per-thread `ELEMENT_ARENA`,
a region of memory cleared after drawing and presenting by
`ArenaClearNeeded::clear` in
[window.rs](../../crates/ev-gui/src/window.rs). `AnyElement` exposes the
layout and drawing operations, not a downcast API.

`AnyView` is a type-erased view handle: the entity plus a render function
pointer. `AnyView::cached(style)` opts into reuse of prepaint and paint
output; [View caching](frames.md#view-caching) explains the cache conditions.
A cached view does not render during `request_layout`. Supply sizing in
`style`: the parent sees one layout node built from that style, not the
view's contents. On a cache miss, the view renders during `prepaint` and
lays out its subtree as a separate root within the assigned bounds.
The viewer sizes cached panes this way in
[pane.rs](../../crates/ev-view/src/session/pane.rs).

## The Element trait

`Element` has two associated state types and four required methods: `id`,
`request_layout`, `prepaint`, and `paint`. It also provides `into_any` for
type erasure and `wants_dispatch_node` to control whether the element needs
its own input-dispatch node; [Custom elements](custom-elements.md) explains
when it can share its parent's node.

`id()` returns an optional local identifier, an `ElementId`. The three
phases each receive an optional `GlobalElementId`, `&mut Window`, and
`&mut App`. A `GlobalElementId` is a hash of the element's identifier path
from the root; [Identity and element state](#identity-and-element-state)
explains how it identifies state across draws.

| Phase | Input and result |
| --- | --- |
| `request_layout` | Returns a `LayoutId` and a `RequestLayoutState` |
| `prepaint` | Receives the computed bounds and layout state; returns a `PrepaintState` |
| `paint` | Receives the bounds and mutable references to both states |

These state types pass data between phases within one draw. For example,
`Div` keeps child `LayoutId`s in `DivFrameState` and passes an `Option<Hitbox>`
from prepaint to paint. They are distinct from the keyed element state that
survives across draws.

`AnyElement::new` wraps each element in a `Drawable<E>`, which records its
current phase and enforces the phase order. `layout_as_root` lays out an
element as the root of its own layout tree for a given available space and
returns its size. Root views, cached views, tooltips, and list items use it
to measure content. Called first, it requests layout itself. It may run
again before `prepaint`; repeated calls recompute layout only if the
available space changes. Invalid calls panic, including a second
`request_layout` with "must call request_layout only once".

```mermaid
stateDiagram-v2
    [*] --> Start
    Start --> RequestLayout: request_layout
    Start --> LayoutComputed: layout_as_root
    RequestLayout --> LayoutComputed: layout_as_root
    LayoutComputed --> LayoutComputed: layout_as_root
    RequestLayout --> Prepaint: prepaint
    LayoutComputed --> Prepaint: prepaint
    Prepaint --> Painted: paint
    Painted --> [*]
```

Most containers call each phase on their child `AnyElement`s inside their
own matching phase. `Deferred` instead hands its child to the window during
prepaint so that the window can prepaint and paint it later. The
`AnyElement` calls do not take bounds: each child's `Drawable` looks up its
own bounds from its `LayoutId` before calling the child's `prepaint`.

## One frame, phase by phase

`Window::draw` calls `draw_roots` in
[window.rs](../../crates/ev-gui/src/window.rs). It lays out and prepaints the
root `AnyView`, then prepaints deferred draws and either the drag preview or,
with no active drag, the tooltip. It completes mouse hit testing before
paint, then paints the main tree, deferred children, and the drag preview or
tooltip in that order.
[Inside Window::draw](frames.md#inside-windowdraw) gives the full sequence,
including tooltip hit testing.

```mermaid
flowchart TD
    A["Window::draw"] --> B["root.prepaint_as_root"]
    B --> C["request_layout: render uncached views, build layout nodes"]
    C --> D["compute_layout: solve sizes"]
    D --> E["prepaint: bounds, hitboxes, scroll, focus"]
    E --> F["prepaint deferred draws, then drag or tooltip"]
    F --> G["complete mouse hit testing"]
    G --> H["paint main tree: quads, text, listeners, cursors"]
    H --> I["paint deferred draws, then drag or tooltip"]
    I --> J["make the newly built frame the last drawn frame"]
```

The window tracks the current drawing phase, and window methods use debug
assertions to check where they run. Both `request_layout` and `prepaint` run
under `DrawPhase::Prepaint`:

| Allowed phase | Methods |
| --- | --- |
| Prepaint only | `insert_hitbox`, `defer_draw`, `with_element_offset` |
| Paint only | `paint_quad`, `on_mouse_event`, `set_cursor_style` |
| Either | `with_element_state`, `with_content_mask` |

The separation gives layout the tree it needs to solve sizes before
prepaint records bounds. It also lets hover styling account for every
hitbox, including deferred children and tooltips, before paint reads
`hitbox.is_hovered(window)`. Separate prepaint and paint output lets cached
views reuse each phase without rerunning the subtree.

## Identity and element state

An `ElementId` identifies an element within its containing identified
ancestor. It accepts `&'static str`, `usize`, `SharedString`, and tuples such
as `(&'static str, usize)`. When `id()` returns `Some`, `Drawable` pushes it
onto the window's `ElementIdStack` and passes a `GlobalElementId` to all
three phases. The global identifier is a 64-bit hash of the identifier path
from the root, as defined in
[element.rs](../../crates/ev-gui/src/element.rs). Keep identifiers unique
among children of the nearest ancestor with an identifier. Views push
`ElementId::View(entity_id)`, giving each view its own namespace.

`Window::with_element_state::<S, R>(global_id, f)` passes `f` the value of
type `S` stored under `(global_id, TypeId::of::<S>())`, or `None` on first
use, and stores the `S` that `f` returns. The window looks in `next_frame`,
the frame being built, then in `rendered_frame`, the last drawn frame. Only
states accessed during the draw, including those retained through cached
output, carry over. This lets a scroll offset or pressed state follow an
element while it keeps appearing.

`window.use_keyed_state(key, cx, init)` builds on that mechanism: it returns
an `Entity<S>` kept in element state and observes it to notify the current
view. Both methods live in
[window.rs](../../crates/ev-gui/src/window.rs).

## Div in depth

`div()` returns a `Div`, the general-purpose container in
[div.rs](../../crates/ev-gui/src/elements/div.rs). It holds an `Interactivity`,
a small vector of children, and an optional `on_children_prepainted`
listener. `Interactivity` supplies behavior that `Svg` and `Img` also reuse.
Traits supply the builder methods:

| Trait | What it supplies |
| --- | --- |
| `Styled` | Writes to `interactivity.base_style`, a `Box<StyleRefinement>`; see [Layout and style](layout-and-style.md) |
| `ParentElement` | `child` and `children` |
| `InteractiveElement` | `hover`, `track_focus`, `key_context`, `on_mouse_down`, `on_key_down`, `on_action`, and `occlude` |
| `StatefulInteractiveElement` | `on_click`, `on_hover`, `tooltip`, `active`, `on_drag`, `focusable`, and `overflow_x_scroll` |

Calling `.id(..)` returns `Stateful<Div>`, which implements
`StatefulInteractiveElement`. This enforces a type-level rule:
`div().on_click(..)` does not compile because clicks need state from earlier
mouse events. Scroll containers keep an offset, and tooltips keep their
timer state in `InteractiveElementState` under the `GlobalElementId`. Hover
styles need no identifier because they read the current hit test.

Each phase adds to the result:

- **`request_layout`** loads interactive state, computes the style, passes
  its text style to children, and requests layout over child `LayoutId`s.
- **`prepaint`** computes content size from child bounds, clamps scrolling,
  inserts a hitbox when interactivity needs one, and prepaints children
  under the scroll offset and overflow mask, the region that clips content.
- **`paint`** recomputes the style using the hitbox so hover, active, and
  focus refinements apply. It registers listeners, sets the cursor, and
  paints shadows and background, then children, then the border.

Listeners and drag-related data live in an `Option<Box<Handlers>>` allocated
only when a builder method needs it.

## Other built-in elements

| Element | Constructor | What it does |
| --- | --- | --- |
| `Canvas<T>` | `canvas(prepaint, paint)` | Runs closures for custom drawing without a new type; implements `Styled` |
| `Img` | `img(image)` | Paints an `Arc<RenderImage>`; `object_fit` selects the fit |
| `Svg` | `svg().path(..)` | Paints a Scalable Vector Graphics (SVG) asset as a mask in its `text_color`; without a color, it paints nothing |
| Text | `"str"`, `StyledText::new` | Shapes and wraps text; `StyledText` adds runs and highlights |
| `InteractiveText` | `InteractiveText::new(id, styled)` | Adds per-range `on_click` and a `tooltip` builder by index |
| `Anchored` | `anchored()` | Positions children absolutely and flips or snaps them to fit the window |
| `Deferred` | `deferred(child)` | Lays out in place but paints after the main tree; `with_priority(n)` orders deferred draws (default `0`, higher on top) |

`Deferred` in
[deferred.rs](../../crates/ev-gui/src/elements/deferred.rs) lets a popover
paint above the main tree. Its `prepaint` hands the child to
`window.defer_draw`; the window prepaints and paints deferred children in
priority order. Do not nest `deferred` inside a deferred child: queuing a
new deferred draw during deferred prepaint panics with
"cannot call defer_draw during deferred drawing", including in release
builds.

[Lists and animation](lists-and-animation.md) covers `list`, `uniform_list`,
and `with_animation`; [Text](text.md) covers text layout. The built-in drawing
implementations live in
[canvas.rs](../../crates/ev-gui/src/elements/canvas.rs),
[img.rs](../../crates/ev-gui/src/elements/img.rs),
[svg.rs](../../crates/ev-gui/src/elements/svg.rs),
[text.rs](../../crates/ev-gui/src/elements/text.rs), and
[anchored.rs](../../crates/ev-gui/src/elements/anchored.rs).

## Writing a custom element

Write an element when builders cannot express the behavior you need:
custom drawing, fewer layout nodes, or a wrapper around another element's
phases. [Custom elements](custom-elements.md) walks through implementations
phase by phase.

## Pitfalls and invariants

- Keep identifiers unique within their namespace. Elements with the same
  identifier path and state type share element state.
- Do not call `with_element_state` for the same identifier and type inside
  its own closure. The outer call has removed the state, so the inner call
  sees `None` and starts fresh. The outer result then overwrites the state
  the inner call stored.
- A `RenderOnce` component pushes its type name as an identifier. Wrap
  sibling instances of one component in distinct identified ancestors to
  prevent identifiers inside them from colliding.
- Prefer `cx.notify()` on the entity that changed to `Window::refresh`.
  Notify allows eligible cached views to reuse their output, while
  `refresh` bypasses view caching throughout the window.
  [View caching](frames.md#view-caching) explains which views can reuse
  output.
