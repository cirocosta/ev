# Layout and style

In ev-gui, the user interface framework behind ev's desktop viewer, `Style`
describes an element's size, spacing, and appearance. Use the `Styled` builder
methods to size and position elements. Read [Elements](elements.md) first.
This page follows `div().flex().p_2().bg(color)` from a partial style to a
resolved `Style`, a layout node, and the on-screen bounds used for drawing.

## Mental model

A refinement is a partial style: it sets only the properties you choose.
Builder method names follow Tailwind CSS, a web styling framework with
utility classes that set individual styling properties. For example, `px_3`
means horizontal padding of 0.75 rem. A rem is a length unit that ev-gui fixes
at 16 px, so that padding is 12 px. The layout engine in `ev-gui-layout`
computes element sizes and positions; [Layout engine](layout-engine.md)
explains its implementation. The engine solves each layout root, a subtree
measured against its own available space. Elements read the resulting bounds
during prepaint, the phase that prepares drawing, and use them during paint.
Styles use logical pixels, display-independent layout units. The engine
multiplies them by the scale factor (physical pixels per logical pixel) to
work in device pixels, the screen's physical pixels, then converts back.

```mermaid
flowchart TD
    A["Styled methods"] -->|"set fields"| B["StyleRefinement"]
    B -->|"apply layers"| C["compute style: default, base, focus, active"]
    C -->|"resolve"| D["Style"]
    D -->|"fill_style: convert to device pixels"| E["layout node: LayoutId"]
    E -->|"compute_layout at the root"| F["solved tree"]
    F -->|"layout_bounds: back to logical pixels, absolute position"| G["Bounds#lt;Pixels#gt;"]
    G -->|"prepaint, then paint"| H["draw with paint-time style"]
    B -->|"paint adds hover, group-hover, and drag-over layers"| H
```

The diagram follows an interactive element such as `Div`. Paint adds the
hover layers without running layout again. For defaults and edge cases, read
[Pitfalls and invariants](#pitfalls-and-invariants).

## Style: the resolved description

`Style` in [style.rs](../../crates/ev-gui/src/style.rs) is a plain struct with
one field per box, layout, or appearance property:

| Group | Fields |
| --- | --- |
| Box model | `display`, `visibility`, `position`, `inset`, `size`, `min_size`, `max_size`, `aspect_ratio`, `margin`, `padding`, `border_widths` |
| Flex | `flex_direction`, `flex_wrap`, `flex_basis`, `flex_grow`, `flex_shrink`, `align_items`, `justify_content`, `gap` |
| Overflow | `overflow`, `allow_concurrent_scroll`, `restrict_scroll_to_axis` |
| Paint | `background`, `border_color`, `border_style`, `corner_radii`, `box_shadow`, `opacity`, `mouse_cursor` |
| Text | `text`, a `TextStyleRefinement` that cascades to children |

Layout fields go to the layout engine. `Style::paint` draws shadows and the
background, calls back to paint the children, and then draws the border.
`Style::overflow_mask` turns non-visible overflow into a `ContentMask`, the
bounds that clip child drawing.

`Style::default()` gives `display: Display::Block`, `position: Relative`,
`flex_direction: Row`, `flex_shrink: 1.0`, `flex_grow: 0.0`, auto sizes, and
zero spacing.

Children inherit text style from a stack on the window, not from their
parent's `Style`. A `Div` pushes its `text` refinement with
`Window::with_text_style` while it lays out, prepaints, and paints its
children. `Window::text_style()` in
[window.rs](../../crates/ev-gui/src/window.rs) applies the stack over
`TextStyle::default()`: font `.SystemUIFont`, size `rems(1.)`, line height
`phi()` (about 1.618 times the font size), and black text. A parent's
`text_color` therefore supplies the color for text descendants unless they
override it.

## Units and geometry

[geometry.rs](../../crates/ev-gui/src/geometry.rs) defines these units:

| Type | Meaning | Make it with |
| --- | --- | --- |
| `Pixels` | Logical pixels, `f32`; what layout and elements use | `px(10.)` |
| `Rems` | Multiples of the window's rem size, fixed at 16 px | `rems(1.5)` |
| `ScaledPixels` | Logical pixels times scale factor, `f32`; used by scene primitives | `pixels.scale(factor)` |
| `DevicePixels` | Whole physical pixels, `i32`; used by atlas tiles and textures | `DevicePixels(n)` or `DevicePixels::from(n)` |
| `AbsoluteLength` | `Pixels` or `Rems` | `From` either |
| `DefiniteLength` | `Absolute(..)` or `Fraction(f32)` of the parent | `relative(0.5)` |
| `Length` | `Definite(..)` or `Auto` | `auto()`, or `From` `Pixels`, `Rems`, or `DefiniteLength` |

For scene primitives (drawn shapes) and atlas tiles (texture regions caching
text and images), read [Rendering](rendering.md).

Style fields use the narrowest type that makes sense: `padding` is
`DefiniteLength` (no auto), `border_widths` is `AbsoluteLength` (no
percentages), and `size` and `margin` are `Length`.

The containers are generic: `Point<T>` (`point(x, y)`), `Size<T>`
(`size(w, h)`), `Bounds<T>` (origin plus size), `Edges<T>` for four sides,
and `Corners<T>` for four corners. Bounds support `contains`, `intersect`,
`union`, `center`, `inset`, and `dilate`. The inner `f32` of `Pixels` is
crate-private; convert out with `f32::from(pixels)`.

## Refinements: partial styles

Styleable elements store a `StyleRefinement` rather than a resolved `Style`.
`#[derive(Refineable)]` in
[derive_refineable.rs](../../crates/ev-gui-macros/src/derive_refineable.rs)
generates this partial form. The `Refineable` trait in
[style.rs](../../crates/ev-gui/src/style.rs) has one method:
`refine(&mut self, &Self::Refinement)`. It overwrites only the fields the
refinement sets.

The derive wraps each field by kind. A plain field `T` becomes `Option<T>`; an
`Option<T>` field stays `Option<T>`. A field marked `#[refineable]` becomes its
own refinement type, so `size: Size<Length>` becomes a `SizeRefinement<Length>`
and `.w(..)` can set the width without touching the height. `Point`, `Size`,
`Bounds`, `Edges`, and `Corners` in
[geometry.rs](../../crates/ev-gui/src/geometry.rs) derive `Refineable` for this.

An interactive element has several style layers. `Interactivity` in
[div.rs](../../crates/ev-gui/src/elements/div.rs) holds `base_style` and
optional `focus_style`, `hover_style`, `group_hover_style`, and `active_style`.
`.drag_over::<T>(...)` registers drag-over styles, which `Interactivity`
stores with its event handlers. `compute_style_internal` starts from
`Style::default()` and applies these layers in order, with later layers
winning:

- `base_style`, always.
- `focus_style`, when the tracked focus handle is focused.
- `group_hover_style` if its group is hovered. A group is an ancestor named
  with `.group(name)`; `.group_hover(name, ...)` styles a descendant while
  that ancestor is hovered. Next, `hover_style` applies if this element is
  hovered. Both layers apply only while no drag is active.
- Drag-over styles registered for the dragged value's type while the drag
  hovers this element. An active drag also sets `mouse_cursor` to the drag's
  cursor; this does not check whether a drop is allowed.
- `active_style`, while the element is pressed.

Layout and prepaint compute the style without a hitbox, the region used to
track pointer interaction. Only base, focus, and active styles therefore
reach layout. Hover, group-hover, and drag-over styles apply in paint and
cannot change measured geometry.

A hover override is a partial style, not a full copy:
`.hover(|s| s.bg(color))` passes a fresh `StyleRefinement` to your closure.
`StyleRefinement` itself implements `Styled`, so you use the same methods.

## The Styled fluent API

`Styled` in [styled.rs](../../crates/ev-gui/src/styled.rs) has one required
method, `fn style(&mut self) -> &mut StyleRefinement`. Its builder methods
write fields and return `self`, letting you chain calls.

Most methods come from the `style_methods!` table inside the trait. Each row
lists the fields it sets, an optional setter that takes a value, and named
fixed values. This illustrative row shows the format:

```rust
[margin.left, margin.right] (mx: Length) { mx_1 = rems(0.25), mx_auto = auto() }
```

That row defines `mx(length)`, `mx_1()`, and `mx_auto()`. The table includes a
selected set of values; a method such as `gap_7` needs an entry before you can
call it. Use `gap(rems(1.75))` for that value without adding a method. Helpers
such as `flex_1`, `truncate`, `text_color`, and `shadow_md` are written out in
the trait.

`Div`, `Img`, `Svg`, `Canvas`, `List`, and `UniformList` implement `Styled` by
returning their stored refinement. `Stateful<E>`, the wrapper that `.id(...)`
returns, forwards to its inner element when `E: Styled`.

## From Style to layout

`Window::request_layout(style, children, cx)` in
[window.rs](../../crates/ev-gui/src/window.rs) passes the style, the window's
`rem_size()`, and `scale_factor()` to `LayoutEngine::request_layout` in
[layout_engine.rs](../../crates/ev-gui/src/layout_engine.rs). It creates a node
in the frame's layout tree. `LayoutId` is the engine's `NodeId`, a `u32` index
into that tree.

`fill_style` converts absolute lengths to device pixels. It multiplies rems
by the rem size to get logical pixels, then multiplies by the scale factor.
Fractions become percentages. The engine rounds in device space, so edges
land on whole physical pixels. It supports flex and block layout for nodes
with children, and leaf layout for nodes without children. Leaves take their
size from their style or a measure closure, as described in
[Measured leaves](#measured-leaves). The engine has no grid layout.

The tree is built during `request_layout`; nothing is solved yet. Solving
happens when `AnyElement::layout_as_root` in
[element.rs](../../crates/ev-gui/src/element.rs) calls
`Window::compute_layout(layout_id, available_space, cx)`. A root laid out again
in the same frame with different available space is solved again, and the
engine drops its cached subtree bounds.

The window root is laid out against the viewport size.
[Cached views](frames.md#view-caching), drag previews, tooltips, and the items
of `list` and `uniform_list` have their own layout roots. `AvailableSpace` is
`Definite`, a known size, or `MinContent` or `MaxContent`, indefinite space in
which the node sizes to its content. Under `MinContent` or `MaxContent`, text
without a fixed width does not wrap, as [Measured leaves](#measured-leaves)
explains.

`LayoutEngine::layout_bounds` reads the engine's parent-relative result,
divides by the scale factor, adds the parent's origin recursively, and
caches the absolute `Bounds<Pixels>`. `Window::layout_bounds` then adds the
current element offset, which is how scrolled children move. `Window::draw`
clears the layout engine after drawing the roots.

### Measured leaves

Text is a measured leaf: its size depends on the width layout offers.
`Window::request_measured_layout(style, measure)` stores the measure closure
in the layout engine, and the new node records that closure's index. During
`compute_layout`, the engine calls the closure with `known_dimensions` and
`available_space`, converted back to logical pixels, plus the window and
app. The closure returns a `Size<Pixels>`; [Layout engine](layout-engine.md)
explains the measurement mechanics.

`TextLayout::layout` in [text.rs](../../crates/ev-gui/src/elements/text.rs)
uses this mechanism. For `WhiteSpace::Normal`, its closure wraps at the known
width (one that its style or the parent's layout already fixes), or else at a
definite available width. Layout may call the closure several times in one
frame with different widths. [Text](text.md) explains shaping, wrapping,
truncation, and the caches that avoid repeated work.

## Colors

[color.rs](../../crates/ev-gui/src/color.rs) defines two color types:

- `Hsla { h, s, l, a }` holds hue, saturation, lightness, and alpha, each in
  `0.0..=1.0`, including hue (not degrees). Style fields such as `border_color`
  and text color use `Hsla`. Build it with `hsla(h, s, l, a)`, which clamps
  components; adjust it with `opacity(factor)`, `alpha(a)`, and `blend`.
- `Rgba { r, g, b, a }` holds red, green, blue, and alpha. Build it from hex
  with `rgb(0x1e1e1e)` or `rgba(0x1e1e1eff)`. It converts both ways with `Hsla`.

Backgrounds use `Fill`, which wraps a `Background`: a solid color from
`solid_background`, or a two-stop `linear_gradient(angle, from, to)`. The
angle is in degrees clockwise from the top. Build stops with
`linear_color_stop(color, percentage)`, where the percentage is in
`0.0..=1.0`. The `bg` method accepts anything that is `Into<Fill>`, including
`Hsla` and `Rgba`.

## A flex layout example

This illustrative `Render` implementation builds a two-pane view. Every
builder method exists on `Styled` or `ParentElement`; the surrounding view
and window setup follows [Elements](elements.md).

```rust
use ev_gui::{prelude::*, div, px, rgb, Context, SharedString, Window};

struct Inbox { titles: Vec<SharedString> }

impl Render for Inbox {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex() // the default is block; opt in to flex
            .size_full()
            .child(
                div().flex().flex_col().w(px(240.)).flex_none()
                    .border_r_1().border_color(rgb(0xdddddd))
                    .children(self.titles.iter().map(|title| {
                        div().px_3().py_1().truncate().child(title.clone())
                    })),
            )
            .child(
                div().flex().flex_col().flex_1().min_w_0()
                    .child(
                        div().flex().items_center().justify_between().h(px(36.)).px_3()
                            .child("Inbox")
                            .child(div().text_sm().text_color(rgb(0x888888)).child("3 unread")),
                    )
                    .child(div().flex_1().overflow_hidden().p_4().child("Select a message")),
            )
    }
}
```

The root is a flex row filling its parent. The sidebar has a fixed width and
`flex_none`, so it neither grows nor shrinks. The main pane takes the rest
with `flex_1` (grow 1, shrink 1, basis 0). Its header centers items vertically
and pushes them to both ends; the body fills the remaining height.

## Pitfalls and invariants

- `div()` uses block layout until you call `.flex()`. Calling `flex_col` alone
  does not make a flex container.
- By default, a flex item with visible overflow has a content-based automatic
  minimum size, so a `flex_1` child cannot shrink below its content. Add
  `min_w_0` or `min_h_0`, or set hidden or scroll overflow, which makes that
  automatic minimum zero. The rule is implemented in
  [flex.rs](../../crates/ev-gui-layout/src/flex.rs).
- Call `.hover(...)` once per element and set every change in that closure.
  A second call panics in debug builds and replaces the first style in
  release builds.
- `Style.text` is not marked `#[refineable]`, so `StyleRefinement.text` is a
  whole `Option<TextStyleRefinement>`. A hover override that sets `text_color`
  replaces the element's own text refinement, dropping its `text_sm`, for
  example. Repeat the text properties you need in the override.
- `Svg` paints only when its own style has a `text_color`; inherited text
  color does not apply. The check is in
  [svg.rs](../../crates/ev-gui/src/elements/svg.rs).
