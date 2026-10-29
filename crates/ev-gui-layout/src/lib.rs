//! Flexbox and block layout for ev-gui, built for a tree that is thrown
//! away and rebuilt every frame.
//!
//! The algorithms follow taffy 0.9 (MIT, see LICENSE-taffy) step for step
//! and float operation for float operation, so the boxes come out the
//! same; the tree around them is ev's own: nodes live in flat vectors
//! indexed by `u32`, children in one shared buffer, styles hold only what
//! ev lays out with, and nothing is generic.

// the algorithms keep taffy's float operations exactly, comparisons and
// casts included, and its steps whole, so the boxes stay bit for bit.
#![allow(
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    clippy::too_many_arguments,
    clippy::struct_excessive_bools,
    clippy::map_unwrap_or
)]

mod block;
mod cache;
mod flex;
mod geom;
mod leaf;
pub mod style;

pub use geom::{AvailableSpace, Point, Rect, Size};
pub use style::Style;

use cache::Cache;
use style::Display;

/// A node of the current tree.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(transparent)]
pub struct NodeId(u32);

impl NodeId {
    #[inline]
    fn ix(self) -> usize {
        self.0 as usize
    }

    #[inline]
    pub fn to_u32(self) -> u32 {
        self.0
    }
}

/// A node's box, relative to its parent's.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Layout {
    pub location: Point<f32>,
    pub size: Size<f32>,
}

const NONE: u32 = u32::MAX;

/// Where a node sits in the tree.
#[derive(Copy, Clone, Debug)]
struct Links {
    first_child: u32,
    child_count: u32,
    parent: u32,
    /// What the measure function is told to measure, or `NONE`.
    measure: u32,
}

/// Measures a leaf: known sizes, the space available, and the id the
/// leaf was created with; returns its content size.
pub type Measure<'a> = dyn FnMut(Size<Option<f32>>, Size<AvailableSpace>, u32) -> Size<f32> + 'a;

/// The nodes of a frame. Clear it and build the next frame's.
#[derive(Default)]
pub struct LayoutTree {
    styles: Vec<Style>,
    links: Vec<Links>,
    children: Vec<NodeId>,
    unrounded: Vec<Layout>,
    rounded: Vec<Layout>,
    caches: Vec<Cache>,
    scratch: Scratch,
}

/// Buffers the algorithms work in, kept across frames. Containers nest, so
/// each holds one buffer per level being laid out.
#[derive(Default)]
struct Scratch {
    flex_items: Vec<Vec<flex::FlexItem>>,
    flex_lines: Vec<Vec<flex::FlexLine>>,
    block_items: Vec<Vec<block::BlockItem>>,
}

impl LayoutTree {
    pub fn new() -> Self {
        Self::default()
    }

    /// Drops every node, keeping the memory for the next frame.
    pub fn clear(&mut self) {
        // payloads stay initialized; every node reused by a new frame must miss.
        for cache in self.caches.iter_mut().take(self.links.len()) {
            cache.clear();
        }
        self.styles.clear();
        self.links.clear();
        self.children.clear();
        self.unrounded.clear();
        self.rounded.clear();
    }

    pub fn len(&self) -> usize {
        self.links.len()
    }

    pub fn is_empty(&self) -> bool {
        self.links.is_empty()
    }

    /// Adds a node over `children`, which must not have a parent yet,
    /// with the style `fill` writes over the default one.
    #[inline]
    pub fn new_node(&mut self, children: &[NodeId], fill: impl FnOnce(&mut Style)) -> NodeId {
        self.push(children, NONE, fill)
    }

    /// Adds a leaf whose content size `measure` tells: the measure
    /// function is called with `measure` to ask for it.
    #[inline]
    pub fn new_measured(&mut self, measure: u32, fill: impl FnOnce(&mut Style)) -> NodeId {
        debug_assert_ne!(measure, NONE);
        self.push(&[], measure, fill)
    }

    #[inline]
    fn push(&mut self, children: &[NodeId], measure: u32, fill: impl FnOnce(&mut Style)) -> NodeId {
        let id = u32::try_from(self.links.len()).expect("fewer than 2^32 nodes");
        let first_child = u32::try_from(self.children.len()).expect("fewer than 2^32 children");
        for child in children {
            self.links[child.ix()].parent = id;
        }
        self.children.extend_from_slice(children);
        self.links.push(Links {
            first_child,
            child_count: children.len() as u32,
            parent: NONE,
            measure,
        });
        self.styles.push(Style::DEFAULT);
        fill(self.styles.last_mut().expect("just pushed"));
        NodeId(id)
    }

    #[inline]
    pub fn style(&self, node: NodeId) -> &Style {
        &self.styles[node.ix()]
    }

    #[inline]
    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        let parent = self.links[node.ix()].parent;
        (parent != NONE).then_some(NodeId(parent))
    }

    #[inline]
    pub fn children(&self, node: NodeId) -> &[NodeId] {
        let links = self.links[node.ix()];
        let first = links.first_child as usize;
        &self.children[first..first + links.child_count as usize]
    }

    /// The node's box after the last layout of its root, rounded to whole
    /// units; empty before its root is laid out.
    #[inline]
    pub fn layout(&self, node: NodeId) -> Layout {
        self.rounded.get(node.ix()).copied().unwrap_or_default()
    }

    /// Lays out the tree under `root` in `available_space`, measuring
    /// leaves with `measure`. Laying out the same root again reuses what
    /// did not change.
    pub fn compute_layout(
        &mut self,
        root: NodeId,
        available_space: Size<AvailableSpace>,
        measure: &mut Measure<'_>,
    ) {
        let len = self.links.len();
        if self.caches.len() < len {
            self.caches.resize_with(len, Cache::default);
        }
        self.unrounded.resize(len, Layout::default());
        self.rounded.resize(len, Layout::default());
        let mut engine = Engine {
            tree: self,
            measure,
        };
        engine.compute_root(root, available_space);
        self.round(root, 0., 0.);
    }

    fn round(&mut self, node: NodeId, x: f32, y: f32) {
        let unrounded = self.unrounded[node.ix()];
        let x = x + unrounded.location.x;
        let y = y + unrounded.location.y;
        self.rounded[node.ix()] = Layout {
            location: Point {
                x: unrounded.location.x.round(),
                y: unrounded.location.y.round(),
            },
            size: Size {
                width: (x + unrounded.size.width).round() - x.round(),
                height: (y + unrounded.size.height).round() - y.round(),
            },
        };
        let links = self.links[node.ix()];
        for i in links.first_child..links.first_child + links.child_count {
            let child = self.children[i as usize];
            self.round(child, x, y);
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum RunMode {
    PerformLayout,
    ComputeSize,
    PerformHiddenLayout,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum SizingMode {
    /// Size from content alone: the parent already applied the style.
    ContentSize,
    /// Size from the style first, then content.
    InherentSize,
}

/// The positive and negative margins collapsing at one edge.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct MarginSet {
    positive: f32,
    negative: f32,
}

impl MarginSet {
    pub(crate) const ZERO: Self = MarginSet {
        positive: 0.,
        negative: 0.,
    };

    #[inline]
    pub(crate) fn from_margin(margin: f32) -> Self {
        if margin >= 0. {
            MarginSet {
                positive: margin,
                negative: 0.,
            }
        } else {
            MarginSet {
                positive: 0.,
                negative: margin,
            }
        }
    }

    #[inline]
    pub(crate) fn collapse_with_margin(mut self, margin: f32) -> Self {
        if margin >= 0. {
            self.positive = self.positive.max(margin);
        } else {
            self.negative = self.negative.min(margin);
        }
        self
    }

    #[inline]
    pub(crate) fn collapse_with_set(mut self, other: Self) -> Self {
        self.positive = self.positive.max(other.positive);
        self.negative = self.negative.min(other.negative);
        self
    }

    #[inline]
    pub(crate) fn resolve(self) -> f32 {
        self.positive + self.negative
    }
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct LayoutInput {
    pub run_mode: RunMode,
    pub sizing_mode: SizingMode,
    pub known_dimensions: Size<Option<f32>>,
    pub parent_size: Size<Option<f32>>,
    pub available_space: Size<AvailableSpace>,
    /// Whether the top and bottom margins may collapse with the parent's.
    pub margins_collapse: (bool, bool),
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct LayoutOutput {
    pub size: Size<f32>,
    pub first_baseline: Option<f32>,
    pub top_margin: MarginSet,
    pub bottom_margin: MarginSet,
    pub margins_can_collapse_through: bool,
}

impl LayoutOutput {
    pub(crate) const HIDDEN: Self = LayoutOutput {
        size: Size::ZERO,
        first_baseline: None,
        top_margin: MarginSet::ZERO,
        bottom_margin: MarginSet::ZERO,
        margins_can_collapse_through: false,
    };

    #[inline]
    pub(crate) fn from_outer_size(size: Size<f32>) -> Self {
        LayoutOutput {
            size,
            ..Self::HIDDEN
        }
    }
}

/// The tree during one layout, with the measure function.
pub(crate) struct Engine<'t, 'm> {
    tree: &'t mut LayoutTree,
    measure: &'t mut Measure<'m>,
}

impl Engine<'_, '_> {
    #[inline]
    pub(crate) fn style(&self, node: NodeId) -> &Style {
        &self.tree.styles[node.ix()]
    }

    #[inline]
    pub(crate) fn child_count(&self, node: NodeId) -> usize {
        self.tree.links[node.ix()].child_count as usize
    }

    #[inline]
    pub(crate) fn child(&self, node: NodeId, index: usize) -> NodeId {
        self.tree.children[self.tree.links[node.ix()].first_child as usize + index]
    }

    #[inline]
    pub(crate) fn set_unrounded(&mut self, node: NodeId, location: Point<f32>, size: Size<f32>) {
        self.tree.unrounded[node.ix()] = Layout { location, size };
    }

    /// Asks `node` for its size along one axis.
    #[inline]
    pub(crate) fn measure_child_size(
        &mut self,
        node: NodeId,
        known_dimensions: Size<Option<f32>>,
        parent_size: Size<Option<f32>>,
        available_space: Size<AvailableSpace>,
        sizing_mode: SizingMode,
        horizontal: bool,
    ) -> f32 {
        let size = self
            .compute_child_layout(
                node,
                LayoutInput {
                    run_mode: RunMode::ComputeSize,
                    sizing_mode,
                    known_dimensions,
                    parent_size,
                    available_space,
                    margins_collapse: (false, false),
                },
            )
            .size;
        if horizontal { size.width } else { size.height }
    }

    #[inline]
    pub(crate) fn perform_child_layout(
        &mut self,
        node: NodeId,
        known_dimensions: Size<Option<f32>>,
        parent_size: Size<Option<f32>>,
        available_space: Size<AvailableSpace>,
        sizing_mode: SizingMode,
        margins_collapse: (bool, bool),
    ) -> LayoutOutput {
        self.compute_child_layout(
            node,
            LayoutInput {
                run_mode: RunMode::PerformLayout,
                sizing_mode,
                known_dimensions,
                parent_size,
                available_space,
                margins_collapse,
            },
        )
    }

    pub(crate) fn compute_child_layout(
        &mut self,
        node: NodeId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            return self.compute_hidden_layout(node);
        }
        let ix = node.ix();
        if let Some(output) = self.tree.caches[ix].get(
            inputs.known_dimensions,
            inputs.available_space,
            inputs.run_mode,
        ) {
            return output;
        }
        let has_children = self.tree.links[ix].child_count > 0;
        let output = match (self.tree.styles[ix].display, has_children) {
            (Display::None, _) => self.compute_hidden_layout(node),
            (Display::Block, true) => block::compute(self, node, inputs),
            (Display::Flex, true) => flex::compute(self, node, inputs),
            (_, false) => {
                let measure = self.tree.links[ix].measure;
                let style = &self.tree.styles[ix];
                let measure_fn = &mut *self.measure;
                leaf::compute(inputs, style, |known, available| {
                    if measure == NONE {
                        Size::ZERO
                    } else {
                        measure_fn(known, available, measure)
                    }
                })
            }
        };
        self.tree.caches[ix].store(
            inputs.known_dimensions,
            inputs.available_space,
            inputs.run_mode,
            output,
        );
        output
    }

    pub(crate) fn compute_hidden_layout(&mut self, node: NodeId) -> LayoutOutput {
        self.tree.caches[node.ix()].clear();
        self.set_unrounded(node, Point::default(), Size::ZERO);
        for i in 0..self.child_count(node) {
            let child = self.child(node, i);
            self.compute_child_layout(
                child,
                LayoutInput {
                    run_mode: RunMode::PerformHiddenLayout,
                    sizing_mode: SizingMode::InherentSize,
                    known_dimensions: Size::NONE,
                    parent_size: Size::NONE,
                    available_space: Size::MAX_CONTENT,
                    margins_collapse: (false, false),
                },
            );
        }
        LayoutOutput::HIDDEN
    }

    fn compute_root(&mut self, root: NodeId, available_space: Size<AvailableSpace>) {
        let mut known_dimensions = Size::NONE;
        let style = *self.style(root);
        let parent_size = available_space.into_options();
        if style.display == Display::Block {
            let aspect_ratio = style.aspect_ratio;
            let margin = style.margin.resolve_or_zero(parent_size.width);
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
            let clamped_style_size = style
                .size
                .resolve(parent_size)
                .apply_aspect_ratio(aspect_ratio)
                .clamp(min_size, max_size);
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
            let available_space_based_size = Size {
                width: available_space
                    .width
                    .into_option()
                    .map(|width| width - margin.horizontal()),
                height: None,
            };
            known_dimensions = known_dimensions
                .or(min_max_definite_size)
                .or(clamped_style_size)
                .or(available_space_based_size)
                .max_f32(padding_border_size);
        }
        let output = self.perform_child_layout(
            root,
            known_dimensions,
            parent_size,
            available_space,
            SizingMode::InherentSize,
            (false, false),
        );
        self.set_unrounded(root, Point::default(), output.size);
    }
}
