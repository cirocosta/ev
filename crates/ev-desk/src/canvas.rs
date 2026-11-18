//! The composer's drawing sheet. Preview and export use the same
//! image-space arrow geometry.

mod export;

use std::sync::{Arc, OnceLock};

use ev_draw::arena::Arena;
use ev_draw::chunk::{Chunk, ChunkBuilder};
use ev_draw::color::{Paint, Rgba};
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::image::{ImageDraw, ImageKey, ImageState};
use ev_draw::instance::Instance;
use ev_host::{Cursor, Pointer, PointerKind};
use ev_live::{Image, SessionKey};
use ev_raster::Raster;
use ev_ui::{Align, Anchor, Edges, Id, PaintCx, Role, Sizing, Style, Ui};

use crate::chrome::attach::ReadyImage;
use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::popup::Popup;
use crate::pane_ops::Origin;
use crate::pictures::Pictures;
use crate::preview::Preview;
use crate::theme::{Styles, role, space};

const WIDTH: u32 = 1024;
const HEIGHT: u32 = 640;
const MAX_ARROWS: usize = 256;
const STROKE: f32 = 5.0;
const INK: Rgba = Rgba::new(239, 68, 68, 255);
const PAPER: Paint = Paint::Literal(Rgba::new(255, 255, 255, 255));
const SHEET: Id = Id::new("drawing-sheet");
const MODAL: Id = Id::new("drawing");

#[derive(Clone, Copy)]
struct Arrow {
    from: Point,
    to: Point,
}

impl Arrow {
    fn segments(self) -> Option<[(Point, Point); 3]> {
        let dx = self.to.x - self.from.x;
        let dy = self.to.y - self.from.y;
        let length = dx.hypot(dy);
        if length < STROKE || !length.is_finite() {
            return None;
        }
        let (ux, uy) = (dx / length, dy / length);
        let head = (length * 0.35).min(STROKE * 4.0);
        let (back, side) = (head * 0.866_025_4, head * 0.5);
        let wing = |sign| {
            Point::new(
                self.to.x - ux * back - sign * uy * side,
                self.to.y - uy * back + sign * ux * side,
            )
        };
        Some([
            (self.from, self.to),
            (self.to, wing(1.0)),
            (self.to, wing(-1.0)),
        ])
    }

    fn instances(self, scale: Size) -> impl Iterator<Item = Instance> {
        let scaled = move |p: Point| Point::new(p.x * scale.w, p.y * scale.h);
        let stroke = STROKE * scale.w.min(scale.h);
        self.segments()
            .into_iter()
            .flatten()
            .map(move |(from, to)| Instance::segment(scaled(from), scaled(to), stroke, INK.into()))
    }
}

#[derive(PartialEq, Eq)]
enum PhotoState {
    Loading,
    Ready,
    TooSmall,
    Failed(Arc<str>),
}

struct Photo {
    session: SessionKey,
    blob: Arc<str>,
    name: String,
    texture: ImageKey,
    raster: Arc<OnceLock<Raster>>,
    state: PhotoState,
    replacing: Option<ReadyImage>,
}

impl Photo {
    fn load(&mut self, pictures: &Pictures) {
        self.state = PhotoState::Loading;
        pictures.request_canvas_image(
            self.texture,
            self.session.clone(),
            Arc::clone(&self.blob),
            Arc::clone(&self.raster),
            self.replacing.is_some(),
        );
    }
}

#[derive(Default)]
pub(crate) enum Save {
    #[default]
    Idle,
    Exporting,
    Uploading(Exported),
    Failed {
        why: String,
        retry: Option<Exported>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Exported {
    pub(crate) image: Image,
    pub(crate) icon: Option<Raster>,
}

impl Save {
    pub(crate) fn busy(&self) -> bool {
        matches!(self, Self::Exporting | Self::Uploading(_))
    }
}

pub(crate) enum Action {
    Undo,
    Redo,
    Apply,
    RetryImage,
}

pub(crate) struct Canvas {
    pub origin: Origin,
    pub key: SessionKey,
    pub ticket: u64,
    pub save: Save,
    pub cancel: bool,
    arrows: Vec<Arrow>,
    redo: Vec<Arrow>,
    photo: Option<Photo>,
    cancel_button: Option<Id>,
    live: Option<Arrow>,
    motion_pending: bool,
    sheet: Option<Id>,
    float: Option<Id>,
    shown: Option<Rect>,
    settled: Option<([u32; 2], Chunk)>,
}

impl Canvas {
    pub(crate) fn new(origin: Origin, key: SessionKey, ticket: u64) -> Self {
        Self {
            origin,
            key,
            ticket,
            save: Save::Idle,
            arrows: Vec::new(),
            redo: Vec::new(),
            cancel: false,
            photo: None,
            cancel_button: None,
            live: None,
            motion_pending: false,
            sheet: None,
            float: None,
            shown: None,
            settled: None,
        }
    }

    pub(crate) fn load_photo(
        &mut self,
        preview: Preview,
        replacing: Option<ReadyImage>,
        pictures: &Pictures,
    ) {
        let stem = std::path::Path::new(preview.name.as_ref())
            .file_stem()
            .and_then(std::ffi::OsStr::to_str)
            .filter(|name| !name.is_empty())
            .unwrap_or("Image");
        let mut photo = Photo {
            session: preview.session,
            blob: preview.blob,
            name: if replacing.is_some() {
                format!("{stem}.png")
            } else {
                format!("{stem}-annotated.png")
            },
            texture: ImageKey::of(b"canvas-image").derive(&[self.ticket]),
            raster: Arc::default(),
            state: PhotoState::Loading,
            replacing,
        };
        photo.load(pictures);
        self.photo = Some(photo);
    }

    pub(crate) fn replacing(&self) -> Option<&ReadyImage> {
        self.photo.as_ref()?.replacing.as_ref()
    }

    pub(crate) fn sync_photo(&mut self, pictures: &Pictures) -> bool {
        let Some(photo) = &mut self.photo else {
            return false;
        };
        let state = match pictures.store().peek(photo.texture) {
            ImageState::Ready(image) => {
                let (width, height) = image.size();
                if f64::from(width).hypot(f64::from(height)) < f64::from(STROKE) {
                    PhotoState::TooSmall
                } else {
                    PhotoState::Ready
                }
            }
            ImageState::Failed(why) => PhotoState::Failed(why),
            ImageState::Pending { .. } => PhotoState::Loading,
        };
        if state == photo.state {
            return false;
        }
        photo.state = state;
        true
    }

    pub(crate) fn retry_photo(&mut self, pictures: &Pictures) {
        if let Some(photo) = &mut self.photo {
            pictures.store().remove(photo.texture);
            photo.load(pictures);
        }
    }

    pub(crate) fn drop_photo(&self, pictures: &Pictures) {
        if let Some(photo) = &self.photo {
            pictures.store().remove(photo.texture);
        }
    }

    pub(crate) fn export_job(&self) -> impl FnOnce() -> Result<Exported, String> + use<> {
        let arrows = self.arrows.clone();
        let thumbnail = self.replacing().is_some();
        let source = self
            .photo
            .as_ref()
            .map(|photo| (photo.name.clone(), Arc::clone(&photo.raster)));
        move || match source {
            None => export::png("Drawing.png".into(), None, &arrows, false),
            Some((name, raster)) => {
                let pixels = raster.get().ok_or("The image is still loading")?;
                export::png(name, Some(pixels), &arrows, thumbnail)
            }
        }
    }

    fn editable(&self) -> bool {
        self.photo
            .as_ref()
            .is_none_or(|photo| photo.state == PhotoState::Ready)
    }

    #[allow(clippy::cast_precision_loss)] // decoded sides are at most 2048
    fn pixels(&self) -> Size {
        let (width, height) = self
            .photo
            .as_ref()
            .and_then(|photo| photo.raster.get())
            .map_or((WIDTH, HEIGHT), |raster| (raster.width, raster.height));
        Size::new(width as f32, height as f32)
    }

    pub(crate) fn cancel_stroke(&mut self) -> bool {
        self.motion_pending = false;
        self.live.take().is_some()
    }

    pub(crate) fn cancelled(&self, ui: &Ui) -> bool {
        self.cancel
            || self
                .cancel_button
                .is_some_and(|id| ui.response_full(id).clicked())
    }

    pub(crate) fn undo(&mut self) -> bool {
        if !self.can_change_marks() {
            return false;
        }
        let Some(arrow) = self.arrows.pop() else {
            return false;
        };
        self.redo.push(arrow);
        self.changed();
        true
    }

    pub(crate) fn redo(&mut self) -> bool {
        if !self.can_change_marks() {
            return false;
        }
        let Some(arrow) = self.redo.pop() else {
            return false;
        };
        self.arrows.push(arrow);
        self.changed();
        true
    }

    pub(crate) fn can_apply(&self) -> bool {
        self.can_change_marks() && !self.arrows.is_empty()
    }

    fn can_change_marks(&self) -> bool {
        self.editable() && !self.save.busy() && self.live.is_none()
    }

    fn changed(&mut self) {
        self.settled = None;
        self.save = Save::Idle;
    }

    /// The sheet owns the drag from the first accepted press to release.
    pub(crate) fn pointer(&mut self, target: Option<Id>, p: &Pointer) -> bool {
        let Some(rect) = self.shown else { return false };
        let local = Point::new(p.position.0, p.position.1);
        let pixels = self.pixels();
        let to = Point::new(
            ((local.x - rect.x) / rect.w).clamp(0.0, 1.0) * pixels.w,
            ((local.y - rect.y) / rect.h).clamp(0.0, 1.0) * pixels.h,
        );
        match p.kind {
            PointerKind::Down => {
                self.cancel_stroke();
                if target.is_none() || target != self.sheet || !rect.contains(local) {
                    return false;
                }
                if !self.save.busy() && self.arrows.len() < MAX_ARROWS {
                    self.live = Some(Arrow { from: to, to });
                }
            }
            PointerKind::Moved => {
                let Some(arrow) = &mut self.live else {
                    return false;
                };
                self.motion_pending |= arrow.to != to;
                arrow.to = to;
            }
            PointerKind::Up => {
                self.motion_pending = false;
                let Some(mut arrow) = self.live.take() else {
                    return false;
                };
                arrow.to = to;
                if arrow.segments().is_some() {
                    self.redo.clear();
                    self.arrows.push(arrow);
                    self.changed();
                }
            }
            PointerKind::Entered | PointerKind::Left => return false,
        }
        true
    }

    pub(crate) fn declare(&mut self, ui: &mut Ui, styles: &Styles) -> Option<Action> {
        let size = ui.input().size;
        let padding = space::S16;
        let room_w = (size.w - 4.0 * padding).max(1.0);
        let room_h = (size.h - 10.0 * padding).max(1.0);
        let pixels = self.pixels();
        let fit = (room_w / pixels.w).min(room_h / pixels.h).min(1.0);
        let paper = Size::new(pixels.w * fit, pixels.h * fit);
        // leave room for all four footer controls, including Replace attachment.
        let content_width = paper.w.max(384.0_f32.min(room_w));
        let cover = Style::column()
            .size(Sizing::Fixed(size.w), Sizing::Fixed(size.h))
            .align(Align::Center, Align::Center)
            .fill(Rgba::new(0, 0, 0, 184));
        self.float = Some(ui.scoped(MODAL));
        let mut action = None;
        ui.modal(
            MODAL,
            Anchor::Window {
                x: Align::Start,
                y: Align::Start,
                offset: Point::default(),
            },
            &cover,
            |ui| {
                let panel = Popup::PALETTE
                    .panel()
                    .size(Sizing::Fixed(content_width + 2.0 * padding), Sizing::FIT)
                    .padding(Edges::all(padding))
                    .gap(space::S12)
                    .align(Align::Start, Align::Center);
                ui.container(Id::new("panel"), &panel, |ui| {
                    let title = if self.photo.is_some() {
                        "Annotate"
                    } else {
                        "Draw"
                    };
                    ui.label(Id::new("title"), title, &styles.row_title_new, false);
                    let mut sheet = Style::column()
                        .size(Sizing::Fixed(paper.w), Sizing::Fixed(paper.h))
                        .align(Align::Center, Align::Center)
                        .fill(PAPER)
                        .border(1.0, Paint::indexed(role::LINE));
                    if self.editable() && !self.save.busy() && self.arrows.len() < MAX_ARROWS {
                        sheet = sheet.cursor(Cursor::Crosshair);
                    }
                    self.sheet = Some(
                        ui.control(SHEET, Role::Group, "Drawing surface", &sheet, |ui, _| {
                            if self.photo.is_none() && self.arrows.is_empty() && self.live.is_none()
                            {
                                let hint = ev_draw::text::TextStyle {
                                    paint: Rgba::new(92, 89, 82, 255).into(),
                                    ..styles.label
                                };
                                ui.label(Id::new("hint"), "Drag to draw an arrow", &hint, false);
                            }
                        })
                        .id(),
                    );
                    if let Some((text, ink)) = self.status() {
                        let style = ev_draw::text::TextStyle {
                            paint: Paint::indexed(ink),
                            ..styles.label
                        };
                        ui.label(Id::new("status"), text, &style, true);
                    }
                    action = self.actions(ui, styles);
                });
            },
        );
        action
    }

    fn status(&self) -> Option<(&str, u8)> {
        match self.photo.as_ref().map(|photo| &photo.state) {
            Some(PhotoState::Loading) => return Some(("Loading image…", role::TEXT_2)),
            Some(PhotoState::TooSmall) => {
                return Some(("Image is too small to annotate", role::TEXT_2));
            }
            Some(PhotoState::Failed(why)) => return Some((why, role::DANGER)),
            _ => {}
        }
        match &self.save {
            Save::Exporting => Some(("Preparing drawing…", role::TEXT_2)),
            Save::Uploading(_) => Some(("Uploading drawing…", role::TEXT_2)),
            Save::Failed { why, .. } => Some((why, role::DANGER)),
            Save::Idle if self.arrows.len() == MAX_ARROWS => {
                Some(("Undo an arrow to draw another", role::TEXT_2))
            }
            Save::Idle => None,
        }
    }

    fn actions(&mut self, ui: &mut Ui, styles: &Styles) -> Option<Action> {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(Align::End, Align::Center);
        let mut action = None;
        ui.container(Id::new("actions"), &row, |ui| {
            let can_edit = self.can_apply();
            if button(
                ui,
                styles,
                None,
                Id::new("undo"),
                Button::new(Kind::Secondary, "Undo").enabled(can_edit),
            ) {
                action = Some(Action::Undo);
            }
            if button(
                ui,
                styles,
                None,
                Id::new("redo"),
                Button::new(Kind::Secondary, "Redo")
                    .enabled(self.can_change_marks() && !self.redo.is_empty()),
            ) {
                action = Some(Action::Redo);
            }
            if self.cancel_button.is_none() {
                ui.focus(Id::new("cancel"));
            }
            self.cancel_button = Some(ui.scoped(Id::new("cancel")));
            button(
                ui,
                styles,
                None,
                Id::new("cancel"),
                Button::new(Kind::Secondary, "Cancel"),
            );
            let failed_photo = self
                .photo
                .as_ref()
                .is_some_and(|photo| matches!(photo.state, PhotoState::Failed(_)));
            let label = match (failed_photo, &self.save, self.replacing(), &self.photo) {
                (true, _, _, _) => "Retry image",
                (_, Save::Failed { .. }, _, _) => "Retry",
                (_, _, Some(_), _) => "Replace attachment",
                (_, _, _, Some(_)) => "Attach copy",
                _ => "Attach drawing",
            };
            if button(
                ui,
                styles,
                None,
                Id::new("attach"),
                Button::new(Kind::Primary, label).enabled(can_edit || failed_photo),
            ) {
                action = Some(if failed_photo {
                    Action::RetryImage
                } else {
                    Action::Apply
                });
            }
        });
        action
    }

    pub(crate) fn paint(&mut self, cx: &mut PaintCx, float: Id, arena: &Arena) {
        if self.float != Some(float) {
            return;
        }
        let rect = self.sheet.and_then(|sheet| cx.rect(sheet));
        let shown = rect.filter(|rect| !rect.is_empty() && self.editable());
        if self.shown != shown && self.cancel_stroke() {
            cx.request_frame();
        }
        self.shown = shown;
        let motion = std::mem::take(&mut self.motion_pending);
        let Some((rect, clip)) = rect.zip(self.sheet.and_then(|sheet| cx.clip(sheet))) else {
            return;
        };
        let clip = rect.intersect(clip);
        if clip.is_empty() {
            return;
        }
        if let Some(photo) = &self.photo {
            let background = cx.frame().slot(Slot::new(Point::default(), clip, 1.0));
            cx.frame()
                .image(ImageDraw::new(rect, photo.texture), background);
            if rect.w > 2.0 && rect.h > 2.0 {
                let outline = Instance::quad(rect, Rgba::TRANSPARENT.into())
                    .border(1.0, Paint::indexed(role::LINE));
                cx.frame().mid(outline, background);
            }
        }
        if self.shown.is_none() {
            return;
        }
        // layout snaps the width and height separately, especially for skinny images.
        let pixels = self.pixels();
        let scale = Size::new(rect.w / pixels.w, rect.h / pixels.h);
        let scale_key = [scale.w.to_bits(), scale.h.to_bits()];
        let slot = cx
            .frame()
            .slot(Slot::new(Point::new(rect.x, rect.y), clip, 1.0));
        if !self.arrows.is_empty() {
            if self
                .settled
                .as_ref()
                .is_none_or(|(key, _)| *key != scale_key)
            {
                let mut builder = ChunkBuilder::new();
                for arrow in &self.arrows {
                    for instance in arrow.instances(scale) {
                        builder.fore(instance);
                    }
                }
                self.settled = Some((scale_key, builder.finish(Size::new(rect.w, rect.h), arena)));
            }
            if let Some((_, chunk)) = &self.settled {
                cx.frame().draw(chunk, slot);
            }
        }
        if let Some(arrow) = self.live {
            for instance in arrow.instances(scale) {
                cx.frame().over(instance, slot);
            }
            if motion {
                // keep the display clock running while new points arrive.
                // a frame with no movement lets it pause again.
                cx.request_frame();
            }
        }
    }
}
