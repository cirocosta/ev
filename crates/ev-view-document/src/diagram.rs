//! Mermaid diagrams in the transcript. A message's blocks learn whether a
//! diagram draws when they are parsed; the first frame that draws it has
//! a worker lay it out, with the app's fonts, and every frame after only
//! paints the cached scene, scaled down to fit the column. Its boxes and
//! text are GPUI's; its lines and shapes are images made on a worker
//! (`raster`), never GPUI paths.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use ev_mermaid::{Anchor, Diagram, Font, Item, Measure, Paint, Role, Scene, Stroke, Weight};
use gpui::{
    App, AvailableSpace, BorderStyle, Bounds, Corners, DispatchPhase, Element, ElementId, EntityId,
    FontWeight, GlobalElementId, Hsla, InspectorElementId, IntoElement, LayoutId, Pixels, Point,
    ScrollWheelEvent, SharedString, Style, TextRun, TextSystem, Window, point, px, quad, relative,
    size,
};

use crate::theme;

mod raster;

/// Diagrams kept, by their source's hash; past this many the cache starts
/// over, which costs only a layout per diagram on screen.
const KEPT: usize = 256;

struct Cached {
    parsed: Arc<Result<Diagram, String>>,
    layout: Layout,
    /// The views that drew the diagram, which draw again when its layout
    /// lands.
    views: Views,
}

/// Where a diagram's layout is: a large one takes a frame or more, so a
/// worker makes it.
enum Layout {
    Unasked,
    Making(Arc<Mutex<Option<Scene>>>),
    Ready(Rc<Scene>),
}

/// Shared with the worker's landing, which outlives an evicted entry.
type Views = Rc<RefCell<Vec<EntityId>>>;

/// The height a diagram holds until its layout is ready.
const PENDING_HEIGHT: f32 = 120.;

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
            parsed: Arc::new(ev_mermaid::parse(source).map_err(|e| e.to_string())),
            layout: Layout::Unasked,
            views: Views::default(),
        });
        match entry.parsed.as_ref() {
            Ok(_) => Ok(()),
            Err(why) => Err(why.clone()),
        }
    })
}

/// The scene of the diagram `hash` once laid out. On first use a worker
/// lays it out, which draws `view` again when done; until then, none.
fn scene(hash: u64, view: EntityId, cx: &mut App) -> Option<Rc<Scene>> {
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let entry = cache.get_mut(&hash)?;
        {
            let mut views = entry.views.borrow_mut();
            if !views.contains(&view) {
                views.push(view);
            }
        }
        match &entry.layout {
            Layout::Ready(scene) => return Some(scene.clone()),
            Layout::Making(slot) => {
                let made = slot.lock().unwrap().take();
                let scene = Rc::new(made?);
                entry.layout = Layout::Ready(scene.clone());
                return Some(scene);
            }
            Layout::Unasked => {}
        }
        if entry.parsed.is_err() {
            return None;
        }
        let parsed = entry.parsed.clone();
        let slot = Arc::new(Mutex::new(None));
        let views = entry.views.clone();
        entry.layout = Layout::Making(slot.clone());
        let text = cx.text_system().clone();
        // only the cache holds the slot: a diagram evicted before its job
        // runs, as when one scrolls past many, is not laid out at all.
        let slot = Arc::downgrade(&slot);
        let work = cx.background_executor().spawn(async move {
            let (Some(slot), Ok(diagram)) = (slot.upgrade(), parsed.as_ref()) else {
                return false;
            };
            let scene = diagram.layout(&Memo::new(Measured(&text)));
            *slot.lock().unwrap() = Some(scene);
            true
        });
        cx.spawn(async move |cx| {
            if work.await {
                LAYOUTS.with(|n| n.set(n.get() + 1));
                let _ = cx.update(|cx| notify_all(&views, cx));
            }
        })
        .detach();
        None
    })
}

fn notify_all(views: &Views, cx: &mut App) {
    let views = views.borrow().clone();
    for view in views {
        cx.notify(view);
    }
}

/// The scene of the diagram `hash`, laid out on this thread if no worker
/// has: for perf cases, which time the layout.
#[cfg(feature = "perf")]
fn scene_now(hash: u64, measure: &dyn Measure) -> Option<Rc<Scene>> {
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let entry = cache.get_mut(&hash)?;
        if let Layout::Ready(scene) = &entry.layout {
            return Some(scene.clone());
        }
        let _trace = crate::perf::span(c"diagram layout");
        let diagram = entry.parsed.as_ref().as_ref().ok()?;
        let scene = Rc::new(diagram.layout(measure));
        LAYOUTS.with(|n| n.set(n.get() + 1));
        entry.layout = Layout::Ready(scene.clone());
        Some(scene)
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
    if font.italic {
        f.style = gpui::FontStyle::Italic;
    }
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

/// Measures text as the window would, from any thread.
struct Measured<'a>(&'a TextSystem);

/// Measures each text in each font once: Mermaid measures a label to wrap
/// it and again for its width, and many nodes share their labels, but
/// shaping off the windows' line cache is done anew each time.
struct Memo<M> {
    measure: M,
    widths: RefCell<HashMap<FontKey, HashMap<String, f32>>>,
}

/// A font's size bits, weight, and whether it is mono and italic.
type FontKey = (u32, u8, bool, bool);

impl<M: Measure> Memo<M> {
    fn new(measure: M) -> Self {
        Self {
            measure,
            widths: RefCell::default(),
        }
    }
}

impl<M: Measure> Measure for Memo<M> {
    fn width(&self, text: &str, f: Font) -> f32 {
        let weight = match f.weight {
            Weight::Regular => 0,
            Weight::Medium => 1,
            Weight::Semibold => 2,
        };
        let key = (f.size.to_bits(), weight, f.mono, f.italic);
        if let Some(&width) = self.widths.borrow().get(&key).and_then(|w| w.get(text)) {
            return width;
        }
        let width = self.measure.width(text, f);
        self.widths
            .borrow_mut()
            .entry(key)
            .or_default()
            .insert(text.to_owned(), width);
        width
    }
}

impl Measure for Measured<'_> {
    fn width(&self, text: &str, f: Font) -> f32 {
        if text.is_empty() {
            return 0.;
        }
        f32::from(self.0.line_width(text, &font(f), px(f.size)))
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

/// The least a diagram is scaled to fit its column; past that it keeps
/// its size and scrolls sideways, so its labels stay readable.
const MIN_SCALE: f32 = 0.75;

/// The scale for diagrams of `widths` in a column `room` wide: all at
/// one scale, so their text matches, at most 1, and at least
/// `MIN_SCALE`.
fn shared_scale(room: f32, widths: &[f32]) -> f32 {
    widths
        .iter()
        .filter(|&&w| w > 0.)
        .map(|&w| (room / w).min(1.))
        .fold(1., f32::min)
        .max(MIN_SCALE)
}

/// How far a diagram that overflows its column is scrolled, and the
/// views that showed it so: a scroll moves it in each of them. Kept apart
/// from the layout cache, whose eviction must not forget them.
#[derive(Default)]
struct Scrolled {
    offset: f32,
    views: Vec<EntityId>,
}

thread_local! {
    static SCROLLED: RefCell<HashMap<u64, Scrolled>> = RefCell::new(HashMap::new());
}

/// A diagram, as wide as its column and as tall as its scene at the scale
/// it shares with the other diagrams of its message.
#[must_use]
pub struct Canvas {
    hash: u64,
    /// The diagrams of the same message, by hash, this one among them.
    group: Rc<[u64]>,
    fit_height: Option<f32>,
    /// What a press on the diagram does, such as opening it larger.
    expand: Option<crate::markdown::Toggle>,
}

pub fn canvas(hash: u64, group: Rc<[u64]>) -> Canvas {
    Canvas {
        hash,
        group,
        fit_height: None,
        expand: None,
    }
}

impl Canvas {
    /// Opens the diagram with `expand` on a press: one listener on the
    /// canvas, not a clickable panel around it (a frame of a scroll with
    /// three diagrams in view cost a dozen allocations more that way).
    pub(crate) fn expandable(mut self, expand: Option<crate::markdown::Toggle>) -> Self {
        self.expand = expand;
        self
    }
}

/// The expanded preview fits this scene independently, without touching inline scroll.
pub fn expanded(hash: u64, height: f32) -> Canvas {
    Canvas {
        hash,
        group: Rc::new([hash]),
        fit_height: Some(height.max(1.)),
        expand: None,
    }
}

fn fitted_scale(width: f32, height: f32, room: f32, max_height: f32) -> f32 {
    (room.max(1.) / width.max(1.))
        .min(max_height.max(1.) / height.max(1.))
        .min(1.)
}

impl IntoElement for Canvas {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

/// What layout learns for paint: the scene and its scale.
pub struct Laid {
    scene: Option<Rc<Scene>>,
    scale: Rc<Cell<f32>>,
}

impl Element for Canvas {
    type RequestLayoutState = Laid;
    type PrepaintState = Option<gpui::Hitbox>;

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
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // the shared scale takes the diagrams laid out so far; each one
        // that lands draws this view again.
        let view = window.current_view();
        let widths: Vec<f32> = self
            .group
            .iter()
            .filter_map(|&h| scene(h, view, cx).map(|s| s.width))
            .collect();
        let scene = scene(self.hash, view, cx);
        let pending = if scene.is_none() { PENDING_HEIGHT } else { 0. };
        let (w, h) = scene.as_ref().map_or((0., 0.), |s| (s.width, s.height));
        let scale = Rc::new(Cell::new(1.));
        let shared = scale.clone();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let fit_height = self.fit_height;
        let id = window.request_measured_layout(style, move |known, available, _, _| {
            let room = known.width.map(f32::from).or(match available.width {
                AvailableSpace::Definite(room) => Some(f32::from(room)),
                _ => None,
            });
            let room = room.unwrap_or(w);
            let scale = fit_height.map_or_else(
                || shared_scale(room, &widths),
                |height| fitted_scale(w, h, room, height),
            );
            shared.set(scale);
            // a scrolling diagram leaves room under it for its scrollbar.
            let bar = if w * scale > room + 0.5 {
                SCROLLBAR
            } else {
                0.
            };
            size(px(room), px(h * scale + bar + pending))
        });
        (id, Laid { scene, scale })
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _laid: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Option<gpui::Hitbox> {
        self.expand
            .as_ref()
            .map(|_| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        laid: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(scene) = laid.scene.as_ref() else {
            return;
        };
        if let (Some(expand), Some(hitbox)) = (self.expand.take(), hitbox.take()) {
            window.set_cursor_style(gpui::CursorStyle::PointingHand, &hitbox);
            let hash = self.hash;
            window.on_mouse_event(move |e: &gpui::MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && e.button == gpui::MouseButton::Left
                    && hitbox.is_hovered(window)
                {
                    cx.stop_propagation();
                    expand(hash, window, cx);
                }
            });
        }
        let _trace = crate::perf::span(c"diagram paint");
        let room = f32::from(bounds.size.width);
        let scale = laid.scale.get();
        let drawn = scene.width * scale;
        let overflow = (drawn - room).max(0.);
        let hash = self.hash;
        let offset =
            SCROLLED.with(|s| s.borrow().get(&hash).map_or(0., |s| s.offset.min(overflow)));
        let at = Place {
            x: f32::from(bounds.origin.x) + ((room - drawn) / 2.).max(0.) - offset,
            y: f32::from(bounds.origin.y),
            scale,
        };
        let visible = window.content_mask().bounds.intersect(&bounds);
        let origin = point(px(at.x), px(at.y));
        let made = raster::request(hash, scene, scale, origin, visible, window, cx);
        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            // each run of consecutive paths draws its tiles in its place.
            let mut tiles = made.tiles.iter().peekable();
            let (mut run, mut in_run) = (0, false);
            for item in &scene.items {
                if !matches!(item, Item::Path { .. }) {
                    in_run = false;
                    paint_item(item, at, window, cx);
                    continue;
                }
                if in_run {
                    continue;
                }
                in_run = true;
                while let Some((_, tile)) = tiles.next_if(|(r, _)| *r <= run) {
                    paint_tile(tile, made.per_unit, at, window);
                }
                run += 1;
            }
        });
        if overflow > 0. {
            scrollbar(bounds, room, drawn, offset, window);
            // the offset is read as each view that shows the diagram paints.
            let view = window.current_view();
            SCROLLED.with(|s| {
                let mut s = s.borrow_mut();
                let views = &mut s.entry(hash).or_default().views;
                if !views.contains(&view) {
                    views.push(view);
                }
            });
            window.on_mouse_event(move |e: &ScrollWheelEvent, phase, _, cx| {
                if phase != DispatchPhase::Bubble || !bounds.contains(&e.position) {
                    return;
                }
                let delta = e.delta.pixel_delta(px(16.));
                let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
                // only a sideways scroll moves the diagram; the transcript keeps
                // the rest.
                if dx.abs() <= dy.abs() {
                    return;
                }
                let views = SCROLLED.with(|s| {
                    let mut s = s.borrow_mut();
                    let scrolled = s.entry(hash).or_default();
                    scrolled.offset = (scrolled.offset - dx).clamp(0., overflow);
                    scrolled.views.clone()
                });
                for view in views {
                    cx.notify(view);
                }
            });
        }
    }
}

/// The height of the scrollbar under a diagram wider than its column.
const SCROLLBAR: f32 = 10.;

/// A thin track and thumb along the bottom of a scrolling diagram.
fn scrollbar(bounds: Bounds<Pixels>, room: f32, drawn: f32, offset: f32, window: &mut Window) {
    let left = f32::from(bounds.origin.x);
    let top = f32::from(bounds.origin.y) + f32::from(bounds.size.height) - 4.;
    let thumb = (room * room / drawn).max(24.);
    let x = left + (room - thumb) * offset / (drawn - room);
    let track = Bounds {
        origin: point(px(left), px(top)),
        size: size(px(room), px(3.)),
    };
    let mut faint: Hsla = theme::faint().into();
    faint.a *= 0.25;
    window.paint_quad(quad(
        track,
        px(1.5),
        faint,
        px(0.),
        faint,
        BorderStyle::Solid,
    ));
    faint.a *= 2.5;
    let bar = Bounds {
        origin: point(px(x), px(top)),
        size: size(px(thumb), px(3.)),
    };
    window.paint_quad(quad(bar, px(1.5), faint, px(0.), faint, BorderStyle::Solid));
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
        // paths are drawn as their run's layer.
        Item::Path { .. } => {}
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

/// A tile of a scene drawn at `at`: on whole device pixels when it was
/// made for this scale, else scaled from the scale it was made for.
fn paint_tile(layer: &raster::Tile, per_unit: f32, at: Place, window: &mut Window) {
    let factor = window.scale_factor();
    // device pixels of the layer per device pixel drawn.
    let ratio = at.scale * factor / per_unit;
    #[allow(clippy::cast_precision_loss)]
    let (x, y, w, h) = (
        layer.x as f32,
        layer.y as f32,
        layer.width as f32,
        layer.height as f32,
    );
    let origin = if (ratio - 1.).abs() < 1. / 256. {
        point(
            px(((at.x * factor).round() + x) / factor),
            px(((at.y * factor).round() + y) / factor),
        )
    } else {
        point(px(at.x + x * ratio / factor), px(at.y + y * ratio / factor))
    };
    let bounds = Bounds {
        origin,
        size: size(px(w * ratio / factor), px(h * ratio / factor)),
    };
    let _ = window.paint_image(bounds, Corners::default(), layer.image.clone(), 0, false);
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
    scene_now(hash, measure)
}

/// Draws the tiles of a scene at `scale` on a 2x display within a window
/// of `size`, as a worker does, and returns how many hold pixels.
#[cfg(feature = "perf")]
pub fn rasterize(scene: &Scene, scale: f32, size: (f32, f32)) -> usize {
    raster::draw_now(scene, scale, 2., size)
}

/// Waits for the layouts and tiles being made, for perf cases, whose
/// frames run without the main thread's loop.
#[cfg(feature = "perf")]
pub fn settle(cx: &mut App) {
    let slots: Vec<_> = CACHE.with(|cache| {
        cache
            .borrow()
            .values()
            .filter_map(|entry| match &entry.layout {
                Layout::Making(slot) => Some(slot.clone()),
                _ => None,
            })
            .collect()
    });
    for slot in slots {
        while slot.lock().unwrap().is_none() {
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
    }
    raster::settle(cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        AnyView, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render,
        ScrollDelta, StyleRefinement, Styled as _, TestAppContext, TouchPhase, div,
    };

    struct Wide(u64, Rc<Cell<usize>>);

    impl Render for Wide {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.1.set(self.1.get() + 1);
            div().w(px(150.)).child(canvas(self.0, Rc::new([self.0])))
        }
    }

    struct Other(Rc<Cell<usize>>);

    impl Render for Other {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.set(self.0.get() + 1);
            div().size_full()
        }
    }

    struct Both(Entity<Wide>, Entity<Other>);

    impl Render for Both {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let cached = || StyleRefinement::default().w(px(150.)).h(px(400.));
            div()
                .flex()
                .size_full()
                .child(AnyView::from(self.0.clone()).cached(cached()))
                .child(AnyView::from(self.1.clone()).cached(cached()))
        }
    }

    struct Twice(Entity<Wide>, Entity<Wide>);

    impl Render for Twice {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let cached = || StyleRefinement::default().w(px(150.)).h(px(400.));
            div()
                .flex()
                .size_full()
                .child(AnyView::from(self.0.clone()).cached(cached()))
                .child(AnyView::from(self.1.clone()).cached(cached()))
        }
    }

    /// Scrolling a diagram sideways moves it in every view that shows it,
    /// as its offset is the diagram's.
    #[gpui::test]
    fn a_sideways_scroll_redraws_every_view_of_the_diagram(cx: &mut TestAppContext) {
        let source =
            "flowchart LR\n  F[foxtrot] --> G[golf] --> H[hotel] --> I[india] --> J[juliet]";
        let hash = hash(source);
        check(source, hash).unwrap();
        let (left, right) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let (_, cx) = cx.add_window_view(|_, cx| {
            Twice(
                cx.new(|_| Wide(hash, left.clone())),
                cx.new(|_| Wide(hash, right.clone())),
            )
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let before = (left.get(), right.get());
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(50.), px(20.)),
            delta: ScrollDelta::Pixels(point(px(-40.), px(0.))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: TouchPhase::Moved,
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(left.get() > before.0, "the scrolled view draws again");
        assert!(right.get() > before.1, "the other view of it does too");
    }

    struct Later(Entity<Wide>, Option<Entity<Wide>>);

    impl Render for Later {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let cached = || StyleRefinement::default().w(px(150.)).h(px(400.));
            div()
                .flex()
                .size_full()
                .child(AnyView::from(self.0.clone()).cached(cached()))
                .children(
                    self.1
                        .clone()
                        .map(|wide| AnyView::from(wide).cached(cached())),
                )
        }
    }

    /// A view that drew a diagram before the layout cache started over
    /// still moves with a sideways scroll in a view that drew it after.
    #[gpui::test]
    fn a_sideways_scroll_survives_cache_eviction(cx: &mut TestAppContext) {
        let source = "flowchart LR\n  K[kilo] --> L[lima] --> M[mike] --> N[november] --> O[oscar]";
        let hash = hash(source);
        check(source, hash).unwrap();
        let (left, right) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let (view, cx) =
            cx.add_window_view(|_, cx| Later(cx.new(|_| Wide(hash, left.clone())), None));
        cx.update(|window, cx| window.draw(cx).clear());
        for n in 0..=KEPT {
            let other = format!("flowchart LR\n  A{n} --> B{n}");
            check(&other, super::hash(&other)).unwrap();
        }
        check(source, hash).unwrap();
        view.update(cx, |later, cx| {
            later.1 = Some(cx.new(|_| Wide(hash, right.clone())));
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let before = (left.get(), right.get());
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(200.), px(20.)),
            delta: ScrollDelta::Pixels(point(px(-40.), px(0.))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: TouchPhase::Moved,
        });
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(right.get() > before.1, "the scrolled view draws again");
        assert!(
            left.get() > before.0,
            "the view from before the eviction does too"
        );
    }

    /// A diagram evicted before its worker started is not laid out.
    #[gpui::test]
    fn evicted_diagrams_are_not_laid_out(cx: &mut TestAppContext) {
        let source = "flowchart TD\n  P[papa] --> Q[quebec]";
        let hash = hash(source);
        check(source, hash).unwrap();
        let renders = Rc::new(Cell::new(0));
        let laid_out = LAYOUTS.with(Cell::get);
        cx.update(|cx| {
            let window: gpui::AnyWindowHandle = cx
                .open_window(gpui::WindowOptions::default(), |_, cx| {
                    cx.new(|_| Wide(hash, renders.clone()))
                })
                .unwrap()
                .into();
            window
                .update(cx, |_, window, cx| window.draw(cx).clear())
                .unwrap();
            for n in 0..=KEPT {
                let other = format!("flowchart LR\n  E{n} --> F{n}");
                check(&other, super::hash(&other)).unwrap();
            }
        });
        cx.run_until_parked();
        assert_eq!(LAYOUTS.with(Cell::get), laid_out);
    }

    struct Counting(Cell<usize>);

    impl Measure for Counting {
        fn width(&self, text: &str, _: Font) -> f32 {
            self.0.set(self.0.get() + 1);
            f32::from(u16::try_from(text.len()).unwrap())
        }
    }

    /// Repeated labels are measured once a font, each font apart.
    #[test]
    fn a_layout_measures_each_label_once_a_font() {
        let memo = Memo::new(Counting(Cell::new(0)));
        let regular = Font::sans(14., Weight::Regular);
        let bold = Font::sans(14., Weight::Semibold);
        for _ in 0..500 {
            assert_eq!(memo.width("same label", regular), 10.);
        }
        assert_eq!(memo.width("same label", bold), 10.);
        assert_eq!(
            memo.width("same label", Font::sans(16., Weight::Regular)),
            10.
        );
        assert_eq!(memo.measure.0.get(), 3);

        let mut source = String::from("flowchart TD\n");
        for n in 0..200 {
            use std::fmt::Write as _;
            let _ = writeln!(source, "  N{n}[same label] --> N{}[same label]", n + 1);
        }
        let diagram = ev_mermaid::parse(&source).unwrap();
        let memo = Memo::new(Counting(Cell::new(0)));
        diagram.layout(&memo);
        assert!(
            memo.measure.0.get() < 10,
            "{} measures",
            memo.measure.0.get()
        );
    }

    fn ready(hash: u64) -> bool {
        CACHE.with(|cache| matches!(cache.borrow()[&hash].layout, Layout::Ready(_)))
    }

    /// A frame never lays a diagram out: a worker does, and the view that
    /// drew it draws again once the layout lands.
    #[gpui::test]
    fn a_worker_lays_out_diagrams(cx: &mut TestAppContext) {
        let source = "flowchart TD\n  A[one] --> B[two] --> C[three]";
        let hash = hash(source);
        check(source, hash).unwrap();
        let renders = Rc::new(Cell::new(0));
        let window = cx.update(|cx| {
            let bounds = gpui::Bounds::centered(None, gpui::size(px(400.), px(600.)), cx);
            let options = gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            let window: gpui::AnyWindowHandle = cx
                .open_window(options, |_, cx| cx.new(|_| Wide(hash, renders.clone())))
                .unwrap()
                .into();
            window
                .update(cx, |_, window, cx| window.draw(cx).clear())
                .unwrap();
            assert!(!ready(hash), "the frame left the layout to a worker");
            window
        });
        let drawn = renders.get();
        cx.run_until_parked();
        cx.update(|cx| {
            window
                .update(cx, |_, window, cx| window.draw(cx).clear())
                .unwrap();
        });
        assert!(ready(hash), "the layout landed");
        assert!(renders.get() > drawn, "the view that drew it draws again");
    }

    /// Scrolling a wide diagram sideways draws again the view that shows
    /// it, and reuses the cached view beside it.
    #[gpui::test]
    fn a_sideways_scroll_redraws_only_its_diagram(cx: &mut TestAppContext) {
        let source =
            "flowchart LR\n  A[alpha] --> B[bravo] --> C[charlie] --> D[delta] --> E[echo]";
        let hash = hash(source);
        check(source, hash).unwrap();
        let (wide, other) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let (_, cx) = cx.add_window_view(|_, cx| {
            Both(
                cx.new(|_| Wide(hash, wide.clone())),
                cx.new(|_| Other(other.clone())),
            )
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let before = (wide.get(), other.get());
        cx.simulate_event(ScrollWheelEvent {
            position: point(px(50.), px(20.)),
            delta: ScrollDelta::Pixels(point(px(-40.), px(0.))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: TouchPhase::Moved,
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let scrolled = SCROLLED.with(|s| s.borrow().get(&hash).map(|s| s.offset));
        assert!(
            scrolled.is_some_and(|at| at > 0.),
            "the diagram overflows and scrolls"
        );
        assert!(wide.get() > before.0, "the diagram's view draws again");
        assert_eq!(other.get(), before.1, "the view beside it is reused");
    }

    #[test]
    fn diagrams_of_a_message_share_one_scale() {
        // both fit: drawn at their size, never larger.
        assert!((shared_scale(800., &[300., 600.]) - 1.).abs() < 1e-6);
        // one is too wide: both shrink with it.
        assert!((shared_scale(800., &[300., 1000.]) - 0.8).abs() < 1e-6);
        // far too wide: they stop at the floor, and the wide one scrolls.
        assert!((shared_scale(800., &[300., 4000.]) - MIN_SCALE).abs() < 1e-6);
    }
}
