//! The layout tree of a window's frame: ev-gui styles converted into
//! [`ev_gui_layout`] nodes, measured leaves, and bounds in window pixels.

use crate::{
    AbsoluteLength, AlignContent, AlignItems, App, Bounds, DefiniteLength, Display, Edges,
    FlexDirection, FlexWrap, Length, Overflow, Pixels, Position, Size, Style, Window, point, size,
};
use ev_gui_layout::{self as layout, LayoutTree};
use rustc_hash::FxHashSet;
use stacksafe::{StackSafe, stacksafe};

/// A node of the current frame's layout tree.
pub use ev_gui_layout::NodeId as LayoutId;

type NodeMeasureFn = StackSafe<
    Box<
        dyn FnMut(
            Size<Option<Pixels>>,
            Size<AvailableSpace>,
            &mut Window,
            &mut App,
        ) -> Size<Pixels>,
    >,
>;

pub struct LayoutEngine {
    tree: LayoutTree,
    /// The measure functions of measured leaves, by the id their node
    /// passes to the tree's measure callback.
    measures: Vec<NodeMeasureFn>,
    /// Each node's bounds in the window, by node, once asked for.
    absolute_layout_bounds: Vec<Option<Bounds<Pixels>>>,
    computed_layouts: FxHashSet<LayoutId>,
}

impl LayoutEngine {
    pub fn new() -> Self {
        LayoutEngine {
            tree: LayoutTree::new(),
            measures: Vec::new(),
            absolute_layout_bounds: Vec::new(),
            computed_layouts: FxHashSet::default(),
        }
    }

    pub fn clear(&mut self) {
        self.tree.clear();
        self.measures.clear();
        self.absolute_layout_bounds.clear();
        self.computed_layouts.clear();
    }

    pub fn request_layout(
        &mut self,
        style: Style,
        rem_size: Pixels,
        scale_factor: f32,
        children: &[LayoutId],
    ) -> LayoutId {
        self.tree.new_node(children, |out| {
            fill_style(&style, rem_size, scale_factor, out)
        })
    }

    pub fn request_measured_layout(
        &mut self,
        style: Style,
        rem_size: Pixels,
        scale_factor: f32,
        measure: impl FnMut(
            Size<Option<Pixels>>,
            Size<AvailableSpace>,
            &mut Window,
            &mut App,
        ) -> Size<Pixels>
        + 'static,
    ) -> LayoutId {
        let id = u32::try_from(self.measures.len()).expect("fewer than 2^32 measured leaves");
        self.measures.push(StackSafe::new(Box::new(measure)));
        self.tree
            .new_measured(id, |out| fill_style(&style, rem_size, scale_factor, out))
    }

    #[stacksafe]
    pub fn compute_layout(
        &mut self,
        id: LayoutId,
        available_space: Size<AvailableSpace>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.computed_layouts.insert(id) {
            // laid out again: forget the bounds of the subtree.
            let mut stack = smallvec::SmallVec::<[LayoutId; 64]>::new();
            stack.push(id);
            while let Some(id) = stack.pop() {
                if let Some(bounds) = self.absolute_layout_bounds.get_mut(id.to_u32() as usize) {
                    *bounds = None;
                }
                stack.extend_from_slice(self.tree.children(id));
            }
        }

        let scale_factor = window.scale_factor();
        let transform = |v: AvailableSpace| match v {
            AvailableSpace::Definite(pixels) => {
                layout::AvailableSpace::Definite(pixels.0 * scale_factor)
            }
            AvailableSpace::MinContent => layout::AvailableSpace::MinContent,
            AvailableSpace::MaxContent => layout::AvailableSpace::MaxContent,
        };
        let available_space = layout::Size {
            width: transform(available_space.width),
            height: transform(available_space.height),
        };

        let measures = &mut self.measures;
        self.tree.compute_layout(
            id,
            available_space,
            &mut |known_dimensions, available_space, measure| {
                let known_dimensions = Size {
                    width: known_dimensions.width.map(|e| Pixels(e / scale_factor)),
                    height: known_dimensions.height.map(|e| Pixels(e / scale_factor)),
                };
                let untransform = |space: layout::AvailableSpace| match space {
                    layout::AvailableSpace::Definite(value) => {
                        AvailableSpace::Definite(Pixels(value / scale_factor))
                    }
                    layout::AvailableSpace::MinContent => AvailableSpace::MinContent,
                    layout::AvailableSpace::MaxContent => AvailableSpace::MaxContent,
                };
                let available_space = size(
                    untransform(available_space.width),
                    untransform(available_space.height),
                );
                let a: Size<Pixels> =
                    (measures[measure as usize])(known_dimensions, available_space, window, cx);
                layout::Size {
                    width: a.width.0 * scale_factor,
                    height: a.height.0 * scale_factor,
                }
            },
        );
    }

    pub fn layout_bounds(&mut self, id: LayoutId, scale_factor: f32) -> Bounds<Pixels> {
        let ix = id.to_u32() as usize;
        if let Some(Some(bounds)) = self.absolute_layout_bounds.get(ix) {
            return *bounds;
        }

        let layout = self.tree.layout(id);
        let mut bounds = Bounds {
            origin: point(
                Pixels(layout.location.x / scale_factor),
                Pixels(layout.location.y / scale_factor),
            ),
            size: size(
                Pixels(layout.size.width / scale_factor),
                Pixels(layout.size.height / scale_factor),
            ),
        };

        if let Some(parent_id) = self.tree.parent(id) {
            let parent_bounds = self.layout_bounds(parent_id, scale_factor);
            bounds.origin += parent_bounds.origin;
        }
        if self.absolute_layout_bounds.len() <= ix {
            self.absolute_layout_bounds
                .resize(self.tree.len().max(ix + 1), None);
        }
        self.absolute_layout_bounds[ix] = Some(bounds);

        bounds
    }
}

/// Writes the layout part of `style` into a node's style, in device
/// pixels.
fn fill_style(style: &Style, rem_size: Pixels, scale_factor: f32, out: &mut layout::Style) {
    use layout::style as l;

    let absolute = |length: &AbsoluteLength| match length {
        AbsoluteLength::Pixels(pixels) => pixels.0 * scale_factor,
        AbsoluteLength::Rems(rems) => (*rems * rem_size).0 * scale_factor,
    };
    let definite = |length: &DefiniteLength| match length {
        DefiniteLength::Absolute(length) => l::Dimension::Length(absolute(length)),
        DefiniteLength::Fraction(fraction) => l::Dimension::Percent(*fraction),
    };
    let dimension = |length: &Length| match length {
        Length::Definite(length) => definite(length),
        Length::Auto => l::Dimension::Auto,
    };
    let length_percentage = |length: &DefiniteLength| match length {
        DefiniteLength::Absolute(length) => l::LengthPercentage::Length(absolute(length)),
        DefiniteLength::Fraction(fraction) => l::LengthPercentage::Percent(*fraction),
    };
    let dimensions = |size: &Size<Length>| layout::Size {
        width: dimension(&size.width),
        height: dimension(&size.height),
    };
    let edges = |edges: &Edges<Length>| layout::Rect {
        left: dimension(&edges.left),
        right: dimension(&edges.right),
        top: dimension(&edges.top),
        bottom: dimension(&edges.bottom),
    };
    let overflow = |overflow: Overflow| match overflow {
        Overflow::Visible => l::Overflow::Visible,
        Overflow::Clip => l::Overflow::Clip,
        Overflow::Hidden => l::Overflow::Hidden,
        Overflow::Scroll => l::Overflow::Scroll,
    };

    out.display = match style.display {
        Display::Block => l::Display::Block,
        Display::Flex => l::Display::Flex,
        Display::None => l::Display::None,
    };
    out.position = match style.position {
        Position::Relative => l::Position::Relative,
        Position::Absolute => l::Position::Absolute,
    };
    out.overflow = layout::Point {
        x: overflow(style.overflow.x),
        y: overflow(style.overflow.y),
    };
    out.flex_direction = match style.flex_direction {
        FlexDirection::Row => l::FlexDirection::Row,
        FlexDirection::Column => l::FlexDirection::Column,
        FlexDirection::RowReverse => l::FlexDirection::RowReverse,
        FlexDirection::ColumnReverse => l::FlexDirection::ColumnReverse,
    };
    out.flex_wrap = match style.flex_wrap {
        FlexWrap::NoWrap => l::FlexWrap::NoWrap,
        FlexWrap::Wrap => l::FlexWrap::Wrap,
        FlexWrap::WrapReverse => l::FlexWrap::WrapReverse,
    };
    out.align_items = style.align_items.map(align_items);
    out.align_self = style.align_self.map(align_items);
    out.align_content = style.align_content.map(align_content);
    out.justify_content = style.justify_content.map(align_content);
    out.inset = edges(&style.inset);
    out.size = dimensions(&style.size);
    out.min_size = dimensions(&style.min_size);
    out.max_size = dimensions(&style.max_size);
    out.aspect_ratio = style.aspect_ratio;
    out.margin = edges(&style.margin);
    out.padding = layout::Rect {
        left: length_percentage(&style.padding.left),
        right: length_percentage(&style.padding.right),
        top: length_percentage(&style.padding.top),
        bottom: length_percentage(&style.padding.bottom),
    };
    out.border = layout::Rect {
        left: l::LengthPercentage::Length(absolute(&style.border_widths.left)),
        right: l::LengthPercentage::Length(absolute(&style.border_widths.right)),
        top: l::LengthPercentage::Length(absolute(&style.border_widths.top)),
        bottom: l::LengthPercentage::Length(absolute(&style.border_widths.bottom)),
    };
    out.gap = layout::Size {
        width: length_percentage(&style.gap.width),
        height: length_percentage(&style.gap.height),
    };
    out.flex_basis = dimension(&style.flex_basis);
    out.flex_grow = style.flex_grow;
    out.flex_shrink = style.flex_shrink;
}

fn align_items(value: AlignItems) -> layout::style::AlignItems {
    use layout::style::AlignItems as A;
    match value {
        AlignItems::Start => A::Start,
        AlignItems::End => A::End,
        AlignItems::FlexStart => A::FlexStart,
        AlignItems::FlexEnd => A::FlexEnd,
        AlignItems::Center => A::Center,
        AlignItems::Baseline => A::Baseline,
        AlignItems::Stretch => A::Stretch,
    }
}

fn align_content(value: AlignContent) -> layout::style::AlignContent {
    use layout::style::AlignContent as A;
    match value {
        AlignContent::Start => A::Start,
        AlignContent::End => A::End,
        AlignContent::FlexStart => A::FlexStart,
        AlignContent::FlexEnd => A::FlexEnd,
        AlignContent::Center => A::Center,
        AlignContent::Stretch => A::Stretch,
        AlignContent::SpaceBetween => A::SpaceBetween,
        AlignContent::SpaceEvenly => A::SpaceEvenly,
        AlignContent::SpaceAround => A::SpaceAround,
    }
}

/// The space available for an element to be laid out in
#[derive(Copy, Clone, Default, Debug, Eq, PartialEq)]
pub enum AvailableSpace {
    /// The amount of space available is the specified number of pixels
    Definite(Pixels),
    /// The amount of space available is indefinite and the node should be laid out under a min-content constraint
    #[default]
    MinContent,
    /// The amount of space available is indefinite and the node should be laid out under a max-content constraint
    MaxContent,
}

impl AvailableSpace {
    /// Returns a `Size` with both width and height set to `AvailableSpace::MinContent`.
    ///
    /// This function is useful when you want to create a `Size` with the minimum content constraints
    /// for both dimensions.
    ///
    /// # Examples
    ///
    /// ```
    /// use ev_gui::AvailableSpace;
    /// let min_content_size = AvailableSpace::min_size();
    /// assert_eq!(min_content_size.width, AvailableSpace::MinContent);
    /// assert_eq!(min_content_size.height, AvailableSpace::MinContent);
    /// ```
    pub const fn min_size() -> Size<Self> {
        Size {
            width: Self::MinContent,
            height: Self::MinContent,
        }
    }
}

impl From<Pixels> for AvailableSpace {
    fn from(pixels: Pixels) -> Self {
        AvailableSpace::Definite(pixels)
    }
}

impl From<Size<Pixels>> for Size<AvailableSpace> {
    fn from(size: Size<Pixels>) -> Self {
        Size {
            width: AvailableSpace::Definite(size.width),
            height: AvailableSpace::Definite(size.height),
        }
    }
}
