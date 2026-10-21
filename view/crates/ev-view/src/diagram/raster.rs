//! A diagram's lines and shapes drawn on the CPU, off the main thread, as
//! images. GPUI draws a path through two window-sized textures (one of
//! them 4x multisampled) that stay allocated once anything used them, about
//! 100 MB of GPU memory at 2880x1800; images cost only their pixels.
//!
//! A scene's consecutive paths make one run, drawn in its place between
//! the boxes and text that GPUI still draws. A run is cut into tiles on a
//! grid of device pixels, and only the tiles in view are made: a diagram
//! near the input limits is hundreds of millions of pixels. Tiles are made
//! for one scale and palette, kept in a bounded cache, and made again only
//! when either changes; until the new ones are ready, a frame draws the
//! ones last complete, scaled, so a resize does not flicker.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ev_mermaid::{Item, Scene, Seg, Stroke};
use gpui::{App, BorrowAppContext, Bounds, EntityId, Global, Pixels, RenderImage, Rgba, Window};
use image::{Frame, RgbaImage};
use resvg::tiny_skia;

use crate::theme;

/// The pixels the cache keeps, over all tiles; tiles in view this frame
/// stay even past it.
const MAX_BYTES: usize = 24 * 1024 * 1024;
/// The side of a tile, in device pixels.
const TILE: i32 = 512;
/// How far past the view tiles are made, in device pixels, so a scroll
/// finds the next ones ready.
const AHEAD: f32 = 256.;
/// Requests whose tiles a full cache keeps: those of the diagrams drawn
/// in the same frame.
const RECENT: u64 = 64;
/// Diagrams whose runs are kept, past which they are prepared again.
const PREPARED: usize = 64;
/// The miter limit GPUI's strokes use, so corners reach as far.
const MITER: f32 = 4.;

/// What a frame draws of a diagram: its tiles, at `per_unit` device pixels
/// per scene unit.
pub struct Tiles {
    pub per_unit: f32,
    /// The run each tile belongs to, in scene order.
    pub tiles: Vec<(usize, Arc<Tile>)>,
}

/// A tile's pixels and its top left corner, in device pixels from the
/// scene's origin.
pub struct Tile {
    pub image: Arc<RenderImage>,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// A tile of run `run` at grid cell `cell`, for a diagram at a scale (in
/// 1/256ths of a device pixel per unit) and palette.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    hash: u64,
    per_unit: u32,
    dark: bool,
    run: u32,
    cell: (i32, i32),
}

type Slot = Arc<Mutex<Option<Option<Tile>>>>;

enum State {
    /// Being made; the worker fills the slot.
    Making(Slot),
    /// Made; none when it covers no pixel.
    Ready(Option<Arc<Tile>>),
}

struct Entry {
    state: State,
    used: u64,
    bytes: usize,
}

#[derive(Default)]
struct Cache {
    tiles: HashMap<Key, Entry>,
    /// Each diagram's runs, by its hash and palette.
    prepared: HashMap<(u64, bool), Arc<Vec<Run>>>,
    /// The scale whose tiles in view were all ready last, per diagram.
    shown: HashMap<(u64, bool), u32>,
    /// Views that drew a tile still being made.
    waiting: Vec<EntityId>,
    clock: u64,
    bytes: usize,
}

impl Global for Cache {}

/// What a request finds of a diagram at one scale.
struct Found {
    /// The ready tiles in view, by run, in run order.
    tiles: Vec<(usize, Arc<Tile>)>,
    /// The cells entered to be made.
    make: Vec<(Key, Slot)>,
    /// Whether every cell in view was ready.
    complete: bool,
}

/// The tiles to draw diagram `hash` (whose scene is `scene`) at `scale`,
/// its origin at `origin` in the window, where `visible` shows: those
/// made for it, or while they are made the ones last complete at another
/// scale. The view drawing it draws again once they are ready.
pub fn request(
    hash: u64,
    scene: &Scene,
    scale: f32,
    origin: gpui::Point<Pixels>,
    visible: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) -> Tiles {
    let factor = window.scale_factor();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let per_unit = (scale * factor * 256.).round() as u32;
    let dark = theme::is_dark();
    // the view in device pixels from the scene's origin, as tiles are placed.
    let left = (f32::from(origin.x) * factor).round();
    let top = (f32::from(origin.y) * factor).round();
    let view = [
        f32::from(visible.left()) * factor - left - AHEAD,
        f32::from(visible.top()) * factor - top - AHEAD,
        f32::from(visible.right()) * factor - left + AHEAD,
        f32::from(visible.bottom()) * factor - top + AHEAD,
    ];
    let current = window.current_view();
    cx.default_global::<Cache>();
    cx.update_global::<Cache, _>(|cache, cx| {
        cache.clock += 1;
        let runs = cache.prepare(hash, dark, scene);
        let Found {
            tiles,
            make: missing,
            complete,
        } = cache.collect(hash, dark, per_unit, &runs, view, true);
        let tiles = if complete {
            cache.shown.insert((hash, dark), per_unit);
            tiles
        } else {
            if !cache.waiting.contains(&current) {
                cache.waiting.push(current);
            }
            make(missing, &runs, per_unit, factor, cx);
            match cache.shown.get(&(hash, dark)).copied() {
                // the last complete scale, drawn scaled meanwhile.
                Some(shown) if shown != per_unit => {
                    #[allow(clippy::cast_precision_loss)]
                    let ratio = shown as f32 / per_unit as f32;
                    let view = view.map(|v| v * ratio);
                    let old = cache.collect(hash, dark, shown, &runs, view, false).tiles;
                    cache.make_room(Some(window), cx);
                    #[allow(clippy::cast_precision_loss)]
                    return Tiles {
                        per_unit: shown as f32 / 256.,
                        tiles: old,
                    };
                }
                _ => tiles,
            }
        };
        cache.make_room(Some(window), cx);
        #[allow(clippy::cast_precision_loss)]
        Tiles {
            per_unit: per_unit as f32 / 256.,
            tiles,
        }
    })
}

impl Cache {
    /// The runs of diagram `hash` in the palette `dark`, prepared once.
    fn prepare(&mut self, hash: u64, dark: bool, scene: &Scene) -> Arc<Vec<Run>> {
        if self.prepared.len() >= PREPARED && !self.prepared.contains_key(&(hash, dark)) {
            self.prepared.clear();
        }
        self.prepared
            .entry((hash, dark))
            .or_insert_with(|| Arc::new(runs(scene)))
            .clone()
    }

    /// The ready tiles of the runs' cells within `view`, in run order; the
    /// cells to make, entered as being made when `ask`; and whether every
    /// cell was ready.
    fn collect(
        &mut self,
        hash: u64,
        dark: bool,
        per_unit: u32,
        runs: &[Run],
        view: [f32; 4],
        ask: bool,
    ) -> Found {
        #[allow(clippy::cast_precision_loss)]
        let scale = per_unit as f32 / 256.;
        let (mut tiles, mut missing) = (Vec::new(), Vec::new());
        for (i, run) in runs.iter().enumerate() {
            let Some([x0, y0, x1, y1]) = run.bounds.and_then(|b| device_box(b, scale)) else {
                continue;
            };
            #[allow(clippy::cast_possible_truncation)]
            let (vx0, vy0, vx1, vy1) = (
                view[0].floor() as i32,
                view[1].floor() as i32,
                view[2].ceil() as i32,
                view[3].ceil() as i32,
            );
            let (x0, y0, x1, y1) = (x0.max(vx0), y0.max(vy0), x1.min(vx1), y1.min(vy1));
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            for cy in y0.div_euclid(TILE)..=(y1 - 1).div_euclid(TILE) {
                for cx in x0.div_euclid(TILE)..=(x1 - 1).div_euclid(TILE) {
                    #[allow(clippy::cast_possible_truncation)]
                    let key = Key {
                        hash,
                        per_unit,
                        dark,
                        run: i as u32,
                        cell: (cx, cy),
                    };
                    match self.tiles.get_mut(&key) {
                        Some(entry) => {
                            entry.used = self.clock;
                            let made = match &entry.state {
                                State::Making(slot) => slot.lock().unwrap().take(),
                                State::Ready(_) => None,
                            };
                            if let Some(made) = made {
                                let made = made.map(Arc::new);
                                entry.bytes = made.as_ref().map_or(0, |t| t.bytes());
                                self.bytes += entry.bytes;
                                entry.state = State::Ready(made);
                            }
                            match &entry.state {
                                State::Ready(Some(tile)) => tiles.push((i, tile.clone())),
                                State::Ready(None) => {}
                                State::Making(_) => missing.push((key, None)),
                            }
                        }
                        None if ask => {
                            let slot = Slot::default();
                            self.tiles.insert(
                                key,
                                Entry {
                                    state: State::Making(slot.clone()),
                                    used: self.clock,
                                    bytes: 0,
                                },
                            );
                            missing.push((key, Some(slot)));
                        }
                        None => {}
                    }
                }
            }
        }
        let complete = missing.is_empty();
        // only the newly entered cells are made; the others are on their way.
        let make = missing
            .into_iter()
            .filter_map(|(key, slot)| Some((key, slot?)))
            .collect();
        Found {
            tiles,
            make,
            complete,
        }
    }

    /// Drops the least recently drawn tiles while the cache holds too
    /// many, and their textures with them; tiles of the last few requests
    /// (the diagrams of this frame) stay.
    fn make_room(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        while self.bytes > MAX_BYTES {
            let oldest = self
                .tiles
                .iter()
                .filter(|(_, e)| e.used + RECENT < self.clock && matches!(e.state, State::Ready(_)))
                .min_by_key(|(_, e)| e.used)
                .map(|(&key, _)| key);
            let Some(key) = oldest else { return };
            let entry = self.tiles.remove(&key).expect("an oldest tile");
            self.bytes -= entry.bytes;
            if let State::Ready(Some(tile)) = entry.state {
                // dropping the image alone leaves its texture in the atlas.
                cx.drop_image(tile.image.clone(), window.as_deref_mut());
            }
        }
    }
}

/// Starts a worker on the tiles `missing`, which tells the views waiting
/// once they are ready.
fn make(missing: Vec<(Key, Slot)>, runs: &Arc<Vec<Run>>, per_unit: u32, factor: f32, cx: &mut App) {
    if missing.is_empty() {
        return;
    }
    let runs = runs.clone();
    let work = cx.background_executor().spawn(async move {
        for (key, slot) in missing {
            let tile = draw(&runs[key.run as usize], key.cell, per_unit, factor);
            *slot.lock().unwrap() = Some(tile);
        }
    });
    cx.spawn(async move |cx| {
        work.await;
        let _ = cx.update(|cx| {
            let views = cx.update_global::<Cache, _>(|cache, _| std::mem::take(&mut cache.waiting));
            for view in views {
                cx.notify(view);
            }
        });
    })
    .detach();
}

/// Waits until every tile being made is ready, for perf cases, whose
/// frames run without the main thread's loop.
#[cfg(feature = "perf")]
pub fn settle(cx: &mut App) {
    let slots: Vec<Slot> = cx.try_global::<Cache>().map_or_else(Vec::new, |cache| {
        cache
            .tiles
            .values()
            .filter_map(|entry| match &entry.state {
                State::Making(slot) => Some(slot.clone()),
                State::Ready(_) => None,
            })
            .collect()
    });
    for slot in slots {
        while slot.lock().unwrap().is_none() {
            std::thread::sleep(std::time::Duration::from_micros(200));
        }
    }
}

/// Makes, on this thread as a worker does, the tiles of `scene` at
/// `scale` on a display of `factor` within a view `width` by `height`
/// logical pixels from its origin; returns how many hold pixels.
#[cfg(feature = "perf")]
pub fn draw_now(scene: &Scene, scale: f32, factor: f32, (width, height): (f32, f32)) -> usize {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let per_unit = (scale * factor * 256.).round() as u32;
    #[allow(clippy::cast_precision_loss)]
    let unit = per_unit as f32 / 256.;
    let runs = runs(scene);
    let mut made = 0;
    for run in &runs {
        let Some([x0, y0, x1, y1]) = run.bounds.and_then(|b| device_box(b, unit)) else {
            continue;
        };
        #[allow(clippy::cast_possible_truncation)]
        let (x1, y1) = (
            x1.min((width * factor) as i32),
            y1.min((height * factor) as i32),
        );
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        for cy in y0.div_euclid(TILE)..=(y1 - 1).div_euclid(TILE) {
            for cx in x0.div_euclid(TILE)..=(x1 - 1).div_euclid(TILE) {
                made += usize::from(draw(run, (cx, cy), per_unit, factor).is_some());
            }
        }
    }
    made
}

impl Tile {
    fn bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

/// A path to draw, in scene units, with its colors resolved and the box
/// it may touch.
struct Shape {
    segs: Vec<Seg>,
    fill: Option<Rgba>,
    stroke: Option<(Stroke, Rgba)>,
    bounds: [f32; 4],
}

/// Consecutive paths of a scene, and the box they may touch, if any.
struct Run {
    shapes: Vec<Shape>,
    bounds: Option<[f32; 4]>,
}

/// The scene's runs of consecutive paths, in the current palette.
fn runs(scene: &Scene) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let mut open = false;
    for item in &scene.items {
        let Item::Path { segs, fill, stroke } = item else {
            open = false;
            continue;
        };
        // every path counts toward the runs, as drawing counts them.
        if !open {
            runs.push(Run {
                shapes: Vec::new(),
                bounds: None,
            });
            open = true;
        }
        let Some(bounds) = bounds(segs, stroke.as_ref()) else {
            continue;
        };
        let run = runs.last_mut().expect("a run");
        run.bounds = Some(run.bounds.map_or(bounds, |b| union(b, bounds)));
        run.shapes.push(Shape {
            segs: segs.clone(),
            fill: fill.map(|p| Rgba {
                a: theme::diagram(p.role).a * p.alpha,
                ..theme::diagram(p.role)
            }),
            stroke: stroke.map(|s| (s, theme::diagram(s.role))),
            bounds,
        });
    }
    runs
}

/// The pixels of `run` in grid cell `cell` at `per_unit` (1/256ths of a
/// device pixel per scene unit) on a display of `factor`; none when the
/// cell holds none.
#[allow(clippy::cast_precision_loss, clippy::cast_sign_loss)]
fn draw(run: &Run, (cx, cy): (i32, i32), per_unit: u32, factor: f32) -> Option<Tile> {
    let unit = per_unit as f32 / 256.;
    let [x0, y0, x1, y1] = device_box(run.bounds?, unit)?;
    // the cell, cut to the run's box so edge tiles stay small.
    let (x, y) = ((cx * TILE).max(x0), (cy * TILE).max(y0));
    let (right, bottom) = (((cx + 1) * TILE).min(x1), ((cy + 1) * TILE).min(y1));
    if x >= right || y >= bottom {
        return None;
    }
    let (width, height) = ((right - x) as u32, (bottom - y) as u32);
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    let to_pixels = tiny_skia::Transform::from_row(unit, 0., 0., unit, -(x as f32), -(y as f32));
    // the logical scale the scene is drawn at, as GPUI widens hairlines.
    let scale = unit / factor;
    let cell = [x as f32, y as f32, right as f32, bottom as f32];
    let mut drew = false;
    for shape in &run.shapes {
        let [sx0, sy0, sx1, sy1] = shape.bounds.map(|v| v * unit);
        if sx1 < cell[0] || sy1 < cell[1] || sx0 > cell[2] || sy0 > cell[3] {
            continue;
        }
        let Some(path) = path(&shape.segs) else {
            continue;
        };
        if let Some(color) = shape.fill {
            let mut paint = tiny_skia::Paint::default();
            paint.set_color(skia_color(color));
            paint.anti_alias = true;
            pixmap.fill_path(&path, &paint, tiny_skia::FillRule::EvenOdd, to_pixels, None);
            drew = true;
        }
        if let Some((stroke, color)) = &shape.stroke {
            let mut paint = tiny_skia::Paint::default();
            paint.set_color(skia_color(*color));
            paint.anti_alias = true;
            let logical = (stroke.width * scale).max(stroke.width.min(1.));
            let mut line = tiny_skia::Stroke {
                width: logical * factor,
                miter_limit: MITER,
                ..tiny_skia::Stroke::default()
            };
            if let Some((dash, gap)) = stroke.dash {
                line.dash = tiny_skia::StrokeDash::new(vec![dash * unit, gap * unit], 0.);
            }
            // stroked in device pixels, so its width is not scaled again.
            let Some(device) = path.transform(to_pixels) else {
                continue;
            };
            pixmap.stroke_path(
                &device,
                &paint,
                &line,
                tiny_skia::Transform::identity(),
                None,
            );
            drew = true;
        }
    }
    if !drew || pixmap.pixels().iter().all(|p| p.alpha() == 0) {
        return None;
    }
    crate::svg::straight_bgra(pixmap.data_mut());
    let image = RgbaImage::from_raw(width, height, pixmap.take())?;
    Some(Tile {
        image: Arc::new(RenderImage::new([Frame::new(image)])),
        x,
        y,
        width,
        height,
    })
}

/// A box in scene units at `unit` device pixels per unit, in whole device
/// pixels with one more on each side for antialiasing.
#[allow(clippy::cast_possible_truncation)]
fn device_box([x0, y0, x1, y1]: [f32; 4], unit: f32) -> Option<[i32; 4]> {
    let out = [
        (x0 * unit).floor() as i32 - 1,
        (y0 * unit).floor() as i32 - 1,
        (x1 * unit).ceil() as i32 + 1,
        (y1 * unit).ceil() as i32 + 1,
    ];
    (out[0] < out[2] && out[1] < out[3]).then_some(out)
}

fn skia_color(c: Rgba) -> tiny_skia::Color {
    tiny_skia::Color::from_rgba(c.r, c.g, c.b, c.a.clamp(0., 1.))
        .unwrap_or(tiny_skia::Color::TRANSPARENT)
}

fn path(segs: &[Seg]) -> Option<tiny_skia::Path> {
    let mut builder = tiny_skia::PathBuilder::new();
    for seg in segs {
        match *seg {
            Seg::Move(p) => builder.move_to(p.x, p.y),
            Seg::Line(p) => builder.line_to(p.x, p.y),
            Seg::Cubic(a, b, p) => builder.cubic_to(a.x, a.y, b.x, b.y, p.x, p.y),
            Seg::Close => builder.close(),
        }
    }
    builder.finish()
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

/// The box a path may touch in scene units: its points, control points
/// and stroke, as far as a mitered corner reaches.
fn bounds(segs: &[Seg], stroke: Option<&Stroke>) -> Option<[f32; 4]> {
    // generous: a hairline is widened to a logical pixel, under a unit.
    let reach = stroke.map_or(0., |s| s.width.max(1.) * MITER / 2. + 1.);
    let mut out: Option<[f32; 4]> = None;
    for seg in segs {
        let (points, n) = match *seg {
            Seg::Move(p) | Seg::Line(p) => ([p, p, p], 1),
            Seg::Cubic(a, b, p) => ([a, b, p], 3),
            Seg::Close => continue,
        };
        for p in &points[..n] {
            let b = [p.x - reach, p.y - reach, p.x + reach, p.y + reach];
            out = Some(out.map_or(b, |o| union(o, b)));
        }
    }
    out.filter(|[x0, y0, x1, y1]| x1 > x0 && y1 > y0)
}
