//! A node without children: its style, or what its measure function says.

use crate::geom::{AvailableSpace, MaybeMath, Size};
use crate::style::{Display, Position, Style};
use crate::{LayoutInput, LayoutOutput, MarginSet, RunMode, SizingMode};

pub(crate) fn compute(
    inputs: LayoutInput,
    style: &Style,
    measure: impl FnOnce(Size<Option<f32>>, Size<AvailableSpace>) -> Size<f32>,
) -> LayoutOutput {
    let LayoutInput {
        known_dimensions,
        parent_size,
        available_space,
        sizing_mode,
        run_mode,
        ..
    } = inputs;

    let margin = style.margin.resolve_or_zero(parent_size.width);
    let padding = style.padding.resolve_or_zero(parent_size.width);
    let border = style.border.resolve_or_zero(parent_size.width);
    let padding_border = padding + border;

    let (node_size, node_min_size, node_max_size, aspect_ratio) = match sizing_mode {
        SizingMode::ContentSize => (known_dimensions, Size::NONE, Size::NONE, None),
        SizingMode::InherentSize => {
            let aspect_ratio = style.aspect_ratio;
            let style_size = style
                .size
                .resolve(parent_size)
                .apply_aspect_ratio(aspect_ratio);
            let style_min_size = style
                .min_size
                .resolve(parent_size)
                .apply_aspect_ratio(aspect_ratio);
            let style_max_size = style.max_size.resolve(parent_size);
            (
                known_dimensions.or(style_size),
                style_min_size,
                style_max_size,
                aspect_ratio,
            )
        }
    };

    // ev reserves no scrollbar gutter, so the content box is inside the
    // padding and border alone.
    let content_box_inset = padding_border;

    let has_styles_preventing_being_collapsed_through = style.display != Display::Block
        || style.is_scroll_container()
        || style.position == Position::Absolute
        || padding.top > 0.
        || padding.bottom > 0.
        || border.top > 0.
        || border.bottom > 0.
        || matches!(node_size.height, Some(h) if h > 0.)
        || matches!(node_min_size.height, Some(h) if h > 0.);

    if run_mode == RunMode::ComputeSize
        && has_styles_preventing_being_collapsed_through
        && let Size {
            width: Some(width),
            height: Some(height),
        } = node_size
    {
        let pb = padding_border.sum_axes();
        let size = Size {
            width: width
                .clamp_opt(node_min_size.width, node_max_size.width)
                .max(pb.width),
            height: height
                .clamp_opt(node_min_size.height, node_max_size.height)
                .max(pb.height),
        };
        return LayoutOutput::from_outer_size(size);
    }

    let available_space = Size {
        width: known_dimensions
            .width
            .map_or(available_space.width, AvailableSpace::Definite)
            .sub(margin.horizontal())
            .maybe_set(known_dimensions.width)
            .maybe_set(node_size.width)
            .map_definite(|size| {
                size.clamp_opt(node_min_size.width, node_max_size.width)
                    - content_box_inset.horizontal()
            }),
        height: known_dimensions
            .height
            .map_or(available_space.height, AvailableSpace::Definite)
            .sub(margin.vertical())
            .maybe_set(known_dimensions.height)
            .maybe_set(node_size.height)
            .map_definite(|size| {
                size.clamp_opt(node_min_size.height, node_max_size.height)
                    - content_box_inset.vertical()
            }),
    };

    let measured_size = measure(
        match run_mode {
            RunMode::ComputeSize => known_dimensions,
            _ => Size::NONE,
        },
        available_space,
    );
    let inset = content_box_inset.sum_axes();
    let clamped_size = Size {
        width: known_dimensions
            .width
            .or(node_size.width)
            .unwrap_or(measured_size.width + inset.width)
            .clamp_opt(node_min_size.width, node_max_size.width),
        height: known_dimensions
            .height
            .or(node_size.height)
            .unwrap_or(measured_size.height + inset.height)
            .clamp_opt(node_min_size.height, node_max_size.height),
    };
    let size = Size {
        width: clamped_size.width,
        height: clamped_size
            .height
            .max(aspect_ratio.map_or(0., |ratio| clamped_size.width / ratio)),
    };
    let pb = padding_border.sum_axes();
    let size = Size {
        width: size.width.max(pb.width),
        height: size.height.max(pb.height),
    };

    LayoutOutput {
        size,
        first_baseline: None,
        top_margin: MarginSet::ZERO,
        bottom_margin: MarginSet::ZERO,
        margins_can_collapse_through: !has_styles_preventing_being_collapsed_through
            && size.height == 0.
            && measured_size.height == 0.,
    }
}
