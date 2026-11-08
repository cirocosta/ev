# Custom elements

A custom element implements the `Element` trait of ev-gui, ev's user
interface framework ([ev-gui overview](README.md)), to control layout,
drawing, and input directly. Use one when composition cannot express the
shape or behavior you need, or when a repeated detail needs fewer layout
nodes. Read [Elements](elements.md) first for views, components, and the
three drawing phases.

## Mental model

Most interfaces can use `div()` with children. Write an `Element` when you
need custom drawing, a specialized layout, or a wrapper that adds work
around a child's phases. The trait in
[element.rs](../../crates/ev-gui/src/element.rs) separates work into three
phases and passes temporary state between them. A *hitbox* is a rectangular
region that the window tests for hover.

| Phase | Do | Do not |
| --- | --- | --- |
| `request_layout` | Build a `Style`, request a layout node or delegate to a child, and return its `LayoutId`. | Read this element's final bounds. |
| `prepaint` | Read bounds, retrieve element state, insert hitboxes, and prepaint children. | Paint primitives or register mouse listeners. |
| `paint` | Paint quads, text, and sprites, set cursors, and register listeners. | Insert hitboxes. |

`RequestLayoutState` carries data from `request_layout` to both later
phases. `PrepaintState` carries data from `prepaint` to `paint`. Neither
associated type alone preserves state across frames. For that, use
`with_element_state`, keyed by the element's id path and the state's type.
A *cached view* reuses output from an earlier frame without calling
`render` again; read [View caching](frames.md#view-caching). State survives
only while the element requests it each frame, or a cached view reuses it.
Read [Identity and element state](elements.md#identity-and-element-state)
for the identity rules.

Register hitboxes in prepaint so the window can compute hover before
paint. Hitboxes and mouse listeners belong to a frame: insert and register
them again on every frame, unless view caching reuses their registrations.
`Frame::clear` and `with_element_state` in
[window.rs](../../crates/ev-gui/src/window.rs) manage these lifetimes.

```mermaid
sequenceDiagram
    participant W as Window
    participant E as Custom element
    W->>E: request_layout
    E->>W: Request layout node
    E-->>W: LayoutId and RequestLayoutState
    Note over W: Compute layout bounds
    W->>E: prepaint(bounds, layout state)
    E->>W: Retrieve state and insert hitbox
    E-->>W: PrepaintState
    Note over W: Compute hover from hitboxes
    W->>E: paint(bounds, both states)
    E->>W: Paint quad, set cursor, register listener
```

Debug builds check phase restrictions. Calling `insert_hitbox` during
paint panics, as does calling `paint_quad`, `set_cursor_style`, or
`on_mouse_event` during prepaint. Release builds skip these assertions.
Read [Frames](frames.md) for drawing order, caching, and phase checks.

`Element::wants_dispatch_node(&self) -> bool` defaults to `true`. A
*dispatch node* records an element's place in the tree used for keyboard
input and view caching. A *key context* is a set of names that key bindings
match, recorded with `Window::set_key_context`; read
[Keymaps and key contexts](input.md#keymaps-and-key-contexts).
A *deferred draw* schedules content to be painted after the root element;
read [Deferred draws](frames.md#deferred-draws).

An element that records no key context, focus, view, deferred draw, or key
or action listener may return `false` to share its parent's dispatch node.
Cached views then have fewer nodes to replay.

## A leaf: a status dot

`Dot` in [attention.rs](../../crates/ev-view/src/attention.rs) has no id,
no persistent state, and no input. Its `RequestLayoutState` and
`PrepaintState` are both `()`. It requests a fixed slot, with no children,
in `request_layout`. `SLOT` is `14.` and `DOT` is `7.`, so the slot is
14 px by 20 px and the dot is 7 px:

```rust
let mut style = ev_gui::Style::default();
style.size.width = px(SLOT).into();
style.size.height = px(20.).into();
style.flex_shrink = 0.;
(window.request_layout(style, [], cx), ())
```

The parent places the slot. The following excerpt from `paint` centers
the dot inside it, and `color` comes from the dot's status mark:

```rust
let scale = window.scale_factor();
let at = |origin: Pixels, room: f32| {
    px(((f32::from(origin) + (room - DOT) / 2.) * scale).round() / scale)
};
let dot = Bounds::new(
    ev_gui::point(at(bounds.origin.x, SLOT), at(bounds.origin.y, 20.)),
    ev_gui::size(px(DOT), px(DOT)),
);
let mut quad = ev_gui::fill(dot, color);
quad.corner_radii = px(DOT / 2.).into();
window.paint_quad(quad);
```

`Pixels` are logical units. Centering a 7 px dot in a 14 px slot gives a
3.5 px horizontal offset, which falls between device pixels at scale
factor 1 when the slot origin is aligned. Multiplying by the scale factor,
rounding, and dividing back aligns the dot's origin to a device pixel.
The size is not snapped: the opposite edge aligns only when `DOT * scale`
is whole. At scale factor 2, the centered offset is already 7 device pixels.

## A wrapper: one border quad

`Single` in [border.rs](../../crates/ev-view-ui/src/border.rs) holds a
child `AnyElement`, which can contain any concrete element type, and a
copy of its border style. Its `request_layout` returns the child's
`LayoutId`, so the wrapper adds no layout node. Its `prepaint` calls the
child's `prepaint`, and its `paint` paints the child, then adds one border
quad.

`Style::paint` in
[style.rs](../../crates/ev-gui/src/style.rs) draws a border as four copies
of the element's quad, one clipped to each side. Each copy requires a
separate insertion into the scene, the collection of drawing primitives
sent to the renderer. One quad reduces this repeated work for rows with
borders. Read [Rendering](rendering.md) for scene ordering.

The `single()` constructor removes the child's border color so the child
paints no border of its own, but leaves its border widths intact. The child
still reserves border space during layout. The wrapper refines a default
`Style` with the copied border fields, converts widths and radii to pixels,
and paints only when the border has a nontransparent color and positive
width.

Use `single()` only when the child has no explicit opacity and its border
does not change on hover. A debug assertion rejects an explicit opacity.
The constructor copies the base border style once, so it does not capture
hover changes.

The reusable pattern is delegation: call each child phase from the matching
wrapper phase, then add work before or after it.

## An interactive element: a toggling swatch

This illustrative element is not in the repository. It uses the APIs in
[element.rs](../../crates/ev-gui/src/element.rs) and
[window.rs](../../crates/ev-gui/src/window.rs) to preserve a boolean across
frames, show a pointer cursor, and toggle on left mouse-down. Pressing over
the swatch and releasing elsewhere still toggles it.

```rust
use ev_gui::{
    App, Bounds, CursorStyle, DispatchPhase, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, LayoutId, MouseButton, MouseDownEvent, Pixels, Style,
    StyleRefinement, Window, fill, hsla, prelude::*,
};
use std::{cell::Cell, rc::Rc};

pub struct Swatch {
    id: ElementId,
    style: StyleRefinement,
}
pub fn swatch(id: impl Into<ElementId>) -> Swatch {
    Swatch {
        id: id.into(),
        style: Default::default(),
    }
}
impl Styled for Swatch {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}
impl IntoElement for Swatch {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Swatch {
    type RequestLayoutState = ();
    type PrepaintState = (Hitbox, Rc<Cell<bool>>);
    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.refine(&self.style);
        (window.request_layout(style, [], cx), ())
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
        let on = window.with_element_state(id.unwrap(), |s: Option<Rc<Cell<bool>>>, _| {
            let s = s.unwrap_or_default();
            (s.clone(), s)
        });
        (window.insert_hitbox(bounds, HitboxBehavior::Normal), on)
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        (hitbox, on): &mut Self::PrepaintState,
        window: &mut Window,
        _: &mut App,
    ) {
        let lightness = if on.get() { 0.4 } else { 0.8 };
        window.paint_quad(fill(bounds, hsla(0.6, 0.7, lightness, 1.)));
        window.set_cursor_style(CursorStyle::PointingHand, hitbox);
        let (hitbox, on, view) = (hitbox.clone(), on.clone(), window.current_view());
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && e.button == MouseButton::Left
                && hitbox.is_hovered(window)
            {
                on.set(!on.get());
                cx.notify(view);
            }
        });
    }
}
```

Return `swatch("a").size(ev_gui::px(24.))` from a view's render method to
give it a visible size. `Styled` in
[styled.rs](../../crates/ev-gui/src/styled.rs) supplies fluent setters that
write a `StyleRefinement`. Refining `Style::default()` applies layout
fields such as `.size()` and `.mx_2()` to the layout request. Paint fields
such as `.rounded_md()` do nothing here: this `paint` method draws a plain
filled quad and never reads the style's corner radii or background. The
fields belong to `Style` in [style.rs](../../crates/ev-gui/src/style.rs).

Returning `Some` from `id()` supplies a `GlobalElementId` for all phases,
so `prepaint` can call `with_element_state`. The closure receives `None`
initially, then the stored `Rc<Cell<bool>>` on later frames. Its return
pair contains the value for the caller and the state to retain. The shared
cell lets the listener change that state after drawing finishes.

`HitboxBehavior::Normal` does not block hitboxes behind it. The swatch is
hovered when the mouse is inside its bounds, clipped to the content mask
(the active clipping region) saved when prepaint inserted the hitbox, and
no hitbox in front uses `BlockMouse` or `BlockMouseExceptScroll`. A normal
overlay does not prevent this swatch from toggling beneath it. The cursor
request applies while its hitbox is hovered, unless a window-wide cursor
is set with `set_window_cursor_style`. Among hovered hitbox-bound requests,
the one painted last wins.

The listener receives `MouseDownEvent`, not every mouse event. The window
calls it for every mouse-down anywhere in the window in two phases:
capture runs in registration order, from back to front; bubble runs in
reverse order, from front to back. An earlier handler can end dispatch
with `cx.stop_propagation()`. The `Bubble` check prevents toggling twice
per press. The button and hover checks restrict toggling to a left press
over the swatch instead of any press anywhere in the window. Read
[Mouse dispatch](input.md#mouse-dispatch) for phase order and blocking
overlays.

Changing the cell alone does not redraw anything. `window.current_view()`
identifies the view painting the swatch, and `cx.notify(view)` invalidates
that view so paint can read the new value. Read
[App and entities](app-and-entities.md) for notification behavior.

## Pitfalls and invariants

- Insert hitboxes in prepaint and register listeners in paint. Register
  them each frame unless a cached view reuses them.
- Give stateful elements stable ids. Keep an id unique under the nearest
  ancestor with an id, including across branches of id-less elements.
  Elements with the same id path and state type share state.
- Element state disappears if a frame neither requests it nor reuses it
  through a cached view.
- Notify the view that painted the element rather than refreshing the
  whole window. `Window::refresh` disables view caching for a frame.
- Snap computed positions to device pixels when alignment matters, and
  check the size separately if both edges must align.
- Keep blocking work out of every phase. Drawing runs on the main thread.
