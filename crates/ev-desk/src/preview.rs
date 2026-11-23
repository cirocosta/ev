//! The image preview over the window: what a click on a thumbnail opens.
//!
//! It follows the product's: the picture on a panel under a caption
//! (`NAME . WxH . SIZE`) with a Close button, over a dark scrim. The
//! picture is as large as fits the window (never larger than its own
//! pixels at two to a point), the panel is at least 620 points wide, and
//! Escape, Close, or a click outside the panel dismisses it. A click on
//! the panel does not. Pinch and scroll move the retained image within
//! its fitted viewport; Fit returns to the opening pose.
//!
//! The Ui tree holds the modal (it blocks the window below, takes Escape
//! and the clicks) and draws the scrim and panel. The reserved picture
//! paints in the same float. The thumbnail shows while the full image
//! loads in the image store.

use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use ev_draw::color::{Paint, Rgba};
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::image::{ImageDraw, ImageKey, ImageState};
use ev_draw::instance::Instance;
use ev_host::{Event, Key, KeyState, Modifiers, ScrollPhase as Phase, ScrollUnit, Time};
use ev_live::SessionKey;
use ev_ui::{Align, Anchor, Edges, Id, PaintCx, Role, Sizing, Style, Ui};

use crate::app::Desk;
use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::popup::Popup;
use crate::feed::paint::fmt;
use crate::md_preview::expanded::viewport::Viewport;
use crate::pane_ops::Origin;
use crate::pictures::PreviewRaster;
use crate::theme::slots;

mod svg;
use svg::PreviewSvg;

/// The picture the preview shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    /// The session that owns the blob.
    pub session: SessionKey,
    /// The attachment's blob reference, empty for a workspace image.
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
const AROUND: (f32, f32) = (96.0, 152.0);
/// The scrim over the window.
const SCRIM: Rgba = Rgba::new(0, 0, 0, 184);
// wheel packets may have no end phase; allow a quiet interval for inertia too.
const SVG_SETTLE: Duration = Duration::from_millis(120);

/// The size the picture shows at in a window of `window`: its pixels at
/// two to a point, shrunk to fit, never enlarged.
fn fitted(pixels: (u32, u32), window: (f32, f32), backing: f32) -> (f32, f32) {
    let (w, h) = pixel_points(pixels, backing.max(2.0));
    fit_points((w, h), window)
}

fn fit_points((w, h): (f32, f32), window: (f32, f32)) -> (f32, f32) {
    let room = (
        (window.0 - AROUND.0).max(1.0),
        (window.1 - AROUND.1).max(1.0),
    );
    let scale = (room.0 / w).min(room.1 / h).clamp(0.0, 1.0);
    (w * scale, h * scale)
}

#[allow(clippy::cast_precision_loss)] // decoded source sides are bounded
fn pixel_points((w, h): (u32, u32), backing: f32) -> (f32, f32) {
    (w as f32 / backing, h as f32 / backing)
}

#[derive(Clone, Copy)]
enum Zoom {
    Fit,
    Actual,
    In,
    Out,
}

impl Zoom {
    const CONTROLS: [(Self, &str); 4] = [
        (Self::Fit, "Fit"),
        (Self::Actual, "1:1"),
        (Self::Out, "−"),
        (Self::In, "+"),
    ];
}

// project the clipped portion of the transformed image into the overview.
fn minimap(picture: Rect, clip: Rect, image: Rect) -> Option<(Rect, Rect)> {
    let scale = (120.0 / picture.w)
        .min(80.0 / picture.h)
        .min((clip.w - 12.0) / picture.w)
        .min((clip.h - 12.0) / picture.h);
    let (w, h) = (picture.w * scale, picture.h * scale);
    if w < 2.0 || h < 2.0 {
        return None;
    }
    let map = Rect::new(clip.x + clip.w - w - 6.0, clip.y + 6.0, w, h);
    let visible = image.intersect(clip);
    let (sx, sy) = (w / image.w, h / image.h);
    let region = Rect::new(
        map.x + (visible.x - image.x) * sx,
        map.y + (visible.y - image.y) * sy,
        visible.w * sx,
        visible.h * sy,
    );
    Some((map, region))
}

enum Content {
    Raster(PreviewRaster),
    Svg(PreviewSvg),
}

/// The preview in the last frame: what was declared, and what was drawn.
#[derive(Default)]
pub(crate) struct Placed {
    content: Option<Content>,
    image_generation: u64,
    backing: f32,
    /// The modal whose paint can show the picture.
    pub float: Option<Id>,
    /// The nodes of the panel and the picture.
    pub nodes: Option<(Id, Id)>,
    dismiss: [Option<Id>; 2],
    annotate: Option<Id>,
    retry: Option<Id>,
    controls: [Option<Id>; 4],
    picture: Option<Rect>,
    clip: Option<Rect>,
    actual_zoom: Option<f32>,
    actual: bool,
    caption: String,
    caption_size: Option<(u32, u32)>,
    percent: String,
    viewport: Viewport,
    pinch_picture: bool,
    scroll_picture: Option<bool>,
    svg_settle_at: Option<Time>,
    /// The rectangles the panel and the picture were drawn in.
    pub drawn: Option<(Rect, Rect)>,
}

impl Placed {
    pub(crate) fn press_controls(&self) -> [Option<Id>; 9] {
        [
            self.dismiss[0],
            self.dismiss[1],
            self.controls[0],
            self.controls[1],
            self.controls[2],
            self.controls[3],
            self.annotate,
            self.retry,
            self.nodes.map(|(panel, _)| panel),
        ]
    }

    fn update_caption(&mut self, preview: &Preview, (width, height): (u32, u32)) {
        if self.caption_size != Some((width, height)) {
            self.caption_size = Some((width, height));
            self.caption.clear();
            if matches!(self.content, Some(Content::Svg(_))) {
                let _ = write!(
                    self.caption,
                    "{} · {}",
                    preview.name,
                    fmt::bytes(preview.size)
                );
            } else {
                let _ = write!(
                    self.caption,
                    "{} · {width}×{height} · {}",
                    preview.name,
                    fmt::bytes(preview.size)
                );
            }
        }
    }

    fn resize(&mut self, fit: Size, source: Option<(f32, f32)>) {
        self.viewport.resize(fit, fit);
        // use the long axis for density to avoid division by a tiny short side.
        self.actual_zoom = source.map(|(w, h)| (w.max(h) / fit.w.max(fit.h)).max(1.0));
        if self.actual {
            self.zoom(Zoom::Actual);
        } else if self.viewport.zoom > self.max_zoom() {
            self.viewport.center_zoom(self.max_zoom());
        }
    }

    fn apply_controls(&mut self, clicked: impl Fn(Id) -> bool) {
        for ((action, _), id) in Zoom::CONTROLS.into_iter().zip(self.controls) {
            if id.is_some_and(&clicked) {
                self.zoom(action);
            }
        }
    }

    fn max_zoom(&self) -> f32 {
        32.0_f32.max(self.actual_zoom.unwrap_or(1.0))
    }

    fn zoom(&mut self, action: Zoom) {
        match action {
            Zoom::Fit => {
                self.actual = false;
                self.viewport.fit();
            }
            Zoom::Actual => {
                if let Some(zoom) = self.actual_zoom {
                    self.actual = true;
                    self.viewport.center_zoom(zoom);
                }
            }
            Zoom::In | Zoom::Out => {
                let factor = if matches!(action, Zoom::In) {
                    1.25
                } else {
                    0.8
                };
                let next = (self.viewport.zoom * factor).clamp(1.0, self.max_zoom());
                if next.to_bits() != self.viewport.zoom.to_bits() {
                    self.actual = false;
                    self.viewport.center_zoom(next);
                }
            }
        }
    }
}

impl Desk {
    /// Opens the preview of an image of `session`.
    pub fn open_preview(&mut self, preview: Preview) {
        self.open_preview_in(preview, None);
    }

    pub(crate) fn open_preview_in(&mut self, preview: Preview, origin: Option<Origin>) {
        if self.canvas.is_some() || !self.begin_preview_modal() {
            return;
        }
        let raster = self
            .pictures
            .open_attachment(&preview.session, &preview.blob);
        self.install_image_preview(preview, origin, raster);
    }

    pub(crate) fn open_workspace_preview(
        &mut self,
        key: ImageKey,
        session: SessionKey,
        name: Arc<str>,
    ) -> bool {
        if self.canvas.is_some() || self.expansion.blocked() {
            return false;
        }
        let Some((raster, size)) = self.pictures.open_document_image(key) else {
            return false;
        };
        if !self.begin_preview_modal() {
            raster.remove(self.pictures.store());
            return false;
        }
        let preview = Preview {
            session,
            blob: Arc::from(""),
            name,
            size,
            width: 0,
            height: 0,
        };
        self.install_image_preview(preview, None, raster);
        true
    }

    fn install_image_preview(
        &mut self,
        preview: Preview,
        origin: Option<Origin>,
        raster: PreviewRaster,
    ) {
        self.preview_frame = Placed {
            content: Some(Content::Raster(raster)),
            ..Placed::default()
        };
        self.preview = Some((preview, origin));
        self.again = true;
    }

    pub(crate) fn open_svg_preview(
        &mut self,
        session: SessionKey,
        source: Arc<str>,
        fallback: ImageKey,
    ) {
        if self.canvas.is_some() || self.expansion.blocked() {
            return;
        }
        let size = source.len() as u64;
        let Some(svg) = PreviewSvg::open(self.pictures.store(), source, fallback) else {
            return;
        };
        if !self.begin_preview_modal() {
            return;
        }
        self.preview_frame = Placed {
            content: Some(Content::Svg(svg)),
            ..Placed::default()
        };
        self.preview = Some((
            Preview {
                session,
                blob: Arc::from(""),
                name: Arc::from("SVG"),
                size,
                width: 0,
                height: 0,
            },
            None,
        ));
        self.again = true;
    }

    /// Closes the preview.
    pub fn close_preview(&mut self) {
        if self.preview.take().is_some() {
            self.end_preview_modal();
            self.retire_attachment_raster();
            self.preview_frame = Placed::default();
            self.again = true;
        }
    }

    pub(crate) fn retire_attachment_raster(&mut self) {
        if let Some(Content::Raster(raster)) = self.preview_frame.content.take() {
            raster.remove(self.pictures.store());
        }
    }

    pub(crate) fn attachment_pixels_changed(&self) -> bool {
        self.preview.is_some()
            && self.preview_frame.image_generation != self.pictures.store().generation()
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

    pub(crate) fn preview_click_input(&mut self, cx: &mut ev_ui::EventCx, event: &Event) -> bool {
        let Event::Pointer(pointer) = event else {
            return false;
        };
        let Some(target) = cx.primary_click() else {
            return false;
        };
        if self.covered() {
            return false;
        }
        let point = Point::new(pointer.position.0, pointer.position.1);
        let Some((index, hit)) = self.tabs.iter_mut().enumerate().find_map(|(index, tab)| {
            if tab.data.presented_node != Some(target) {
                return None;
            }
            let view = tab.data.view();
            if !view.presented_clip().contains(point) {
                return None;
            }
            let surface = view.surface();
            let hit = surface.hit(point)?;
            (hit.present
                && surface.hit_is_current(&hit)
                && matches!(
                    hit.hit.and_then(crate::feed::hit::Hit::decode),
                    Some(crate::feed::hit::Hit::Preview(_) | crate::feed::hit::Hit::ExpandSvg)
                ))
            .then_some((index, hit))
        }) else {
            return false;
        };
        let Some(tab) = self.tabs.get(index) else {
            return false;
        };
        if !self.resource_visible(crate::panes::Resource::Session(tab.serial)) {
            return false;
        }
        self.feed_click_at(index, &ev_ui::Click { hit, double: false });
        if self.preview.is_none() {
            return false;
        }
        cx.handled();
        cx.request_frame();
        true
    }

    // only presented preview widgets may use the toolkit's modal click and focus handling.
    pub(crate) fn preview_routes(&self, target: Option<Id>, event: &Event) -> bool {
        let frame = &self.preview_frame;
        if frame.drawn.is_none() {
            return false;
        }
        match event {
            Event::Pointer(_) => true,
            Event::Key(key) => match key.key {
                Key::Tab => true,
                Key::Enter | Key::Space => {
                    target.is_some()
                        && frame
                            .dismiss
                            .into_iter()
                            .chain(frame.controls)
                            .chain([frame.annotate])
                            .any(|button| button == target)
                }
                _ => false,
            },
            _ => false,
        }
    }

    pub(crate) fn preview_gesture(&mut self, event: &Event, now: Time) -> bool {
        let frame = &mut self.preview_frame;
        if matches!(event, Event::Focus(false)) {
            frame.pinch_picture = false;
            frame.scroll_picture = None;
        }
        let (Some(clip), Some(picture)) = (frame.clip, frame.picture) else {
            return false;
        };
        let before = frame.viewport;
        let mut picture_gesture = false;
        match event {
            Event::Magnify(m) => {
                let point = Point::new(m.position.0, m.position.1);
                match m.phase {
                    Phase::Began => frame.pinch_picture = clip.contains(point),
                    Phase::Changed => {}
                    _ => frame.pinch_picture = false,
                }
                if frame.pinch_picture {
                    picture_gesture = true;
                    frame.viewport.magnify_bounded(
                        m.amount,
                        Point::new(point.x - picture.x, point.y - picture.y),
                        frame.max_zoom(),
                    );
                    if frame.viewport.zoom.to_bits() != before.zoom.to_bits() {
                        frame.actual = false;
                    }
                }
            }
            Event::Key(key) if key.state == KeyState::Down => {
                let action = match (key.modifiers, key.key.base_char()) {
                    (Modifiers::META, Some('0')) => Zoom::Fit,
                    (Modifiers::META, Some('1')) => Zoom::Actual,
                    (Modifiers::META, Some('-')) => Zoom::Out,
                    (mods, Some('+' | '='))
                        if mods == Modifiers::META
                            || mods == (Modifiers::META | Modifiers::SHIFT) =>
                    {
                        Zoom::In
                    }
                    _ => return false,
                };
                frame.zoom(action);
            }
            Event::Scroll(s) => {
                let inside = clip.contains(Point::new(s.position.0, s.position.1));
                let picture = match s.phase {
                    Phase::None => {
                        frame.scroll_picture = None;
                        inside
                    }
                    Phase::MayBegin | Phase::Began => {
                        frame.scroll_picture = Some(inside);
                        inside
                    }
                    Phase::Cancelled => {
                        frame.scroll_picture = None;
                        false
                    }
                    Phase::MomentumEnded => frame.scroll_picture.take().unwrap_or(false),
                    // finger-up leaves the same target in charge of inertia.
                    _ => *frame.scroll_picture.get_or_insert(inside),
                };
                if picture {
                    picture_gesture = true;
                    let unit = if s.unit == ScrollUnit::Lines {
                        24.0
                    } else {
                        1.0
                    };
                    frame.viewport.scroll((s.delta.0 * unit, s.delta.1 * unit));
                }
            }
            _ => {}
        }
        let moved = frame.viewport != before;
        if picture_gesture
            && matches!(frame.content, Some(Content::Svg(_)))
            && (moved || frame.svg_settle_at.is_some_and(|at| now < at))
        {
            frame.svg_settle_at = Some(now + SVG_SETTLE);
        }
        moved
    }

    /// The store key for the currently open image's overview.
    pub fn preview_overview_key(&self) -> Option<ev_draw::image::ImageKey> {
        Some(match self.preview_frame.content.as_ref()? {
            Content::Raster(raster) => raster.overview,
            Content::Svg(svg) => svg.key(),
        })
    }

    pub(crate) fn preview_texture_ready(&self) -> bool {
        self.preview_overview_key()
            .is_some_and(|key| matches!(self.pictures.store().peek(key), ImageState::Ready(_)))
    }

    /// Declares the modal for one frame, and closes the preview on the
    /// reader's request.
    pub(crate) fn declare_preview(&mut self, ui: &mut Ui) {
        let Some((preview, origin)) = self.preview.clone() else {
            return;
        };
        let modal = Id::new("preview");
        let clicked = |id| ui.response_full(id).clicked();
        if self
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
        let backing = ui.input().scale.0;
        let caption = ui.theme().caption;
        let Some(key) = self.preview_overview_key() else {
            return;
        };
        let store = self.pictures.store();
        if self.preview_frame.retry.is_some_and(clicked) {
            store.retry_isolated(key);
        }
        let can_retry = store.isolated_can_retry(key);
        self.preview_frame.image_generation = store.generation();
        let source = store.source_size(key);
        let dimensions = source
            .or((preview.width > 0 && preview.height > 0)
                .then_some((preview.width, preview.height)));
        let logical = match &self.preview_frame.content {
            Some(Content::Svg(svg)) => svg.logical_size(),
            _ => None,
        };
        let (w, h) = logical.map_or_else(
            || fitted(dimensions.unwrap_or((640, 400)), window, backing),
            |logical| fit_points(logical, window),
        );
        let mut placed = std::mem::take(&mut self.preview_frame);
        placed.backing = backing;
        placed.update_caption(&preview, dimensions.unwrap_or_default());
        let actual = match &placed.content {
            Some(Content::Svg(_)) => logical,
            Some(Content::Raster(raster)) if raster.has_source_pixels() => {
                source.map(|px| pixel_points(px, backing))
            }
            _ => None,
        };
        placed.resize(Size::new(w, h), actual);
        placed.apply_controls(clicked);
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
        placed.float = Some(ui.scoped(modal));
        ui.modal(
            modal,
            Anchor::Window {
                x: Align::Start,
                y: Align::Start,
                offset: Point::default(),
            },
            &covering.fill(SCRIM),
            |ui| {
                // the scrim: a click on it dismisses
                let scrim = ui.control(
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
                        let shown = ui.control(
                            Id::new("panel"),
                            Role::Group,
                            "Preview",
                            &panel,
                            |ui, _| {
                                self.declare_image_caption(ui, annotatable, &mut placed);
                                Self::declare_zoom_hud(ui, &mut placed);
                                // the id as the panel's scope makes it
                                picture = Some(ui.scoped(Id::new("picture")));
                                ui.reserve(
                                    Id::new("picture"),
                                    Role::Image,
                                    Sizing::Fixed(w),
                                    Sizing::Fixed(h),
                                );
                                placed.retry =
                                    can_retry.then(|| ui.button(Id::new("retry"), "Retry").id());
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

    fn declare_image_caption(&self, ui: &mut Ui, annotatable: bool, placed: &mut Placed) {
        let line = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(12.0)
            .align(Align::Start, Align::Center);
        let body = ui.theme().body;
        ui.container(Id::new("caption"), &line, |ui| {
            ui.label_truncated(Id::new("text"), &placed.caption, &body);
            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
            placed.dismiss[1] = Some(ui.button(Id::new("close"), "Close").id());
            placed.annotate = None;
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
    }

    fn declare_zoom_hud(ui: &mut Ui, placed: &mut Placed) {
        let style = Style::row().gap(6.0).align(Align::Start, Align::Center);
        let caption = ui.theme().caption;
        ui.container(Id::new("zoom"), &style, |ui| {
            for ((action, label), id) in Zoom::CONTROLS.into_iter().zip(&mut placed.controls) {
                let label = if matches!(action, Zoom::Actual)
                    && matches!(placed.content, Some(Content::Svg(_)))
                {
                    "100%"
                } else {
                    label
                };
                *id = if matches!(action, Zoom::Actual) && placed.actual_zoom.is_none() {
                    None
                } else {
                    Some(ui.button(Id::new(label), label).id())
                };
            }
            if let Some(actual) = placed.actual_zoom {
                placed.percent.clear();
                let _ = write!(
                    placed.percent,
                    "{:.0}%",
                    placed.viewport.zoom / actual * 100.0
                );
                ui.label(Id::new("zoom-percent"), &placed.percent, &caption, false);
            }
        });
    }

    /// Draws the image over the modal's panel and below its controls.
    #[allow(clippy::cast_precision_loss)] // decoded texture sides are bounded
    pub(crate) fn paint_preview(&mut self, cx: &mut PaintCx, float: Id) {
        if self.preview_frame.float != Some(float) {
            return;
        }
        let Some((panel, image_node)) = self.preview_frame.nodes else {
            return;
        };
        let (Some(panel), Some(picture), Some(clip)) =
            (cx.rect(panel), cx.rect(image_node), cx.clip(image_node))
        else {
            return;
        };
        let Some(content) = &mut self.preview_frame.content else {
            return;
        };
        let (key, fallback, radius) = match content {
            Content::Raster(raster) => (raster.overview, raster.fallback, 10.0),
            Content::Svg(svg) => (svg.key(), svg.fallback, 0.0),
        };
        let clip = picture.intersect(clip);
        self.preview_frame.picture = Some(picture);
        self.preview_frame.clip = Some(clip);
        let viewport = self.preview_frame.viewport;
        // layout snaps the reserved node's edges; use the unsnapped fit
        // dimensions at raster zoom so 1:1 has the source aspect on both axes.
        let extent = if matches!(content, Content::Raster(_)) && viewport.zoom > 1.0 {
            viewport.clip()
        } else {
            Rect::new(0.0, 0.0, picture.w, picture.h)
        };
        let mut draw = viewport.image(
            ImageDraw::new(extent, key)
                .fallback(fallback)
                .radius(radius),
        );
        draw.rect = draw.rect.translate(picture.x, picture.y);
        self.preview_frame.drawn = Some((panel, draw.rect));
        if clip.is_empty() {
            return;
        }
        let gesturing = self.preview_frame.svg_settle_at.is_some_and(|at| {
            if cx.now() < at {
                cx.request_frame_at(at);
                true
            } else {
                false
            }
        });
        if !gesturing {
            self.preview_frame.svg_settle_at = None;
        }
        let frame = cx.frame();
        let slot = frame.slot(Slot::new(Point::default(), clip, 1.0));
        // the thumbnail stands in until the full picture is ready, and
        // the panel shows through where there is neither
        // replace rather than overlay: translucent source pixels must only
        // blend once. The renderer can still use the overview during upload.
        let store = self.pictures.store();
        let image = draw.rect;
        let mut partition = None;
        if let Content::Svg(svg) = content {
            if let Some(detail) = svg.detail(
                store,
                &mut self.svg_detail_admission,
                image,
                clip,
                self.preview_frame.backing,
                gesturing,
            ) {
                draw = detail;
            }
        } else if let Content::Raster(raster) = content
            && let Some((width, height)) = store.size(key)
            && (draw.rect.w * self.preview_frame.backing > width as f32 + 0.5
                || draw.rect.h * self.preview_frame.backing > height as f32 + 0.5)
            && let Some((detail, covered)) =
                raster.detail(store, draw, clip, self.preview_frame.backing)
        {
            partition = Some((detail, covered));
        }
        if let Some((detail, covered)) = partition {
            for strip in overview_strips(clip, covered) {
                if !strip.is_empty() {
                    let slot = frame.slot(Slot::new(Point::default(), strip, 1.0));
                    frame.image(draw, slot);
                }
            }
            let slot = frame.slot(Slot::new(Point::default(), covered, 1.0));
            frame.image(detail, slot);
        } else {
            frame.image(draw, slot);
        }
        if self.preview_frame.viewport.zoom > 1.0
            && let Some((map, region)) = minimap(picture, clip, image)
        {
            frame.layer();
            frame.mid(Instance::quad(map, SCRIM.into()), slot);
            frame.image(ImageDraw::new(map, key).opacity(0.65), slot);
            frame.layer();
            frame.mid(
                Instance::quad(region, Rgba::new(255, 255, 255, 36).into())
                    .border(1.0, Rgba::new(255, 255, 255, 255).into()),
                slot,
            );
        }
    }
}

// Use disjoint clips on the original image quad: translucent pixels and
// rounded corners must not blend a second time over the overview.
fn overview_strips(clip: Rect, covered: Rect) -> [Rect; 4] {
    let right = covered.x + covered.w;
    let bottom = covered.y + covered.h;
    [
        Rect::new(clip.x, clip.y, clip.w, covered.y - clip.y),
        Rect::new(clip.x, bottom, clip.w, clip.y + clip.h - bottom),
        Rect::new(clip.x, covered.y, covered.x - clip.x, covered.h),
        Rect::new(right, covered.y, clip.x + clip.w - right, covered.h),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimap_tracks_visible_source_at_pan_limits() {
        let clip = Rect::new(40.0, 60.0, 480.0, 240.0);
        let (map, region) = minimap(clip, clip, Rect::new(40.0, -180.0, 960.0, 480.0)).unwrap();
        assert_eq!((map.w, map.h), (120.0, 60.0));
        assert_eq!(region, Rect::new(map.x, map.y + 30.0, 60.0, 30.0));
        assert_eq!(map.intersect(clip), map);
    }

    #[test]
    fn a_picture_fits_the_window_and_never_grows_past_two_pixels_to_a_point() {
        // small: its own size at two to a point
        assert_eq!(fitted((400, 200), (1200.0, 800.0), 2.0), (200.0, 100.0));
        // big: as large as fits in the window less the margin
        let (w, h) = fitted((4000, 2000), (1200.0, 800.0), 2.0);
        assert_eq!(w, 1200.0 - 96.0);
        assert!((h - w / 2.0).abs() < 0.01);
        // tall: limited by the height
        let (w, h) = fitted((1000, 4000), (1200.0, 800.0), 2.0);
        assert_eq!(h, 800.0 - AROUND.1);
        assert!((w - h / 4.0).abs() < 0.01);
    }
}
