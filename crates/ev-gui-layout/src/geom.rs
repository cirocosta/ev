//! The small geometry the algorithms work in: device pixels as `f32`,
//! with `None` for a size not yet known.

/// A width and a height.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Size<T> {
    pub width: T,
    pub height: T,
}

/// An x and a y.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Point<T> {
    pub x: T,
    pub y: T,
}

/// The four sides of a box.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Rect<T> {
    pub left: T,
    pub right: T,
    pub top: T,
    pub bottom: T,
}

/// The space a node may take along an axis.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub enum AvailableSpace {
    Definite(f32),
    #[default]
    MinContent,
    MaxContent,
}

impl AvailableSpace {
    #[inline]
    pub fn is_definite(self) -> bool {
        matches!(self, Self::Definite(_))
    }

    #[inline]
    pub fn into_option(self) -> Option<f32> {
        match self {
            Self::Definite(value) => Some(value),
            _ => None,
        }
    }

    #[inline]
    pub(crate) fn maybe_set(self, value: Option<f32>) -> Self {
        match value {
            Some(value) => Self::Definite(value),
            None => self,
        }
    }

    #[inline]
    pub(crate) fn map_definite(self, f: impl FnOnce(f32) -> f32) -> Self {
        match self {
            Self::Definite(value) => Self::Definite(f(value)),
            _ => self,
        }
    }

    #[inline]
    pub(crate) fn sub(self, rhs: f32) -> Self {
        self.map_definite(|value| value - rhs)
    }

    #[inline]
    pub(crate) fn clamp(self, min: Option<f32>, max: Option<f32>) -> Self {
        self.map_definite(|value| value.clamp_opt(min, max))
    }

    #[inline]
    pub(crate) fn max_opt(self, rhs: Option<f32>) -> Self {
        match rhs {
            Some(rhs) => self.map_definite(|value| value.max(rhs)),
            None => self,
        }
    }
}

impl Size<AvailableSpace> {
    pub const MAX_CONTENT: Self = Size {
        width: AvailableSpace::MaxContent,
        height: AvailableSpace::MaxContent,
    };

    #[inline]
    pub(crate) fn into_options(self) -> Size<Option<f32>> {
        Size {
            width: self.width.into_option(),
            height: self.height.into_option(),
        }
    }
}

impl<T: Copy> Size<T> {
    #[inline]
    pub(crate) fn main(self, row: bool) -> T {
        if row { self.width } else { self.height }
    }

    #[inline]
    pub(crate) fn cross(self, row: bool) -> T {
        if row { self.height } else { self.width }
    }

    #[inline]
    pub(crate) fn set_main(&mut self, row: bool, value: T) {
        if row {
            self.width = value;
        } else {
            self.height = value;
        }
    }

    #[inline]
    pub(crate) fn set_cross(&mut self, row: bool, value: T) {
        if row {
            self.height = value;
        } else {
            self.width = value;
        }
    }

    #[inline]
    pub(crate) fn with_main(mut self, row: bool, value: T) -> Self {
        self.set_main(row, value);
        self
    }

    #[inline]
    pub(crate) fn with_cross(mut self, row: bool, value: T) -> Self {
        self.set_cross(row, value);
        self
    }

    #[inline]
    pub(crate) fn map<U>(self, mut f: impl FnMut(T) -> U) -> Size<U> {
        Size {
            width: f(self.width),
            height: f(self.height),
        }
    }
}

impl Size<f32> {
    pub const ZERO: Self = Size {
        width: 0.,
        height: 0.,
    };

    #[inline]
    pub(crate) fn some(self) -> Size<Option<f32>> {
        self.map(Some)
    }
}

impl Size<Option<f32>> {
    pub const NONE: Self = Size {
        width: None,
        height: None,
    };

    #[inline]
    pub(crate) fn or(self, other: Self) -> Self {
        Size {
            width: self.width.or(other.width),
            height: self.height.or(other.height),
        }
    }

    #[inline]
    pub(crate) fn unwrap_or(self, other: Size<f32>) -> Size<f32> {
        Size {
            width: self.width.unwrap_or(other.width),
            height: self.height.unwrap_or(other.height),
        }
    }

    #[inline]
    pub(crate) fn clamp(self, min: Self, max: Self) -> Self {
        Size {
            width: self.width.clamp_opt(min.width, max.width),
            height: self.height.clamp_opt(min.height, max.height),
        }
    }

    #[inline]
    pub(crate) fn max_f32(self, rhs: Size<f32>) -> Self {
        Size {
            width: self.width.map(|w| w.max(rhs.width)),
            height: self.height.map(|h| h.max(rhs.height)),
        }
    }

    #[inline]
    pub(crate) fn sub_size(self, rhs: Size<f32>) -> Self {
        Size {
            width: self.width.map(|w| w - rhs.width),
            height: self.height.map(|h| h - rhs.height),
        }
    }

    /// Fills the unknown side from the known one by `ratio` (width over
    /// height), when exactly one is known.
    #[inline]
    pub(crate) fn apply_aspect_ratio(self, ratio: Option<f32>) -> Self {
        match (ratio, self.width, self.height) {
            (Some(ratio), Some(width), None) => Size {
                width: Some(width),
                height: Some(width / ratio),
            },
            (Some(ratio), None, Some(height)) => Size {
                width: Some(height * ratio),
                height: Some(height),
            },
            _ => self,
        }
    }
}

impl<T: Copy> Rect<T> {
    #[inline]
    pub(crate) fn main_start(self, row: bool) -> T {
        if row { self.left } else { self.top }
    }

    #[inline]
    pub(crate) fn main_end(self, row: bool) -> T {
        if row { self.right } else { self.bottom }
    }

    #[inline]
    pub(crate) fn cross_start(self, row: bool) -> T {
        if row { self.top } else { self.left }
    }

    #[inline]
    pub(crate) fn cross_end(self, row: bool) -> T {
        if row { self.bottom } else { self.right }
    }

    #[inline]
    pub(crate) fn map<U>(self, mut f: impl FnMut(T) -> U) -> Rect<U> {
        Rect {
            left: f(self.left),
            right: f(self.right),
            top: f(self.top),
            bottom: f(self.bottom),
        }
    }
}

impl Rect<f32> {
    pub const ZERO: Self = Rect {
        left: 0.,
        right: 0.,
        top: 0.,
        bottom: 0.,
    };

    #[inline]
    pub(crate) fn horizontal(self) -> f32 {
        self.left + self.right
    }

    #[inline]
    pub(crate) fn vertical(self) -> f32 {
        self.top + self.bottom
    }

    #[inline]
    pub(crate) fn sum_axes(self) -> Size<f32> {
        Size {
            width: self.horizontal(),
            height: self.vertical(),
        }
    }

    #[inline]
    pub(crate) fn main_sum(self, row: bool) -> f32 {
        if row {
            self.horizontal()
        } else {
            self.vertical()
        }
    }

    #[inline]
    pub(crate) fn cross_sum(self, row: bool) -> f32 {
        if row {
            self.vertical()
        } else {
            self.horizontal()
        }
    }
}

impl std::ops::Add for Rect<f32> {
    type Output = Self;

    #[inline]
    fn add(self, rhs: Self) -> Self {
        Rect {
            left: self.left + rhs.left,
            right: self.right + rhs.right,
            top: self.top + rhs.top,
            bottom: self.bottom + rhs.bottom,
        }
    }
}

impl std::ops::Add for Size<f32> {
    type Output = Self;

    #[inline]
    fn add(self, rhs: Self) -> Self {
        Size {
            width: self.width + rhs.width,
            height: self.height + rhs.height,
        }
    }
}

/// CSS arithmetic over possibly unknown values: an unknown operand on the
/// right leaves the left as it is; an unknown left stays unknown.
pub(crate) trait MaybeMath<Rhs> {
    fn min_opt(self, rhs: Rhs) -> Self;
    fn max_opt(self, rhs: Rhs) -> Self;
    fn clamp_opt(self, min: Rhs, max: Rhs) -> Self;
    fn sub_opt(self, rhs: Rhs) -> Self;
}

impl MaybeMath<Option<f32>> for Option<f32> {
    #[inline]
    fn min_opt(self, rhs: Option<f32>) -> Self {
        match (self, rhs) {
            (Some(l), Some(r)) => Some(l.min(r)),
            _ => self,
        }
    }

    #[inline]
    fn max_opt(self, rhs: Option<f32>) -> Self {
        match (self, rhs) {
            (Some(l), Some(r)) => Some(l.max(r)),
            _ => self,
        }
    }

    #[inline]
    fn clamp_opt(self, min: Option<f32>, max: Option<f32>) -> Self {
        self.map(|value| value.clamp_opt(min, max))
    }

    #[inline]
    fn sub_opt(self, rhs: Option<f32>) -> Self {
        match (self, rhs) {
            (Some(l), Some(r)) => Some(l - r),
            _ => self,
        }
    }
}

impl MaybeMath<Option<f32>> for f32 {
    #[inline]
    fn min_opt(self, rhs: Option<f32>) -> Self {
        match rhs {
            Some(rhs) => self.min(rhs),
            None => self,
        }
    }

    #[inline]
    fn max_opt(self, rhs: Option<f32>) -> Self {
        match rhs {
            Some(rhs) => self.max(rhs),
            None => self,
        }
    }

    /// `min(max)` then `max(min)`, so a min above the max wins.
    #[inline]
    fn clamp_opt(self, min: Option<f32>, max: Option<f32>) -> Self {
        match (min, max) {
            (Some(min), Some(max)) => self.min(max).max(min),
            (None, Some(max)) => self.min(max),
            (Some(min), None) => self.max(min),
            (None, None) => self,
        }
    }

    #[inline]
    fn sub_opt(self, rhs: Option<f32>) -> Self {
        match rhs {
            Some(rhs) => self - rhs,
            None => self,
        }
    }
}
