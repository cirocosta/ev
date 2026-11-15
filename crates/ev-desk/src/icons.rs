//! The icons of the chrome. The old viewer draws Lucide's SVG paths; the
//! new stack has no vector paths, so each icon is rasterized once per
//! device size through `ev-raster`'s SVG rasterizer, kept in the glyph
//! atlas as a coverage mask, and tinted by a palette slot, so a theme
//! switch repaints nothing.
//!
//! A node of the frame carries the icon: the declaration notes a
//! [`Mark`] (the node's id and what to draw), and `paint` draws every
//! mark centered in its node's rectangle, above the toolkit's tree and
//! its hover overlays, below floating layers. A menu that needs an icon
//! therefore declares its node at the top level of the frame.

use ev_draw::atlas::{Atlas, GlyphKey, GlyphSlot};
use ev_draw::color::Paint;
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect};
use ev_draw::instance::Instance;
use ev_draw::text::FontId;
use ev_raster::svg::Svg;
use ev_ui::{Id, PaintCx};

/// An icon of the chrome.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Icon {
    /// The sidebar's toggle.
    PanelLeft,
    /// The right panel's toggle.
    PanelRight,
    /// The notification bell.
    Bell,
    /// The plus of "New".
    Plus,
    /// The search field's magnifier.
    Search,
    /// A menu's chevron.
    ChevronDown,
    /// The breadcrumb's separator.
    ChevronRight,
    /// Clears a search, closes a tab.
    X,
    /// Marks the chosen item of a menu.
    Check,
    /// Compact mode.
    FoldVertical,
    /// The timeline.
    ChartGantt,
    /// Stop.
    Square,
    /// The empty page's mark.
    MessageSquarePlus,
}

const SOURCES: [(Icon, &str); 13] = [
    (
        Icon::PanelLeft,
        include_str!("../assets/icons/panel-left.svg"),
    ),
    (
        Icon::PanelRight,
        include_str!("../assets/icons/panel-right.svg"),
    ),
    (Icon::Bell, include_str!("../assets/icons/bell.svg")),
    (Icon::Plus, include_str!("../assets/icons/plus.svg")),
    (Icon::Search, include_str!("../assets/icons/search.svg")),
    (
        Icon::ChevronDown,
        include_str!("../assets/icons/chevron-down.svg"),
    ),
    (
        Icon::ChevronRight,
        include_str!("../assets/icons/chevron-right.svg"),
    ),
    (Icon::X, include_str!("../assets/icons/x.svg")),
    (Icon::Check, include_str!("../assets/icons/check.svg")),
    (
        Icon::FoldVertical,
        include_str!("../assets/icons/fold-vertical.svg"),
    ),
    (
        Icon::ChartGantt,
        include_str!("../assets/icons/chart-gantt.svg"),
    ),
    (Icon::Square, include_str!("../assets/icons/square.svg")),
    (
        Icon::MessageSquarePlus,
        include_str!("../assets/icons/message-square-plus.svg"),
    ),
];

/// The pseudo font the atlas keys icons by: no text uses it.
const ICON_FONT: FontId = FontId(u16::MAX);

/// An icon to draw in the node `id`, `size` points square, in the palette
/// slot `slot`.
#[derive(Copy, Clone, Debug)]
pub struct Mark {
    /// The node, as `Ui::scoped` names it.
    pub id: Id,
    /// What to draw.
    pub icon: Icon,
    /// The side, in points.
    pub size: f32,
    /// The palette slot of the ink.
    pub slot: u8,
}

/// The icons, parsed on first use.
pub struct Icons {
    atlas: Atlas,
    svgs: Vec<Option<Svg>>,
}

impl Icons {
    /// Icons that draw through `atlas`.
    pub fn new(atlas: Atlas) -> Self {
        Self {
            atlas,
            svgs: SOURCES.iter().map(|_| None).collect(),
        }
    }

    fn index(icon: Icon) -> usize {
        SOURCES.iter().position(|(i, _)| *i == icon).unwrap_or(0)
    }

    /// The atlas slot of `icon` at `px` device pixels.
    fn slot(&mut self, icon: Icon, px: u32) -> GlyphSlot {
        let at = Self::index(icon);
        if self.svgs[at].is_none() {
            self.svgs[at] = ev_raster::svg::prepare(SOURCES[at].1).ok();
        }
        let svg = self.svgs[at].as_ref();
        let key = GlyphKey {
            font: ICON_FONT,
            glyph: u32::try_from(at).unwrap_or(0),
            size_q: u16::try_from(px.saturating_mul(4)).unwrap_or(u16::MAX),
            subpixel: 0,
        };
        self.atlas.glyph(key, &mut |bitmap| {
            let Some(raster) = svg.and_then(|svg| svg.render(px, px).ok()) else {
                return;
            };
            bitmap.width = u16::try_from(raster.width).unwrap_or(0);
            bitmap.height = u16::try_from(raster.height).unwrap_or(0);
            bitmap.left = 0;
            bitmap.top = 0;
            bitmap.color = false;
            bitmap
                .data
                .extend(raster.rgba.as_chunks::<4>().0.iter().map(|p| p[3]));
        })
    }

    /// Draws the marks, each centered in its node, on whole device pixels.
    pub fn paint(&mut self, cx: &mut PaintCx, marks: &[Mark]) {
        if marks.is_empty() {
            return;
        }
        let scale = cx.scale().0;
        let slot = cx
            .frame()
            .slot(Slot::new(Point::default(), Rect::default(), 1.0));
        for mark in marks {
            let Some(node) = cx.rect(mark.id) else {
                continue;
            };
            // the SVG rasterizer limits a raster to twice the icon's own
            // size (24 points): that is far above any size used here
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let px = (mark.size * scale).round().max(1.0) as u32;
            let glyph = self.slot(mark.icon, px);
            #[allow(clippy::cast_precision_loss)] // a few dozen pixels
            let side = px as f32 / scale;
            let x = ((node.x + (node.w - side) / 2.0) * scale).round() / scale;
            let y = ((node.y + (node.h - side) / 2.0) * scale).round() / scale;
            let instance = Instance::glyph(
                Rect::new(x, y, side, side),
                glyph,
                Paint::indexed(mark.slot),
            );
            cx.frame().mid(instance, slot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_parses_and_draws_something() {
        for (icon, source) in SOURCES {
            let svg = ev_raster::svg::prepare(source).expect("a valid SVG");
            let raster = svg.render(26, 26).expect("a raster");
            assert!(
                raster.rgba.as_chunks::<4>().0.iter().any(|p| p[3] > 0),
                "{icon:?} drew nothing"
            );
        }
    }

    #[test]
    fn sources_are_listed_once() {
        for (at, (icon, _)) in SOURCES.iter().enumerate() {
            assert_eq!(Icons::index(*icon), at);
        }
    }
}
