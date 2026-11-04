use crate::{
    AbsoluteLength, AlignItems, BoxShadow, CursorStyle, DefiniteLength, Display, Fill,
    FlexDirection, FlexWrap, FontWeight, Hsla, JustifyContent, Length, Overflow, Position,
    SharedString, StyleRefinement, TextAlign, TextOverflow, TextStyleRefinement, UnderlineStyle,
    Visibility, WhiteSpace, auto, hsla, point, px, relative, rems,
};

const ELLIPSIS: SharedString = SharedString::new_static("…");

// each row sets its fields to one value. add a row when a new value is first wanted.
macro_rules! style_methods {
    ($($fields:tt $(($setter:ident: $ty:ident))? { $($name:ident = $value:expr),* $(,)? })*) => {
        $(
            $(
                #[doc = concat!("Sets `", stringify!($fields), "`.")]
                fn $setter(mut self, value: impl Clone + Into<$ty>) -> Self {
                    style_methods!(@set self.style(), $fields, value.clone());
                    self
                }
            )?
            $(
                #[doc = concat!("Sets `", stringify!($fields), "` to `", stringify!($value), "`.")]
                fn $name(mut self) -> Self {
                    style_methods!(@set self.style(), $fields, $value);
                    self
                }
            )*
        )*
    };
    (@set $style:expr, [$($($field:ident).+),+], $value:expr) => {
        let style = $style;
        $(style.$($field).+ = Some($value.into());)+
    };
}

/// A trait for elements that can be styled.
/// Use this to opt-in to a utility CSS-like styling API.
pub trait Styled: Sized {
    /// Returns a reference to the style memory of this element.
    fn style(&mut self) -> &mut StyleRefinement;

    style_methods! {
        [margin.top] (mt: Length) {
            mt_1 = rems(0.25), mt_1p5 = rems(0.375), mt_2 = rems(0.5), mt_3 = rems(0.75),
            mt_4 = rems(1.), mt_5 = rems(1.25),
        }
        [margin.bottom] {
            mb_1 = rems(0.25), mb_1p5 = rems(0.375), mb_2 = rems(0.5), mb_3 = rems(0.75),
        }
        [margin.top, margin.bottom] { my_1 = rems(0.25), my_1p5 = rems(0.375) }
        [margin.left, margin.right] (mx: Length) {
            mx_0 = px(0.), mx_1 = rems(0.25), mx_1p5 = rems(0.375), mx_2 = rems(0.5),
            mx_3 = rems(0.75), mx_auto = auto(),
        }
        [margin.left] (ml: Length) {
            ml_0p5 = rems(0.125), ml_1 = rems(0.25), ml_1p5 = rems(0.375), ml_2 = rems(0.5),
            ml_3 = rems(0.75), ml_4 = rems(1.), ml_auto = auto(),
        }
        [margin.right] (mr: Length) {
            mr_1 = rems(0.25), mr_1p5 = rems(0.375), mr_2 = rems(0.5), mr_auto = auto(),
        }
        [padding.top, padding.bottom, padding.left, padding.right] (p: DefiniteLength) {
            p_0 = px(0.), p_1 = rems(0.25), p_2 = rems(0.5), p_3 = rems(0.75), p_4 = rems(1.),
            p_6 = rems(1.5), p_8 = rems(2.0),
        }
        [padding.top] (pt: DefiniteLength) {
            pt_0p5 = rems(0.125), pt_1 = rems(0.25), pt_1p5 = rems(0.375), pt_2 = rems(0.5),
            pt_3 = rems(0.75), pt_4 = rems(1.), pt_5 = rems(1.25), pt_8 = rems(2.0),
        }
        [padding.bottom] (pb: DefiniteLength) {
            pb_0p5 = rems(0.125), pb_1 = rems(0.25), pb_1p5 = rems(0.375), pb_2 = rems(0.5),
            pb_3 = rems(0.75), pb_4 = rems(1.), pb_8 = rems(2.0), pb_12 = rems(3.),
        }
        [padding.left, padding.right] (px: DefiniteLength) {
            px_0 = px(0.), px_1 = rems(0.25), px_1p5 = rems(0.375), px_2 = rems(0.5),
            px_2p5 = rems(0.625), px_3 = rems(0.75), px_3p5 = rems(0.875), px_4 = rems(1.),
            px_5 = rems(1.25), px_6 = rems(1.5), px_8 = rems(2.0),
        }
        [padding.top, padding.bottom] (py: DefiniteLength) {
            py_0 = px(0.), py_0p5 = rems(0.125), py_1 = rems(0.25), py_1p5 = rems(0.375),
            py_2 = rems(0.5), py_2p5 = rems(0.625), py_3 = rems(0.75), py_4 = rems(1.),
            py_6 = rems(1.5), py_8 = rems(2.0), py_10 = rems(2.5),
        }
        [padding.left] (pl: DefiniteLength) {
            pl_1 = rems(0.25), pl_2 = rems(0.5), pl_3 = rems(0.75), pl_4 = rems(1.),
        }
        [padding.right] (pr: DefiniteLength) {
            pr_2 = rems(0.5), pr_3 = rems(0.75), pr_4 = rems(1.), pr_6 = rems(1.5),
        }
        [inset.top, inset.right, inset.bottom, inset.left] { inset_0 = px(0.) }
        [inset.top] (top: Length) { top_0 = px(0.) }
        [inset.bottom] (bottom: Length) {
            bottom_0 = px(0.), bottom_3 = rems(0.75), bottom_auto = auto(),
        }
        [inset.left] (left: Length) { left_0 = px(0.) }
        [inset.right] (right: Length) { right_0 = px(0.) }
        [size.width] (w: Length) { w_full = relative(1.) }
        [size.height] (h: Length) { h_4 = rems(1.), h_full = relative(1.) }
        [size.width, size.height] (size: Length) {
            size_0 = px(0.), size_2 = rems(0.5), size_full = relative(1.),
        }
        [min_size.width] (min_w: Length) { min_w_0 = px(0.) }
        [min_size.height] (min_h: Length) { min_h_0 = px(0.) }
        [max_size.width] (max_w: Length) { max_w_full = relative(1.) }
        [max_size.height] (max_h: Length) { max_h_full = relative(1.) }
        [gap.width, gap.height] (gap: DefiniteLength) {
            gap_0p5 = rems(0.125), gap_1 = rems(0.25), gap_1p5 = rems(0.375), gap_2 = rems(0.5),
            gap_2p5 = rems(0.625), gap_3 = rems(0.75), gap_4 = rems(1.), gap_5 = rems(1.25),
            gap_6 = rems(1.5), gap_8 = rems(2.0),
        }
        [gap.width] { gap_x_1p5 = rems(0.375), gap_x_3 = rems(0.75) }
        [gap.height] { gap_y_2 = rems(0.5) }
        [corner_radii.top_left, corner_radii.top_right, corner_radii.bottom_right, corner_radii.bottom_left] (rounded: AbsoluteLength) {
            rounded_sm = rems(0.25), rounded_md = rems(0.375), rounded_lg = rems(0.5),
            rounded_xl = rems(0.75), rounded_full = px(9999.),
        }
        [corner_radii.bottom_left, corner_radii.bottom_right] (rounded_b: AbsoluteLength) {}
        [border_widths.top, border_widths.right, border_widths.bottom, border_widths.left] {
            border_0 = px(0.), border_1 = px(1.),
        }
        [border_widths.top] { border_t_1 = px(1.) }
        [border_widths.bottom] { border_b_1 = px(1.) }
        [border_widths.right] { border_r_1 = px(1.) }
        [border_widths.left] { border_l_1 = px(1.), border_l_2 = px(2.) }
        [border_widths.top, border_widths.bottom] { border_y_1 = px(1.) }
        [display] { flex = Display::Flex }
        [flex_direction] { flex_col = FlexDirection::Column }
        [flex_wrap] { flex_wrap = FlexWrap::Wrap }
        [flex_grow] { flex_grow = 1_f32 }
        [flex_shrink] { flex_shrink = 1_f32, flex_shrink_0 = 0_f32 }
        [align_items] {
            items_start = AlignItems::FlexStart, items_end = AlignItems::FlexEnd,
            items_center = AlignItems::Center, items_baseline = AlignItems::Baseline,
        }
        [justify_content] {
            justify_end = JustifyContent::End, justify_center = JustifyContent::Center,
            justify_between = JustifyContent::SpaceBetween,
        }
        [visibility] { visible = Visibility::Visible, invisible = Visibility::Hidden }
        [position] { relative = Position::Relative, absolute = Position::Absolute }
        [overflow.x, overflow.y] { overflow_hidden = Overflow::Hidden }
        [mouse_cursor] (cursor: CursorStyle) {
            cursor_default = CursorStyle::Arrow, cursor_pointer = CursorStyle::PointingHand,
            cursor_text = CursorStyle::IBeam, cursor_crosshair = CursorStyle::Crosshair,
            cursor_col_resize = CursorStyle::ResizeColumn,
            cursor_row_resize = CursorStyle::ResizeRow,
        }
    }

    /// Sets the box shadow of the element.
    fn shadow(mut self, shadows: Vec<BoxShadow>) -> Self {
        self.style().box_shadow = Some(shadows);
        self
    }

    /// Sets the box shadow of the element to a medium preset.
    fn shadow_md(mut self) -> Self {
        self.style().box_shadow = Some(vec![
            BoxShadow {
                color: hsla(0., 0., 0., 0.1),
                offset: point(px(0.), px(4.)),
                blur_radius: px(6.),
                spread_radius: px(-1.),
            },
            BoxShadow {
                color: hsla(0., 0., 0., 0.1),
                offset: point(px(0.), px(2.)),
                blur_radius: px(4.),
                spread_radius: px(-2.),
            },
        ]);
        self
    }

    /// Sets the box shadow of the element to a large preset.
    fn shadow_lg(mut self) -> Self {
        self.style().box_shadow = Some(vec![
            BoxShadow {
                color: hsla(0., 0., 0., 0.1),
                offset: point(px(0.), px(10.)),
                blur_radius: px(15.),
                spread_radius: px(-3.),
            },
            BoxShadow {
                color: hsla(0., 0., 0., 0.1),
                offset: point(px(0.), px(4.)),
                blur_radius: px(6.),
                spread_radius: px(-4.),
            },
        ]);
        self
    }

    /// Sets the border color of the element.
    fn border_color<C>(mut self, border_color: C) -> Self
    where
        C: Into<Hsla>,
    {
        self.style().border_color = Some(border_color.into());
        self
    }

    /// Sets the whitespace of the element to `normal`.
    /// [Docs](https://tailwindcss.com/docs/whitespace#normal)
    fn whitespace_normal(mut self) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .white_space = Some(WhiteSpace::Normal);
        self
    }

    /// Sets the whitespace of the element to `nowrap`.
    /// [Docs](https://tailwindcss.com/docs/whitespace#nowrap)
    fn whitespace_nowrap(mut self) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .white_space = Some(WhiteSpace::Nowrap);
        self
    }

    /// Sets the truncate overflowing text with an ellipsis (…) if needed.
    /// [Docs](https://tailwindcss.com/docs/text-overflow#ellipsis)
    fn text_ellipsis(mut self) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .text_overflow = Some(TextOverflow::Truncate(ELLIPSIS));
        self
    }

    /// Set the text alignment of the element.
    fn text_align(mut self, align: TextAlign) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .text_align = Some(align);
        self
    }

    /// Sets the text alignment to center
    fn text_center(mut self) -> Self {
        self.text_align(TextAlign::Center)
    }

    /// Sets the text alignment to right
    fn text_right(mut self) -> Self {
        self.text_align(TextAlign::Right)
    }

    /// Sets the truncate to prevent text from wrapping and truncate overflowing text with an ellipsis (…) if needed.
    /// [Docs](https://tailwindcss.com/docs/text-overflow#truncate)
    fn truncate(mut self) -> Self {
        self.overflow_hidden().whitespace_nowrap().text_ellipsis()
    }

    /// Sets number of lines to show before truncating the text.
    /// [Docs](https://tailwindcss.com/docs/line-clamp)
    fn line_clamp(mut self, lines: usize) -> Self {
        let mut text_style = self.text_style().get_or_insert_with(Default::default);
        text_style.line_clamp = Some(lines);
        self.overflow_hidden()
    }

    /// Sets the element to allow a flex item to grow and shrink as needed, ignoring its initial size.
    /// [Docs](https://tailwindcss.com/docs/flex#flex-1)
    fn flex_1(mut self) -> Self {
        self.style().flex_grow = Some(1.);
        self.style().flex_shrink = Some(1.);
        self.style().flex_basis = Some(relative(0.).into());
        self
    }

    /// Sets the element to allow a flex item to grow and shrink, taking into account its initial size.
    /// [Docs](https://tailwindcss.com/docs/flex#auto)
    fn flex_auto(mut self) -> Self {
        self.style().flex_grow = Some(1.);
        self.style().flex_shrink = Some(1.);
        self.style().flex_basis = Some(Length::Auto);
        self
    }

    /// Sets the element to prevent a flex item from growing or shrinking.
    /// [Docs](https://tailwindcss.com/docs/flex#none)
    fn flex_none(mut self) -> Self {
        self.style().flex_grow = Some(0.);
        self.style().flex_shrink = Some(0.);
        self
    }

    /// Sets the background color of the element.
    fn bg<F>(mut self, fill: F) -> Self
    where
        F: Into<Fill>,
        Self: Sized,
    {
        self.style().background = Some(fill.into());
        self
    }

    /// Returns a mutable reference to the text style that has been configured on this element.
    fn text_style(&mut self) -> &mut Option<TextStyleRefinement> {
        let style: &mut StyleRefinement = self.style();
        &mut style.text
    }

    /// Sets the text color of this element.
    ///
    /// This value cascades to its child elements.
    fn text_color(mut self, color: impl Into<Hsla>) -> Self {
        self.text_style().get_or_insert_with(Default::default).color = Some(color.into());
        self
    }

    /// Sets the font weight of this element
    ///
    /// This value cascades to its child elements.
    fn font_weight(mut self, weight: FontWeight) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .font_weight = Some(weight);
        self
    }

    /// Sets the text size of this element.
    ///
    /// This value cascades to its child elements.
    fn text_size(mut self, size: impl Into<AbsoluteLength>) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .font_size = Some(size.into());
        self
    }

    /// Sets the text size to 'extra small'.
    /// [Docs](https://tailwindcss.com/docs/font-size#setting-the-font-size)
    fn text_xs(mut self) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .font_size = Some(rems(0.75).into());
        self
    }

    /// Sets the text size to 'small'.
    /// [Docs](https://tailwindcss.com/docs/font-size#setting-the-font-size)
    fn text_sm(mut self) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .font_size = Some(rems(0.875).into());
        self
    }

    /// Sets the text size to 'base'.
    /// [Docs](https://tailwindcss.com/docs/font-size#setting-the-font-size)
    fn text_base(mut self) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .font_size = Some(rems(1.0).into());
        self
    }

    /// Sets the text size to 'large'.
    /// [Docs](https://tailwindcss.com/docs/font-size#setting-the-font-size)
    fn text_lg(mut self) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .font_size = Some(rems(1.125).into());
        self
    }

    /// Sets the text size to 'extra large'.
    /// [Docs](https://tailwindcss.com/docs/font-size#setting-the-font-size)
    fn text_xl(mut self) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .font_size = Some(rems(1.25).into());
        self
    }

    /// Sets the text size to 'extra extra large'.
    /// [Docs](https://tailwindcss.com/docs/font-size#setting-the-font-size)
    fn text_2xl(mut self) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .font_size = Some(rems(1.5).into());
        self
    }

    /// Sets the text decoration to underline.
    /// [Docs](https://tailwindcss.com/docs/text-decoration-line#underling-text)
    fn underline(mut self) -> Self {
        let style = self.text_style().get_or_insert_with(Default::default);
        style.underline = Some(UnderlineStyle {
            thickness: px(1.),
            ..Default::default()
        });
        self
    }

    /// Sets the font family of this element and its children.
    fn font_family(mut self, family_name: impl Into<SharedString>) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .font_family = Some(family_name.into());
        self
    }

    /// Sets the line height of this element and its children.
    fn line_height(mut self, line_height: impl Into<DefiniteLength>) -> Self {
        self.text_style()
            .get_or_insert_with(Default::default)
            .line_height = Some(line_height.into());
        self
    }

    /// Sets the opacity of this element and its children.
    fn opacity(mut self, opacity: f32) -> Self {
        self.style().opacity = Some(opacity);
        self
    }
}
