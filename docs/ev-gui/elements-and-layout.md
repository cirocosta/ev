# Elements and layout

A view's `render` method returns a tree of elements. An element is a
value that describes part of one frame: a box, a run of text, an
image, a list. ev-gui lays the tree out, paints it, and drops it, then
builds a new tree for the next frame. This page covers the elements
you compose in a view, how to style them, how to write your own, and
how the layout engine sizes them.

For views and `cx.notify()`, read
[App and entities](app-and-entities.md) first.

## Built-in elements

| Constructor | Purpose | Source |
| --- | --- | --- |
| `div()` | Container with style, children, and input listeners | [div.rs](../../crates/ev-gui/src/elements/div.rs) |
| `"text"`, `String`, `SharedString` | Plain text in the inherited text style | [text.rs](../../crates/ev-gui/src/elements/text.rs) |
| `StyledText::new(text)` | Text with runs of different styles | text.rs |
| `InteractiveText::new(id, styled)` | Styled text with clickable ranges and tooltips | text.rs |
| `img(image)` | A decoded `Arc<RenderImage>` | [img.rs](../../crates/ev-gui/src/elements/img.rs) |
| `svg().path(..)` | An SVG from the app's asset source, painted in the text color | [svg.rs](../../crates/ev-gui/src/elements/svg.rs) |
| `canvas(prepaint, paint)` | Custom painting without a custom element type | [canvas.rs](../../crates/ev-gui/src/elements/canvas.rs) |
| `list(state, render_item)` | Virtual list of rows with different heights | [list.rs](../../crates/ev-gui/src/elements/list.rs) |
| `uniform_list(id, count, render_range)` | Virtual list of rows with one height | [uniform_list.rs](../../crates/ev-gui/src/elements/uniform_list.rs) |
| `anchored()` | Positions children at a point; switches corner or snaps to stay inside the window | [anchored.rs](../../crates/ev-gui/src/elements/anchored.rs) |
| `deferred(child)` | Paints its child after the rest of the tree, on top | [deferred.rs](../../crates/ev-gui/src/elements/deferred.rs) |

A view handle (`Entity<V>` with `V: Render`, or `AnyView`) is also an
element.

Add children with `.child(element)` and `.children(iterator)`. Anything
that implements `IntoElement` is accepted, so `.child("Raw output")`
and `.child(self.editor.clone())` both work. Children are laid out in
the order you add them.

## Style

`div()` and most other elements implement `Styled`. Its methods follow
Tailwind CSS naming and each one sets fields of a `StyleRefinement`.
The set is deliberately small: [styled.rs](../../crates/ev-gui/src/styled.rs)
lists every method in one table, and its comment says to add a row
when a new value is first wanted. If `gap_7()` does not exist, either
use the general setter (`gap(rems(1.75))`) or add the row.

| Family | General setter | Named values (examples) |
| --- | --- | --- |
| Size | `w`, `h`, `size`, `min_w`, `min_h`, `max_w`, `max_h` | `w_full`, `h_full`, `size_full`, `min_w_0` |
| Margin | `mt`, `mx`, `ml`, `mr` | `mt_2`, `mx_auto`, `ml_auto` |
| Padding | `p`, `pt`, `pb`, `px`, `py`, `pl`, `pr` | `p_4`, `px_2`, `py_1p5` |
| Gap | `gap` | `gap_1`, `gap_2`, `gap_x_3` |
| Flex | none | `flex`, `flex_col`, `flex_wrap`, `flex_1`, `flex_none`, `flex_grow`, `flex_shrink_0` |
| Alignment | none | `items_start`, `items_center`, `items_end`, `items_baseline`, `justify_center`, `justify_end`, `justify_between` |
| Position | `top`, `bottom`, `left`, `right` | `relative`, `absolute`, `inset_0`, `top_0` |
| Overflow | none | `overflow_hidden`; scrolling is below |
| Box | `rounded`, `bg`, `border_color`, `shadow`, `opacity` | `rounded_md`, `border_1`, `border_b_1`, `shadow_md` |
| Text | `text_color`, `text_size`, `font_weight`, `font_family`, `line_height` | `text_sm`, `truncate`, `whitespace_nowrap`, `line_clamp(n)` |
| Cursor | `cursor` | `cursor_pointer`, `cursor_text` |

Lengths: `px(8.)` is logical pixels, `rems(0.5)` is a multiple of the
rem size, which is fixed at 16 pixels, `relative(0.5)` is a fraction of
the parent, and `auto()` is automatic. In a name, `_1` is 0.25 rem and
`_1p5` is 0.375 rem. Colors come from `rgb(0x202020)`, `rgba(..)`, or
`hsla(h, s, l, a)`.

Text style (color, size, family, weight) is inherited by descendants.
Everything else applies to the element alone.

Conditional structure uses `FluentBuilder`, which every element
implements: `.when(condition, |el| ..)`, `.when_some(option, |el,
value| ..)`, and `.map(|el| ..)`.

State-dependent style takes a closure over a `StyleRefinement`:
`.hover(|style| style.bg(..))`, `.focus(..)` (with `track_focus`),
`.group_hover("name", ..)` (inside an ancestor marked
`.group("name")`), and `.active(..)` for the pressed state, which
needs an id.

## Element ids and state across frames

Elements do not survive a frame, so anything that must persist is
stored by ev-gui under an element id. `.id(value)` turns a `Div` into a
`Stateful<Div>` and unlocks the methods that need such state:
`on_click`, `active`, `tooltip`, `on_drag`, `overflow_y_scroll`,
`track_scroll`, and `focusable`.

An id is built from a `&'static str`, a `usize`, a `SharedString`, or
a pair such as `("row", index)`. It must be unique among the children
of the nearest ancestor that has an id. ev-gui hashes the ids on the
path from the root into a `GlobalElementId`, so the same local id in
two different parents does not collide. State whose element is not
drawn in a frame is dropped.

For your own state, `window.use_keyed_state(key, cx, |window, cx| ..)`
returns an `Entity<S>` that lives while the calling element keeps
being rendered, and redraws the current view when it notifies.

### Scrolling

`.overflow_y_scroll()` makes a stateful `div` scroll its content. Keep
a `ScrollHandle` in the view and pass it with `.track_scroll(&handle)`
to read or set the offset. This shape comes from
[regression_tests.rs](../../crates/ev-view-ui/src/editor/regression_tests.rs):

```rust
div()
    .id("capped-composer")
    .max_h(px(220.))
    .overflow_y_scroll()
    .track_scroll(&self.scroll)
    .child(self.editor.clone())
```

## Components

A component is a plain struct turned into elements once. Implement
`RenderOnce` and derive `IntoElement`. Use one for a reusable piece of
UI that has no state of its own. This one is shortened from
[sessions.rs](../../crates/ev-view/src/cards/sessions.rs);
`link_button` returns a `div` with an id:

```rust
#[derive(IntoElement)]
struct Original {
    key: Key,
    raw: bool,
    view: Entity<SessionView>,
}

impl ev_gui::RenderOnce for Original {
    fn render(self, _: &mut ev_gui::Window, cx: &mut ev_gui::App) -> impl IntoElement {
        let Self { key, raw, view } = self;
        link_button(hashed("sessions-raw", key))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                view.update(cx, |v, cx| v.toggle_raw(key, cx));
            })
            .child(chevron(raw))
            .child("Raw output")
    }
}
```

Choose a view (`Render`) when the piece owns state, needs
`cx.notify()`, or should be cached. Choose a component (`RenderOnce`)
or a plain function that returns an element otherwise.

## Lists

`div().children(..)` builds, lays out, and paints every child. For
long content, use a virtual list, which builds only the rows near the
viewport.

`list` handles rows of different heights. The view owns a `ListState`,
created with `ListState::new(item_count, ListAlignment::Top, overdraw)`.
`overdraw` is how far above and below the viewport rows are still
measured. `ListAlignment::Bottom` keeps the list pinned to its end, as
a chat log does. The render closure receives a row index and returns
an element. This follows `Library::render` in
[archives.rs](../../crates/ev-view/src/archives.rs):

```rust
let weak = cx.entity().downgrade();
let rows = list(self.list.clone(), move |index, _, cx| {
    weak.update(cx, |this, cx| this.row(index, cx))
        .unwrap_or_else(|_| div().into_any_element())
})
.flex_1();
```

The list remembers each measured row's height. Until a row is
measured, it counts as an estimate: the average height of the list's
rows, or 20 pixels in a list with no heights yet. You must tell the
state when rows change: `state.splice(old_range, new_count)` replaces a
range and `state.reset(count)` replaces everything. Rows outside the
visible area must not change height without one of these calls, or
the scroll position is computed from stale heights. Scroll with
`scroll_to`, `scroll_by`, and `scroll_to_reveal_item`.

`uniform_list` assumes every row has the height of the first one, so
it skips per-row layout. Its closure receives a range of indexes and
returns that many elements. Control it with a
`UniformListScrollHandle`.

A row that takes clicks needs an id that differs from its siblings'.
Build it from the index or, better, from a key that stays with the
row's data when rows move:

```rust
fn row(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
    div()
        .id(("row", index))
        .debug_selector(move || format!("row-{index}"))
        .h(px(20.))
        .w_full()
        .hover(|style| style.bg(rgb(0x303030)))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.clicked.push(index);
            cx.notify();
        }))
        .child(format!("row {index}"))
        .into_any_element()
}
```

`debug_selector` names the row for tests; see
[Testing](testing.md#recipes).

## Custom elements

Implement `Element` when no combination of the built-in elements
works, for example a text editor or a terminal grid. For one-off
drawing, `canvas` is less code: its first closure runs in prepaint and
its second in paint.

An element is drawn in three steps, each a trait method:

1. `request_layout` adds a node to the layout tree and returns its
   `LayoutId`, plus state of your choice. Call
   `window.request_layout(style, child_layout_ids, cx)`, or
   `window.request_measured_layout(style, measure)` for a leaf whose
   size depends on the space offered, as text does.
2. `prepaint` receives the element's final `Bounds<Pixels>`. Register
   what later hit testing needs here:
   `window.insert_hitbox(bounds, HitboxBehavior::Normal)`. Prepaint
   children.
3. `paint` emits primitives (`window.paint_quad(fill(bounds, color))`,
   `paint_path`, `paint_image`, shaped text) and registers listeners
   (`window.on_mouse_event(..)`, `window.on_key_event(..)`).

`id()` returns `Some` when the element needs state across frames; the
three methods then receive a `GlobalElementId` to pass to
`window.with_element_state`. Debug builds assert that each `Window`
drawing method is called in the right step, for example `this method
can only be called during paint`.

The `Element` trait is in
[element.rs](../../crates/ev-gui/src/element.rs). `Canvas` and `Img`
are the shortest complete implementations to copy from.

## The layout engine

Layout is CSS-like and is computed by
[ev-gui-layout](../../crates/ev-gui-layout/src/lib.rs). Its algorithms
follow taffy 0.9 step for step; the tree around them is ev's own,
built for a tree that is thrown away every frame. Nodes live in flat
vectors, and `LayoutTree::clear` keeps the memory for the next frame.

What it supports:

| Property | Values |
| --- | --- |
| `display` | `Block` (the default for a `div`), `Flex`, `None` |
| `position` | `Relative`, `Absolute`, with `inset` |
| `flex_direction` | `Row` (default), `Column` |
| `flex_wrap` | `NoWrap` (default), `Wrap` |
| `align_items` | unset (stretch), `FlexStart`, `FlexEnd`, `Center`, `Baseline` |
| `justify_content` | unset (start), `End`, `Center`, `SpaceBetween` |
| Box | `size`, `min_size`, `max_size`, `aspect_ratio`, `margin`, `padding`, border widths, `gap` |
| Flex item | `flex_basis`, `flex_grow` (default 0), `flex_shrink` (default 1) |
| `overflow` | `Visible`, `Hidden`, `Scroll` |

There is no grid layout, no reverse direction, and no per-item
`align_self`. A `div` is a block until you call `.flex()`: a common
mistake is to call `.items_center()` or `.gap_2()` on a block and see
no effect.

How a frame uses it:

1. Each element's `request_layout` converts its `Style` to a layout
   style in device pixels and adds a node
   ([layout_engine.rs](../../crates/ev-gui/src/layout_engine.rs)).
   Children are added before their parent.
2. `compute_layout` runs from a root with the available space. A
   measured leaf's closure is called with the known dimensions and the
   available space, which is a definite size, `MinContent`, or
   `MaxContent`.
3. Each node caches the sizes it computed for the questions its parent
   asked, so a subtree is laid out once per distinct question.
4. Results are rounded to whole device pixels, and
   `window.layout_bounds(id)` converts them to window coordinates.

The window's root view is laid out in the viewport size. A cached view,
a list row, and a tooltip are each laid out as a separate root, so
their size cannot depend on siblings outside.

Two test suites guard the engine.
[differential.rs](../../crates/ev-gui-layout/tests/differential.rs)
lays out random trees with this crate and with taffy 0.9 and requires
the same boxes and the same measure calls in the same order.
[rebuild.rs](../../crates/ev-gui-layout/tests/rebuild.rs) checks that
a rebuilt frame does not reuse an earlier frame's cached measurements.

## Related

- [Input](input.md): listeners on elements, focus, and key contexts.
- [Rendering](rendering.md): prepaint, paint, and the scene.
- [Performance](performance.md): the cost of elements and lists.
