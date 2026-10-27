//! Flexbox: the CSS flexible box algorithm, step by step as the spec
//! numbers them.

use crate::geom::{AvailableSpace, MaybeMath, Point, Rect, Size};
use crate::style::{
    AlignContent, AlignItems, AlignSelf, Display, FlexWrap, JustifyContent, Overflow, Position,
};
use crate::{Engine, LayoutInput, LayoutOutput, NodeId, RunMode, SizingMode};

pub(crate) struct FlexItem {
    node: NodeId,
    size: Size<Option<f32>>,
    min_size: Size<Option<f32>>,
    max_size: Size<Option<f32>>,
    align_self: AlignSelf,
    overflow: Point<Overflow>,
    flex_shrink: f32,
    flex_grow: f32,
    resolved_minimum_main_size: f32,
    inset: Rect<Option<f32>>,
    margin: Rect<f32>,
    margin_is_auto: Rect<bool>,
    padding: Rect<f32>,
    border: Rect<f32>,
    flex_basis: f32,
    inner_flex_basis: f32,
    violation: f32,
    frozen: bool,
    content_flex_fraction: f32,
    hypothetical_inner_size: Size<f32>,
    hypothetical_outer_size: Size<f32>,
    target_size: Size<f32>,
    outer_target_size: Size<f32>,
    baseline: f32,
    offset_main: f32,
    offset_cross: f32,
}

impl FlexItem {
    #[inline]
    fn is_scroll_container(&self) -> bool {
        self.overflow.x.is_scroll_container() | self.overflow.y.is_scroll_container()
    }
}

/// Items `start..end` of the container's items.
pub(crate) struct FlexLine {
    start: usize,
    end: usize,
    cross_size: f32,
    offset_cross: f32,
}

impl FlexLine {
    #[inline]
    fn len(&self) -> usize {
        self.end - self.start
    }
}

struct Constants {
    row: bool,
    is_column: bool,
    reverse: bool,
    is_wrap: bool,
    is_wrap_reverse: bool,
    min_size: Size<Option<f32>>,
    max_size: Size<Option<f32>>,
    margin: Rect<f32>,
    border: Rect<f32>,
    content_box_inset: Rect<f32>,
    gap: Size<f32>,
    align_items: AlignItems,
    align_content: AlignContent,
    justify_content: Option<JustifyContent>,
    node_outer_size: Size<Option<f32>>,
    node_inner_size: Size<Option<f32>>,
    container_size: Size<f32>,
    inner_container_size: Size<f32>,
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
    let padding_border_sum = padding.sum_axes() + border.sum_axes();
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
    let styled_based_known_dimensions = known_dimensions.or(min_max_definite_size
        .or(clamped_style_size)
        .max_f32(padding_border_sum));

    if run_mode == RunMode::ComputeSize
        && let Size {
            width: Some(width),
            height: Some(height),
        } = styled_based_known_dimensions
    {
        return LayoutOutput::from_outer_size(Size { width, height });
    }

    compute_preliminary(
        engine,
        node,
        LayoutInput {
            known_dimensions: styled_based_known_dimensions,
            ..inputs
        },
    )
}

fn compute_preliminary(engine: &mut Engine, node: NodeId, inputs: LayoutInput) -> LayoutOutput {
    let items = engine.tree.scratch.flex_items.pop().unwrap_or_default();
    let lines = engine.tree.scratch.flex_lines.pop().unwrap_or_default();
    let (output, mut items, mut lines) = layout_items(engine, node, inputs, items, lines);
    items.clear();
    lines.clear();
    engine.tree.scratch.flex_items.push(items);
    engine.tree.scratch.flex_lines.push(lines);
    output
}

fn layout_items(
    engine: &mut Engine,
    node: NodeId,
    inputs: LayoutInput,
    mut items: Vec<FlexItem>,
    mut lines: Vec<FlexLine>,
) -> (LayoutOutput, Vec<FlexItem>, Vec<FlexLine>) {
    let LayoutInput {
        known_dimensions,
        parent_size,
        available_space,
        run_mode,
        ..
    } = inputs;

    let mut constants = compute_constants(engine, node, known_dimensions, parent_size);
    generate_anonymous_flex_items(engine, node, &constants, &mut items);
    let available_space = determine_available_space(known_dimensions, available_space, &constants);
    determine_flex_base_size(engine, &constants, available_space, &mut items);
    collect_flex_lines(&constants, available_space, &items, &mut lines);

    let row = constants.row;
    if let Some(inner_main_size) = constants.node_inner_size.main(row) {
        let outer_main_size = inner_main_size + constants.content_box_inset.main_sum(row);
        constants
            .inner_container_size
            .set_main(row, inner_main_size);
        constants.container_size.set_main(row, outer_main_size);
    } else {
        determine_container_main_size(engine, available_space, &lines, &mut items, &mut constants);
        constants
            .node_inner_size
            .set_main(row, Some(constants.inner_container_size.main(row)));
        constants
            .node_outer_size
            .set_main(row, Some(constants.container_size.main(row)));
        let inner_container_size = constants.inner_container_size.main(row);
        let gap = engine.style(node).gap;
        let new_gap = if row { gap.width } else { gap.height }
            .resolve(Some(inner_container_size))
            .unwrap_or(0.);
        constants.gap.set_main(row, new_gap);
    }

    for line in &lines {
        resolve_flexible_lengths(&mut items[line.start..line.end], &constants);
    }
    for line in &lines {
        determine_hypothetical_cross_size(
            engine,
            &mut items[line.start..line.end],
            &constants,
            available_space,
        );
    }
    calculate_children_base_lines(
        engine,
        known_dimensions,
        available_space,
        &lines,
        &mut items,
        &constants,
    );
    calculate_cross_size(&mut lines, &items, known_dimensions, &constants);
    handle_align_content_stretch(&mut lines, known_dimensions, &constants);
    determine_used_cross_size(engine, &lines, &mut items, &constants);
    distribute_remaining_free_space(&lines, &mut items, &constants);
    resolve_cross_axis_auto_margins(&lines, &mut items, &constants);
    let total_line_cross_size =
        determine_container_cross_size(&lines, known_dimensions, &mut constants);

    if run_mode == RunMode::ComputeSize {
        return (
            LayoutOutput::from_outer_size(constants.container_size),
            items,
            lines,
        );
    }

    align_flex_lines_per_align_content(&mut lines, &constants, total_line_cross_size);
    final_layout_pass(engine, &lines, &mut items, &constants);
    perform_absolute_layout_on_absolute_children(engine, node, &constants);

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

    let first_vertical_baseline = lines.first().and_then(|line| {
        let line_items = &items[line.start..line.end];
        line_items
            .iter()
            .find(|item| constants.is_column || item.align_self == AlignSelf::Baseline)
            .or_else(|| line_items.first())
            .map(|child| {
                let offset_vertical = if constants.row {
                    child.offset_cross
                } else {
                    child.offset_main
                };
                offset_vertical + child.baseline
            })
    });

    let output = LayoutOutput {
        first_baseline: first_vertical_baseline,
        ..LayoutOutput::from_outer_size(constants.container_size)
    };
    (output, items, lines)
}

fn compute_constants(
    engine: &Engine,
    node: NodeId,
    known_dimensions: Size<Option<f32>>,
    parent_size: Size<Option<f32>>,
) -> Constants {
    let style = engine.style(node);
    let dir = style.flex_direction;
    let row = dir.is_row();
    let aspect_ratio = style.aspect_ratio;
    let margin = style.margin.resolve_or_zero(parent_size.width);
    let padding = style.padding.resolve_or_zero(parent_size.width);
    let border = style.border.resolve_or_zero(parent_size.width);
    let content_box_inset = padding + border;
    let node_outer_size = known_dimensions;
    let node_inner_size = node_outer_size.sub_size(content_box_inset.sum_axes());
    let gap = style
        .gap
        .resolve_or_zero(node_inner_size.or(Size::ZERO.some()));
    Constants {
        row,
        is_column: !row,
        reverse: dir.is_reverse(),
        is_wrap: matches!(style.flex_wrap, FlexWrap::Wrap | FlexWrap::WrapReverse),
        is_wrap_reverse: style.flex_wrap == FlexWrap::WrapReverse,
        min_size: style
            .min_size
            .resolve(parent_size)
            .apply_aspect_ratio(aspect_ratio),
        max_size: style
            .max_size
            .resolve(parent_size)
            .apply_aspect_ratio(aspect_ratio),
        margin,
        border,
        content_box_inset,
        gap,
        align_items: style.align_items.unwrap_or(AlignItems::Stretch),
        align_content: style.align_content.unwrap_or(AlignContent::Stretch),
        justify_content: style.justify_content,
        node_outer_size,
        node_inner_size,
        container_size: Size::ZERO,
        inner_container_size: Size::ZERO,
    }
}

fn generate_anonymous_flex_items(
    engine: &Engine,
    node: NodeId,
    constants: &Constants,
    items: &mut Vec<FlexItem>,
) {
    let count = engine.child_count(node);
    items.reserve(count);
    let inner = constants.node_inner_size;
    for i in 0..count {
        let child = engine.child(node, i);
        let style = engine.style(child);
        if style.position == Position::Absolute || style.display == Display::None {
            continue;
        }
        let aspect_ratio = style.aspect_ratio;
        items.push(FlexItem {
            node: child,
            size: style.size.resolve(inner).apply_aspect_ratio(aspect_ratio),
            min_size: style
                .min_size
                .resolve(inner)
                .apply_aspect_ratio(aspect_ratio),
            max_size: style
                .max_size
                .resolve(inner)
                .apply_aspect_ratio(aspect_ratio),
            inset: Rect {
                left: style.inset.left.resolve(inner.width),
                right: style.inset.right.resolve(inner.width),
                top: style.inset.top.resolve(inner.height),
                bottom: style.inset.bottom.resolve(inner.height),
            },
            margin: style.margin.resolve_or_zero(inner.width),
            margin_is_auto: style.margin.map(crate::style::Dimension::is_auto),
            padding: style.padding.resolve_or_zero(inner.width),
            border: style.border.resolve_or_zero(inner.width),
            align_self: style.align_self.unwrap_or(constants.align_items),
            overflow: style.overflow,
            flex_grow: style.flex_grow,
            flex_shrink: style.flex_shrink,
            flex_basis: 0.,
            inner_flex_basis: 0.,
            violation: 0.,
            frozen: false,
            resolved_minimum_main_size: 0.,
            hypothetical_inner_size: Size::ZERO,
            hypothetical_outer_size: Size::ZERO,
            target_size: Size::ZERO,
            outer_target_size: Size::ZERO,
            content_flex_fraction: 0.,
            baseline: 0.,
            offset_main: 0.,
            offset_cross: 0.,
        });
    }
}

fn determine_available_space(
    known_dimensions: Size<Option<f32>>,
    outer_available_space: Size<AvailableSpace>,
    constants: &Constants,
) -> Size<AvailableSpace> {
    let width = match known_dimensions.width {
        Some(width) => AvailableSpace::Definite(width - constants.content_box_inset.horizontal()),
        None => outer_available_space
            .width
            .sub(constants.margin.horizontal())
            .sub(constants.content_box_inset.horizontal()),
    };
    let height = match known_dimensions.height {
        Some(height) => AvailableSpace::Definite(height - constants.content_box_inset.vertical()),
        None => outer_available_space
            .height
            .sub(constants.margin.vertical())
            .sub(constants.content_box_inset.vertical()),
    };
    Size { width, height }
}

fn determine_flex_base_size(
    engine: &mut Engine,
    constants: &Constants,
    available_space: Size<AvailableSpace>,
    items: &mut [FlexItem],
) {
    let row = constants.row;
    for child in items.iter_mut() {
        let cross_axis_parent_size = constants.node_inner_size.cross(row);
        let child_parent_size = Size::NONE.with_cross(row, cross_axis_parent_size);
        let cross_axis_margin_sum = constants.margin.cross_sum(row);
        let child_min_cross = child
            .min_size
            .cross(row)
            .map(|min| min + cross_axis_margin_sum);
        let child_max_cross = child
            .max_size
            .cross(row)
            .map(|max| max + cross_axis_margin_sum);
        let cross_axis_available_space = match available_space.cross(row) {
            AvailableSpace::Definite(value) => AvailableSpace::Definite(
                cross_axis_parent_size
                    .unwrap_or(value)
                    .clamp_opt(child_min_cross, child_max_cross),
            ),
            AvailableSpace::MinContent => match child_min_cross {
                Some(min) => AvailableSpace::Definite(min),
                None => AvailableSpace::MinContent,
            },
            AvailableSpace::MaxContent => match child_max_cross {
                Some(max) => AvailableSpace::Definite(max),
                None => AvailableSpace::MaxContent,
            },
        };

        let child_known_dimensions = {
            let mut ckd = child.size.with_main(row, None);
            if child.align_self == AlignSelf::Stretch && ckd.cross(row).is_none() {
                ckd.set_cross(
                    row,
                    cross_axis_available_space
                        .into_option()
                        .map(|space| space - child.margin.cross_sum(row)),
                );
            }
            ckd
        };

        let container_width = constants.node_inner_size.main(row);
        let flex_basis = engine.style(child.node).flex_basis.resolve(container_width);

        child.flex_basis = if let Some(flex_basis) = flex_basis.or(child.size.main(row)) {
            flex_basis
        } else {
            let child_available_space = Size::MAX_CONTENT
                .with_main(
                    row,
                    if available_space.main(row) == AvailableSpace::MinContent {
                        AvailableSpace::MinContent
                    } else {
                        AvailableSpace::MaxContent
                    },
                )
                .with_cross(row, cross_axis_available_space);
            engine.measure_child_size(
                child.node,
                child_known_dimensions,
                child_parent_size,
                child_available_space,
                SizingMode::ContentSize,
                row,
            )
        };

        let padding_border_sum = child.padding.main_sum(row) + child.border.main_sum(row);
        child.flex_basis = child.flex_basis.max(padding_border_sum);
        child.inner_flex_basis =
            child.flex_basis - child.padding.main_sum(row) - child.border.main_sum(row);

        let padding_border_axes_sums = (child.padding + child.border).sum_axes();
        let automatic_min = |overflow: Overflow| overflow.is_scroll_container().then_some(0.);
        let style_min_main_size = child
            .min_size
            .or(Size {
                width: automatic_min(child.overflow.x),
                height: automatic_min(child.overflow.y),
            })
            .main(row);

        // taffy measures the min-content size even when a style minimum
        // makes it unused; measuring it keeps measure functions, which may
        // remember their last answer, seeing the same calls.
        let min_content_main_size = {
            let child_available_space = Size {
                width: AvailableSpace::MinContent,
                height: AvailableSpace::MinContent,
            }
            .with_cross(row, cross_axis_available_space);
            let min_content_main_size = engine.measure_child_size(
                child.node,
                child_known_dimensions,
                child_parent_size,
                child_available_space,
                SizingMode::ContentSize,
                row,
            );
            min_content_main_size
                .min_opt(child.size.main(row))
                .min_opt(child.max_size.main(row))
                .max(padding_border_axes_sums.main(row))
        };
        child.resolved_minimum_main_size = style_min_main_size.unwrap_or(min_content_main_size);

        let hypothetical_inner_min_main = child
            .resolved_minimum_main_size
            .max(padding_border_axes_sums.main(row));
        let hypothetical_inner_size = child
            .flex_basis
            .clamp_opt(Some(hypothetical_inner_min_main), child.max_size.main(row));
        let hypothetical_outer_size = hypothetical_inner_size + child.margin.main_sum(row);
        child
            .hypothetical_inner_size
            .set_main(row, hypothetical_inner_size);
        child
            .hypothetical_outer_size
            .set_main(row, hypothetical_outer_size);
    }
}

fn collect_flex_lines(
    constants: &Constants,
    available_space: Size<AvailableSpace>,
    items: &[FlexItem],
    lines: &mut Vec<FlexLine>,
) {
    let line = |start, end| FlexLine {
        start,
        end,
        cross_size: 0.,
        offset_cross: 0.,
    };
    if !constants.is_wrap {
        lines.push(line(0, items.len()));
        return;
    }
    let row = constants.row;
    let main_axis_available_space = match constants.max_size.main(row) {
        Some(max_size) => AvailableSpace::Definite(
            available_space
                .main(row)
                .into_option()
                .unwrap_or(max_size)
                .max_opt(constants.min_size.main(row)),
        ),
        None => available_space.main(row),
    };
    match main_axis_available_space {
        AvailableSpace::MaxContent => lines.push(line(0, items.len())),
        AvailableSpace::MinContent => lines.extend((0..items.len()).map(|i| line(i, i + 1))),
        AvailableSpace::Definite(main_axis_available_space) => {
            let gap = constants.gap.main(row);
            let mut start = 0;
            while start < items.len() {
                let mut line_length = 0.;
                let mut end = items.len();
                for (idx, child) in items[start..].iter().enumerate() {
                    let gap_contribution = if idx == 0 { 0. } else { gap };
                    line_length += child.hypothetical_outer_size.main(row) + gap_contribution;
                    if line_length > main_axis_available_space && idx != 0 {
                        end = start + idx;
                        break;
                    }
                }
                lines.push(line(start, end));
                start = end;
            }
        }
    }
}

fn line_target_size(items: &[FlexItem], constants: &Constants) -> f32 {
    let row = constants.row;
    let line_main_axis_gap = sum_axis_gaps(constants.gap.main(row), items.len());
    let total_target_size = items
        .iter()
        .map(|child| {
            let padding_border_sum = (child.padding + child.border).main_sum(row);
            (child.flex_basis.max_opt(child.min_size.main(row)) + child.margin.main_sum(row))
                .max(padding_border_sum)
        })
        .sum::<f32>();
    total_target_size + line_main_axis_gap
}

fn determine_container_main_size(
    engine: &mut Engine,
    available_space: Size<AvailableSpace>,
    lines: &[FlexLine],
    items: &mut [FlexItem],
    constants: &mut Constants,
) {
    let row = constants.row;
    let main_content_box_inset = constants.content_box_inset.main_sum(row);

    let outer_main_size = match constants.node_outer_size.main(row) {
        Some(size) => size,
        None => match available_space.main(row) {
            AvailableSpace::Definite(main_axis_available_space) => {
                let longest_line_length = lines
                    .iter()
                    .map(|line| line_target_size(&items[line.start..line.end], constants))
                    .max_by(f32::total_cmp)
                    .unwrap_or(0.);
                let size = longest_line_length + main_content_box_inset;
                if lines.len() > 1 {
                    size.max(main_axis_available_space)
                } else {
                    size
                }
            }
            AvailableSpace::MinContent if constants.is_wrap => {
                let longest_line_length = lines
                    .iter()
                    .map(|line| line_target_size(&items[line.start..line.end], constants))
                    .max_by(f32::total_cmp)
                    .unwrap_or(0.);
                longest_line_length + main_content_box_inset
            }
            AvailableSpace::MinContent | AvailableSpace::MaxContent => {
                let mut main_size = 0.0_f32;
                for line in lines {
                    for item in &mut items[line.start..line.end] {
                        let content_contribution = content_contribution(
                            engine,
                            item,
                            available_space,
                            main_content_box_inset,
                            constants,
                        );
                        item.content_flex_fraction = {
                            let diff = content_contribution - item.flex_basis;
                            if diff > 0. {
                                diff / item.flex_grow.max(1.)
                            } else if diff < 0. {
                                let scaled_shrink_factor =
                                    (item.flex_shrink * item.inner_flex_basis).max(1.);
                                diff / scaled_shrink_factor
                            } else {
                                0.
                            }
                        };
                    }
                    let item_main_size_sum = items[line.start..line.end]
                        .iter_mut()
                        .map(|item| {
                            let flex_fraction = item.content_flex_fraction;
                            let flex_contribution = if flex_fraction > 0. {
                                item.flex_grow.max(1.) * flex_fraction
                            } else if flex_fraction < 0. {
                                let scaled_shrink_factor =
                                    item.flex_shrink.max(1.) * item.inner_flex_basis;
                                scaled_shrink_factor * flex_fraction
                            } else {
                                0.
                            };
                            let size = item.flex_basis + flex_contribution;
                            item.outer_target_size.set_main(row, size);
                            item.target_size.set_main(row, size);
                            size
                        })
                        .sum::<f32>();
                    let gap_sum = sum_axis_gaps(constants.gap.main(row), line.len());
                    main_size = main_size.max(item_main_size_sum + gap_sum);
                }
                main_size + main_content_box_inset
            }
        },
    };

    let outer_main_size = outer_main_size
        .clamp_opt(constants.min_size.main(row), constants.max_size.main(row))
        .max(main_content_box_inset);
    let inner_main_size = (outer_main_size - main_content_box_inset).max(0.);
    constants.container_size.set_main(row, outer_main_size);
    constants
        .inner_container_size
        .set_main(row, inner_main_size);
    constants
        .node_inner_size
        .set_main(row, Some(inner_main_size));
}

fn content_contribution(
    engine: &mut Engine,
    item: &FlexItem,
    available_space: Size<AvailableSpace>,
    main_content_box_inset: f32,
    constants: &Constants,
) -> f32 {
    let row = constants.row;
    let style_min = item.min_size.main(row);
    let style_preferred = item.size.main(row);
    let style_max = item.max_size.main(row);

    let clamping_basis = Some(item.flex_basis).max_opt(style_preferred);
    let flex_basis_min = clamping_basis.filter(|_| item.flex_shrink == 0.);
    let flex_basis_max = clamping_basis.filter(|_| item.flex_grow == 0.);

    let min_main_size = style_min
        .max_opt(flex_basis_min)
        .or(flex_basis_min)
        .unwrap_or(item.resolved_minimum_main_size)
        .max(item.resolved_minimum_main_size);
    let max_main_size = style_max
        .min_opt(flex_basis_max)
        .or(flex_basis_max)
        .unwrap_or(f32::INFINITY);

    let margin = item.margin.main_sum(row);
    match (min_main_size, style_preferred, max_main_size) {
        (min, Some(pref), max) if max <= min || max <= pref => pref.min(max).max(min) + margin,
        (min, _, max) if max <= min => min + margin,
        _ if item.is_scroll_container() => item.flex_basis + margin,
        _ => {
            let cross_axis_parent_size = constants.node_inner_size.cross(row);
            let cross_axis_margin_sum = constants.margin.cross_sum(row);
            let child_min_cross = item
                .min_size
                .cross(row)
                .map(|min| min + cross_axis_margin_sum);
            let child_max_cross = item
                .max_size
                .cross(row)
                .map(|max| max + cross_axis_margin_sum);
            let cross_axis_available_space = available_space
                .cross(row)
                .map_definite(|value| cross_axis_parent_size.unwrap_or(value))
                .clamp(child_min_cross, child_max_cross);
            let child_available_space = available_space.with_cross(row, cross_axis_available_space);
            let child_known_dimensions = {
                let mut ckd = item.size.with_main(row, None);
                if item.align_self == AlignSelf::Stretch && ckd.cross(row).is_none() {
                    ckd.set_cross(
                        row,
                        cross_axis_available_space
                            .into_option()
                            .map(|space| space - item.margin.cross_sum(row)),
                    );
                }
                ckd
            };
            let content_main_size = engine.measure_child_size(
                item.node,
                child_known_dimensions,
                constants.node_inner_size,
                child_available_space,
                SizingMode::InherentSize,
                row,
            ) + margin;
            if row {
                content_main_size
                    .clamp_opt(style_min, style_max)
                    .max(main_content_box_inset)
            } else {
                content_main_size
                    .max(item.flex_basis)
                    .clamp_opt(style_min, style_max)
                    .max(main_content_box_inset)
            }
        }
    }
}

fn resolve_flexible_lengths(items: &mut [FlexItem], constants: &Constants) {
    let row = constants.row;
    let total_main_axis_gap = sum_axis_gaps(constants.gap.main(row), items.len());
    let total_hypothetical_outer_main_size = items
        .iter()
        .map(|child| child.hypothetical_outer_size.main(row))
        .sum::<f32>();
    let used_flex_factor = total_main_axis_gap + total_hypothetical_outer_main_size;
    let inner_main = constants.node_inner_size.main(row);
    let growing = used_flex_factor < inner_main.unwrap_or(0.);
    let shrinking = used_flex_factor > inner_main.unwrap_or(0.);
    let exactly_sized = !growing && !shrinking;

    for child in items.iter_mut() {
        let inner_target_size = child.hypothetical_inner_size.main(row);
        child.target_size.set_main(row, inner_target_size);
        if exactly_sized
            || (child.flex_grow == 0. && child.flex_shrink == 0.)
            || (growing && child.flex_basis > child.hypothetical_inner_size.main(row))
            || (shrinking && child.flex_basis < child.hypothetical_inner_size.main(row))
        {
            child.frozen = true;
            let outer_target_size = inner_target_size + child.margin.main_sum(row);
            child.outer_target_size.set_main(row, outer_target_size);
        }
    }

    if exactly_sized {
        return;
    }

    let used_space = |items: &[FlexItem]| {
        total_main_axis_gap
            + items
                .iter()
                .map(|child| {
                    if child.frozen {
                        child.outer_target_size.main(row)
                    } else {
                        child.flex_basis + child.margin.main_sum(row)
                    }
                })
                .sum::<f32>()
    };
    let initial_free_space = inner_main.sub_opt(Some(used_space(items))).unwrap_or(0.);

    loop {
        if items.iter().all(|child| child.frozen) {
            break;
        }
        let used_space = used_space(items);

        let (sum_flex_grow, sum_flex_shrink) = items
            .iter()
            .filter(|child| !child.frozen)
            .fold((0., 0.), |(grow, shrink): (f32, f32), item| {
                (grow + item.flex_grow, shrink + item.flex_shrink)
            });

        let free_space = if growing && sum_flex_grow < 1. {
            (initial_free_space * sum_flex_grow - total_main_axis_gap)
                .min_opt(inner_main.map(|inner| inner - used_space))
        } else if shrinking && sum_flex_shrink < 1. {
            (initial_free_space * sum_flex_shrink - total_main_axis_gap)
                .max_opt(inner_main.map(|inner| inner - used_space))
        } else {
            inner_main
                .map(|inner| inner - used_space)
                .unwrap_or(used_flex_factor - used_space)
        };

        if free_space.is_normal() {
            if growing && sum_flex_grow > 0. {
                for child in items.iter_mut().filter(|child| !child.frozen) {
                    child.target_size.set_main(
                        row,
                        child.flex_basis + free_space * (child.flex_grow / sum_flex_grow),
                    );
                }
            } else if shrinking && sum_flex_shrink > 0. {
                let sum_scaled_shrink_factor: f32 = items
                    .iter()
                    .filter(|child| !child.frozen)
                    .map(|child| child.inner_flex_basis * child.flex_shrink)
                    .sum();
                if sum_scaled_shrink_factor > 0. {
                    for child in items.iter_mut().filter(|child| !child.frozen) {
                        let scaled_shrink_factor = child.inner_flex_basis * child.flex_shrink;
                        child.target_size.set_main(
                            row,
                            child.flex_basis
                                + free_space * (scaled_shrink_factor / sum_scaled_shrink_factor),
                        );
                    }
                }
            }
        }

        let mut total_violation = 0.0_f32;
        for child in items.iter_mut().filter(|child| !child.frozen) {
            let resolved_min_main = Some(child.resolved_minimum_main_size);
            let max_main = child.max_size.main(row);
            let clamped = child
                .target_size
                .main(row)
                .clamp_opt(resolved_min_main, max_main)
                .max(0.);
            child.violation = clamped - child.target_size.main(row);
            child.target_size.set_main(row, clamped);
            child.outer_target_size.set_main(
                row,
                child.target_size.main(row) + child.margin.main_sum(row),
            );
            total_violation += child.violation;
        }

        for child in items.iter_mut().filter(|child| !child.frozen) {
            child.frozen = if total_violation > 0. {
                child.violation > 0.
            } else if total_violation < 0. {
                child.violation < 0.
            } else {
                true
            };
        }
    }
}

fn determine_hypothetical_cross_size(
    engine: &mut Engine,
    items: &mut [FlexItem],
    constants: &Constants,
    available_space: Size<AvailableSpace>,
) {
    let row = constants.row;
    for child in items.iter_mut() {
        let padding_border_sum = (child.padding + child.border).cross_sum(row);
        let child_known_main = AvailableSpace::Definite(constants.container_size.main(row));
        let child_cross = child
            .size
            .cross(row)
            .clamp_opt(child.min_size.cross(row), child.max_size.cross(row))
            .map(|cross| cross.max(padding_border_sum));
        let child_available_cross = available_space
            .cross(row)
            .clamp(child.min_size.cross(row), child.max_size.cross(row))
            .max_opt(Some(padding_border_sum));

        let child_inner_cross = child_cross.unwrap_or_else(|| {
            engine
                .measure_child_size(
                    child.node,
                    Size {
                        width: if row {
                            Some(child.target_size.width)
                        } else {
                            child_cross
                        },
                        height: if row {
                            child_cross
                        } else {
                            Some(child.target_size.height)
                        },
                    },
                    constants.node_inner_size,
                    Size {
                        width: if row {
                            child_known_main
                        } else {
                            child_available_cross
                        },
                        height: if row {
                            child_available_cross
                        } else {
                            child_known_main
                        },
                    },
                    SizingMode::ContentSize,
                    !row,
                )
                .clamp_opt(child.min_size.cross(row), child.max_size.cross(row))
                .max(padding_border_sum)
        });
        let child_outer_cross = child_inner_cross + child.margin.cross_sum(row);
        child
            .hypothetical_inner_size
            .set_cross(row, child_inner_cross);
        child
            .hypothetical_outer_size
            .set_cross(row, child_outer_cross);
    }
}

fn calculate_children_base_lines(
    engine: &mut Engine,
    node_size: Size<Option<f32>>,
    available_space: Size<AvailableSpace>,
    lines: &[FlexLine],
    items: &mut [FlexItem],
    constants: &Constants,
) {
    if !constants.row {
        return;
    }
    for line in lines {
        let line_items = &mut items[line.start..line.end];
        let baseline_children = line_items
            .iter()
            .filter(|child| child.align_self == AlignSelf::Baseline)
            .count();
        if baseline_children <= 1 {
            continue;
        }
        for child in line_items.iter_mut() {
            if child.align_self != AlignSelf::Baseline {
                continue;
            }
            // only rows reach here, so the main axis is the width.
            let output = engine.perform_child_layout(
                child.node,
                Size {
                    width: Some(child.target_size.width),
                    height: Some(child.hypothetical_inner_size.height),
                },
                constants.node_inner_size,
                Size {
                    width: AvailableSpace::Definite(constants.container_size.width),
                    height: available_space.height.maybe_set(node_size.height),
                },
                SizingMode::ContentSize,
                (false, false),
            );
            child.baseline = output.first_baseline.unwrap_or(output.size.height) + child.margin.top;
        }
    }
}

fn calculate_cross_size(
    lines: &mut [FlexLine],
    items: &[FlexItem],
    node_size: Size<Option<f32>>,
    constants: &Constants,
) {
    let row = constants.row;
    let cross_axis_padding_border = constants.content_box_inset.cross_sum(row);
    let cross_min_size = constants.min_size.cross(row);
    let cross_max_size = constants.max_size.cross(row);
    if !constants.is_wrap && node_size.cross(row).is_some() {
        lines[0].cross_size = node_size
            .cross(row)
            .clamp_opt(cross_min_size, cross_max_size)
            .map(|size| size - cross_axis_padding_border)
            .map(|size| size.max(0.))
            .unwrap_or(0.);
    } else {
        for line in lines.iter_mut() {
            let line_items = &items[line.start..line.end];
            let max_baseline = line_items
                .iter()
                .map(|child| child.baseline)
                .fold(0., f32::max);
            line.cross_size = line_items
                .iter()
                .map(|child| {
                    if child.align_self == AlignSelf::Baseline
                        && !child.margin_is_auto.cross_start(row)
                        && !child.margin_is_auto.cross_end(row)
                    {
                        max_baseline - child.baseline + child.hypothetical_outer_size.cross(row)
                    } else {
                        child.hypothetical_outer_size.cross(row)
                    }
                })
                .fold(0., f32::max);
        }
        if !constants.is_wrap {
            lines[0].cross_size = lines[0].cross_size.clamp_opt(
                cross_min_size.map(|min| min - cross_axis_padding_border),
                cross_max_size.map(|max| max - cross_axis_padding_border),
            );
        }
    }
}

fn handle_align_content_stretch(
    lines: &mut [FlexLine],
    node_size: Size<Option<f32>>,
    constants: &Constants,
) {
    if constants.align_content != AlignContent::Stretch {
        return;
    }
    let row = constants.row;
    let cross_axis_padding_border = constants.content_box_inset.cross_sum(row);
    let cross_min_size = constants.min_size.cross(row);
    let cross_max_size = constants.max_size.cross(row);
    let container_min_inner_cross = node_size
        .cross(row)
        .or(cross_min_size)
        .clamp_opt(cross_min_size, cross_max_size)
        .map(|size| size - cross_axis_padding_border)
        .map(|size| size.max(0.))
        .unwrap_or(0.);
    let total_cross_axis_gap = sum_axis_gaps(constants.gap.cross(row), lines.len());
    let lines_total_cross =
        lines.iter().map(|line| line.cross_size).sum::<f32>() + total_cross_axis_gap;
    if lines_total_cross < container_min_inner_cross {
        let remaining = container_min_inner_cross - lines_total_cross;
        let addition = remaining / lines.len() as f32;
        for line in lines.iter_mut() {
            line.cross_size += addition;
        }
    }
}

fn determine_used_cross_size(
    engine: &Engine,
    lines: &[FlexLine],
    items: &mut [FlexItem],
    constants: &Constants,
) {
    let row = constants.row;
    for line in lines {
        let line_cross_size = line.cross_size;
        for child in &mut items[line.start..line.end] {
            let style = engine.style(child.node);
            let stretched = child.align_self == AlignSelf::Stretch
                && !child.margin_is_auto.cross_start(row)
                && !child.margin_is_auto.cross_end(row)
                && style.size.cross(row).is_auto();
            let cross = if stretched {
                let max_size_ignoring_aspect_ratio =
                    style.max_size.resolve(constants.node_inner_size);
                (line_cross_size - child.margin.cross_sum(row)).clamp_opt(
                    child.min_size.cross(row),
                    max_size_ignoring_aspect_ratio.cross(row),
                )
            } else {
                child.hypothetical_inner_size.cross(row)
            };
            child.target_size.set_cross(row, cross);
            child.outer_target_size.set_cross(
                row,
                child.target_size.cross(row) + child.margin.cross_sum(row),
            );
        }
    }
}

fn distribute_remaining_free_space(
    lines: &[FlexLine],
    items: &mut [FlexItem],
    constants: &Constants,
) {
    let row = constants.row;
    for line in lines {
        let line_items = &mut items[line.start..line.end];
        let total_main_axis_gap = sum_axis_gaps(constants.gap.main(row), line_items.len());
        let used_space = total_main_axis_gap
            + line_items
                .iter()
                .map(|child| child.outer_target_size.main(row))
                .sum::<f32>();
        let free_space = constants.inner_container_size.main(row) - used_space;
        let num_auto_margins: u32 = line_items
            .iter()
            .map(|child| {
                u32::from(child.margin_is_auto.main_start(row))
                    + u32::from(child.margin_is_auto.main_end(row))
            })
            .sum();

        if free_space > 0. && num_auto_margins > 0 {
            let margin = free_space / num_auto_margins as f32;
            for child in line_items.iter_mut() {
                if child.margin_is_auto.main_start(row) {
                    if row {
                        child.margin.left = margin;
                    } else {
                        child.margin.top = margin;
                    }
                }
                if child.margin_is_auto.main_end(row) {
                    if row {
                        child.margin.right = margin;
                    } else {
                        child.margin.bottom = margin;
                    }
                }
            }
        } else {
            let num_items = line_items.len();
            let gap = constants.gap.main(row);
            let mode = apply_alignment_fallback(
                free_space,
                num_items,
                constants
                    .justify_content
                    .unwrap_or(JustifyContent::FlexStart),
            );
            let justify = |i: usize, child: &mut FlexItem| {
                child.offset_main = compute_alignment_offset(
                    free_space,
                    num_items,
                    gap,
                    mode,
                    constants.reverse,
                    i == 0,
                );
            };
            if constants.reverse {
                for (i, child) in line_items.iter_mut().rev().enumerate() {
                    justify(i, child);
                }
            } else {
                for (i, child) in line_items.iter_mut().enumerate() {
                    justify(i, child);
                }
            }
        }
    }
}

fn resolve_cross_axis_auto_margins(
    lines: &[FlexLine],
    items: &mut [FlexItem],
    constants: &Constants,
) {
    let row = constants.row;
    for line in lines {
        let line_cross_size = line.cross_size;
        let line_items = &mut items[line.start..line.end];
        let max_baseline = line_items
            .iter()
            .map(|child| child.baseline)
            .fold(0., f32::max);
        for child in line_items.iter_mut() {
            let free_space = line_cross_size - child.outer_target_size.cross(row);
            let auto_start = child.margin_is_auto.cross_start(row);
            let auto_end = child.margin_is_auto.cross_end(row);
            if auto_start && auto_end {
                if row {
                    child.margin.top = free_space / 2.;
                    child.margin.bottom = free_space / 2.;
                } else {
                    child.margin.left = free_space / 2.;
                    child.margin.right = free_space / 2.;
                }
            } else if auto_start {
                if row {
                    child.margin.top = free_space;
                } else {
                    child.margin.left = free_space;
                }
            } else if auto_end {
                if row {
                    child.margin.bottom = free_space;
                } else {
                    child.margin.right = free_space;
                }
            } else {
                child.offset_cross =
                    align_along_cross_axis(child, free_space, max_baseline, constants);
            }
        }
    }
}

fn align_along_cross_axis(
    child: &FlexItem,
    free_space: f32,
    max_baseline: f32,
    constants: &Constants,
) -> f32 {
    let wrap_reverse = constants.is_wrap_reverse;
    match child.align_self {
        AlignSelf::Start => 0.,
        AlignSelf::FlexStart | AlignSelf::Stretch => {
            if wrap_reverse {
                free_space
            } else {
                0.
            }
        }
        AlignSelf::End => free_space,
        AlignSelf::FlexEnd => {
            if wrap_reverse {
                0.
            } else {
                free_space
            }
        }
        AlignSelf::Center => free_space / 2.,
        AlignSelf::Baseline => {
            if constants.row {
                max_baseline - child.baseline
            } else if wrap_reverse {
                free_space
            } else {
                0.
            }
        }
    }
}

fn determine_container_cross_size(
    lines: &[FlexLine],
    node_size: Size<Option<f32>>,
    constants: &mut Constants,
) -> f32 {
    let row = constants.row;
    let total_cross_axis_gap = sum_axis_gaps(constants.gap.cross(row), lines.len());
    let total_line_cross_size = lines.iter().map(|line| line.cross_size).sum::<f32>();
    let padding_border_sum = constants.content_box_inset.cross_sum(row);
    let outer_container_size = node_size
        .cross(row)
        .unwrap_or(total_line_cross_size + total_cross_axis_gap + padding_border_sum)
        .clamp_opt(constants.min_size.cross(row), constants.max_size.cross(row))
        .max(padding_border_sum);
    let inner_container_size = (outer_container_size - padding_border_sum).max(0.);
    constants
        .container_size
        .set_cross(row, outer_container_size);
    constants
        .inner_container_size
        .set_cross(row, inner_container_size);
    total_line_cross_size
}

fn align_flex_lines_per_align_content(
    lines: &mut [FlexLine],
    constants: &Constants,
    total_cross_size: f32,
) {
    let row = constants.row;
    let num_lines = lines.len();
    let gap = constants.gap.cross(row);
    let total_cross_axis_gap = sum_axis_gaps(gap, num_lines);
    let free_space =
        constants.inner_container_size.cross(row) - total_cross_size - total_cross_axis_gap;
    let mode = apply_alignment_fallback(free_space, num_lines, constants.align_content);
    let wrap_reverse = constants.is_wrap_reverse;
    if wrap_reverse {
        for (i, line) in lines.iter_mut().rev().enumerate() {
            line.offset_cross =
                compute_alignment_offset(free_space, num_lines, gap, mode, wrap_reverse, i == 0);
        }
    } else {
        for (i, line) in lines.iter_mut().enumerate() {
            line.offset_cross =
                compute_alignment_offset(free_space, num_lines, gap, mode, wrap_reverse, i == 0);
        }
    }
}

fn calculate_flex_item(
    engine: &mut Engine,
    item: &mut FlexItem,
    total_offset_main: &mut f32,
    total_offset_cross: f32,
    line_offset_cross: f32,
    container_size: Size<f32>,
    node_inner_size: Size<Option<f32>>,
    row: bool,
) {
    let output = engine.perform_child_layout(
        item.node,
        item.target_size.some(),
        node_inner_size,
        container_size.map(AvailableSpace::Definite),
        SizingMode::ContentSize,
        (false, false),
    );
    let size = output.size;

    let offset_main = *total_offset_main
        + item.offset_main
        + item.margin.main_start(row)
        + item
            .inset
            .main_start(row)
            .or(item.inset.main_end(row).map(|pos| -pos))
            .unwrap_or(0.);
    let offset_cross = total_offset_cross
        + item.offset_cross
        + line_offset_cross
        + item.margin.cross_start(row)
        + item
            .inset
            .cross_start(row)
            .or(item.inset.cross_end(row).map(|pos| -pos))
            .unwrap_or(0.);

    let inner_baseline = output.first_baseline.unwrap_or(size.height);
    item.baseline = if row {
        total_offset_cross + item.offset_cross + item.margin.cross_start(row) + inner_baseline
    } else {
        *total_offset_main + item.offset_main + item.margin.main_start(row) + inner_baseline
    };

    let location = if row {
        Point {
            x: offset_main,
            y: offset_cross,
        }
    } else {
        Point {
            x: offset_cross,
            y: offset_main,
        }
    };
    engine.set_unrounded(item.node, location, size);

    *total_offset_main += item.offset_main + item.margin.main_sum(row) + size.main(row);
}

fn final_layout_pass(
    engine: &mut Engine,
    lines: &[FlexLine],
    items: &mut [FlexItem],
    constants: &Constants,
) {
    let row = constants.row;
    let mut total_offset_cross = constants.content_box_inset.cross_start(row);
    let mut layout_line = |engine: &mut Engine, line: &FlexLine, items: &mut [FlexItem]| {
        let mut total_offset_main = constants.content_box_inset.main_start(row);
        let line_offset_cross = line.offset_cross;
        let line_items = &mut items[line.start..line.end];
        if constants.reverse {
            for item in line_items.iter_mut().rev() {
                calculate_flex_item(
                    engine,
                    item,
                    &mut total_offset_main,
                    total_offset_cross,
                    line_offset_cross,
                    constants.container_size,
                    constants.node_inner_size,
                    row,
                );
            }
        } else {
            for item in line_items.iter_mut() {
                calculate_flex_item(
                    engine,
                    item,
                    &mut total_offset_main,
                    total_offset_cross,
                    line_offset_cross,
                    constants.container_size,
                    constants.node_inner_size,
                    row,
                );
            }
        }
        total_offset_cross += line_offset_cross + line.cross_size;
    };
    if constants.is_wrap_reverse {
        for line in lines.iter().rev() {
            layout_line(engine, line, items);
        }
    } else {
        for line in lines {
            layout_line(engine, line, items);
        }
    }
}

fn perform_absolute_layout_on_absolute_children(
    engine: &mut Engine,
    node: NodeId,
    constants: &Constants,
) {
    let row = constants.row;
    let container_width = constants.container_size.width;
    let container_height = constants.container_size.height;
    let inset_relative_size = Size {
        width: constants.container_size.width - constants.border.horizontal(),
        height: constants.container_size.height - constants.border.vertical(),
    };

    for order in 0..engine.child_count(node) {
        let child = engine.child(node, order);
        let style = *engine.style(child);
        if style.display == Display::None || style.position != Position::Absolute {
            continue;
        }
        let aspect_ratio = style.aspect_ratio;
        let align_self = style.align_self.unwrap_or(constants.align_items);
        let margin = style
            .margin
            .map(|margin| margin.resolve_to_option(inset_relative_size.width));
        let padding = style
            .padding
            .resolve_or_zero(Some(inset_relative_size.width));
        let border = style
            .border
            .resolve_or_zero(Some(inset_relative_size.width));
        let padding_border_sum = (padding + border).sum_axes();

        let left = style.inset.left.resolve(Some(inset_relative_size.width));
        let right = style.inset.right.resolve(Some(inset_relative_size.width));
        let top = style.inset.top.resolve(Some(inset_relative_size.height));
        let bottom = style.inset.bottom.resolve(Some(inset_relative_size.height));

        let relative = inset_relative_size.some();
        let style_size = style
            .size
            .resolve(relative)
            .apply_aspect_ratio(aspect_ratio);
        let min_size = style
            .min_size
            .resolve(relative)
            .apply_aspect_ratio(aspect_ratio)
            .or(padding_border_sum.some())
            .max_f32(padding_border_sum);
        let max_size = style
            .max_size
            .resolve(relative)
            .apply_aspect_ratio(aspect_ratio);
        let mut known_dimensions = style_size.clamp(min_size, max_size);

        if let (None, Some(left), Some(right)) = (known_dimensions.width, left, right) {
            let new_width_raw = inset_relative_size
                .width
                .sub_opt(margin.left)
                .sub_opt(margin.right)
                - left
                - right;
            known_dimensions.width = Some(new_width_raw.max(0.));
            known_dimensions = known_dimensions
                .apply_aspect_ratio(aspect_ratio)
                .clamp(min_size, max_size);
        }
        if let (None, Some(top), Some(bottom)) = (known_dimensions.height, top, bottom) {
            let new_height_raw = inset_relative_size
                .height
                .sub_opt(margin.top)
                .sub_opt(margin.bottom)
                - top
                - bottom;
            known_dimensions.height = Some(new_height_raw.max(0.));
            known_dimensions = known_dimensions
                .apply_aspect_ratio(aspect_ratio)
                .clamp(min_size, max_size);
        }

        let output = engine.perform_child_layout(
            child,
            known_dimensions,
            constants.node_inner_size,
            Size {
                width: AvailableSpace::Definite(
                    container_width.clamp_opt(min_size.width, max_size.width),
                ),
                height: AvailableSpace::Definite(
                    container_height.clamp_opt(min_size.height, max_size.height),
                ),
            },
            SizingMode::InherentSize,
            (false, false),
        );
        let measured_size = output.size;
        let final_size = known_dimensions
            .unwrap_or(measured_size)
            .some()
            .clamp(min_size, max_size);
        let final_size = Size {
            width: final_size.width.unwrap_or_default(),
            height: final_size.height.unwrap_or_default(),
        };

        let non_auto_margin = margin.map(|m| m.unwrap_or(0.));
        let free_width =
            (constants.container_size.width - final_size.width - non_auto_margin.horizontal())
                .max(0.);
        let free_height =
            (constants.container_size.height - final_size.height - non_auto_margin.vertical())
                .max(0.);
        let auto_width = {
            let count = u8::from(margin.left.is_none()) + u8::from(margin.right.is_none());
            if count > 0 {
                free_width / f32::from(count)
            } else {
                0.
            }
        };
        let auto_height = {
            let count = u8::from(margin.top.is_none()) + u8::from(margin.bottom.is_none());
            if count > 0 {
                free_height / f32::from(count)
            } else {
                0.
            }
        };
        let resolved_margin = Rect {
            left: margin.left.unwrap_or(auto_width),
            right: margin.right.unwrap_or(auto_width),
            top: margin.top.unwrap_or(auto_height),
            bottom: margin.bottom.unwrap_or(auto_height),
        };

        let (start_main, end_main) = if row { (left, right) } else { (top, bottom) };
        let (start_cross, end_cross) = if row { (top, bottom) } else { (left, right) };
        let container_main = constants.container_size.main(row);
        let container_cross = constants.container_size.cross(row);
        let inset = constants.content_box_inset;

        let offset_main = if let Some(start) = start_main {
            start + constants.border.main_start(row) + resolved_margin.main_start(row)
        } else if let Some(end) = end_main {
            container_main
                - constants.border.main_end(row)
                - final_size.main(row)
                - end
                - resolved_margin.main_end(row)
        } else {
            match (
                constants.justify_content.unwrap_or(JustifyContent::Start),
                constants.is_wrap_reverse,
            ) {
                (JustifyContent::SpaceBetween | JustifyContent::Start, _)
                | (JustifyContent::Stretch | JustifyContent::FlexStart, false)
                | (JustifyContent::FlexEnd, true) => {
                    inset.main_start(row) + resolved_margin.main_start(row)
                }
                (JustifyContent::End, _)
                | (JustifyContent::FlexEnd, false)
                | (JustifyContent::FlexStart | JustifyContent::Stretch, true) => {
                    container_main
                        - inset.main_end(row)
                        - final_size.main(row)
                        - resolved_margin.main_end(row)
                }
                (
                    JustifyContent::SpaceEvenly
                    | JustifyContent::SpaceAround
                    | JustifyContent::Center,
                    _,
                ) => {
                    (container_main + inset.main_start(row)
                        - inset.main_end(row)
                        - final_size.main(row)
                        + resolved_margin.main_start(row)
                        - resolved_margin.main_end(row))
                        / 2.
                }
            }
        };

        let offset_cross = if let Some(start) = start_cross {
            start + constants.border.cross_start(row) + resolved_margin.cross_start(row)
        } else if let Some(end) = end_cross {
            container_cross
                - constants.border.cross_end(row)
                - final_size.cross(row)
                - end
                - resolved_margin.cross_end(row)
        } else {
            match (align_self, constants.is_wrap_reverse) {
                (AlignSelf::Start, _)
                | (AlignSelf::Baseline | AlignSelf::Stretch | AlignSelf::FlexStart, false)
                | (AlignSelf::FlexEnd, true) => {
                    inset.cross_start(row) + resolved_margin.cross_start(row)
                }
                (AlignSelf::End, _)
                | (AlignSelf::Baseline | AlignSelf::Stretch | AlignSelf::FlexStart, true)
                | (AlignSelf::FlexEnd, false) => {
                    container_cross
                        - inset.cross_end(row)
                        - final_size.cross(row)
                        - resolved_margin.cross_end(row)
                }
                (AlignSelf::Center, _) => {
                    (container_cross + inset.cross_start(row)
                        - inset.cross_end(row)
                        - final_size.cross(row)
                        + resolved_margin.cross_start(row)
                        - resolved_margin.cross_end(row))
                        / 2.
                }
            }
        };

        let location = if row {
            Point {
                x: offset_main,
                y: offset_cross,
            }
        } else {
            Point {
                x: offset_cross,
                y: offset_main,
            }
        };
        engine.set_unrounded(child, location, final_size);
    }
}

#[inline]
fn sum_axis_gaps(gap: f32, num_items: usize) -> f32 {
    if num_items <= 1 {
        0.
    } else {
        gap * (num_items - 1) as f32
    }
}

fn apply_alignment_fallback(free_space: f32, num_items: usize, mode: AlignContent) -> AlignContent {
    if num_items <= 1 || free_space <= 0. {
        match mode {
            // the fallbacks are safe alignments: no free space starts them.
            AlignContent::Stretch | AlignContent::SpaceBetween => {
                if free_space <= 0. {
                    AlignContent::Start
                } else {
                    AlignContent::FlexStart
                }
            }
            AlignContent::SpaceAround | AlignContent::SpaceEvenly => {
                if free_space <= 0. {
                    AlignContent::Start
                } else {
                    AlignContent::Center
                }
            }
            _ => mode,
        }
    } else {
        mode
    }
}

fn compute_alignment_offset(
    free_space: f32,
    num_items: usize,
    gap: f32,
    mode: AlignContent,
    reversed: bool,
    is_first: bool,
) -> f32 {
    if is_first {
        match mode {
            AlignContent::Start | AlignContent::Stretch | AlignContent::SpaceBetween => 0.,
            AlignContent::FlexStart => {
                if reversed {
                    free_space
                } else {
                    0.
                }
            }
            AlignContent::End => free_space,
            AlignContent::FlexEnd => {
                if reversed {
                    0.
                } else {
                    free_space
                }
            }
            AlignContent::Center => free_space / 2.,
            AlignContent::SpaceAround => {
                if free_space >= 0. {
                    (free_space / num_items as f32) / 2.
                } else {
                    free_space / 2.
                }
            }
            AlignContent::SpaceEvenly => {
                if free_space >= 0. {
                    free_space / (num_items + 1) as f32
                } else {
                    free_space / 2.
                }
            }
        }
    } else {
        let free_space = free_space.max(0.);
        gap + match mode {
            AlignContent::SpaceBetween => free_space / (num_items - 1) as f32,
            AlignContent::SpaceAround => free_space / num_items as f32,
            AlignContent::SpaceEvenly => free_space / (num_items + 1) as f32,
            _ => 0.,
        }
    }
}
