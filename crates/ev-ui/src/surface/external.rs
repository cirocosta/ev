//! Work hints for an externally positioned surface. They are not presentation.

use ev_draw::geom::Scale;

/// A bounded prepare window chosen before final page resolution.
/// No rectangle or paint/hit capability is exposed. Placement may expose
/// different rows after prepares update the index's exact heights.
pub struct SurfaceWorkArea {
    pub(crate) width: f32,
    pub(crate) scale: Scale,
    pub(crate) height: f32,
    pub(crate) offset: f64,
    pub(crate) visible: bool,
}

impl SurfaceWorkArea {
    /// Final pixel-snapped full shaping width, independent of clipping.
    pub fn full_width(&self) -> f32 {
        self.width
    }
    /// Scale used to choose the prepare window and its full width.
    pub fn scale(&self) -> Scale {
        self.scale
    }
    /// Estimated exposed height; not final presentation geometry.
    pub fn view_height(&self) -> f32 {
        self.height
    }
    /// Estimated content position at the prepare window's top.
    pub fn content_offset(&self) -> f64 {
        self.offset
    }
    /// Whether this work window intersects the page, before height updates.
    pub fn is_visible(&self) -> bool {
        self.visible
    }
}
