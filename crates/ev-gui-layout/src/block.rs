//! Block layout: children stacked top to bottom, margins collapsing.

use crate::geom::{AvailableSpace, MaybeMath, Point, Rect, Size};
use crate::style::{Dimension, Display, Position};
use crate::{Engine, LayoutInput, LayoutOutput, MarginSet, NodeId, RunMode, SizingMode};

pub(crate) struct BlockItem {
    node: NodeId,
    size: Size<Option<f32>>,
    min_size: Size<Option<f32>>,
    max_size: Size<Option<f32>>,
    position: Position,
    inset: Rect<Dimension>,
    margin: Rect<Dimension>,
    padding_border_sum: Size<f32>,
    static_position: Point<f32>,
    can_be_collapsed_through: bool,
}

pub(crate) fn compute(engine: &mut Engine, node: NodeId, inputs: LayoutInput) -> LayoutOutput {
    let LayoutInput {
        known_dimensions,
        parent_size,
        run_mode,
        ..
    } = inputs;
    let style = engine.style(node);
    let aspect_ratio = style.aspect_ratio;
    let padding = style.padding.resolve_or_zero(parent_size.width);
    let border = style.border.resolve_or_zero(parent_size.width);
    let padding_border_size = (padding + border).sum_axes();
    let min_size = style
        .min_size
        .resolve(parent_size)
        .apply_aspect_ratio(aspect_ratio);
    let max_size = style
        .max_size
        .resolve(parent_size)
        .apply_aspect_ratio(aspect_ratio);
    let clamped_style_size = if inputs.sizing_mode == SizingMode::InherentSize {
        style
            .size
            .resolve(parent_size)
            .apply_aspect_ratio(aspect_ratio)
            .clamp(min_size, max_size)
    } else {
        Size::NONE
    };
    let min_max_definite_size = Size {
        width: match (min_size.width, max_size.width) {
            (Some(min), Some(max)) if max <= min => Some(min),
            _ => None,
        },
        height: match (min_size.height, max_size.height) {
            (Some(min), Some(max)) if max <= min => Some(min),
            _ => None,
        },
    };
    let styled_based_known_dimensions = known_dimensions
        .or(min_max_definite_size)
        .or(clamped_style_size)
        .max_f32(padding_border_size);

    if run_mode == RunMode::ComputeSize
        && let Size {
            width: Some(width),
            height: Some(height),
        } = styled_based_known_dimensions
    {
        return LayoutOutput::from_outer_size(Size { width, height });
    }

    compute_inner(
        engine,
        node,
        LayoutInput {
            known_dimensions: styled_based_known_dimensions,
            ..inputs
        },
    )
}

fn compute_inner(engine: &mut Engine, node: NodeId, inputs: LayoutInput) -> LayoutOutput {
    let mut items = engine.tree.scratch.block_items.pop().unwrap_or_default();
    let output = layout_items(engine, node, inputs, &mut items);
    items.clear();
    engine.tree.scratch.block_items.push(items);
    output
}

fn layout_items(
    engine: &mut Engine,
    node: NodeId,
    inputs: LayoutInput,
    items: &mut Vec<BlockItem>,
) -> LayoutOutput {
    let LayoutInput {
        known_dimensions,
        parent_size,
        available_space,
        run_mode,
        margins_collapse,
        ..
    } = inputs;

    let style = *engine.style(node);
    let raw_padding = style.padding;
    let raw_border = style.border;
    let raw_margin = style.margin;
    let aspect_ratio = style.aspect_ratio;
    let padding = raw_padding.resolve_or_zero(parent_size.width);
    let border = raw_border.resolve_or_zero(parent_size.width);

    let padding_border = padding + border;
    let padding_border_size = padding_border.sum_axes();
    let content_box_inset = padding_border;
    let container_content_box_size = known_dimensions.sub_size(content_box_inset.sum_axes());

    let size = style
        .size
        .resolve(parent_size)
        .apply_aspect_ratio(aspect_ratio);
    let min_size = style
        .min_size
        .resolve(parent_size)
        .apply_aspect_ratio(aspect_ratio);
    let max_size = style
        .max_size
        .resolve(parent_size)
        .apply_aspect_ratio(aspect_ratio);

    let is_scroll =
        style.overflow.x.is_scroll_container() || style.overflow.y.is_scroll_container();
    let own_margins_collapse_with_children = (
        margins_collapse.0
            && !is_scroll
            && style.position == Position::Relative
            && padding.top == 0.
            && border.top == 0.,
        margins_collapse.1
            && !is_scroll
            && style.position == Position::Relative
            && padding.bottom == 0.
            && border.bottom == 0.
            && size.height.is_none(),
    );
    let has_styles_preventing_being_collapsed_through = style.display != Display::Block
        || is_scroll
        || style.position == Position::Absolute
        || padding.top > 0.
        || padding.bottom > 0.
        || border.top > 0.
        || border.bottom > 0.
        || matches!(size.height, Some(h) if h > 0.)
        || matches!(min_size.height, Some(h) if h > 0.);

    generate_item_list(engine, node, container_content_box_size, items);

    let container_outer_width = known_dimensions.width.unwrap_or_else(|| {
        let available_width = available_space.width.sub(content_box_inset.horizontal());
        let intrinsic_width =
            determine_content_based_container_width(engine, items, available_width)
                + content_box_inset.horizontal();
        intrinsic_width
            .clamp_opt(min_size.width, max_size.width)
            .max(padding_border_size.width)
    });

    if let (RunMode::ComputeSize, Some(container_outer_height)) =
        (run_mode, known_dimensions.height)
    {
        return LayoutOutput::from_outer_size(Size {
            width: container_outer_width,
            height: container_outer_height,
        });
    }

    let resolved_padding = raw_padding.resolve_or_zero(Some(container_outer_width));
    let resolved_border = raw_border.resolve_or_zero(Some(container_outer_width));
    let resolved_content_box_inset = resolved_padding + resolved_border;
    let (intrinsic_outer_height, first_child_top_margin_set, last_child_bottom_margin_set) =
        perform_final_layout_on_in_flow_children(
            engine,
            items,
            container_outer_width,
            content_box_inset,
            resolved_content_box_inset,
            own_margins_collapse_with_children,
        );
    let container_outer_height = known_dimensions
        .height
        .unwrap_or(intrinsic_outer_height.clamp_opt(min_size.height, max_size.height))
        .max(padding_border_size.height);
    let final_outer_size = Size {
        width: container_outer_width,
        height: container_outer_height,
    };

    if run_mode == RunMode::ComputeSize {
        return LayoutOutput::from_outer_size(final_outer_size);
    }

    let absolute_position_inset = resolved_border;
    let absolute_position_area = Size {
        width: final_outer_size.width - absolute_position_inset.horizontal(),
        height: final_outer_size.height - absolute_position_inset.vertical(),
    };
    let absolute_position_offset = Point {
        x: absolute_position_inset.left,
        y: absolute_position_inset.top,
    };
    perform_absolute_layout_on_absolute_children(
        engine,
        items,
        absolute_position_area,
        absolute_position_offset,
    );

    for order in 0..engine.child_count(node) {
        let child = engine.child(node, order);
        if engine.style(child).display == Display::None {
            engine.set_unrounded(child, Point::default(), Size::ZERO);
            engine.perform_child_layout(
                child,
                Size::NONE,
                Size::NONE,
                Size::MAX_CONTENT,
                SizingMode::InherentSize,
                (false, false),
            );
        }
    }

    let all_in_flow_children_can_be_collapsed_through = items
        .iter()
        .all(|item| item.position == Position::Absolute || item.can_be_collapsed_through);
    let can_be_collapsed_through = !has_styles_preventing_being_collapsed_through
        && all_in_flow_children_can_be_collapsed_through;

    LayoutOutput {
        size: final_outer_size,
        first_baseline: None,
        top_margin: if own_margins_collapse_with_children.0 {
            first_child_top_margin_set
        } else {
            MarginSet::from_margin(raw_margin.top.resolve_or_zero(parent_size.width))
        },
        bottom_margin: if own_margins_collapse_with_children.1 {
            last_child_bottom_margin_set
        } else {
            MarginSet::from_margin(raw_margin.bottom.resolve_or_zero(parent_size.width))
        },
        margins_can_collapse_through: can_be_collapsed_through,
    }
}

fn generate_item_list(
    engine: &Engine,
    node: NodeId,
    node_inner_size: Size<Option<f32>>,
    items: &mut Vec<BlockItem>,
) {
    let count = engine.child_count(node);
    items.reserve(count);
    for i in 0..count {
        let child = engine.child(node, i);
        let style = engine.style(child);
        if style.display == Display::None {
            continue;
        }
        let aspect_ratio = style.aspect_ratio;
        // a child's padding and border resolve per axis here, unlike margins.
        let padding = Rect {
            left: style.padding.left.resolve_or_zero(node_inner_size.width),
            right: style.padding.right.resolve_or_zero(node_inner_size.width),
            top: style.padding.top.resolve_or_zero(node_inner_size.height),
            bottom: style.padding.bottom.resolve_or_zero(node_inner_size.height),
        };
        let border = Rect {
            left: style.border.left.resolve_or_zero(node_inner_size.width),
            right: style.border.right.resolve_or_zero(node_inner_size.width),
            top: style.border.top.resolve_or_zero(node_inner_size.height),
            bottom: style.border.bottom.resolve_or_zero(node_inner_size.height),
        };
        items.push(BlockItem {
            node: child,
            size: style
                .size
                .resolve(node_inner_size)
                .apply_aspect_ratio(aspect_ratio),
            min_size: style
                .min_size
                .resolve(node_inner_size)
                .apply_aspect_ratio(aspect_ratio),
            max_size: style
                .max_size
                .resolve(node_inner_size)
                .apply_aspect_ratio(aspect_ratio),
            position: style.position,
            inset: style.inset,
            margin: style.margin,
            padding_border_sum: (padding + border).sum_axes(),
            static_position: Point::default(),
            can_be_collapsed_through: false,
        });
    }
}

fn determine_content_based_container_width(
    engine: &mut Engine,
    items: &[BlockItem],
    available_width: AvailableSpace,
) -> f32 {
    let available_space = Size {
        width: available_width,
        height: AvailableSpace::MinContent,
    };
    let mut max_child_width = 0.0_f32;
    for item in items
        .iter()
        .filter(|item| item.position != Position::Absolute)
    {
        let known_dimensions = item.size.clamp(item.min_size, item.max_size);
        let width = known_dimensions.width.unwrap_or_else(|| {
            let item_x_margin_sum = item
                .margin
                .resolve_or_zero(available_space.width.into_option())
                .horizontal();
            let output = engine.perform_child_layout(
                item.node,
                known_dimensions,
                Size::NONE,
                Size {
                    width: available_space.width.sub(item_x_margin_sum),
                    height: available_space.height,
                },
                SizingMode::InherentSize,
                (true, true),
            );
            output.size.width + item_x_margin_sum
        });
        let width = width.max(item.padding_border_sum.width);
        max_child_width = max_child_width.max(width);
    }
    max_child_width
}

fn perform_final_layout_on_in_flow_children(
    engine: &mut Engine,
    items: &mut [BlockItem],
    container_outer_width: f32,
    content_box_inset: Rect<f32>,
    resolved_content_box_inset: Rect<f32>,
    own_margins_collapse_with_children: (bool, bool),
) -> (f32, MarginSet, MarginSet) {
    let container_inner_width = container_outer_width - content_box_inset.horizontal();
    let parent_size = Size {
        width: Some(container_outer_width),
        height: None,
    };
    let available_space = Size {
        width: AvailableSpace::Definite(container_inner_width),
        height: AvailableSpace::MinContent,
    };

    let mut committed_y_offset = resolved_content_box_inset.top;
    let mut y_offset_for_absolute = resolved_content_box_inset.top;
    let mut first_child_top_margin_set = MarginSet::ZERO;
    let mut active_collapsible_margin_set = MarginSet::ZERO;
    let mut is_collapsing_with_first_margin_set = true;
    for item in items.iter_mut() {
        if item.position == Position::Absolute {
            item.static_position = Point {
                x: resolved_content_box_inset.left,
                y: y_offset_for_absolute,
            };
            continue;
        }
        let item_margin = item
            .margin
            .map(|margin| margin.resolve_to_option(container_outer_width));
        let item_non_auto_margin = item_margin.map(|m| m.unwrap_or(0.));
        let item_non_auto_x_margin_sum = item_non_auto_margin.horizontal();
        let known_dimensions = Size {
            width: Some(
                item.size
                    .width
                    .unwrap_or(container_inner_width - item_non_auto_x_margin_sum)
                    .clamp_opt(item.min_size.width, item.max_size.width),
            ),
            height: item.size.height,
        }
        .clamp(item.min_size, item.max_size);

        let item_layout = engine.perform_child_layout(
            item.node,
            known_dimensions,
            parent_size,
            Size {
                width: available_space.width.sub(item_non_auto_x_margin_sum),
                height: available_space.height,
            },
            SizingMode::InherentSize,
            (true, true),
        );
        let final_size = item_layout.size;

        let top_margin_set = item_layout
            .top_margin
            .collapse_with_margin(item_margin.top.unwrap_or(0.));
        let bottom_margin_set = item_layout
            .bottom_margin
            .collapse_with_margin(item_margin.bottom.unwrap_or(0.));

        let free_x_space =
            (container_inner_width - final_size.width - item_non_auto_x_margin_sum).max(0.);
        let x_axis_auto_margin_size = {
            let auto_margin_count =
                u8::from(item_margin.left.is_none()) + u8::from(item_margin.right.is_none());
            if auto_margin_count > 0 {
                free_x_space / f32::from(auto_margin_count)
            } else {
                0.
            }
        };
        let resolved_margin = Rect {
            left: item_margin.left.unwrap_or(x_axis_auto_margin_size),
            right: item_margin.right.unwrap_or(x_axis_auto_margin_size),
            top: top_margin_set.resolve(),
            bottom: bottom_margin_set.resolve(),
        };

        let inset_left = item.inset.left.resolve(Some(container_inner_width));
        let inset_right = item.inset.right.resolve(Some(container_inner_width));
        let inset_top = item.inset.top.resolve(Some(0.));
        let inset_bottom = item.inset.bottom.resolve(Some(0.));
        let inset_offset = Point {
            x: inset_left.or(inset_right.map(|x| -x)).unwrap_or(0.),
            y: inset_top.or(inset_bottom.map(|y| -y)).unwrap_or(0.),
        };

        let y_margin_offset =
            if is_collapsing_with_first_margin_set && own_margins_collapse_with_children.0 {
                0.
            } else {
                active_collapsible_margin_set
                    .collapse_with_margin(resolved_margin.top)
                    .resolve()
            };

        item.can_be_collapsed_through = item_layout.margins_can_collapse_through;
        item.static_position = Point {
            x: resolved_content_box_inset.left,
            y: committed_y_offset + active_collapsible_margin_set.resolve(),
        };
        let location = Point {
            x: resolved_content_box_inset.left + inset_offset.x + resolved_margin.left,
            y: committed_y_offset + inset_offset.y + y_margin_offset,
        };
        engine.set_unrounded(item.node, location, item_layout.size);

        if is_collapsing_with_first_margin_set {
            if item.can_be_collapsed_through {
                first_child_top_margin_set = first_child_top_margin_set
                    .collapse_with_set(top_margin_set)
                    .collapse_with_set(bottom_margin_set);
            } else {
                first_child_top_margin_set =
                    first_child_top_margin_set.collapse_with_set(top_margin_set);
                is_collapsing_with_first_margin_set = false;
            }
        }

        if item.can_be_collapsed_through {
            active_collapsible_margin_set = active_collapsible_margin_set
                .collapse_with_set(top_margin_set)
                .collapse_with_set(bottom_margin_set);
            y_offset_for_absolute = committed_y_offset + item_layout.size.height + y_margin_offset;
        } else {
            committed_y_offset += item_layout.size.height + y_margin_offset;
            active_collapsible_margin_set = bottom_margin_set;
            y_offset_for_absolute = committed_y_offset + active_collapsible_margin_set.resolve();
        }
    }

    let last_child_bottom_margin_set = active_collapsible_margin_set;
    let bottom_y_margin_offset = if own_margins_collapse_with_children.1 {
        0.
    } else {
        last_child_bottom_margin_set.resolve()
    };
    committed_y_offset += resolved_content_box_inset.bottom + bottom_y_margin_offset;
    let content_height = committed_y_offset.max(0.);
    (
        content_height,
        first_child_top_margin_set,
        last_child_bottom_margin_set,
    )
}

fn perform_absolute_layout_on_absolute_children(
    engine: &mut Engine,
    items: &[BlockItem],
    area_size: Size<f32>,
    area_offset: Point<f32>,
) {
    let area_width = area_size.width;
    let area_height = area_size.height;
    for item in items
        .iter()
        .filter(|item| item.position == Position::Absolute)
    {
        let style = *engine.style(item.node);
        let aspect_ratio = style.aspect_ratio;
        let margin = style
            .margin
            .map(|margin| margin.resolve_to_option(area_width));
        let padding = style.padding.resolve_or_zero(Some(area_width));
        let border = style.border.resolve_or_zero(Some(area_width));
        let padding_border_sum = (padding + border).sum_axes();

        let left = style.inset.left.resolve(Some(area_width));
        let right = style.inset.right.resolve(Some(area_width));
        let top = style.inset.top.resolve(Some(area_height));
        let bottom = style.inset.bottom.resolve(Some(area_height));

        let area = area_size.some();
        let style_size = style.size.resolve(area).apply_aspect_ratio(aspect_ratio);
        let min_size = style
            .min_size
            .resolve(area)
            .apply_aspect_ratio(aspect_ratio)
            .or(padding_border_sum.some())
            .max_f32(padding_border_sum);
        let max_size = style
            .max_size
            .resolve(area)
            .apply_aspect_ratio(aspect_ratio);
        let mut known_dimensions = style_size.clamp(min_size, max_size);

        if let (None, Some(left), Some(right)) = (known_dimensions.width, left, right) {
            let new_width_raw =
                area_width.sub_opt(margin.left).sub_opt(margin.right) - left - right;
            known_dimensions.width = Some(new_width_raw.max(0.));
            known_dimensions = known_dimensions
                .apply_aspect_ratio(aspect_ratio)
                .clamp(min_size, max_size);
        }
        if let (None, Some(top), Some(bottom)) = (known_dimensions.height, top, bottom) {
            let new_height_raw =
                area_height.sub_opt(margin.top).sub_opt(margin.bottom) - top - bottom;
            known_dimensions.height = Some(new_height_raw.max(0.));
            known_dimensions = known_dimensions
                .apply_aspect_ratio(aspect_ratio)
                .clamp(min_size, max_size);
        }

        let layout_output = engine.perform_child_layout(
            item.node,
            known_dimensions,
            area,
            Size {
                width: AvailableSpace::Definite(
                    area_width.clamp_opt(min_size.width, max_size.width),
                ),
                height: AvailableSpace::Definite(
                    area_height.clamp_opt(min_size.height, max_size.height),
                ),
            },
            SizingMode::ContentSize,
            (false, false),
        );
        let measured_size = layout_output.size;
        let final_size = known_dimensions
            .unwrap_or(measured_size)
            .some()
            .clamp(min_size, max_size);
        let final_size = Size {
            width: final_size.width.unwrap_or_default(),
            height: final_size.height.unwrap_or_default(),
        };

        let non_auto_margin = Rect {
            left: if left.is_some() {
                margin.left.unwrap_or(0.)
            } else {
                0.
            },
            right: if right.is_some() {
                margin.right.unwrap_or(0.)
            } else {
                0.
            },
            top: if top.is_some() {
                margin.top.unwrap_or(0.)
            } else {
                0.
            },
            // taffy reads the left margin here; kept so the boxes match.
            bottom: if bottom.is_some() {
                margin.left.unwrap_or(0.)
            } else {
                0.
            },
        };

        let auto_margin = {
            let space_x = right.map_or(final_size.width, |right| {
                area_size.width - right - left.unwrap_or(0.)
            });
            let space_y = bottom.map_or(final_size.height, |bottom| {
                area_size.height - bottom - top.unwrap_or(0.)
            });
            let free_width = space_x - final_size.width - non_auto_margin.horizontal();
            let free_height = space_y - final_size.height - non_auto_margin.vertical();
            let width = {
                let count = u8::from(margin.left.is_none()) + u8::from(margin.right.is_none());
                if count == 2
                    && (style_size.width.is_none() || style_size.width.unwrap() >= free_width)
                {
                    0.
                } else if count > 0 {
                    free_width / f32::from(count)
                } else {
                    0.
                }
            };
            let height = {
                let count = u8::from(margin.top.is_none()) + u8::from(margin.bottom.is_none());
                if count == 2
                    && (style_size.height.is_none() || style_size.height.unwrap() >= free_height)
                {
                    0.
                } else if count > 0 {
                    free_height / f32::from(count)
                } else {
                    0.
                }
            };
            Rect {
                left: margin.left.map_or(width, |_| 0.),
                right: margin.right.map_or(width, |_| 0.),
                top: margin.top.map_or(height, |_| 0.),
                bottom: margin.bottom.map_or(height, |_| 0.),
            }
        };

        let resolved_margin = Rect {
            left: margin.left.unwrap_or(auto_margin.left),
            right: margin.right.unwrap_or(auto_margin.right),
            top: margin.top.unwrap_or(auto_margin.top),
            bottom: margin.bottom.unwrap_or(auto_margin.bottom),
        };

        let location = Point {
            x: left
                .map(|left| left + resolved_margin.left)
                .or(right.map(|right| {
                    area_size.width - final_size.width - right - resolved_margin.right
                }))
                .map(|x| x + area_offset.x)
                .unwrap_or(item.static_position.x + resolved_margin.left),
            y: top
                .map(|top| top + resolved_margin.top)
                .or(bottom.map(|bottom| {
                    area_size.height - final_size.height - bottom - resolved_margin.bottom
                }))
                .map(|y| y + area_offset.y)
                .unwrap_or(item.static_position.y + resolved_margin.top),
        };
        engine.set_unrounded(item.node, location, final_size);
    }
}
