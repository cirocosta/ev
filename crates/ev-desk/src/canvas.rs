//! The composer's drawing sheet. Preview and export use the same
//! image-space mark geometry.

mod export;
mod freehand;
mod settled;
mod text;
mod toolbar;

pub use text::WarmReply;

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

use ev_draw::atlas::Atlas;
use ev_draw::chunk::{Chunk, ChunkBuilder};
use ev_draw::color::{Paint, Rgba};
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::image::{ImageDraw, ImageKey, ImageState, ImageStore};
use ev_draw::instance::Instance;
use ev_draw::text::{Shaper, TextStyle};
use ev_host::{Button as MouseButton, Cursor, Event, Key, KeyState, Pointer, PointerKind};
use ev_live::{Image, SessionKey};
use ev_raster::Raster;
use ev_ui::{
    Align, Anchor, Edges, EventCx, Id, PaintCx, Role, Sizing, Style, Submit, TextFieldState,
    TextFieldStyle, Ui,
};
use rustc_hash::FxHashSet;

use crate::chrome::attach::ReadyImage;
use crate::chrome::controls::{Button, Kind, button};
use crate::chrome::popup::{self, Popup};
use crate::icons::FloatMarks;
use crate::pane_ops::Origin;
use crate::pictures::Pictures;
use crate::preview::Preview;
use crate::theme::{Styles, height, role, space};

use freehand::Stroke;
use toolbar::Toolbar;

const WIDTH: u32 = 1024;
const HEIGHT: u32 = 640;
#[allow(clippy::cast_precision_loss)] // the paper sides are small constants
const PAPER_SIZE: Size = Size::new(WIDTH as f32, HEIGHT as f32);
const MAX_MARKS: usize = 256;
const MAX_SEGMENTS: usize = 24_000;
// 256 maximally tessellated ellipses stay below 24,000 segments.
const MAX_ELLIPSE_STEPS: u16 = 92;
const MIN_DRAG: f32 = 5.0;
const PAPER: Paint = Paint::Literal(Rgba::new(255, 255, 255, 255));
const SHEET: Id = Id::new("drawing-sheet");
const MODAL: Id = Id::new("drawing");
const LABEL_FLOAT: Id = Id::new("label-editor");
const LABEL_FIELD: Id = Id::new("annotation-text");
/// Between the editor's edge and its text.
const LABEL_PAD: f32 = 3.0;

/// The label editor's field: the label's text, a hairline in the focus
/// color, no fill, Enter to place it.
fn label_field_style(theme: &ev_ui::Theme, text: TextStyle) -> TextFieldStyle {
    let border = Some((1.0, Paint::indexed(ev_ui::slot::FOCUS)));
    TextFieldStyle {
        text,
        // the box and caret mark an empty label; the placeholder only names it
        placeholder: text.with_paint(Paint::Literal(Rgba::TRANSPARENT)),
        max_lines: u32::try_from(text::MAX_LINES).unwrap_or(u32::MAX),
        padding: Edges::all(LABEL_PAD),
        fill: None,
        border,
        focus_border: border,
        radius: 2.0,
        caret: text.paint,
        submit: Submit::Enter,
        ..TextFieldStyle::from_theme(theme)
    }
}

/// A label's text style at its source size.
fn label_style(base: TextStyle, brush: Brush) -> TextStyle {
    let size = brush.weight.label_size();
    TextStyle {
        size,
        line_height: size * 1.25,
        ..base
    }
}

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
    Text,
}

impl Default for Tool {
    fn default() -> Self {
        Self::Draw(Shape::Arrow)
    }
}

impl Tool {
    const ALL: [Self; 7] = [
        Self::Select,
        Self::Draw(Shape::Arrow),
        Self::Draw(Shape::Line),
        Self::Draw(Shape::Rectangle),
        Self::Draw(Shape::Ellipse),
        Self::Freehand,
        Self::Text,
    ];

    pub(crate) fn from_key(key: char) -> Option<Self> {
        match key.to_ascii_lowercase() {
            'v' => Some(Self::Select),
            'a' => Some(Self::Draw(Shape::Arrow)),
            'l' => Some(Self::Draw(Shape::Line)),
            'r' => Some(Self::Draw(Shape::Rectangle)),
            'e' => Some(Self::Draw(Shape::Ellipse)),
            'p' => Some(Self::Freehand),
            't' => Some(Self::Text),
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
            Self::Text => "Text",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Self::Select => "Choose a drawing tool",
            Self::Draw(Shape::Arrow) => "Drag to draw an arrow",
            Self::Draw(Shape::Line) => "Drag to draw a line",
            Self::Draw(Shape::Rectangle | Shape::Ellipse) => "Drag between opposite corners",
            Self::Freehand => "Drag to draw freehand",
            Self::Text => "Click to add or edit a label",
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
    Text(text::Label),
}

enum Edit {
    Insert(usize, Mark),
    Remove(usize),
    ReplaceLabel(usize, Mark),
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

    fn label_size(self) -> f32 {
        match self {
            Self::Thin => 16.0,
            Self::Medium => 32.0,
            Self::Thick => 64.0,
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

#[derive(Clone, Copy, Default, PartialEq, Eq)]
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

    fn label(&self) -> Option<&text::Label> {
        match &self.geometry {
            Geometry::Text(label) => Some(label),
            Geometry::Shape { .. } | Geometry::Freehand(_) => None,
        }
    }

    fn advance(&mut self, point: Point, finishing: bool) -> bool {
        match &mut self.geometry {
            Geometry::Shape { to, .. } => std::mem::replace(to, point) != point,
            Geometry::Freehand(stroke) => Arc::make_mut(stroke).advance(point, finishing),
            Geometry::Text(_) => false,
        }
    }

    fn stroke(&self) -> Option<&Stroke> {
        match &self.geometry {
            Geometry::Freehand(stroke) => Some(stroke),
            Geometry::Shape { .. } | Geometry::Text(_) => None,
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
        if let Some(label) = self.label() {
            return label.bounds(scale).contains(point);
        }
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
        if let Some(label) = self.label() {
            return Some(label.bounds(scale));
        }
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
    Retired,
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
    expected: Size,
    raster: Arc<OnceLock<Raster>>,
    state: PhotoState,
    replacing: Option<ReadyImage>,
}

#[allow(clippy::cast_precision_loss)]
fn expected_size(width: u32, height: u32) -> Size {
    if width == 0 || height == 0 {
        PAPER_SIZE
    } else {
        Size::new(width as f32, height as f32)
    }
}

fn fit(pixels: Size, room: Size) -> Size {
    let scale = (room.w / pixels.w).min(room.h / pixels.h).min(1.0);
    Size::new(pixels.w * scale, pixels.h * scale)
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
    vectors: Option<Chunk>,
    raster: Option<settled::Raster>,
}

/// While a label is dragged or typed, three ordered chunks retain the
/// paint before, at, and after it: a drag shifts the middle one, the
/// label editor stands in for it. The document still owns its mark.
struct SplitInk {
    index: usize,
    scale: [u32; 3],
    chunks: [Chunk; 3],
}

struct LabelMove {
    index: usize,
    from: Point,
    origin: Point,
    limit: Point,
    scale: Size,
    started: bool,
    delta: Point,
}

impl LabelMove {
    fn move_to(&mut self, at: Point) -> bool {
        let dx = at.x - self.from.x;
        let dy = at.y - self.from.y;
        if !self.started && (dx * self.scale.w).hypot(dy * self.scale.h) < MIN_DRAG {
            return false;
        }
        self.started = true;
        let delta = Point::new(
            (self.origin.x + dx).round().clamp(0.0, self.limit.x) - self.origin.x,
            (self.origin.y + dy).round().clamp(0.0, self.limit.y) - self.origin.y,
        );
        std::mem::replace(&mut self.delta, delta) != delta
    }
}

pub(crate) enum Destination {
    Session(SessionKey),
    Home {
        owner: u64,
        original: crate::chrome::attach::LocalImage,
    },
}

// independent facts about one label being typed
#[allow(clippy::struct_excessive_bools)]
struct LabelDraft {
    field: TextFieldState,
    editing: Option<usize>,
    origin: Point,
    brush: Brush,
    /// The toolbar's brush the draft last followed.
    toolbar: Brush,
    focus: bool,
    /// Cmd-Enter asked to place it, once its field has seen the batch.
    commit: bool,
    /// A press elsewhere on the sheet asked to place it.
    leave: bool,
    issue: Option<&'static str>,
    /// The source-pixel size of the text at a field revision.
    extent: Option<(u64, Size)>,
    /// Frames still to draw while the box and its wrap catch up with typing.
    settle: u8,
}

impl LabelDraft {
    /// Where the text lands and what it covers, in source pixels: wrapped
    /// at the image's width and moved off the far edges as
    /// `Canvas::finish_label` places it.
    fn placed(&mut self, shaper: &dyn Shaper, style: TextStyle, pixels: Size) -> (Point, Size) {
        let revision = self.field.revision();
        let extent = match self.extent {
            Some((seen, extent)) if seen == revision => extent,
            _ => {
                let extent = text::extent(shaper, style, self.field.text(), pixels.w);
                self.extent = Some((revision, extent));
                extent
            }
        };
        let limit = Point::new(
            (pixels.w - extent.w).floor().max(0.0),
            (pixels.h - extent.h).floor().max(0.0),
        );
        let at = Point::new(
            self.origin.x.round().min(limit.x),
            self.origin.y.round().min(limit.y),
        );
        (at, extent)
    }
}

pub(crate) struct Canvas {
    pub origin: Origin,
    pub destination: Destination,
    pub owner: Option<ev_live::SubmitBinding>,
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
    label_field: Option<Id>,
    label_draft: Option<LabelDraft>,
    label_move: Option<LabelMove>,
    motion_pending: bool,
    sheet: Option<Id>,
    scrim: Option<Id>,
    float: Option<Id>,
    shown: Option<Rect>,
    settled: Option<Settled>,
    split: Option<SplitInk>,
    warm: text::Warm,
}

impl Canvas {
    pub(crate) fn new(origin: Origin, key: SessionKey, ticket: u64) -> Self {
        Self::at(origin, Destination::Session(key), ticket)
    }

    pub(crate) fn at(origin: Origin, destination: Destination, ticket: u64) -> Self {
        Self {
            origin,
            destination,
            owner: None,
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
            label_field: None,
            label_draft: None,
            label_move: None,
            motion_pending: false,
            sheet: None,
            scrim: None,
            float: None,
            shown: None,
            settled: None,
            split: None,
            warm: text::Warm::default(),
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
            expected: expected_size(preview.width, preview.height),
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

    pub(crate) fn load_local(
        &mut self,
        name: String,
        image: &ev_raster::prepare::Prepared,
        pictures: &Pictures,
    ) {
        let mut photo = Photo {
            session: None,
            blob: Arc::from(""),
            local: Some(Arc::clone(&image.bytes)),
            name,
            texture: ImageKey::of(b"canvas-image").derive(&[self.ticket]),
            expected: expected_size(image.width, image.height),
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

    pub(crate) fn sync_photo(&mut self, pictures: &Pictures, hub: &ev_live::Hub) -> bool {
        let Some(photo) = &mut self.photo else {
            return false;
        };
        if photo.state == PhotoState::Retired {
            return false;
        }
        // An inline child's photo is read from the child, but the drawing
        // belongs to the session whose composer opened the canvas.
        if matches!(self.destination, Destination::Session(_))
            && self
                .owner
                .as_ref()
                .is_none_or(|owner| !hub.holds_binding(owner))
        {
            photo.state = PhotoState::Retired;
            return true;
        }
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

    pub(crate) fn export_job(
        &self,
        shaper: Arc<dyn Shaper>,
    ) -> impl FnOnce() -> Result<Exported, String> + use<> {
        let marks = self.marks.clone();
        let thumbnail = self.replacing().is_some();
        let source = self
            .photo
            .as_ref()
            .map(|photo| (photo.name.clone(), Arc::clone(&photo.raster)));
        move || match source {
            None => export::png("Drawing.png".into(), None, &marks, false, &*shaper),
            Some((name, raster)) => {
                let pixels = raster.get().ok_or("The image is still loading")?;
                export::png(name, Some(pixels), &marks, thumbnail, &*shaper)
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

    pub(crate) fn cancel_gesture(&mut self) -> bool {
        self.motion_pending = false;
        let drawing = self.live.take().is_some();
        let moving = self.label_move.take().is_some();
        drawing || moving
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
        if self.scrim == Some(id) {
            self.escape();
            return Some(true);
        }
        let tool = self.toolbar.tool;
        let enabled = self.can_change_tools();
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
        let enabled = self.can_change_tools();
        let changed = self.toolbar.choose_tool(tool, enabled);
        if self.toolbar.tool != previous {
            self.clear_selection();
        }
        changed
    }

    pub(crate) fn close_brush_menu(&mut self) -> bool {
        self.toolbar.dismiss(true)
    }

    /// Escape backs out one level: it discards the label being typed,
    /// else closes the brush menu, else drops a stroke or drag in
    /// progress, else clears the selection, else closes the canvas. A
    /// click on the dimmed window around the panel does the same.
    pub(crate) fn escape(&mut self) {
        if self.label_draft.take().is_some() {
            self.toolbar.focus_tool(Tool::Text);
        } else if !self.close_brush_menu() && !self.cancel_gesture() && !self.clear_selection() {
            self.cancel = true;
        }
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
        if self.label_keys_changed(&edit) {
            self.warm.keys_changed();
        }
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
            Edit::ReplaceLabel(at, mark) => {
                debug_assert!(self.marks[at].label().is_some() && mark.label().is_some());
                Edit::ReplaceLabel(at, std::mem::replace(&mut self.marks[at], mark))
            }
        };
        self.clear_selection();
        self.settled = None;
        self.split = None;
        self.save = Save::Idle;
        inverse
    }

    fn label_keys_changed(&self, edit: &Edit) -> bool {
        let (at, before, after) = match edit {
            Edit::Insert(_, mark) => (None, None, mark.label()),
            Edit::Remove(at) => (Some(*at), self.marks[*at].label(), None),
            Edit::ReplaceLabel(at, mark) => (Some(*at), self.marks[*at].label(), mark.label()),
        };
        match (before, after) {
            (None, None) => return false,
            (Some(before), Some(after)) if Arc::ptr_eq(&before.layout, &after.layout) => {
                return false;
            }
            _ => {}
        }

        let keys = |label: Option<&text::Label>| {
            label
                .into_iter()
                .flat_map(|label| label.layout.glyph_keys())
                .collect::<FxHashSet<_>>()
        };
        let mut changed = keys(before);
        let mut added = keys(after);
        changed.retain(|key| !added.remove(key));
        changed.extend(added);
        if changed.is_empty() {
            return false;
        }
        // A key used by an untouched label stays in the document either way.
        for (index, mark) in self.marks.iter().enumerate() {
            if Some(index) != at
                && let Some(label) = mark.label()
            {
                for key in label.layout.glyph_keys() {
                    changed.remove(&key);
                }
                if changed.is_empty() {
                    return false;
                }
            }
        }
        true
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
                Tool::Text => true,
            }
    }

    pub(crate) fn has_marks(&self) -> bool {
        !self.marks.is_empty()
    }

    pub(crate) fn can_apply(&self) -> bool {
        self.can_change_marks() && self.has_marks()
    }

    fn can_change_marks(&self) -> bool {
        self.can_change_tools() && self.label_draft.is_none()
    }

    /// The tools and brushes stay live while a label is typed: another
    /// tool places it, another brush restyles it.
    fn can_change_tools(&self) -> bool {
        !self.cancel
            && self.editable()
            && !self.save.busy()
            && self.live.is_none()
            && self.label_move.is_none()
    }

    pub(crate) fn glyph_job(
        &mut self,
        atlas: &Atlas,
        shaper: &Arc<dyn Shaper>,
    ) -> Option<text::WarmJob> {
        if !self.editable() || self.cancel {
            return None;
        }
        let labels = self
            .marks
            .iter()
            .rev()
            .filter_map(Mark::label)
            .map(|label| &*label.layout);
        let previous = (self.warm.scanned(), self.warm.synchronous());
        let job = self.warm.request(atlas, shaper, labels);
        if (self.warm.scanned(), self.warm.synchronous()) != previous {
            // another view may have filled previously missing keys after
            // an eviction, so this canvas never got a worker reply.
            self.invalidate_vectors();
        }
        job
    }

    pub(crate) fn glyph_reply(&mut self, reply: &WarmReply, epoch: u64) {
        if self.warm.complete(reply, epoch) {
            self.invalidate_vectors();
        }
    }

    fn invalidate_vectors(&mut self) {
        if let Some(settled) = &mut self.settled {
            settled.vectors = None;
        }
        self.split = None;
    }

    pub(crate) fn sync_settled(&mut self) -> bool {
        self.settled
            .as_mut()
            .and_then(|settled| settled.raster.as_mut())
            .is_some_and(settled::Raster::wake)
    }

    /// The sheet owns the drag from the first accepted press to release.
    // keep gesture routing and state transitions in event order
    #[allow(clippy::too_many_lines)]
    pub(crate) fn pointer(&mut self, target: Option<Id>, p: &Pointer) -> bool {
        // a press on the dim keeps the menu: its click is Escape, which closes it
        if p.kind == PointerKind::Down
            && target != self.scrim
            && self.toolbar.outside_press(target)
            && target == self.sheet
        {
            return true;
        }
        let lost_capture = p.kind == PointerKind::Left
            || (p.kind == PointerKind::Moved && p.button != Some(MouseButton::Left));
        if lost_capture
            && (self.label_move.is_some()
                || self
                    .live
                    .as_ref()
                    .is_some_and(|mark| mark.stroke().is_some()))
        {
            return self.cancel_gesture();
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
                self.cancel_gesture();
                if target.is_none() || target != self.sheet || !rect.contains(local) {
                    return false;
                }
                if self.can_change_marks() {
                    match self.toolbar.tool {
                        Tool::Select => {
                            let at = Point::new(local.x - rect.x, local.y - rect.y);
                            let scale = Size::new(rect.w / pixels.w, rect.h / pixels.h);
                            self.selected = self.marks.iter().rposition(|mark| mark.hit(at, scale));
                            if let Some(index) = self.selected
                                && let Some(label) = self.marks[index].label()
                            {
                                self.label_move = Some(LabelMove {
                                    index,
                                    from: to,
                                    origin: label.origin,
                                    limit: label.layout.max_origin(pixels),
                                    scale,
                                    started: false,
                                    delta: Point::default(),
                                });
                            }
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
                        Tool::Text => {
                            let at = Point::new(local.x - rect.x, local.y - rect.y);
                            let scale = Size::new(rect.w / pixels.w, rect.h / pixels.h);
                            self.start_label(to, at, scale);
                        }
                        Tool::Draw(_) | Tool::Freehand => {}
                    }
                }
            }
            PointerKind::Moved => {
                if let Some(moving) = &mut self.label_move {
                    self.motion_pending |= moving.move_to(to);
                    return true;
                }
                let Some(mark) = &mut self.live else {
                    return false;
                };
                self.motion_pending |= mark.advance(to, false);
            }
            PointerKind::Up => {
                self.motion_pending = false;
                if let Some(mut moving) = self.label_move.take() {
                    moving.move_to(to);
                    if moving.delta != Point::default() {
                        let mut mark = self.marks[moving.index].clone();
                        if let Geometry::Text(label) = &mut mark.geometry {
                            label.origin.x += moving.delta.x;
                            label.origin.y += moving.delta.y;
                            self.edit(Edit::ReplaceLabel(moving.index, mark));
                            self.selected = Some(moving.index);
                        }
                    }
                    return true;
                }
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

    fn start_label(&mut self, origin: Point, at: Point, scale: Size) {
        let editing = self
            .marks
            .iter()
            .rposition(|mark| mark.hit(at, scale))
            .filter(|&index| self.marks[index].label().is_some());
        if editing.is_none() && !self.can_draw() {
            return;
        }
        let mut field = TextFieldState::bounded(text::MAX_BYTES);
        let (origin, brush) = editing.map_or((origin, self.toolbar.brush), |index| {
            let mark = &self.marks[index];
            let label = mark.label().expect("selected label");
            field.set_text(&label.layout.source);
            (label.origin, mark.brush)
        });
        self.label_draft = Some(LabelDraft {
            field,
            editing,
            origin,
            brush,
            toolbar: self.toolbar.brush,
            focus: true,
            commit: false,
            leave: false,
            issue: None,
            extent: None,
            settle: 0,
        });
    }

    pub(crate) fn editing_label(&self) -> bool {
        self.label_draft.is_some()
    }

    /// The showcase's pose: an arrow to a spot, and `text` typed in a new
    /// label at `at`, in source pixels.
    #[cfg(target_os = "macos")]
    pub(crate) fn pose_label(&mut self, at: Point, text: &str) {
        let tip = Point::new(at.x - 24.0, at.y + 64.0);
        let tail = Point::new(tip.x - 160.0, tip.y + 160.0);
        let arrow = Mark::shape(Shape::Arrow, self.toolbar.brush, tail, tip);
        self.edit(Edit::Insert(self.marks.len(), arrow));
        self.toolbar.tool = Tool::Text;
        self.start_label(at, Point::new(f32::MIN, f32::MIN), Size::new(1.0, 1.0));
        if let Some(draft) = &mut self.label_draft {
            draft.field.set_text(text);
        }
    }

    pub(crate) fn label_input(&mut self, cx: &mut EventCx, target: Option<Id>, event: &Event) {
        let Some(draft) = &mut self.label_draft else {
            return;
        };
        if matches!(event, Event::Key(key) if key.state == KeyState::Down && !key.repeat && key.key == Key::Escape)
            && !draft.focus
            && target != self.label_field
        {
            self.escape();
            cx.handled();
            cx.request_frame();
            return;
        }
        match event {
            // a press elsewhere on the image places the label, as in Preview
            Event::Pointer(Pointer {
                kind: PointerKind::Down,
                button: Some(MouseButton::Left) | None,
                ..
            }) if target.is_some() && target == self.sheet => {
                draft.leave = true;
                cx.request_frame();
            }
            // Cmd-Enter places it too; Enter is the field's own submit
            Event::Key(key)
                if key.state == KeyState::Down
                    && key.key == Key::Enter
                    && key.modifiers.meta()
                    && !key.modifiers.alt() =>
            {
                draft.commit = true;
                cx.request_frame();
            }
            _ => {}
        }
        if !draft.focus {
            return;
        }
        // the pointer creates the draft before its field is presented.
        // deliver that batch to the new field with its normal IME handling.
        match event {
            Event::Focus(false)
            | Event::Pointer(Pointer {
                kind: PointerKind::Down,
                button: Some(MouseButton::Left) | None,
                ..
            }) => {
                draft.focus = false;
            }
            Event::Key(key) if key.state == KeyState::Down && key.key == Key::Tab => {
                draft.focus = false;
            }
            Event::Key(_) | Event::Text(..) => {
                if let Some(field) = self.label_field {
                    cx.forward_field_input(field);
                }
            }
            _ => {}
        }
    }

    fn finish_label(&mut self, shaper: &dyn Shaper, style: TextStyle) {
        let pixels = self.pixels();
        let Some(draft) = self.label_draft.take() else {
            return;
        };
        if draft.field.text().trim().is_empty() {
            if let Some(index) = draft.editing {
                self.edit(Edit::Remove(index));
            }
            return;
        }
        // an unchanged label keeps its mark and adds no undo step; a new
        // ink or size alone is a change
        if draft.editing.is_some_and(|index| {
            let mark = &self.marks[index];
            mark.brush == draft.brush
                && mark
                    .label()
                    .is_some_and(|label| &*label.layout.source == draft.field.text())
        }) {
            return;
        }
        let style = label_style(style, draft.brush);
        let glyphs: usize = self
            .marks
            .iter()
            .enumerate()
            .filter(|&(index, _)| Some(index) != draft.editing)
            .filter_map(|(_, mark)| mark.label())
            .map(|label| label.layout.glyph_count())
            .sum();
        let layout =
            text::Layout::new(shaper, style, draft.field.text(), pixels.w).filter(|layout| {
                layout.fits(pixels) && glyphs + layout.glyph_count() <= text::MAX_GLYPHS
            });
        let Some(layout) = layout else {
            self.label_draft = Some(LabelDraft {
                issue: Some("Shorten the label to fit the canvas"),
                ..draft
            });
            return;
        };
        let limit = layout.max_origin(pixels);
        let mark = Mark {
            geometry: Geometry::Text(text::Label {
                origin: Point::new(
                    draft.origin.x.round().min(limit.x),
                    draft.origin.y.round().min(limit.y),
                ),
                layout: Arc::new(layout),
            }),
            brush: draft.brush,
        };
        if let Some(index) = draft.editing {
            self.edit(Edit::ReplaceLabel(index, mark));
        } else {
            self.edit(Edit::Insert(self.marks.len(), mark));
        }
    }

    /// A stroke or ink chosen while a label is typed restyles the label.
    fn follow_brush(&mut self) {
        let brush = self.toolbar.brush;
        if let Some(draft) = &mut self.label_draft
            && draft.toolbar != brush
        {
            draft.brush = brush;
            draft.toolbar = brush;
            draft.focus = true;
            draft.extent = None;
        }
    }

    /// The label being edited, as a text field over the sheet where it
    /// will land: the label's font, size and ink at the sheet's scale,
    /// wrapped and pushed off the far edges as placing it will.
    fn declare_label(&mut self, ui: &mut Ui, styles: &Styles, shaper: &dyn Shaper, paper: Size) {
        let float = ui.scoped(LABEL_FLOAT);
        self.label_field = Some(Id::within(float, LABEL_FIELD));
        let pixels = self.pixels();
        self.follow_brush();
        let Some(draft) = &mut self.label_draft else {
            return;
        };
        let source = label_style(styles.label, draft.brush);
        let revision = draft.field.revision();
        let (at, extent) = draft.placed(shaper, source, pixels);
        let scale = (paper.w / pixels.w).min(paper.h / pixels.h);
        let text = TextStyle {
            size: source.size * scale,
            line_height: source.line_height * scale,
            paint: Paint::Literal(draft.brush.ink.color()),
            ..source
        };
        let edge = LABEL_PAD + 1.0;
        // room for the next character, so typing never wraps a frame early;
        // a full-width label wraps where it will be placed
        let room = (extent.w * scale + text.size).min(paper.w);
        let style = label_field_style(ui.theme(), text);
        let anchor = Anchor::Inside {
            id: SHEET,
            x: Align::Start,
            y: Align::Start,
            offset: Point::new(at.x * scale - edge, at.y * scale - edge),
        };
        let column = Style::column()
            .size(Sizing::Fixed(room + 2.0 * edge), Sizing::FIT)
            .gap(space::S4);
        let mut response = None;
        ui.floating(LABEL_FLOAT, anchor, &column, |ui| {
            if std::mem::take(&mut draft.focus) {
                ui.focus(LABEL_FIELD);
            }
            response = Some(ui.text_field(LABEL_FIELD, &mut draft.field, "Label", &style));
            // the box is sized from the text before this frame's typing, and
            // the field wraps at the width it had on screen: two more frames
            // settle both
            if draft.field.revision() != revision {
                draft.settle = 2;
            }
            if draft.settle > 0 {
                draft.settle -= 1;
                ui.request_frame();
            }
            if let Some(issue) = draft.issue {
                // over the image, on the panel's raised ground so it reads
                let note = Style::row()
                    .size(Sizing::FIT, Sizing::FIT)
                    .padding(Edges::xy(space::S4, 2.0))
                    .radius(2.0)
                    .fill(Paint::indexed(role::BG_RAISED));
                ui.container(Id::new("issue"), &note, |ui| {
                    ui.label(Id::new("text"), issue, &styles.label, false);
                });
            }
        });
        let response = response.expect("the label field is declared");
        if response.changed {
            draft.issue = None;
        }
        if draft.field.take_limit_hit() {
            // the note is above, already declared without it.
            draft.issue = Some("Label text exceeds 512 bytes");
            ui.request_frame();
        }
        // placement waits for the input method. Enter, Cmd-Enter, a press
        // elsewhere on the image or another tool asks to place the label;
        // while a composition is open the editor stays open and keeps the
        // keyboard (those presses leave focus here, see `pointer_focus`),
        // and the label is placed once the input method commits or
        // cancels. Nothing is placed from marked text, and nothing typed is
        // lost to a click.
        let typed = response.submitted || draft.commit;
        let switched = self.toolbar.tool != Tool::Text;
        let asked = typed || draft.leave || switched;
        let composing = draft.field.composition().is_some();
        if asked && composing && !response.escaped {
            // Enter belongs to the input method while it composes
            draft.commit = false;
            draft.leave |= switched;
            if !response.focused {
                ui.focus_node(self.label_field.expect("the label field"));
            }
        }
        let place = asked && !composing;
        if response.escaped {
            self.label_draft = None;
            self.toolbar.focus_tool(Tool::Text);
            ui.request_frame();
        } else if place {
            let field = self.label_field.expect("the label field");
            self.finish_label(shaper, styles.label);
            if let Some(draft) = &mut self.label_draft {
                // it does not fit: keep editing it with the Text tool
                draft.commit = false;
                draft.leave = false;
                self.toolbar.tool = Tool::Text;
                ui.focus_node(field);
            } else if switched {
                self.toolbar.focus_tool(self.toolbar.tool);
            } else if typed {
                self.toolbar.focus_tool(Tool::Text);
            }
            ui.request_frame();
        }
    }

    // keep controls and focus routing in declaration order
    #[allow(clippy::too_many_lines)]
    pub(crate) fn declare(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        icons: &mut FloatMarks,
        shaper: &dyn Shaper,
    ) -> Option<Action> {
        let size = ui.input().size;
        let padding = space::S16;
        let room_w = (size.w - 4.0 * padding).max(1.0);
        let gap = space::S12;
        // reserve the image status row even after a successful decode.
        let status_lines = match (self.photo.is_some(), self.status()) {
            (true, _) | (_, Some((_, role::DANGER))) => 2.0,
            (_, Some(_)) => 1.0,
            _ => 0.0,
        };
        let status_height = status_lines * styles.label.line_height;
        // two controls, the panel padding and gutters, and the optional status.
        let chrome = 2.0 * (height::CONTROL + gap) + 4.0 * padding;
        let extra = if status_height > 0.0 {
            status_height + gap
        } else {
            0.0
        };
        let room_h = (size.h - chrome - extra).max(1.0);
        let expected = self
            .photo
            .as_ref()
            .map_or(PAPER_SIZE, |photo| photo.expected);
        let shell = fit(expected, Size::new(room_w, room_h));
        // keep the toolbar and footer usable when the image is narrow.
        let content_width = shell.w.max(384.0_f32.min(room_w));
        let pixels = self.pixels();
        let paper = if self.editable() && pixels != expected {
            fit(pixels, Size::new(content_width, shell.h))
        } else {
            shell
        };
        let covering = Style::column()
            .size(Sizing::Fixed(size.w), Sizing::Fixed(size.h))
            .align(Align::Center, Align::Center);
        let float = ui.scoped(MODAL);
        self.float = Some(float);
        let mut action = None;
        let title = if self.photo.is_some() {
            "Annotate"
        } else {
            "Draw"
        };
        ui.modal(
            MODAL,
            Anchor::Window {
                x: Align::Start,
                y: Align::Start,
                offset: Point::default(),
            },
            &covering.fill(Rgba::new(0, 0, 0, 184)),
            |ui| {
                let panel = Popup::PALETTE
                    .panel()
                    .size(Sizing::Fixed(content_width + 2.0 * padding), Sizing::FIT)
                    .padding(Edges::all(padding))
                    .gap(gap)
                    .align(Align::Start, Align::Center);
                // a click on the dimmed window is Escape (`Canvas::escape`)
                let shown = popup::backdrop(
                    ui,
                    "Close canvas",
                    &covering,
                    "Drawing panel",
                    &panel,
                    |ui| {
                        let tool = self.toolbar.tool;
                        let enabled = self.can_change_tools();
                        let keep = self.label_draft.as_ref().and(self.label_field);
                        self.toolbar
                            .declare(ui, styles, icons.marks(), title, enabled, keep);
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
                        let mut declare_sheet = |ui: &mut Ui| {
                            self.sheet = Some(
                                ui.control(
                                    SHEET,
                                    Role::Group,
                                    "Drawing surface",
                                    &sheet,
                                    |ui, _| {
                                        if self.photo.is_none()
                                            && self.marks.is_empty()
                                            && self.live.is_none()
                                        {
                                            let hint = styles
                                                .label
                                                .with_paint(Rgba::new(92, 89, 82, 255).into());
                                            ui.label(
                                                Id::new("hint"),
                                                self.toolbar.tool.hint(),
                                                &hint,
                                                false,
                                            );
                                        }
                                    },
                                )
                                .id(),
                            );
                            if let Some(field) = self.label_draft.as_ref().and(self.label_field) {
                                // a press elsewhere on the image leaves the
                                // keyboard with the label: see `declare_label`
                                ui.pointer_focus(SHEET, field);
                            }
                            // the editor anchors to the sheet: same scope, after it
                            self.declare_label(ui, styles, shaper, paper);
                        };
                        if paper.h < shell.h {
                            let stage = Style::column()
                                .size(Sizing::GROW, Sizing::Fixed(shell.h))
                                .align(Align::Center, Align::Center);
                            ui.container(Id::new("stage"), &stage, declare_sheet);
                        } else {
                            declare_sheet(ui);
                        }
                        if let Some((text, ink)) = self.status() {
                            let style = styles.label.with_paint(Paint::indexed(ink));
                            let line =
                                Style::column().size(Sizing::GROW, Sizing::Fixed(status_height));
                            ui.scroll(Id::new("status-scroll"), &line, |ui| {
                                ui.label(Id::new("status"), text, &style, true);
                            });
                        } else if status_height > 0.0 {
                            ui.spacer(Sizing::GROW, Sizing::Fixed(status_height));
                        }
                        action = self.actions(ui, styles);
                    },
                );
                self.scrim = Some(shown.scrim.id());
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
            Some(PhotoState::Retired) => {
                return Some(("The session owner changed; reopen the image.", role::DANGER));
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
            let line = Style::row().size(Sizing::GROW, Sizing::FIT);
            ui.container(Id::new("help"), &line, |ui| {
                let label = styles.label.with_paint(Paint::indexed(role::TEXT_2));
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
            // the primary hugs its label, so Apply sits beside Cancel; while
            // Cancel is held it keeps its last width, so a label that changes
            // under the press (Apply to Retry image) cannot move Cancel away
            let held = ui
                .pressed()
                .is_some_and(|node| Some(node) == self.cancel_button);
            let last = ui.state::<PrimaryWidth>(Id::new("primary-width")).0;
            let primary = if held && last > 0.0 {
                Style::row()
                    .size(Sizing::Fixed(last), Sizing::FIT)
                    .align(Align::End, Align::Center)
            } else {
                Style::row().size(Sizing::FIT, Sizing::FIT)
            };
            ui.container(Id::new("primary"), &primary, |ui| {
                // consume a presented Apply even when a later edit would re-enable it
                self.apply_button = (!failed_photo).then(|| ui.scoped(Id::new("attach")));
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
            if !held && let Some(rect) = ui.rect(Id::new("primary")) {
                ui.state::<PrimaryWidth>(Id::new("primary-width")).0 = rect.w;
            }
        });
        action
    }

    // keep canvas layers in compositing order
    #[allow(clippy::too_many_lines)]
    pub(crate) fn paint(
        &mut self,
        cx: &mut PaintCx,
        float: Id,
        context: &ev_ui::Context,
        images: &ImageStore,
    ) {
        if self.float != Some(float) {
            return;
        }
        let rect = self.sheet.and_then(|sheet| cx.rect(sheet));
        let shown = rect.filter(|rect| !rect.is_empty() && self.editable());
        if self.shown != shown && self.cancel_gesture() {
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
        let paper = Size::new(rect.w, rect.h);
        let synchronous = self.warm.synchronous().then_some(&*context.shaper);
        let shift = self
            .label_move
            .as_ref()
            .filter(|moving| moving.delta != Point::default())
            .map(|moving| {
                let delta = Point::new(moving.delta.x * scale.w, moving.delta.y * scale.h);
                (moving.index, Some(delta))
            });
        let editing = self.label_draft.as_ref().and_then(|draft| draft.editing);
        let mut offset = Point::default();
        if let Some((index, delta)) = shift.or(editing.map(|index| (index, None))) {
            if self.split.as_ref().is_none_or(|ink| {
                ink.index != index
                    || ink.scale != scale_key
                    || ink
                        .chunks
                        .iter()
                        .any(|chunk| chunk.is_stale(&context.atlas))
            }) {
                let marks = [
                    &self.marks[..index],
                    &self.marks[index..=index],
                    &self.marks[index + 1..],
                ];
                self.split = Some(SplitInk {
                    index,
                    scale: scale_key,
                    chunks: marks
                        .map(|marks| mark_chunk(marks, context, paper, scale, synchronous)),
                });
            }
            let [before, label, after] = &self.split.as_ref().expect("split ink").chunks;
            cx.frame().draw(before, slot);
            if let Some(delta) = delta {
                offset = delta;
                let shifted = cx.frame().slot(Slot::new(
                    Point::new(rect.x + offset.x, rect.y + offset.y),
                    clip,
                    1.0,
                ));
                cx.frame().draw(label, shifted);
            }
            cx.frame().draw(after, slot);
        } else if !self.marks.is_empty() {
            if self
                .settled
                .as_ref()
                .is_none_or(|settled| settled.scale != scale_key)
            {
                self.settled = None;
                let raster = settled::Raster::request(
                    images,
                    &self.marks,
                    paper,
                    scale,
                    backing,
                    &context.shaper,
                );
                self.settled = Some(Settled {
                    scale: scale_key,
                    vectors: None,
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
                    if settled
                        .vectors
                        .as_ref()
                        .is_none_or(|chunk| chunk.is_stale(&context.atlas))
                    {
                        settled.vectors =
                            Some(mark_chunk(&self.marks, context, paper, scale, synchronous));
                    }
                    cx.frame()
                        .draw(settled.vectors.as_ref().expect("current ink"), slot);
                }
            }
        }
        if let Some(outline) = self
            .selected
            .and_then(|index| self.marks[index].selection_bounds(scale))
            .map(|bounds| {
                Rect::new(bounds.x + offset.x, bounds.y + offset.y, bounds.w, bounds.h)
                    .intersect(Rect::new(0.0, 0.0, rect.w, rect.h))
            })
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
        }
        if motion
            || (self.warm.epoch_changed(&context.atlas)
                && self.marks.iter().any(|mark| mark.label().is_some()))
        {
            cx.request_frame();
        }
    }
}

fn mark_chunk(
    marks: &[Mark],
    context: &ev_ui::Context,
    paper: Size,
    scale: Size,
    synchronous: Option<&dyn Shaper>,
) -> Chunk {
    let mut builder = ChunkBuilder::new();
    let mut scratch = text::Preview::default();
    for mark in marks {
        if let Some(label) = mark.label() {
            label.preview(
                &mut builder,
                &context.atlas,
                synchronous,
                mark.brush.ink.color(),
                scale,
                &mut scratch,
            );
        } else {
            for instance in mark.instances(scale) {
                builder.fore(instance);
            }
        }
    }
    builder.finish(paper, &context.arena)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    // exercise eviction and recovery on the same canvas
    #[allow(clippy::too_many_lines)]
    fn removing_the_last_unplaceable_label_restores_ready_only_preview() {
        use ev_draw::arena::{Arena, HeapBlocks};
        use ev_draw::text::{FixedShaper, FontId, ShapeCache};
        use ev_host::{Appearance, Waker};

        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let atlas = Atlas::new(16);
        let arena = Arena::new(Arc::new(HeapBlocks::new()), 1 << 14);
        let context = ev_ui::Context {
            shaper: Arc::clone(&shaper),
            shapes: Arc::new(ShapeCache::new(1 << 20)),
            pool: Arc::new(ev_ui::surface::Pool::inline(
                Arc::clone(&shaper),
                atlas.clone(),
                arena.clone(),
            )),
            atlas: atlas.clone(),
            arena,
            scale: 1.0,
            waker: Waker::new(Arc::default(), Arc::new(|| {})),
            appearance: Appearance::Dark,
        };
        let mark = |weight: Weight, source| {
            let brush = Brush {
                weight,
                ..Brush::default()
            };
            let layout = text::Layout::new(
                &*shaper,
                TextStyle {
                    font: FontId(0),
                    size: weight.label_size(),
                    line_height: weight.label_size(),
                    paint: Paint::Literal(brush.ink.color()),
                    underline: false,
                    strike: false,
                    background: None,
                },
                source,
                100.0,
            )
            .unwrap();
            Mark {
                geometry: Geometry::Text(text::Label {
                    origin: Point::default(),
                    layout: Arc::new(layout),
                }),
                brush,
            }
        };

        let pane = crate::panes::Arrangement::default().command();
        let mut canvas = Canvas::new((pane, None), SessionKey::new("local", "test"), 1);
        canvas.edit(Edit::Insert(0, mark(Weight::Thick, "A")));
        let oversized = canvas.glyph_job(&atlas, &shaper).unwrap().run();
        canvas.glyph_reply(&oversized, atlas.epoch());
        assert!(canvas.warm.synchronous());

        let mut moved = canvas.marks[0].clone();
        if let Geometry::Text(label) = &mut moved.geometry {
            label.origin.x += 20.0;
        }
        canvas.edit(Edit::ReplaceLabel(0, moved));
        canvas.edit(Edit::Insert(
            1,
            Mark::shape(
                Shape::Line,
                Brush::default(),
                Point::default(),
                Point::new(30.0, 0.0),
            ),
        ));
        let mut stroke =
            Mark::freehand(Brush::default(), Point::default(), canvas.freehand_budget());
        stroke.advance(Point::new(30.0, 0.0), true);
        canvas.edit(Edit::Insert(2, stroke));
        canvas.edit(Edit::Insert(1, mark(Weight::Thick, "A")));
        canvas.edit(Edit::Remove(0));
        assert!(canvas.warm.synchronous(), "the same key is still present");

        canvas.edit(Edit::Remove(0));
        assert!(!canvas.warm.synchronous());
        assert!(canvas.undo());
        assert!(canvas.glyph_job(&atlas, &shaper).is_none());
        assert!(canvas.warm.synchronous(), "undo put back the culprit");
        assert!(canvas.redo());
        assert!(!canvas.warm.synchronous());

        let at = canvas.marks.len();
        canvas.edit(Edit::Insert(at, mark(Weight::Thin, "B")));
        let draw = |canvas: &Canvas| {
            mark_chunk(
                &canvas.marks[at..],
                &context,
                Size::new(100.0, 30.0),
                Size::new(1.0, 1.0),
                canvas.warm.synchronous().then_some(&*shaper),
            )
            .instance_count()
        };
        let misses = atlas.stats().misses;
        assert_eq!(draw(&canvas), 0);
        assert_eq!(
            atlas.stats().misses,
            misses,
            "cold paint did no rasterization"
        );

        let ordinary = canvas.glyph_job(&atlas, &shaper).unwrap().run();
        canvas.glyph_reply(&ordinary, atlas.epoch());
        assert_eq!(draw(&canvas), 1);
        assert_eq!(atlas.stats().misses, misses + 1);
    }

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

/// The width the annotate footer's primary button had, kept while
/// Cancel is held.
#[derive(Default)]
struct PrimaryWidth(f32);
