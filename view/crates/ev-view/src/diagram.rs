//! Mermaid diagrams in the transcript. A message's blocks learn whether a
//! diagram draws when they are parsed; the diagram is laid out once, with
//! the window's fonts, the first time it is drawn, and every frame after
//! only paints the cached scene, scaled down to fit the column.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use ev_mermaid::{Anchor, Diagram, Font, Item, Measure, Paint, Role, Scene, Seg, Stroke, Weight};
use gpui::{
    App, AvailableSpace, BorderStyle, Bounds, Element, ElementId, FontWeight, GlobalElementId,
    Hsla, InspectorElementId, IntoElement, LayoutId, PathBuilder, Pixels, Point, SharedString,
    Style, TextRun, Window, WindowTextSystem, point, px, quad, relative, size,
};

use crate::theme;

/// Diagrams kept, by their source's hash; past this many the cache starts
/// over, which costs only a layout per diagram on screen.
const KEPT: usize = 256;

struct Cached {
    parsed: Rc<Result<Diagram, String>>,
    scene: Option<Rc<Scene>>,
}

thread_local! {
    static CACHE: RefCell<HashMap<u64, Cached>> = RefCell::new(HashMap::new());
    static LAYOUTS: Cell<usize> = const { Cell::new(0) };
}

pub fn hash(source: &str) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    source.hash(&mut hasher);
    hasher.finish()
}

/// Whether `source` draws, or why not. Parsing is cached by `hash`.
pub fn check(source: &str, hash: u64) -> Result<(), String> {
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= KEPT && !cache.contains_key(&hash) {
            cache.clear();
        }
        let entry = cache.entry(hash).or_insert_with(|| Cached {
            parsed: Rc::new(ev_mermaid::parse(source).map_err(|e| e.to_string())),
            scene: None,
        });
        match entry.parsed.as_ref() {
            Ok(_) => Ok(()),
            Err(why) => Err(why.clone()),
        }
    })
}

/// The scene of the diagram `hash`, laid out on first use.
fn scene(hash: u64, measure: &dyn Measure) -> Option<Rc<Scene>> {
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let entry = cache.get_mut(&hash)?;
        if entry.scene.is_none() {
            let _trace = crate::perf::span("diagram layout");
            let diagram = entry.parsed.as_ref().as_ref().ok()?;
            entry.scene = Some(Rc::new(diagram.layout(measure)));
            LAYOUTS.with(|n| n.set(n.get() + 1));
        }
        entry.scene.clone()
    })
}

/// The font a scene's text is drawn in.
fn font(font: Font) -> gpui::Font {
    let mut f = gpui::font(if font.mono { theme::MONO } else { theme::SANS });
    f.weight = match font.weight {
        Weight::Regular => FontWeight::NORMAL,
        Weight::Medium => FontWeight::MEDIUM,
        Weight::Semibold => FontWeight::SEMIBOLD,
    };
    f
}

fn run(text: &str, f: Font, color: Hsla) -> TextRun {
    TextRun {
        len: text.len(),
        font: font(f),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

/// Measures text as the window shapes it.
struct Shaper<'a>(&'a WindowTextSystem);

impl Measure for Shaper<'_> {
    fn width(&self, text: &str, f: Font) -> f32 {
        if text.is_empty() {
            return 0.;
        }
        let runs = [run(text, f, Hsla::default())];
        f32::from(self.0.layout_line(text, px(f.size), &runs, None).width)
    }
}

fn color(role: Role) -> Hsla {
    theme::diagram(role).into()
}

fn paint_color(p: Paint) -> Hsla {
    let mut c = color(p.role);
    c.a *= p.alpha;
    c
}

/// A diagram, as wide as its column and as tall as its scene scaled to
/// fit it.
pub struct Canvas {
    hash: u64,
}

pub fn canvas(hash: u64) -> Canvas {
    Canvas { hash }
}

impl IntoElement for Canvas {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Canvas {
    type RequestLayoutState = Option<Rc<Scene>>;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        _cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let scene = scene(self.hash, &Shaper(window.text_system()));
        let (w, h) = scene.as_ref().map_or((0., 0.), |s| (s.width, s.height));
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let id = window.request_measured_layout(style, move |known, available, _, _| {
            let room = known.width.map(f32::from).or(match available.width {
                AvailableSpace::Definite(room) => Some(f32::from(room)),
                _ => None,
            });
            let room = room.unwrap_or(w);
            let scale = if w > 0. { (room / w).min(1.) } else { 1. };
            size(px(room), px(h * scale))
        });
        (id, scene)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _scene: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        scene: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(scene) = scene.as_ref() else { return };
        let _trace = crate::perf::span("diagram paint");
        let width = f32::from(bounds.size.width);
        let scale = if scene.width > 0. {
            (width / scene.width).min(1.)
        } else {
            1.
        };
        let at = Place {
            x: f32::from(bounds.origin.x) + (width - scene.width * scale) / 2.,
            y: f32::from(bounds.origin.y),
            scale,
        };
        for item in &scene.items {
            paint_item(item, at, window, cx);
        }
    }
}

/// Where a scene is painted: its origin in the window and its scale.
#[derive(Clone, Copy)]
struct Place {
    x: f32,
    y: f32,
    scale: f32,
}

impl Place {
    fn point(self, p: ev_mermaid::Point) -> Point<Pixels> {
        point(px(self.x + p.x * self.scale), px(self.y + p.y * self.scale))
    }

    /// A stroke's width at this scale, keeping hairlines visible.
    fn width(self, stroke: Stroke) -> Pixels {
        px((stroke.width * self.scale).max(stroke.width.min(1.)))
    }
}

fn paint_item(item: &Item, at: Place, window: &mut Window, cx: &mut App) {
    match item {
        Item::Rect {
            x,
            y,
            w,
            h,
            radius,
            fill,
            stroke,
        } => {
            let bounds = Bounds {
                origin: at.point(ev_mermaid::Point { x: *x, y: *y }),
                size: size(px(w * at.scale), px(h * at.scale)),
            };
            let background = fill.map_or(Hsla::transparent_black(), paint_color);
            let (border, border_color, style) = match stroke {
                Some(s) => (
                    at.width(*s),
                    color(s.role),
                    if s.dash.is_some() {
                        BorderStyle::Dashed
                    } else {
                        BorderStyle::Solid
                    },
                ),
                None => (px(0.), Hsla::transparent_black(), BorderStyle::Solid),
            };
            window.paint_quad(quad(
                bounds,
                px(radius * at.scale),
                background,
                border,
                border_color,
                style,
            ));
        }
        Item::Path { segs, fill, stroke } => {
            if let Some(fill) = fill {
                paint_path(segs, PathBuilder::fill(), at, paint_color(*fill), window);
            }
            if let Some(s) = stroke {
                let mut builder = PathBuilder::stroke(at.width(*s));
                if let Some((dash, gap)) = s.dash {
                    builder = builder.dash_array(&[px(dash * at.scale), px(gap * at.scale)]);
                }
                paint_path(segs, builder, at, color(s.role), window);
            }
        }
        Item::Text {
            x,
            y,
            text,
            font: f,
            role,
            anchor,
        } => {
            let font_size = f.size * at.scale;
            let line_height = font_size * 1.3;
            let runs = [run(text, *f, color(*role))];
            let line = window.text_system().shape_line(
                SharedString::from(text.clone()),
                px(font_size),
                &runs,
                None,
            );
            let width = f32::from(line.width);
            let cx_ = at.x + x * at.scale;
            let left = match anchor {
                Anchor::Middle => cx_ - width / 2.,
                Anchor::Start => cx_,
            };
            let top = at.y + y * at.scale - line_height / 2.;
            let _ = line.paint(point(px(left), px(top)), px(line_height), window, cx);
        }
    }
}

fn paint_path(segs: &[Seg], builder: PathBuilder, at: Place, color: Hsla, window: &mut Window) {
    if let Some(path) = build_path(segs, builder, at) {
        window.paint_path(path, color);
    }
}

/// Tessellates a path of a scene where it is painted.
fn build_path(segs: &[Seg], mut builder: PathBuilder, at: Place) -> Option<gpui::Path<Pixels>> {
    for seg in segs {
        match *seg {
            Seg::Move(p) => builder.move_to(at.point(p)),
            Seg::Line(p) => builder.line_to(at.point(p)),
            Seg::Cubic(a, b, p) => builder.cubic_bezier_to(at.point(p), at.point(a), at.point(b)),
            Seg::Close => builder.close(),
        }
    }
    builder.build().ok()
}

/// How many diagrams have been laid out, so that a test can tell that
/// drawing them again lays none out.
#[cfg(feature = "perf")]
pub fn layouts() -> usize {
    LAYOUTS.with(Cell::get)
}

/// The scene of `source` as a frame finds it: checked, then laid out on
/// first use.
#[cfg(feature = "perf")]
pub fn scene_of(source: &str, measure: &dyn Measure) -> Option<Rc<Scene>> {
    let hash = hash(source);
    check(source, hash).ok()?;
    scene(hash, measure)
}

/// Tessellates every path of a scene at `scale`, as painting does, and
/// returns how many it built.
#[cfg(feature = "perf")]
pub fn tessellate(scene: &Scene, scale: f32) -> usize {
    let at = Place {
        x: 0.,
        y: 0.,
        scale,
    };
    let mut built = 0;
    for item in &scene.items {
        let Item::Path { segs, fill, stroke } = item else {
            continue;
        };
        if fill.is_some() {
            built += usize::from(build_path(segs, PathBuilder::fill(), at).is_some());
        }
        if let Some(s) = stroke {
            let mut builder = PathBuilder::stroke(at.width(*s));
            if let Some((dash, gap)) = s.dash {
                builder = builder.dash_array(&[px(dash * at.scale), px(gap * at.scale)]);
            }
            built += usize::from(build_path(segs, builder, at).is_some());
        }
    }
    built
}
