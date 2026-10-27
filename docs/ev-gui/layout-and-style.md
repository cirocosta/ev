# Layout and style

This page explains how a chain like `div().flex().p_2().bg(color)` becomes a
rectangle on screen. You will learn what `Style` holds, where the fluent
methods come from, why styles are built from refinements, how ev-gui feeds
taffy and reads bounds back, and which units and colors you work with.

ev-gui borrows the web's model on purpose. Flexbox, block and grid layout come
from [taffy](https://github.com/DioxusLabs/taffy), and the builder methods
follow Tailwind names, so `px_3` means horizontal padding of `0.75rem`. If you
know CSS, most of your intuition carries over; the differences are listed
under [pitfalls](#pitfalls).

## The pipeline

```mermaid
flowchart LR
    A["Styled methods"] --> B["StyleRefinement"]
    B --> C["compute style: default, base, focus, hover, active"]
    C --> D["Style"]
    D --> E["to_taffy with rem size and scale factor"]
    E --> F["taffy node, LayoutId"]
    F --> G["compute_layout at the root"]
    G --> H["layout_bounds: unscale, add parent origin and offset"]
    H --> I["Bounds of Pixels in prepaint and paint"]
```

Styling and refinement happen when an element builds its style; taffy runs
once per layout root; bounds are read back in prepaint and passed to paint.
See [elements.md](elements.md) for the prepaint and paint phases and for
`ContentMask`.

## Style: the resolved description

`Style` in [style.rs](../../crates/ev-gui/src/style.rs) is a plain struct
with one field per CSS-like property:

| Group | Fields |
| --- | --- |
| Box model | `display`, `visibility`, `position`, `inset`, `size`, `min_size`, `max_size`, `aspect_ratio`, `margin`, `padding`, `border_widths` |
| Flex and grid | `flex_direction`, `flex_wrap`, `flex_basis`, `flex_grow`, `flex_shrink`, `align_items`, `align_self`, `align_content`, `justify_content`, `gap`, `grid_cols`, `grid_rows`, `grid_location` |
| Overflow | `overflow`, `scrollbar_width`, `allow_concurrent_scroll`, `restrict_scroll_to_axis` |
| Paint | `background`, `border_color`, `border_style`, `corner_radii`, `box_shadow`, `opacity`, `mouse_cursor` |
| Text | `text`, a `TextStyleRefinement` that cascades to children |

Layout fields go to taffy. Paint fields are used by `Style::paint`, which draws
shadows, the background quad, then calls back for the children, then draws the
border. `Style::overflow_mask` turns non-visible overflow into a
`ContentMask` that clips the children.

`Style::default()` gives `display: Display::Block`, `position: Relative`,
`flex_direction: Row`, `flex_shrink: 1.0`, `flex_grow: 0.0`, auto sizes and
zero spacing.

Text style cascades through the window instead of through layout. A `Div`
pushes its `text` refinement with `Window::with_text_style` while it lays out,
prepaints and paints its children, and `Window::text_style()` folds the whole
stack over `TextStyle::default()` (font `.SystemUIFont`, size `rems(1.)`,
line height `phi()`, black). That is why `text_color` on a parent colors
every text descendant. `phi()` is `relative(1.618)`: a line height of
about 1.618 times the font size, the golden ratio.

## Refinements: partial styles

An element does not store a `Style`; it stores a `StyleRefinement`, the same
struct with every field optional. `#[derive(Refineable)]` from
[derive_refineable.rs](../../crates/ev-gui-derive-refineable/src/derive_refineable.rs)
generates it. The trait in
[refineable.rs](../../crates/ev-gui-refineable/src/refineable.rs) is:

- `refine(&mut self, &Self::Refinement)` overwrites only the fields the
  refinement sets.
- `refined(self, refinement)` is the by-value form.
- `is_superset_of` and `subtract` compare a value with a refinement.

The derive wraps each field by kind. A plain field `T` becomes `Option<T>`; an
`Option<T>` field stays `Option<T>`; a field marked `#[refineable]` becomes its
own refinement type, so `size: Size<Length>` becomes a `SizeRefinement<Length>`
and `.w(..)` can set the width without touching the height. `Point`, `Size`,
`Bounds`, `Edges` and `Corners` in
[geometry.rs](../../crates/ev-gui/src/geometry.rs) derive `Refineable` for that.

Refinements exist because one element has several style layers. `Interactivity`
in [div.rs](../../crates/ev-gui/src/elements/div.rs) holds `base_style` plus
optional `focus_style`, `in_focus_style`, `hover_style`, `group_hover_style`,
`active_style` and `group_active_style`; drag-over styles live in its
optional `handlers`.
`compute_style_internal` starts from `Style::default()` and applies them in
order, later layers winning:

1. `base_style`, always.
2. `in_focus_style` if this element is inside the focused element (or is
   it), then `focus_style` if it is focused.
3. `group_hover_style` if its group is hovered, then `hover_style` if this
   element is hovered, both only while no drag is active.
4. Drag-over styles for the dragged value's type, if the drop is allowed.
5. `group_active_style`, then `active_style`, while pressed.

A hover override is therefore a small diff, not a full copy:
`.hover(|s| s.bg(color))` passes a fresh `StyleRefinement` to your
closure, and because `StyleRefinement` itself implements `Styled`, you use
the same methods.

## The Styled fluent API

`Styled` in [styled.rs](../../crates/ev-gui/src/styled.rs) has one required
method, `fn style(&mut self) -> &mut StyleRefinement`; every other method
writes a field and returns `self`. Hand-written methods cover display (`flex`,
`block`, `grid`, `hidden`), flex (`flex_col`, `flex_1`, `flex_none`,
`flex_shrink_0`, `items_center`, `justify_between`), text (`text_color`,
`text_size`, `text_sm`, `font_weight`, `truncate`, `line_clamp`), `bg`,
`opacity` and grid placement.

The repetitive methods are generated by proc macros in
[styles.rs](../../crates/ev-gui-macros/src/styles.rs), invoked inside the
trait body (`gpui_macros::style_helpers!()` and friends):

| Macro | Generates |
| --- | --- |
| `style_helpers!` | `w`, `h`, `size`, `min_w`, `min_h`, `max_w`, `max_h`, `gap`, `gap_x`, `gap_y`; `rounded*` corners |
| `margin_style_methods!` | `m`, `mt`, `mb`, `my`, `mx`, `ml`, `mr` |
| `padding_style_methods!` | `p`, `pt`, `pb`, `px`, `py`, `pl`, `pr` |
| `position_style_methods!` | `relative`, `absolute`, `inset`, `top`, `bottom`, `left`, `right` |
| `border_style_methods!` | `border_color`, `border`, `border_t`, `border_x` and other sides |
| others | `overflow_hidden` and friends, `cursor_*`, `visible`/`invisible`, `shadow_*` |

Each box prefix gets a custom setter, such as `w(length)`, plus fixed suffixes:
`_0`, `_px` (1px), a rem scale where `_1` is `rems(0.25)` and `_4` is
`rems(1.)`, fractions such as `_1_2` (`relative(0.5)`), `_full`
(`relative(1.)`), `_auto` where auto is allowed, and `_neg_` variants. Border
suffixes are pixel widths (`border_1` is 1px); `rounded_md` and friends are
rem radii. `styled.rs` re-exports the `*_style_methods!` macros, so another
type can generate those methods with `{visibility: pub}`; `style_helpers!`
is `#[doc(hidden)]`, ignores its input and always uses inherited
visibility. In debug builds the trait also carries
`derive_inspector_reflection`, which lets the inspector list these methods.

`Div`, `Stateful<Div>`, `Img`, `Svg`, `Canvas` and `Surface` all implement
`Styled` by returning their stored refinement.

## From Style to layout

`Window::request_layout(style, children, cx)` in
[window.rs](../../crates/ev-gui/src/window.rs) passes the style, the window's
`rem_size()` and `scale_factor()` to `LayoutEngine::request_layout` in
[layout_engine.rs](../../crates/ev-gui/src/layout_engine.rs). That fills a
node of ev's own layout engine, [ev-gui-layout](../ev-gui-layout/README.md),
a port of taffy 0.9's flexbox, block and leaf algorithms that keeps the
frame's nodes in flat arrays. `LayoutId` is that engine's `NodeId`, a `u32`
index into the frame's tree.

`fill_style` resolves every length to device pixels: rems are multiplied by
the rem size, and everything by the scale factor. Fractions become percents.
The engine rounds in device space, so edges land on whole physical pixels.
There is no grid layout.

The tree is built during `request_layout`, and nothing is solved yet. Solving
happens once per layout root when `AnyElement::layout_as_root` calls
`Window::compute_layout(layout_id, available_space, cx)`. The window root is
laid out against the viewport size; cached views, window prompts, drag
previews, tooltips, and the items of `list` and `uniform_list` are laid out
as their own roots. `AvailableSpace` is `Definite`, `MinContent` or
`MaxContent`.

`layout_bounds(layout_id)` reads the engine's parent-relative result, divides by the
scale factor, adds the parent's origin recursively, and caches the absolute
`Bounds<Pixels>`. `Window::layout_bounds` then adds the current element offset,
which is how scrolled children move. The engine is cleared at the end of every
`Window::draw`.

### Measured leaves

Some leaves cannot know their size up front. Text width depends on wrapping,
which depends on the width layout offers. `Window::request_measured_layout(style,
measure)` stores a closure in the node; during `compute_layout` the engine calls it
with `known_dimensions` and `available_space`, converted back to logical
pixels, and the closure returns a `Size<Pixels>`.

`TextLayout::layout` in [text.rs](../../crates/ev-gui/src/elements/text.rs)
uses this. Its closure picks a wrap width from the known width or a definite
available width (only for `WhiteSpace::Normal`), shapes the text once, and
answers later probes from the shaped lines; layout may probe several widths in
one frame. See [text.md](text.md) for shaping and wrapping.

## Units and geometry

All in [geometry.rs](../../crates/ev-gui/src/geometry.rs):

| Type | Meaning | Make it with |
| --- | --- | --- |
| `Pixels` | Logical pixels, `f32`; what layout and elements use | `px(10.)` |
| `Rems` | Multiples of the window's rem size (16px by default) | `rems(1.5)` |
| `ScaledPixels` | Logical times scale factor, `f32`; scene primitives use it | `pixels.scale(factor)` |
| `DevicePixels` | Whole physical pixels, `i32`; atlas tiles and textures | `bounds.to_device_pixels(factor)` |
| `AbsoluteLength` | `Pixels` or `Rems` | `From` either |
| `DefiniteLength` | `Absolute(..)` or `Fraction(f32)` of the parent | `relative(0.5)` |
| `Length` | `Definite(..)` or `Auto` | `auto()`, `From` the above |

Style fields use the narrowest type that makes sense: `padding` is
`DefiniteLength` (no auto), `border_widths` is `AbsoluteLength` (no
percentages), `size` and `margin` are `Length`. `Window::set_rem_size` and
`with_rem_size` change the rem, which scales every rem-based length.

The containers are generic: `Point<T>` (`point(x, y)`), `Size<T>`
(`size(w, h)`), `Bounds<T>` (origin plus size, with `contains`, `intersect`,
`union`, `center`, `inset`, `dilate`), `Edges<T>` for four sides and
`Corners<T>` for four corners. The inner `f32` of `Pixels` is crate-private;
convert out with `f32::from(pixels)`.

## Colors

[color.rs](../../crates/ev-gui/src/color.rs) has two color types:

- `Hsla { h, s, l, a }` with every component in `0.0..=1.0`, hue included
  (not degrees). Style fields such as `border_color` and text color are
  `Hsla`. Build with `hsla(h, s, l, a)`, which clamps; adjust with
  `opacity(factor)`, `alpha(a)`, `blend` and `grayscale`.
- `Rgba { r, g, b, a }`, built from hex with `rgb(0x1e1e1e)` or
  `rgba(0x1e1e1eff)`, and convertible both ways with `Hsla`.

Backgrounds are a `Fill`, which wraps a `Background`: a solid color
(`solid_background`), a two-stop `linear_gradient(angle, from, to)` with
`linear_color_stop`, or `pattern_slash`. `bg` accepts anything that is
`Into<Fill>`, including `Hsla` and `Rgba`.

## A flex layout example

An illustrative two-pane view; every method exists on `Styled` or
`ParentElement`:

```rust
use gpui::{prelude::*, div, px, rgb, Context, SharedString, Window};

struct Inbox { titles: Vec<SharedString> }

impl Render for Inbox {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex() // Style::default() is block; opt in to flex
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
`flex_none`, so it never grows or shrinks. The main pane takes the rest with
`flex_1` (grow 1, shrink 1, basis 0). Its header is a row that centers items
vertically and pushes them to both ends; the body fills the remaining height.

## Pitfalls

- `div()` is `display: block` until you call `.flex()`; `flex_col` alone does
  not make a flex container.
- Flex items do not shrink below their content by default. Add `min_w_0` (or
  `min_h_0`) to a `flex_1` child whose content should truncate or scroll.
- `Style.text` is not marked `#[refineable]`, so `StyleRefinement.text` is a
  whole `Option<TextStyleRefinement>`. A `hover` that sets `text_color`
  replaces the element's own text refinement, dropping, say, its `text_sm`
  while hovered. Repeat the text properties you need in the override.
- `Svg` paints only when its own style has a `text_color`; the inherited text
  color does not apply.
