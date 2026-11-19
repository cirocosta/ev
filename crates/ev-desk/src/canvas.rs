//! The composer's drawing sheet. Preview and export use the same
//! image-space mark geometry.

mod export;
mod freehand;
mod settled;
mod toolbar;

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

use ev_draw::arena::Arena;
use ev_draw::chunk::{Chunk, ChunkBuilder};
use ev_draw::color::{Paint, Rgba};
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::image::{ImageDraw, ImageKey, ImageState, ImageStore};
use ev_draw::instance::Instance;
use ev_draw::text::TextStyle;
use ev_host::{Button as MouseButton, Cursor, Pointer, PointerKind};
use ev_live::{Image, SessionKey};
use ev_raster::Raster;
use ev_ui::{Align, Anchor, Edges, Id, PaintCx, Role, Sizing, Style, Ui};

use crate::chrome::attach::ReadyImage;
use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::popup::Popup;
use crate::icons::FloatMarks;
use crate::pane_ops::Origin;
use crate::pictures::Pictures;
use crate::preview::Preview;
use crate::theme::{Styles, height, role, space};

use freehand::Stroke;
use toolbar::Toolbar;

const WIDTH: u32 = 1024;
const HEIGHT: u32 = 640;
const MAX_MARKS: usize = 256;
const MAX_SEGMENTS: usize = 24_000;
// 256 maximally tessellated ellipses stay below 24,000 segments.
const MAX_ELLIPSE_STEPS: u16 = 92;
const MIN_DRAG: f32 = 5.0;
const PAPER: Paint = Paint::Literal(Rgba::new(255, 255, 255, 255));
const SHEET: Id = Id::new("drawing-sheet");
const MODAL: Id = Id::new("drawing");

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Arrow,
    Line,
    Rectangle,
    Ellipse,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
    Select,
    Draw(Shape),
    Freehand,
}

impl Default for Tool {
    fn default() -> Self {
        Self::Draw(Shape::Arrow)
    }
}

impl Tool {
    const ALL: [Self; 6] = [
        Self::Select,
        Self::Draw(Shape::Arrow),
        Self::Draw(Shape::Line),
        Self::Draw(Shape::Rectangle),
        Self::Draw(Shape::Ellipse),
        Self::Freehand,
    ];

    pub(crate) fn from_key(key: char) -> Option<Self> {
        match key.to_ascii_lowercase() {
            'v' => Some(Self::Select),
            'a' => Some(Self::Draw(Shape::Arrow)),
            'l' => Some(Self::Draw(Shape::Line)),
            'r' => Some(Self::Draw(Shape::Rectangle)),
            'e' => Some(Self::Draw(Shape::Ellipse)),
            'p' => Some(Self::Freehand),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Select => "Select",
            Self::Draw(Shape::Arrow) => "Arrow",
            Self::Draw(Shape::Line) => "Line",
            Self::Draw(Shape::Rectangle) => "Rectangle",
            Self::Draw(Shape::Ellipse) => "Ellipse",
            Self::Freehand => "Freehand",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Select => "Choose a drawing tool",
            Self::Draw(Shape::Arrow) => "Drag to draw an arrow",
            Self::Draw(Shape::Line) => "Drag to draw a line",
            Self::Draw(Shape::Rectangle | Shape::Ellipse) => "Drag between opposite corners",
            Self::Freehand => "Drag to draw freehand",
        }
    }
}

#[derive(Clone)]
struct Mark {
    geometry: Geometry,
    brush: Brush,
}

#[derive(Clone)]
enum Geometry {
    Shape { tool: Shape, from: Point, to: Point },
    Freehand(Arc<Stroke>),
}

enum Edit {
    Insert(usize, Mark),
    Remove(usize),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Ink {
    #[default]
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
    Blue,
    Purple,
    Pink,
    Black,
    White,
}

impl Ink {
    fn color(self) -> Rgba {
        match self {
            Self::Red => Rgba::new(239, 68, 68, 255),
            Self::Orange => Rgba::new(249, 115, 22, 255),
            Self::Yellow => Rgba::new(250, 204, 21, 255),
            Self::Green => Rgba::new(34, 197, 94, 255),
            Self::Teal => Rgba::new(20, 184, 166, 255),
            Self::Blue => Rgba::new(59, 130, 246, 255),
            Self::Purple => Rgba::new(168, 85, 247, 255),
            Self::Pink => Rgba::new(236, 72, 153, 255),
            Self::Black => Rgba::new(17, 24, 39, 255),
            Self::White => Rgba::new(255, 255, 255, 255),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Red => "Red ink",
            Self::Orange => "Orange ink",
            Self::Yellow => "Yellow ink",
            Self::Green => "Green ink",
            Self::Teal => "Teal ink",
            Self::Blue => "Blue ink",
            Self::Purple => "Purple ink",
            Self::Pink => "Pink ink",
            Self::Black => "Black ink",
            Self::White => "White ink",
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Weight {
    Thin,
    #[default]
    Medium,
    Thick,
}

impl Weight {
    fn width(self) -> f32 {
        match self {
            Self::Thin => 2.5,
            Self::Medium => 5.0,
            Self::Thick => 9.0,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Thin => "Thin",
            Self::Medium => "Medium",
            Self::Thick => "Thick",
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Brush {
    ink: Ink,
    weight: Weight,
}

impl Mark {
    fn width(&self) -> f32 {
        self.brush.weight.width()
    }

    fn width_at(&self, scale: Size) -> f32 {
        self.width() * scale.w.min(scale.h)
    }

    fn shape(tool: Shape, brush: Brush, from: Point, to: Point) -> Self {
        Self {
            geometry: Geometry::Shape { tool, from, to },
            brush,
        }
    }

    fn freehand(brush: Brush, from: Point, limit: usize) -> Self {
        Self {
            geometry: Geometry::Freehand(Arc::new(Stroke::new(from, limit))),
            brush,
        }
    }

    fn advance(&mut self, point: Point, finishing: bool) -> bool {
        match &mut self.geometry {
            Geometry::Shape { to, .. } => std::mem::replace(to, point) != point,
            Geometry::Freehand(stroke) => Arc::make_mut(stroke).advance(point, finishing),
        }
    }

    fn stroke(&self) -> Option<&Stroke> {
        match &self.geometry {
            Geometry::Freehand(stroke) => Some(stroke),
            Geometry::Shape { .. } => None,
        }
    }

    fn straight_segments(&self) -> impl Iterator<Item = (Point, Point)> {
        let Geometry::Shape { tool, from, to } = self.geometry else {
            return [(Point::default(), Point::default()); 4]
                .into_iter()
                .take(0);
        };
        let dx = to.x - from.x;
        let dy = to.y - from.y;
        let mut edges = [(from, to); 4];
        let count = match tool {
            Shape::Rectangle => {
                if dx.is_finite() && dy.is_finite() && dx.abs() >= 1.0 && dy.abs() >= 1.0 {
                    let a = Point::new(to.x, from.y);
                    let b = Point::new(from.x, to.y);
                    edges = [(from, a), (a, to), (to, b), (b, from)];
                    4
                } else {
                    0
                }
            }
            Shape::Arrow | Shape::Line => {
                let length = dx.hypot(dy);
                if length < MIN_DRAG || !length.is_finite() {
                    0
                } else if tool == Shape::Arrow {
                    let (ux, uy) = (dx / length, dy / length);
                    let head = (length * 0.35).min(self.width() * 4.0);
                    let (back, side) = (head * 0.866_025_4, head * 0.5);
                    let wing = |sign| {
                        Point::new(
                            to.x - ux * back - sign * uy * side,
                            to.y - uy * back + sign * ux * side,
                        )
                    };
                    edges[1] = (to, wing(1.0));
                    edges[2] = (to, wing(-1.0));
                    3
                } else {
                    1
                }
            }
            Shape::Ellipse => 0,
        };
        edges.into_iter().take(count)
    }

    fn ellipse(&self) -> Option<(Point, Size)> {
        let Geometry::Shape {
            tool: Shape::Ellipse,
            from,
            to,
        } = self.geometry
        else {
            return None;
        };
        let w = (to.x - from.x).abs();
        let h = (to.y - from.y).abs();
        (w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0).then_some((
            Point::new(from.x.midpoint(to.x), from.y.midpoint(to.y)),
            Size::new(w / 2.0, h / 2.0),
        ))
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn ellipse_steps(radii: Size) -> u16 {
        // round to a multiple of four to keep the cardinal points.
        // r * pi² / (2 * steps²) bounds the chord error in source pixels.
        let quarters = (std::f32::consts::PI * (radii.w.max(radii.h) / 1.25).sqrt() / 4.0).ceil();
        quarters.clamp(4.0, f32::from(MAX_ELLIPSE_STEPS / 4)) as u16 * 4
    }

    fn ellipse_segments(center: Point, radii: Size) -> impl Iterator<Item = (Point, Point)> {
        let steps = Self::ellipse_steps(radii);
        let (sin, cos) = (std::f32::consts::TAU / f32::from(steps)).sin_cos();
        let first = Point::new(center.x + radii.w, center.y);
        let mut previous = first;
        let mut unit = Point::new(1.0, 0.0);
        (1..=steps).map(move |step| {
            let next = if step == steps {
                first
            } else {
                unit = Point::new(unit.x * cos - unit.y * sin, unit.x * sin + unit.y * cos);
                Point::new(center.x + radii.w * unit.x, center.y + radii.h * unit.y)
            };
            let edge = (previous, next);
            previous = next;
            edge
        })
    }

    fn freehand_segments(&self) -> usize {
        self.stroke().map_or(0, Stroke::segment_count)
    }

    fn segment_count(&self) -> usize {
        self.ellipse().map_or_else(
            || self.straight_segments().count() + self.freehand_segments(),
            |(_, radii)| usize::from(Self::ellipse_steps(radii)),
        )
    }

    fn segments(&self) -> impl Iterator<Item = (Point, Point)> + '_ {
        self.straight_segments()
            .chain(
                self.ellipse()
                    .into_iter()
                    .flat_map(|(center, radii)| Self::ellipse_segments(center, radii)),
            )
            .chain(self.stroke().into_iter().flat_map(Stroke::segments))
    }

    fn scaled_segments(&self, scale: Size) -> impl Iterator<Item = (Point, Point)> + '_ {
        let scaled = move |p: Point| Point::new(p.x * scale.w, p.y * scale.h);
        self.segments().map(move |(a, b)| (scaled(a), scaled(b)))
    }

    fn hit(&self, point: Point, scale: Size) -> bool {
        let reach = self.width_at(scale) / 2.0 + 4.0;
        self.scaled_segments(scale).any(|(a, b)| {
            let dx = b.x - a.x;
            let dy = b.y - a.y;
            let len_sq = dx * dx + dy * dy;
            let x = point.x - a.x;
            let y = point.y - a.y;
            let t = ((x * dx + y * dy) / len_sq).clamp(0.0, 1.0);
            let (x, y) = (x - t * dx, y - t * dy);
            x * x + y * y <= reach * reach
        })
    }

    fn selection_bounds(&self, scale: Size) -> Option<Rect> {
        let mut points = self.scaled_segments(scale).flat_map(|(a, b)| [a, b]);
        let first = points.next()?;
        let (lo, hi) = points.fold((first, first), |(lo, hi), p| {
            (
                Point::new(lo.x.min(p.x), lo.y.min(p.y)),
                Point::new(hi.x.max(p.x), hi.y.max(p.y)),
            )
        });
        let pad = self.width_at(scale) / 2.0 + 4.0;
        Some(Rect::new(
            lo.x - pad,
            lo.y - pad,
            hi.x - lo.x + 2.0 * pad,
            hi.y - lo.y + 2.0 * pad,
        ))
    }

    fn instances(&self, scale: Size) -> impl Iterator<Item = Instance> + '_ {
        let stroke = self.width_at(scale);
        let color = Paint::Literal(self.brush.ink.color());
        self.scaled_segments(scale)
            .map(move |(from, to)| Instance::segment(from, to, stroke, color))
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
    session: Option<SessionKey>,
    blob: Arc<str>,
    local: Option<Arc<[u8]>>,
    name: String,
    texture: ImageKey,
    raster: Arc<OnceLock<Raster>>,
    state: PhotoState,
    replacing: Option<ReadyImage>,
}

impl Photo {
    fn load(&mut self, pictures: &Pictures) {
        self.state = PhotoState::Loading;
        if let Some(bytes) = &self.local {
            pictures.request_local_canvas(
                self.texture,
                Arc::clone(bytes),
                Arc::clone(&self.raster),
            );
            return;
        }
        pictures.request_canvas_image(
            self.texture,
            self.session.clone().expect("server photo"),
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
    Apply,
    RetryImage,
}

struct Settled {
    scale: [u32; 3],
    vectors: Chunk,
    raster: Option<settled::Raster>,
}

pub(crate) enum Destination {
    Session(SessionKey),
    Home {
        owner: u64,
        original: crate::chrome::attach::LocalImage,
    },
}

pub(crate) struct Canvas {
    pub origin: Origin,
    pub destination: Destination,
    pub ticket: u64,
    pub save: Save,
    pub cancel: bool,
    toolbar: Toolbar,
    marks: Vec<Mark>,
    segments: usize,
    freehand_segments: usize,
    selected: Option<usize>,
    undo: VecDeque<Edit>,
    redo: Vec<Edit>,
    photo: Option<Photo>,
    cancel_button: Option<Id>,
    apply_button: Option<Id>,
    live: Option<Mark>,
    motion_pending: bool,
    sheet: Option<Id>,
    float: Option<Id>,
    shown: Option<Rect>,
    settled: Option<Settled>,
}

impl Canvas {
    pub(crate) fn new(origin: Origin, key: SessionKey, ticket: u64) -> Self {
        Self::at(origin, Destination::Session(key), ticket)
    }

    pub(crate) fn at(origin: Origin, destination: Destination, ticket: u64) -> Self {
        Self {
            origin,
            destination,
            ticket,
            save: Save::Idle,
            toolbar: Toolbar::default(),
            marks: Vec::new(),
            segments: 0,
            freehand_segments: 0,
            selected: None,
            undo: VecDeque::new(),
            redo: Vec::new(),
            cancel: false,
            photo: None,
            cancel_button: None,
            apply_button: None,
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
            session: Some(preview.session),
            blob: preview.blob,
            local: None,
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

    pub(crate) fn key(&self) -> Option<&SessionKey> {
        match &self.destination {
            Destination::Session(key) => Some(key),
            Destination::Home { .. } => None,
        }
    }

    pub(crate) fn load_local(&mut self, name: String, bytes: Arc<[u8]>, pictures: &Pictures) {
        let mut photo = Photo {
            session: None,
            blob: Arc::from(""),
            local: Some(bytes),
            name,
            texture: ImageKey::of(b"canvas-image").derive(&[self.ticket]),
            raster: Arc::default(),
            state: PhotoState::Loading,
            replacing: None,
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
                if f64::from(width).hypot(f64::from(height)) < f64::from(MIN_DRAG) {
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
        let marks = self.marks.clone();
        let thumbnail =
            self.replacing().is_some() || matches!(self.destination, Destination::Home { .. });
        let source = self
            .photo
            .as_ref()
            .map(|photo| (photo.name.clone(), Arc::clone(&photo.raster)));
        move || match source {
            None => export::png("Drawing.png".into(), None, &marks, false),
            Some((name, raster)) => {
                let pixels = raster.get().ok_or("The image is still loading")?;
                export::png(name, Some(pixels), &marks, thumbnail)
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

    /// Takes an editing click in input order and says whether it changed the canvas.
    pub(crate) fn edit_click(&mut self, id: Id) -> Option<bool> {
        if self.cancel_button == Some(id) {
            self.cancel = true;
            return Some(true);
        }
        let tool = self.toolbar.tool;
        let enabled = self.can_change_marks();
        let changed = self.toolbar.activate(id, enabled);
        if self.toolbar.tool != tool {
            self.clear_selection();
        }
        changed
    }

    pub(crate) fn apply_click(&self, id: Id) -> bool {
        self.apply_button == Some(id)
    }

    pub(crate) fn choose_tool(&mut self, tool: Tool) -> bool {
        let previous = self.toolbar.tool;
        let enabled = self.can_change_marks();
        let changed = self.toolbar.choose_tool(tool, enabled);
        if self.toolbar.tool != previous {
            self.clear_selection();
        }
        changed
    }

    pub(crate) fn close_brush_menu(&mut self) -> bool {
        self.toolbar.dismiss(true)
    }

    pub(crate) fn undo(&mut self) -> bool {
        if !self.can_change_marks() {
            return false;
        }
        let Some(edit) = self.undo.pop_back() else {
            return false;
        };
        let redo = self.apply_edit(edit);
        self.redo.push(redo);
        true
    }

    pub(crate) fn redo(&mut self) -> bool {
        if !self.can_change_marks() {
            return false;
        }
        let Some(edit) = self.redo.pop() else {
            return false;
        };
        let undo = self.apply_edit(edit);
        self.undo.push_back(undo);
        true
    }

    pub(crate) fn clear_selection(&mut self) -> bool {
        self.selected.take().is_some()
    }

    pub(crate) fn delete_selected(&mut self) -> bool {
        if !self.can_change_marks() {
            return false;
        }
        let Some(index) = self.selected else {
            return false;
        };
        self.edit(Edit::Remove(index));
        true
    }

    fn edit(&mut self, edit: Edit) {
        let undo = self.apply_edit(edit);
        if self.undo.len() == MAX_MARKS {
            self.undo.pop_front();
        }
        self.undo.push_back(undo);
        self.redo.clear();
    }

    fn apply_edit(&mut self, edit: Edit) -> Edit {
        let inverse = match edit {
            Edit::Insert(at, mark) => {
                self.segments += mark.segment_count();
                self.freehand_segments += mark.freehand_segments();
                self.marks.insert(at, mark);
                Edit::Remove(at)
            }
            Edit::Remove(at) => {
                let mark = self.marks.remove(at);
                self.segments -= mark.segment_count();
                self.freehand_segments -= mark.freehand_segments();
                Edit::Insert(at, mark)
            }
        };
        self.clear_selection();
        self.changed();
        inverse
    }

    fn freehand_budget(&self) -> usize {
        (MAX_SEGMENTS - self.segments).min(freehand::MAX_SEGMENTS - self.freehand_segments)
    }

    fn can_draw(&self) -> bool {
        let remaining = MAX_SEGMENTS - self.segments;
        self.marks.len() < MAX_MARKS
            && match self.toolbar.tool {
                Tool::Select => false,
                Tool::Draw(Shape::Arrow) => remaining >= 3,
                Tool::Draw(Shape::Line) => remaining >= 1,
                Tool::Draw(Shape::Rectangle) => remaining >= 4,
                Tool::Draw(Shape::Ellipse) => remaining >= usize::from(MAX_ELLIPSE_STEPS),
                Tool::Freehand => self.freehand_budget() >= freehand::MIN_STROKE_SEGMENTS,
            }
    }

    pub(crate) fn can_apply(&self) -> bool {
        self.can_change_marks() && !self.marks.is_empty()
    }

    fn can_change_marks(&self) -> bool {
        !self.cancel && self.editable() && !self.save.busy() && self.live.is_none()
    }

    fn changed(&mut self) {
        self.settled = None;
        self.save = Save::Idle;
    }

    pub(crate) fn sync_settled(&mut self) -> bool {
        self.settled
            .as_mut()
            .and_then(|settled| settled.raster.as_mut())
            .is_some_and(settled::Raster::wake)
    }

    /// The sheet owns the drag from the first accepted press to release.
    pub(crate) fn pointer(&mut self, target: Option<Id>, p: &Pointer) -> bool {
        if p.kind == PointerKind::Down && self.toolbar.outside_press(target) && target == self.sheet
        {
            return true;
        }
        let lost_capture = p.kind == PointerKind::Left
            || (p.kind == PointerKind::Moved && p.button != Some(MouseButton::Left));
        if lost_capture
            && self
                .live
                .as_ref()
                .is_some_and(|mark| mark.stroke().is_some())
        {
            return self.cancel_stroke();
        }
        let Some(rect) = self.shown else { return false };
        let local = Point::new(p.position.0, p.position.1);
        let pixels = self.pixels();
        let mut to = Point::new(
            (local.x - rect.x) / rect.w * pixels.w,
            (local.y - rect.y) / rect.h * pixels.h,
        );
        // keep freehand's actual trajectory and clip its ink at paint time.
        // clamping each sample would bend a diagonal or trace the border.
        if self.toolbar.tool != Tool::Freehand {
            to.x = to.x.clamp(0.0, pixels.w);
            to.y = to.y.clamp(0.0, pixels.h);
        }
        match p.kind {
            PointerKind::Down => {
                self.cancel_stroke();
                if target.is_none() || target != self.sheet || !rect.contains(local) {
                    return false;
                }
                if self.can_change_marks() {
                    match self.toolbar.tool {
                        Tool::Select => {
                            let at = Point::new(local.x - rect.x, local.y - rect.y);
                            let scale = Size::new(rect.w / pixels.w, rect.h / pixels.h);
                            self.selected = self.marks.iter().rposition(|mark| mark.hit(at, scale));
                        }
                        Tool::Draw(shape) if self.can_draw() => {
                            self.live = Some(Mark::shape(shape, self.toolbar.brush, to, to));
                        }
                        Tool::Freehand if self.can_draw() => {
                            self.live = Some(Mark::freehand(
                                self.toolbar.brush,
                                to,
                                self.freehand_budget(),
                            ));
                        }
                        Tool::Draw(_) | Tool::Freehand => {}
                    }
                }
            }
            PointerKind::Moved => {
                let Some(mark) = &mut self.live else {
                    return false;
                };
                self.motion_pending |= mark.advance(to, false);
            }
            PointerKind::Up => {
                self.motion_pending = false;
                let Some(mut mark) = self.live.take() else {
                    return false;
                };
                mark.advance(to, true);
                if mark.segment_count() != 0 {
                    self.edit(Edit::Insert(self.marks.len(), mark));
                }
            }
            PointerKind::Entered | PointerKind::Left => return false,
        }
        true
    }

    pub(crate) fn declare(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        icons: &mut FloatMarks,
    ) -> Option<Action> {
        let size = ui.input().size;
        let padding = space::S16;
        let room_w = (size.w - 4.0 * padding).max(1.0);
        let gap = space::S12;
        let status_height = self.status().map_or(0.0, |(_, ink)| {
            if ink == role::DANGER {
                2.0 * styles.label.line_height
            } else {
                styles.label.line_height
            }
        });
        // two controls, the panel padding and gutters, and the optional status.
        let chrome = 2.0 * (height::CONTROL + gap) + 4.0 * padding;
        let extra = if status_height > 0.0 {
            status_height + gap
        } else {
            0.0
        };
        let room_h = (size.h - chrome - extra).max(1.0);
        let pixels = self.pixels();
        let fit = (room_w / pixels.w).min(room_h / pixels.h).min(1.0);
        let paper = Size::new(pixels.w * fit, pixels.h * fit);
        // keep the toolbar and footer usable when the image is narrow.
        let content_width = paper.w.max(384.0_f32.min(room_w));
        let cover = Style::column()
            .size(Sizing::Fixed(size.w), Sizing::Fixed(size.h))
            .align(Align::Center, Align::Center)
            .fill(Rgba::new(0, 0, 0, 184));
        let float = ui.scoped(MODAL);
        self.float = Some(float);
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
                    .gap(gap)
                    .align(Align::Start, Align::Center);
                ui.container(Id::new("panel"), &panel, |ui| {
                    let tool = self.toolbar.tool;
                    let title = if self.photo.is_some() {
                        "Annotate"
                    } else {
                        "Draw"
                    };
                    let enabled = self.can_change_marks();
                    self.toolbar
                        .declare(ui, styles, icons.marks(), title, enabled);
                    if self.toolbar.tool != tool {
                        self.clear_selection();
                    }
                    let backdrop = if self.photo.is_some() && !self.editable() {
                        Paint::indexed(role::FILL_1)
                    } else {
                        PAPER
                    };
                    let mut sheet = Style::column()
                        .size(Sizing::Fixed(paper.w), Sizing::Fixed(paper.h))
                        .align(Align::Center, Align::Center)
                        .fill(backdrop)
                        .border(1.0, Paint::indexed(role::LINE));
                    if self.editable() && !self.save.busy() && self.can_draw() {
                        sheet = sheet.cursor(Cursor::Crosshair);
                    }
                    self.sheet = Some(
                        ui.control(SHEET, Role::Group, "Drawing surface", &sheet, |ui, _| {
                            if self.photo.is_none() && self.marks.is_empty() && self.live.is_none()
                            {
                                let hint = ev_draw::text::TextStyle {
                                    paint: Rgba::new(92, 89, 82, 255).into(),
                                    ..styles.label
                                };
                                ui.label(Id::new("hint"), self.toolbar.tool.hint(), &hint, false);
                            }
                        })
                        .id(),
                    );
                    if let Some((text, ink)) = self.status() {
                        let style = ev_draw::text::TextStyle {
                            paint: Paint::indexed(ink),
                            ..styles.label
                        };
                        let line = Style::column().size(Sizing::GROW, Sizing::Fixed(status_height));
                        ui.scroll(Id::new("status-scroll"), &line, |ui| {
                            ui.label(Id::new("status"), text, &style, true);
                        });
                    }
                    action = self.actions(ui, styles);
                });
            },
        );
        icons.seal(float);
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
            Save::Idle
                if self.marks.len() == MAX_MARKS
                    || (self.toolbar.tool != Tool::Select && !self.can_draw()) =>
            {
                Some(("Delete or undo a mark to draw another", role::TEXT_2))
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
            let failed_photo = self
                .photo
                .as_ref()
                .is_some_and(|photo| matches!(photo.state, PhotoState::Failed(_)));
            // consume a presented Apply even when a later edit would re-enable it
            self.apply_button = (!failed_photo).then(|| ui.scoped(Id::new("attach")));
            let help = Style::row().size(Sizing::GROW, Sizing::FIT);
            ui.container(Id::new("help"), &help, |ui| {
                let label = TextStyle {
                    paint: Paint::indexed(role::TEXT_2),
                    ..styles.label
                };
                ui.label_truncated(Id::new("shortcut"), self.toolbar.help(ui), &label);
            });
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
            let label = match (failed_photo, &self.save, self.replacing(), &self.photo) {
                (true, _, _, _) => "Retry image",
                (_, Save::Failed { .. }, _, _) => "Retry",
                (_, _, Some(_), _) => "Apply",
                (_, _, _, Some(_)) if matches!(self.destination, Destination::Home { .. }) => {
                    "Apply"
                }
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

    pub(crate) fn paint(
        &mut self,
        cx: &mut PaintCx,
        float: Id,
        arena: &Arena,
        images: &ImageStore,
    ) {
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
        let backing = cx.scale().0;
        let scale_key = [scale.w.to_bits(), scale.h.to_bits(), backing.to_bits()];
        let slot = cx
            .frame()
            .slot(Slot::new(Point::new(rect.x, rect.y), clip, 1.0));
        if !self.marks.is_empty() {
            if self
                .settled
                .as_ref()
                .is_none_or(|settled| settled.scale != scale_key)
            {
                self.settled = None;
                let raster = settled::Raster::request(
                    images,
                    &self.marks,
                    Size::new(rect.w, rect.h),
                    scale,
                    backing,
                );
                let mut builder = ChunkBuilder::new();
                for mark in &self.marks {
                    for instance in mark.instances(scale) {
                        builder.fore(instance);
                    }
                }
                self.settled = Some(Settled {
                    scale: scale_key,
                    vectors: builder.finish(Size::new(rect.w, rect.h), arena),
                    raster,
                });
            }
            if let Some(settled) = &mut self.settled {
                if let Some(key) = settled.raster.as_mut().and_then(settled::Raster::image) {
                    // photos and their mid-layer outlines are already below the ink.
                    cx.frame().layer();
                    cx.frame().image(
                        ImageDraw::new(Rect::new(0.0, 0.0, rect.w, rect.h), key),
                        slot,
                    );
                } else {
                    cx.frame().draw(&settled.vectors, slot);
                }
            }
        }
        if let Some(outline) = self
            .selected
            .and_then(|index| self.marks[index].selection_bounds(scale))
            .map(|bounds| bounds.intersect(Rect::new(0.0, 0.0, rect.w, rect.h)))
            .filter(|bounds| !bounds.is_empty())
        {
            cx.frame().over(
                Instance::quad(outline, Rgba::TRANSPARENT.into())
                    .border(1.5, Paint::indexed(ev_ui::slot::FOCUS)),
                slot,
            );
        }
        if let Some(mark) = &self.live {
            for instance in mark.instances(scale) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freehand_scene_budget_returns_on_undo_and_is_used_again_on_redo() {
        let pane = crate::panes::Arrangement::default().command();
        let mut canvas = Canvas::new((pane, None), SessionKey::new("local", "test"), 1);
        canvas.toolbar.tool = Tool::Freehand;
        while canvas.can_draw() {
            let mut mark =
                Mark::freehand(Brush::default(), Point::default(), canvas.freehand_budget());
            for at in 1_u16..1_024 {
                mark.advance(Point::new(f32::from(at) * 2.0, 0.0), false);
            }
            canvas.edit(Edit::Insert(canvas.marks.len(), mark));
        }
        assert!(canvas.freehand_segments > freehand::MAX_SEGMENTS - freehand::MIN_STROKE_SEGMENTS);
        assert!(canvas.freehand_segments <= freehand::MAX_SEGMENTS);
        let full = canvas.freehand_segments;
        assert_eq!(canvas.segments, full);
        assert!(canvas.undo());
        assert!(canvas.can_draw());
        assert!(canvas.redo());
        assert_eq!(canvas.segments, full);
        assert_eq!(canvas.freehand_segments, full);
        assert!(!canvas.can_draw());
    }
}
