# Custom elements

This page shows how to write your own `Element`: when it is worth it, what
each phase should do, and three worked examples from simple to interactive.
Read [elements.md](elements.md) first; it explains the trait and the frame
phases this page builds on.

## When to write one

Most UI is a tree of `div()`s with children. That is the right default, but
every `div` costs a taffy layout node, a style computation, and often a quad
or a hitbox. An element is worth writing when:

- you need drawing that builders cannot express, such as a shape positioned
  in device pixels;
- a small, frequently repeated piece of UI would otherwise cost several
  layout nodes or quads per row;
- you want to wrap another element and add behavior around its phases.

ev has examples of each. `Dot` in
[attention.rs](../../crates/ev-view/src/attention.rs) draws a sidebar status
dot as one layout node instead of a slot `div` holding a dot `div`. `Single`
in [border.rs](../../crates/ev-view-ui/src/border.rs) wraps any styled element
and paints its border as one quad instead of four.

## What each phase is for

| Phase | Do | Do not |
| --- | --- | --- |
| `request_layout` | build a `Style`, call `window.request_layout` (or a child's `request_layout`), return the `LayoutId` | read bounds; they do not exist yet |
| `prepaint` | read your `bounds`, load element state, insert hitboxes, prepaint children, record anything other elements need this frame | paint primitives or register listeners |
| `paint` | paint quads, text and sprites, set cursors, register mouse and key listeners | insert hitboxes |

Two lifetimes matter. Everything you register during a frame (hitboxes,
listeners) belongs to that frame: `Frame::clear` in
[window.rs](../../crates/ev-gui/src/window.rs) drops them before the next
one, so you register them again every time you paint. Element state
survives across frames, keyed by the element's id path: `Frame::clear` empties
it too, but `with_element_state` moves the previous frame's value into the new
frame when asked. So state lasts only while the element keeps asking for it
(see
[elements.md](elements.md#identity-and-element-state)).

```mermaid
sequenceDiagram
    participant W as Window
    participant E as Your element
    W->>E: request_layout
    E->>W: request_layout(style), returns LayoutId
    Note over W: taffy computes every node's bounds
    W->>E: prepaint(bounds)
    E->>W: with_element_state, insert_hitbox
    Note over W: hit test the mouse against all hitboxes
    W->>E: paint(bounds, states)
    E->>W: paint_quad, set_cursor_style, on_mouse_event
    Note over W: frame presented, listeners live until the next draw
```

## A leaf: the sidebar dot

`Dot` has no id, no state and no input. Excerpt from
[attention.rs](../../crates/ev-view/src/attention.rs), trimmed:

```rust
impl gpui::Element for Dot {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn request_layout(&mut self, /* ids */ window: &mut Window, cx: &mut gpui::App)
        -> (gpui::LayoutId, ())
    {
        let mut style = gpui::Style::default();
        style.size.width = px(SLOT).into();
        style.size.height = px(20.).into();
        style.flex_shrink = 0.;
        (window.request_layout(style, [], cx), ())
    }

    fn paint(&mut self, /* ids */ bounds: Bounds<Pixels>, /* states */
             window: &mut Window, _: &mut gpui::App) {
        // pick `color` from the mark, then center the dot in its slot,
        // snapped to whole device pixels
        let scale = window.scale_factor();
        let at = |origin: Pixels, room: f32| {
            px(((f32::from(origin) + (room - DOT) / 2.) * scale).round() / scale)
        };
        let dot = Bounds::new(
            gpui::point(at(bounds.origin.x, SLOT), at(bounds.origin.y, 20.)),
            gpui::size(px(DOT), px(DOT)),
        );
        let mut quad = gpui::fill(dot, color);
        quad.corner_radii = px(DOT / 2.).into();
        window.paint_quad(quad);
    }
}
```

Three things to notice:

- **Layout is a fixed size.** The parent's flex layout places the slot; the
  element only says how big it is. Passing `[]` as children makes it a leaf.
- **Paint snaps to device pixels.** Bounds are in logical `Pixels`; at a
  scale factor of 2 a 7 px dot centered in a 14 px slot would land on half
  pixels and blur. Multiplying by `scale_factor`, rounding, and dividing back
  keeps edges sharp.
- **Prepaint can feed other views.** The real `prepaint` pushes the dot's
  bounds and the current content mask into a shared `Spots` list when the
  dot is animated. A separate overlay view reads that list and draws a
  breathing halo every animation frame, so the sidebar itself does not
  redraw while it breathes.

## A wrapper: one border quad

`Single` holds a child `AnyElement` and a copy of the child's border style.
Each phase delegates to the child, and `paint` adds the border afterwards.
Excerpt from [border.rs](../../crates/ev-view-ui/src/border.rs):

```rust
fn request_layout(/* .. */) -> (LayoutId, ()) {
    (self.child.request_layout(window, cx), ())
}

fn prepaint(/* .. */) {
    self.child.prepaint(window, cx);
}

fn paint(/* .. */ bounds: Bounds<Pixels>, /* .. */ window: &mut Window, cx: &mut App) {
    self.child.paint(window, cx);
    let mut style = Style::default();
    style.refine(&self.border);
    // ...then paint one quad with the border widths and color over `bounds`
}
```

The wrapper returns the child's `LayoutId` as its own, so it adds no layout
node. `single()` takes only the border color off the child before wrapping
it: the child's border widths stay, so the child still reserves room for its
border in layout, and the wrapper paints the visible border on top. This is
the general shape of a wrapper: call the child's phase inside your own
matching phase, then add work before or after it.

## An interactive element: a toggling swatch

The swatch below is illustrative; it is not in the repository, but it uses
only real ev-gui APIs. It is styled by its caller, remembers whether it is
on across frames, shows a pointer cursor, and toggles on click.

```rust
use gpui::{
    App, Bounds, CursorStyle, DispatchPhase, ElementId, GlobalElementId, Hitbox, HitboxBehavior,
    InspectorElementId, LayoutId, MouseButton, MouseDownEvent, Pixels, Style, StyleRefinement,
    Window, fill, hsla, prelude::*,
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
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.refine(&self.style); // the caller sizes it: swatch("a").size(px(24.))
        (window.request_layout(style, [], cx), ())
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) -> Self::PrepaintState {
        // id is Some because id() is; the cell survives while we keep rendering.
        let on = window.with_element_state(id.unwrap(), |s: Option<Rc<Cell<bool>>>, _| {
            let s = s.unwrap_or_default();
            (s.clone(), s)
        });
        (window.insert_hitbox(bounds, HitboxBehavior::Normal), on)
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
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
                cx.notify(view); // redraw the view that painted the swatch
            }
        });
    }
}
```

Walk through it phase by phase:

1. **Construction and style.** Implementing `Styled` gives the swatch the
   whole fluent API (`.size()`, `.rounded_md()`, ...) for free: those
   methods only write into the `StyleRefinement` that `style()` returns.
   `request_layout` refines a default `Style` with it, so the caller decides
   the size.
2. **Identity.** Returning `Some` from `id()` gives the element a
   `GlobalElementId` in every phase. Without one, `with_element_state` has
   nothing to key on.
3. **Prepaint loads state.** `with_element_state` hands the closure last
   frame's value (or `None` the first time) and stores whatever the closure
   returns for the next frame. The `Rc<Cell<bool>>` is shared between the
   stored copy and the listener, so a click can flip it after the frame is
   done. Prepaint also inserts the hitbox, because hover for this frame is
   computed after all prepaint work and before any paint.
4. **Paint draws and listens.** The quad's color reads the state. The cursor
   style is tied to the hitbox, so it applies only where the swatch is the
   topmost thing under the mouse. The listener is window-wide: it sees every
   mouse event, so it checks the `Bubble` phase and `is_hovered` itself.
5. **Asking for a redraw.** Flipping the cell changes nothing on screen by
   itself. `cx.notify(view)` marks the view that painted the swatch dirty, so
   the window draws again and the swatch reads the new value.

## Checklist

- Register hitboxes in prepaint and listeners in paint, every frame.
- Give the element an id if it keeps state, and keep ids unique among
  siblings; two elements with the same id path share state.
- Element state is kept only for elements that ask for it during the frame
  (or whose cached view replays it); skip one frame and it is gone.
- Notify the view that painted you (`window.current_view()`), not the whole
  window; `Window::refresh` turns view caching off for a frame.
- Snap positions you compute yourself to device pixels when edges must be
  sharp.
- Do no blocking work in any phase; they all run on the main thread inside a
  frame.
