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
//! and the clicks) and draws the scrim and panel. The reserved picture
//! paints in the same float. The thumbnail shows while the full image
//! loads in the image store.

use std::sync::Arc;

use ev_draw::color::{Paint, Rgba};
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect};
use ev_draw::image::{ImageDraw, ImageState};
use ev_live::SessionKey;
use ev_ui::{Align, Anchor, Edges, Id, PaintCx, Role, Sizing, Style, Ui};

use crate::app::Desk;
use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::popup::Popup;
use crate::feed::paint::fmt;
use crate::pane_ops::Origin;
use crate::pictures::Variant;
use crate::theme::slots;

/// The picture the preview shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    /// The session that owns the blob.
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
    /// The modal whose paint can show the picture.
    pub float: Option<Id>,
    /// The nodes of the panel and the picture.
    pub nodes: Option<(Id, Id)>,
    dismiss: [Option<Id>; 2],
    annotate: Option<Id>,
    /// The rectangles the panel and the picture were drawn in.
    pub drawn: Option<(Rect, Rect)>,
}

impl Desk {
    /// Opens the preview of an image of `session`.
    pub fn open_preview(&mut self, preview: Preview) {
        self.open_preview_in(preview, None);
    }

    pub(crate) fn open_preview_in(&mut self, preview: Preview, origin: Option<Origin>) {
        // the full picture loads now; the thumbnail is already there
        self.pictures
            .request(&preview.session, &preview.blob, Variant::Full, None);
        self.preview = Some((preview, origin));
        self.again = true;
    }

    /// Closes the preview.
    pub fn close_preview(&mut self) {
        if self.preview.take().is_some() {
            self.preview_frame = Placed::default();
            self.again = true;
        }
    }

    /// The preview that shows, if one does.
    pub fn preview(&self) -> Option<&Preview> {
        self.preview.as_ref().map(|(preview, _)| preview)
    }

    /// The rectangles the last frame drew the preview's panel and picture
    /// in; `None` when it drew no preview.
    pub fn preview_drawn(&self) -> Option<(Rect, Rect)> {
        self.preview.as_ref()?;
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
        let Some((preview, origin)) = self.preview.clone() else {
            return;
        };
        let modal = Id::new("preview");
        let clicked = |id| ui.response_full(id).clicked();
        if ui.dismissed(modal)
            || self
                .preview_frame
                .dismiss
                .into_iter()
                .flatten()
                .any(clicked)
            || (self.preview_frame.annotate.is_some_and(clicked)
                && origin.is_some_and(|origin| self.open_photo_canvas(origin, preview.clone())))
        {
            self.close_preview();
            return;
        }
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
        let annotatable = origin
            .and_then(|origin| self.canvas_destination(origin))
            .is_some();
        let mut placed = Placed {
            float: Some(ui.scoped(modal)),
            ..Placed::default()
        };
        ui.modal(
            modal,
            Anchor::Window {
                x: Align::Start,
                y: Align::Start,
                offset: Point::default(),
            },
            &covering.clone().fill(SCRIM),
            |ui| {
                // the scrim: a click on it dismisses
                let scrim = ui.clickable(
                    Id::new("scrim"),
                    Role::Button,
                    "Close preview",
                    &covering,
                    |ui, _| {
                        let panel = Popup::PALETTE
                            .panel()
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
                                    placed.dismiss[1] =
                                        Some(ui.button(Id::new("close"), "Close").id());
                                    if annotatable {
                                        let id = Id::new("annotate");
                                        placed.annotate = Some(ui.scoped(id));
                                        button(
                                            ui,
                                            &self.styles,
                                            None,
                                            id,
                                            Button::new(Kind::Primary, "Annotate"),
                                        );
                                    }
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
                        placed.nodes = picture.map(|picture| (shown.id(), picture));
                    },
                );
                placed.dismiss[0] = Some(scrim.id());
            },
        );
        self.preview_frame = placed;
    }

    /// Draws the image over the modal's panel and below its controls.
    pub(crate) fn paint_preview(&mut self, cx: &mut PaintCx, float: Id) {
        if self.preview_frame.float != Some(float) {
            return;
        }
        let Some(preview) = self.preview() else {
            return;
        };
        let Some((panel, image_node)) = self.preview_frame.nodes else {
            return;
        };
        let (Some(panel), Some(picture), Some(clip)) =
            (cx.rect(panel), cx.rect(image_node), cx.clip(image_node))
        else {
            return;
        };
        let key = crate::pictures::Pictures::key(&preview.blob, Variant::Full);
        let thumb = crate::pictures::Pictures::key(&preview.blob, Variant::Thumb);
        self.preview_frame.drawn = Some((panel, picture));
        let frame = cx.frame();
        let slot = frame.slot(Slot::new(Point::default(), picture.intersect(clip), 1.0));
        // the thumbnail stands in until the full picture is ready, and
        // the panel shows through where there is neither
        frame.image(
            ImageDraw::new(picture, key).fallback(thumb).radius(10.0),
            slot,
        );
    }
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
