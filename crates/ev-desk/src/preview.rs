//! The image preview over the window: what a click on a thumbnail opens.
//!
//! It follows the product's: the picture on a panel under a caption
//! (`NAME . WxH . SIZE`) with a Close button, over a dark scrim. The
//! picture is as large as fits the window (never larger than its own
//! pixels at two to a point), the panel is at least 620 points wide, and
//! Escape, Close, or a click outside the panel dismisses it. A click on
//! the panel does not. The product has no zoom, and neither has this.
//!
//! The Ui tree holds the modal (it blocks the window below, takes Escape
//! and the clicks) and reserves the rectangle of the panel and the
//! picture; the scrim, the panel's fill and the picture are drawn from
//! `App::paint` in layers of their own above the feed and below the
//! modal's text, since the tree has no image node. The full picture loads
//! on the image store like any other, and the thumbnail shows until it is
//! there.

use std::sync::Arc;

use ev_draw::color::{Paint, Rgba};
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect};
use ev_draw::image::{ImageDraw, ImageState};
use ev_draw::instance::Instance;
use ev_live::SessionKey;
use ev_ui::{Align, Anchor, Edges, Id, PaintCx, Role, Sizing, Style, Ui};

use crate::app::Desk;
use crate::feed::paint::fmt;
use crate::pictures::{Variant, thumb_size};
use crate::theme::slots;

/// The picture the preview shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub session: SessionKey,
    /// The blob reference of the image.
    pub blob: Arc<str>,
    pub name: Arc<str>,
    pub size: u64,
    /// Pixels, 0 when the attachment does not say.
    pub width: u32,
    pub height: u32,
}

/// The least width of the panel.
const PANEL_MIN: f32 = 620.0;
/// What the picture leaves of the window around it, horizontally and
/// vertically.
const AROUND: (f32, f32) = (96.0, 120.0);
/// The scrim over the window.
const SCRIM: Rgba = Rgba::new(0, 0, 0, 184);

/// The size the picture shows at in a window of `window`: its pixels at
/// two to a point, shrunk to fit, never enlarged.
pub fn fitted(pixels: (u32, u32), window: (f32, f32)) -> (f32, f32) {
    #[allow(clippy::cast_precision_loss)] // image sides are far below 2^24
    let (w, h) = (pixels.0.max(1) as f32 / 2.0, pixels.1.max(1) as f32 / 2.0);
    let room = (
        (window.0 - AROUND.0).max(1.0),
        (window.1 - AROUND.1).max(1.0),
    );
    let scale = (room.0 / w).min(room.1 / h).clamp(0.0, 1.0);
    ((w * scale).max(1.0), (h * scale).max(1.0))
}

/// The preview in the last frame: what was declared, and what was drawn.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Placed {
    /// The nodes of the panel and the picture, and the window's size.
    pub nodes: Option<(Id, Id, (f32, f32))>,
    /// The rectangles the panel and the picture were drawn in.
    pub drawn: Option<(Rect, Rect)>,
}

impl Desk {
    /// Opens the preview of an image of `session`.
    pub fn open_preview(&mut self, preview: Preview) {
        // the full picture loads now; the thumbnail is already there
        self.pictures
            .request(&preview.session, &preview.blob, Variant::Full, None);
        self.preview = Some(preview);
        self.again = true;
    }

    /// Closes the preview.
    pub fn close_preview(&mut self) {
        if self.preview.take().is_some() {
            self.again = true;
        }
    }

    /// The preview that shows, if one does.
    pub fn preview(&self) -> Option<&Preview> {
        self.preview.as_ref()
    }

    /// The rectangles the last frame drew the preview's panel and picture
    /// in; `None` when it drew no preview.
    pub fn preview_drawn(&self) -> Option<(Rect, Rect)> {
        self.preview_frame.drawn
    }

    /// The size of the picture in the preview: from the attachment, else
    /// from what the store learned loading it, else a stand-in.
    fn preview_pixels(&self, p: &Preview) -> (u32, u32) {
        if p.width > 0 && p.height > 0 {
            return (p.width, p.height);
        }
        let key = crate::pictures::Pictures::key(&p.blob, Variant::Full);
        self.pictures.store().size(key).unwrap_or((640, 400))
    }

    /// Declares the modal for one frame, and closes the preview on the
    /// reader's request.
    pub(crate) fn declare_preview(&mut self, ui: &mut Ui) {
        let Some(preview) = self.preview.clone() else {
            return;
        };
        let window = (ui.input().size.w, ui.input().size.h);
        let (w, h) = fitted(self.preview_pixels(&preview), window);
        let t = ui.theme();
        let (caption, body) = (t.caption, t.body);
        let key = crate::pictures::Pictures::key(&preview.blob, Variant::Full);
        let failed = match self.pictures.store().peek(key) {
            ImageState::Failed(reason) => Some(reason),
            _ => None,
        };
        let covering = Style::column()
            .size(Sizing::Fixed(window.0), Sizing::Fixed(window.1))
            .align(Align::Center, Align::Center);
        let panel_width = (w + 24.0).max(PANEL_MIN).min((window.0 - 32.0).max(1.0));
        let mut close = false;
        let mut nodes = None;
        let modal = Id::new("preview");
        ui.modal(
            modal,
            Anchor::Window {
                x: Align::Start,
                y: Align::Start,
                offset: Point::default(),
            },
            &covering,
            |ui| {
                // the scrim: a click on it dismisses
                let scrim = ui.clickable(
                    Id::new("scrim"),
                    Role::Button,
                    "Close preview",
                    &covering,
                    |ui, _| {
                        let panel = Style::column()
                            .size(Sizing::Fixed(panel_width), Sizing::FIT)
                            .padding(Edges::all(12.0))
                            .gap(12.0)
                            .align(Align::Start, Align::Center);
                        // the panel absorbs its own clicks
                        let mut picture = None;
                        let shown = ui.clickable(
                            Id::new("panel"),
                            Role::Group,
                            "Preview",
                            &panel,
                            |ui, _| {
                                let line = Style::row()
                                    .size(Sizing::GROW, Sizing::FIT)
                                    .gap(12.0)
                                    .align(Align::Start, Align::Center);
                                ui.container(Id::new("caption"), &line, |ui| {
                                    let text = format!(
                                        "{} \u{b7} {}\u{d7}{} \u{b7} {}",
                                        preview.name,
                                        preview.width,
                                        preview.height,
                                        fmt::bytes(preview.size)
                                    );
                                    ui.label_truncated(Id::new("text"), &text, &body);
                                    ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
                                    let closer = ui.button(Id::new("close"), "Close");
                                    close |= closer.clicked();
                                });
                                // the id as the panel's scope makes it
                                picture = Some(ui.scoped(Id::new("picture")));
                                ui.reserve(
                                    Id::new("picture"),
                                    Role::Image,
                                    Sizing::Fixed(w),
                                    Sizing::Fixed(h),
                                );
                                if let Some(reason) = &failed {
                                    let error = ev_draw::text::TextStyle {
                                        paint: Paint::indexed(slots::FAILED),
                                        ..caption
                                    };
                                    ui.label(Id::new("error"), reason, &error, true);
                                }
                            },
                        );
                        // the panel's own id: asked for inside the panel it
                        // would name a child of the panel
                        nodes = picture.map(|picture| (shown.id(), picture));
                    },
                );
                close |= scrim.clicked();
            },
        );
        close |= ui.dismissed(modal);
        if close {
            self.close_preview();
        } else {
            // the nodes `paint` draws in
            self.preview_frame.nodes = nodes.map(|(panel, picture)| (panel, picture, window));
        }
    }

    /// Draws the scrim, the panel and the picture of the preview, each in
    /// a layer of its own above the feed.
    pub(crate) fn paint_preview(&mut self, cx: &mut PaintCx) {
        self.preview_frame.drawn = None;
        let Some(preview) = &self.preview else {
            return;
        };
        let Some((panel, picture, window)) = self.preview_frame.nodes else {
            return;
        };
        let (Some(panel), Some(picture)) = (cx.rect(panel), cx.rect(picture)) else {
            return;
        };
        self.preview_frame.drawn = Some((panel, picture));
        let full = Rect::new(0.0, 0.0, window.0, window.1);
        let key = crate::pictures::Pictures::key(&preview.blob, Variant::Full);
        let thumb = crate::pictures::Pictures::key(&preview.blob, Variant::Thumb);
        let frame = cx.frame();
        let layer = |frame: &mut ev_draw::frame::Frame| {
            frame.layer();
            frame.slot(Slot::new(Point::default(), full, 1.0))
        };
        let slot = layer(frame);
        frame.mid(Instance::quad(full, Paint::Literal(SCRIM)), slot);
        let slot = layer(frame);
        frame.mid(
            Instance::quad(panel, Paint::indexed(ev_ui::slot::RAISED))
                .radius(12.0)
                .border(1.0, Paint::indexed(ev_ui::slot::BORDER)),
            slot,
        );
        let slot = layer(frame);
        // the thumbnail stands in until the full picture is ready, and
        // the panel shows through where there is neither
        frame.image(
            ImageDraw::new(picture, key).fallback(thumb).radius(10.0),
            slot,
        );
    }
}

/// The size a thumbnail of `preview` shows at: for tests.
pub fn thumb_of(preview: &Preview) -> (f32, f32) {
    thumb_size(preview.width, preview.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_fits_the_window_and_never_grows_past_two_pixels_to_a_point() {
        // small: its own size at two to a point
        assert_eq!(fitted((400, 200), (1200.0, 800.0)), (200.0, 100.0));
        // big: as large as fits in the window less the margin
        let (w, h) = fitted((4000, 2000), (1200.0, 800.0));
        assert_eq!(w, 1200.0 - 96.0);
        assert!((h - w / 2.0).abs() < 0.01);
        // tall: limited by the height
        let (w, h) = fitted((1000, 4000), (1200.0, 800.0));
        assert_eq!(h, 800.0 - 120.0);
        assert!((w - h / 4.0).abs() < 0.01);
    }
}
