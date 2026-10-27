//! The layout style of a node: only the properties ev lays out with, in
//! device pixels, small enough to copy into the arena every frame.

use crate::geom::{Point, Rect, Size};

/// A length that may be automatic.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub enum Dimension {
    #[default]
    Auto,
    Length(f32),
    /// A fraction of the containing block, 1.0 for all of it.
    Percent(f32),
}

/// A length that is never automatic.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum LengthPercentage {
    Length(f32),
    Percent(f32),
}

impl Default for LengthPercentage {
    fn default() -> Self {
        Self::Length(0.)
    }
}

impl Dimension {
    /// The length against `basis`, or none for auto or an unknown basis.
    #[inline]
    pub(crate) fn resolve(self, basis: Option<f32>) -> Option<f32> {
        match self {
            Self::Auto => None,
            Self::Length(length) => Some(length),
            Self::Percent(fraction) => basis.map(|basis| basis * fraction),
        }
    }

    /// As [`Dimension::resolve`] with a known basis, for margins, which
    /// resolve a percentage even when the basis came from a fallback.
    #[inline]
    pub(crate) fn resolve_to_option(self, basis: f32) -> Option<f32> {
        match self {
            Self::Auto => None,
            Self::Length(length) => Some(length),
            Self::Percent(fraction) => Some(basis * fraction),
        }
    }

    #[inline]
    pub(crate) fn resolve_or_zero(self, basis: Option<f32>) -> f32 {
        self.resolve(basis).unwrap_or(0.)
    }

    #[inline]
    pub(crate) fn is_auto(self) -> bool {
        self == Self::Auto
    }
}

impl LengthPercentage {
    #[inline]
    pub(crate) fn resolve(self, basis: Option<f32>) -> Option<f32> {
        match self {
            Self::Length(length) => Some(length),
            Self::Percent(fraction) => basis.map(|basis| basis * fraction),
        }
    }

    #[inline]
    pub(crate) fn resolve_or_zero(self, basis: Option<f32>) -> f32 {
        self.resolve(basis).unwrap_or(0.)
    }
}

impl Size<Dimension> {
    pub const AUTO: Self = Size {
        width: Dimension::Auto,
        height: Dimension::Auto,
    };

    #[inline]
    pub(crate) fn resolve(self, basis: Size<Option<f32>>) -> Size<Option<f32>> {
        Size {
            width: self.width.resolve(basis.width),
            height: self.height.resolve(basis.height),
        }
    }
}

impl Rect<Dimension> {
    /// Every side against the same basis, as CSS resolves margins.
    #[inline]
    pub(crate) fn resolve_or_zero(self, basis: Option<f32>) -> Rect<f32> {
        self.map(|side| side.resolve_or_zero(basis))
    }
}

impl Rect<LengthPercentage> {
    #[inline]
    pub(crate) fn resolve_or_zero(self, basis: Option<f32>) -> Rect<f32> {
        self.map(|side| side.resolve_or_zero(basis))
    }
}

impl Size<LengthPercentage> {
    #[inline]
    pub(crate) fn resolve_or_zero(self, basis: Size<Option<f32>>) -> Size<f32> {
        Size {
            width: self.width.resolve_or_zero(basis.width),
            height: self.height.resolve_or_zero(basis.height),
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Display {
    #[default]
    Block,
    Flex,
    None,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Position {
    #[default]
    Relative,
    Absolute,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Overflow {
    #[default]
    Visible,
    Clip,
    Hidden,
    Scroll,
}

impl Overflow {
    /// Hidden and scroll boxes take an automatic minimum size of zero.
    #[inline]
    pub(crate) fn is_scroll_container(self) -> bool {
        matches!(self, Self::Hidden | Self::Scroll)
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum FlexDirection {
    #[default]
    Row,
    Column,
    RowReverse,
    ColumnReverse,
}

impl FlexDirection {
    #[inline]
    pub(crate) fn is_row(self) -> bool {
        matches!(self, Self::Row | Self::RowReverse)
    }

    #[inline]
    pub(crate) fn is_reverse(self) -> bool {
        matches!(self, Self::RowReverse | Self::ColumnReverse)
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum FlexWrap {
    #[default]
    NoWrap,
    Wrap,
    WrapReverse,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AlignItems {
    Start,
    End,
    FlexStart,
    FlexEnd,
    Center,
    Baseline,
    Stretch,
}

pub type AlignSelf = AlignItems;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AlignContent {
    Start,
    End,
    FlexStart,
    FlexEnd,
    Center,
    Stretch,
    SpaceBetween,
    SpaceEvenly,
    SpaceAround,
}

pub type JustifyContent = AlignContent;

/// A node's layout style. Lengths are in the units the tree lays out in.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Style {
    pub display: Display,
    pub position: Position,
    pub overflow: Point<Overflow>,
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub align_items: Option<AlignItems>,
    pub align_self: Option<AlignSelf>,
    pub align_content: Option<AlignContent>,
    pub justify_content: Option<JustifyContent>,
    pub inset: Rect<Dimension>,
    pub size: Size<Dimension>,
    pub min_size: Size<Dimension>,
    pub max_size: Size<Dimension>,
    /// Width over height.
    pub aspect_ratio: Option<f32>,
    pub margin: Rect<Dimension>,
    pub padding: Rect<LengthPercentage>,
    pub border: Rect<LengthPercentage>,
    pub gap: Size<LengthPercentage>,
    pub flex_basis: Dimension,
    pub flex_grow: f32,
    pub flex_shrink: f32,
}

impl Default for Style {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Style {
    pub const DEFAULT: Self = Style {
        display: Display::Block,
        position: Position::Relative,
        overflow: Point {
            x: Overflow::Visible,
            y: Overflow::Visible,
        },
        flex_direction: FlexDirection::Row,
        flex_wrap: FlexWrap::NoWrap,
        align_items: None,
        align_self: None,
        align_content: None,
        justify_content: None,
        inset: Rect {
            left: Dimension::Auto,
            right: Dimension::Auto,
            top: Dimension::Auto,
            bottom: Dimension::Auto,
        },
        size: Size::AUTO,
        min_size: Size::AUTO,
        max_size: Size::AUTO,
        aspect_ratio: None,
        margin: Rect {
            left: Dimension::Length(0.),
            right: Dimension::Length(0.),
            top: Dimension::Length(0.),
            bottom: Dimension::Length(0.),
        },
        padding: Rect {
            left: LengthPercentage::Length(0.),
            right: LengthPercentage::Length(0.),
            top: LengthPercentage::Length(0.),
            bottom: LengthPercentage::Length(0.),
        },
        border: Rect {
            left: LengthPercentage::Length(0.),
            right: LengthPercentage::Length(0.),
            top: LengthPercentage::Length(0.),
            bottom: LengthPercentage::Length(0.),
        },
        gap: Size {
            width: LengthPercentage::Length(0.),
            height: LengthPercentage::Length(0.),
        },
        flex_basis: Dimension::Auto,
        flex_grow: 0.,
        flex_shrink: 1.,
    };

    #[inline]
    pub(crate) fn is_scroll_container(&self) -> bool {
        self.overflow.x.is_scroll_container() || self.overflow.y.is_scroll_container()
    }
}
