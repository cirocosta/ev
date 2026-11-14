//! Retained painting: units, chunks, hashes, transients.
//!
//! A **unit** is a subtree painted into one retained `ev_draw::Chunk`: the
//! root, every `floating` layer, every `Style::layer` container, and every
//! clipping container (including scroll containers). After layout each
//! unit gets a 64-bit hash of everything that determines its instances;
//! its chunk is rebuilt only when the hash differs from the one stored
//! for the unit's id, else the retained chunk is drawn again with a slot.
//!
//! What the hash covers, for each node the unit paints, in paint order:
//! the node's rectangle relative to the unit's origin (quantized to 1/64
//! pixel), fill, border width and paint, corner radius, and for a label
//! the text revision (a number stamped by every shaping and every
//! re-wrapping, so it stands for the string, the style, and the line
//! breaks), plus the device scale and whether the unit is in a float.
//! Nodes that paint nothing do not take part.
//!
//! What it does not cover, so these rebuild nothing: the unit's own
//! position and clip (they live in its slot), the scroll offset of a
//! scroll container (the unit's origin moves instead), the palette
//! (paints are indices), hover, press and focus (transient instances),
//! and anything outside the unit.
//!
//! A clipping container's own fill and border belong to its parent unit,
//! because its unit's origin follows the scroll offset; its children
//! belong to its unit. Units inside floating layers draw everything into
//! the `fore` sublayer in tree order, so a menu covers the text below it;
//! other units put backgrounds in `back` and text in `fore`.
//!
//! Limits: draw order across units is the order of `Frame::draw` calls
//! (tree units, then the application's `paint`, then floats); a child
//! unit draws above its parent unit's text.

use ev_draw::arena::Arena;
use ev_draw::atlas::Atlas;
use ev_draw::chunk::{Chunk, ChunkBuilder};
use ev_draw::color::{Paint, Rgba};
use ev_draw::frame::{Frame, Slot, SlotId};
use ev_draw::geom::{Point, Rect, Scale, Size};
use ev_draw::instance::Instance;
use ev_draw::text::Shaper;
use rustc_hash::FxHashMap;

use crate::id::Id;
use crate::interact::Interaction;
use crate::node::{Table, UnitKind, flag};
use crate::text_cache::TextCache;
use crate::theme::Theme;

/// The slot of a unit that was not drawn.
const SKIPPED: SlotId = SlotId(u32::MAX);

struct ChunkEntry {
    hash: u64,
    seen: u64,
    chunk: Chunk,
}

/// What the paint phase needs to read.
pub(crate) struct PaintEnv<'a> {
    pub table: &'a Table,
    pub texts: &'a TextCache,
    pub shaper: &'a dyn Shaper,
    pub atlas: &'a Atlas,
    pub arena: &'a Arena,
    pub scale: f32,
}

/// The retained chunks, by unit id.
pub(crate) struct Painter {
    chunks: FxHashMap<Id, ChunkEntry>,
    builder: ChunkBuilder,
    hashes: Vec<u64>,
    spare: Vec<u64>,
    slots: Vec<SlotId>,
    epoch: u64,
    /// Counters for the frame being painted.
    pub rebuilt: u32,
    pub emitted: u32,
}

/// A multiply-fold mix; order sensitive when chained.
fn mix(hash: u64, v: u64) -> u64 {
    let wide = u128::from(hash ^ v) * u128::from(0x9E37_79B9_7F4A_7C15u64);
    #[allow(clippy::cast_possible_truncation)] // folding the halves is the point
    let folded = (wide as u64) ^ ((wide >> 64) as u64);
    folded
}

/// A length quantized to 1/64 pixel, as bits. Saturating, NaN-safe.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // quantizing is the point
fn quant(v: f32) -> u64 {
    u64::from((v * 64.0).round() as i32 as u32)
}

fn pack(a: f32, b: f32) -> u64 {
    quant(a) << 32 | quant(b)
}

fn paint_code(p: Option<Paint>) -> u64 {
    match p {
        None => 0,
        Some(Paint::Literal(c)) => 1 << 40 | u64::from(c.pack()),
        Some(Paint::Indexed { index, alpha }) => {
            2 << 40 | u64::from(index.0) << 8 | u64::from(alpha)
        }
    }
}

/// Whether a clip shows nothing.
fn empty(r: Rect) -> bool {
    !(r.w > 0.0 && r.h > 0.0)
}

fn decorated(table: &Table, i: usize) -> bool {
    let s = table.style(i);
    s.fill.is_some() || s.border.is_some()
}

/// Calls `f(node, decoration_only)` for what unit `u` paints, in paint
/// order. A clipping child unit's own decoration is painted here; its
/// subtree is not.
fn visit(table: &Table, u: usize, mut f: impl FnMut(usize, bool)) {
    let units = &table.units;
    let root = units[u].root as usize;
    let end = table.end(root);
    let mut i = root;
    while i < end {
        let unit = table.decl[i].unit as usize;
        if unit == u {
            // a clipping root's own decoration is its parent's
            if !(i == root && units[u].kind == UnitKind::Clip) {
                f(i, false);
            }
            i += 1;
        } else {
            if units[unit].kind == UnitKind::Clip {
                f(i, true);
            }
            i = table.end(i);
        }
    }
}

#[allow(clippy::many_single_char_names)] // the hash chain reads best with short names
fn unit_hash(env: &PaintEnv, u: usize) -> u64 {
    let unit = &env.table.units[u];
    let mut h = mix(
        u64::from(env.scale.to_bits()) << 8
            | u64::from(unit.in_float) << 1
            | u64::from(unit.kind == UnitKind::Root),
        0xA5A5,
    );
    let (ox, oy) = (unit.origin.x, unit.origin.y);
    let t = env.table;
    visit(t, u, |i, only_decoration| {
        let has_text = t.has(i, flag::TEXT) && !only_decoration;
        if !decorated(t, i) && !has_text {
            return;
        }
        h = mix(h, pack(t.pos[i][0] - ox, t.pos[i][1] - oy));
        h = mix(h, pack(t.size[i][0], t.size[i][1]));
        let style = t.style(i);
        let (bw, bp) = match style.border {
            Some((w, p)) => (w, Some(p)),
            None => (0.0, None),
        };
        // two steps: folding both paints into one word lets some pairs
        // of changes cancel
        h = mix(h, paint_code(style.fill));
        h = mix(h, paint_code(bp));
        h = mix(h, quant(style.radius) << 32 | quant(bw));
        if has_text {
            h = mix(h, env.texts.rev(t.labels[t.decl[i].label as usize].slot));
        }
    });
    h
}

impl Painter {
    pub fn new() -> Self {
        Self {
            chunks: FxHashMap::default(),
            builder: ChunkBuilder::new(),
            hashes: Vec::new(),
            spare: Vec::new(),
            slots: Vec::new(),
            epoch: 0,
            rebuilt: 0,
            emitted: 0,
        }
    }

    pub fn begin(&mut self) {
        self.epoch += 1;
        self.rebuilt = 0;
        self.emitted = 0;
    }

    /// Hashes every unit.
    pub fn hash(&mut self, env: &PaintEnv) {
        let mut fresh = std::mem::take(&mut self.spare);
        fresh.clear();
        for (u, unit) in env.table.units.iter().enumerate() {
            // a unit copied unchanged from the frame on screen keeps its hash
            let kept = self.hashes.get(unit.reuse as usize).copied();
            fresh.push(kept.unwrap_or_else(|| unit_hash(env, u)));
        }
        self.spare = std::mem::replace(&mut self.hashes, fresh);
    }

    /// Rebuilds the chunk of every unit whose hash changed or is new.
    pub fn build(&mut self, env: &PaintEnv) {
        for (u, unit) in env.table.units.iter().enumerate() {
            let hash = self.hashes[u];
            if let Some(entry) = self.chunks.get_mut(&unit.id) {
                entry.seen = self.epoch;
                if entry.hash == hash {
                    continue;
                }
            }
            let chunk = self.paint_unit(env, u);
            self.rebuilt += 1;
            self.emitted += chunk.instance_count();
            self.chunks.insert(
                unit.id,
                ChunkEntry {
                    hash,
                    seen: self.epoch,
                    chunk,
                },
            );
        }
    }

    fn paint_unit(&mut self, env: &PaintEnv, u: usize) -> Chunk {
        let t = env.table;
        let unit = &t.units[u];
        let root = unit.root as usize;
        let b = &mut self.builder;
        let o = unit.origin;
        visit(t, u, |i, only_decoration| {
            let rect = Rect::new(
                t.pos[i][0] - o.x,
                t.pos[i][1] - o.y,
                t.size[i][0],
                t.size[i][1],
            );
            let style = t.style(i);
            if decorated(t, i) {
                let fill = style.fill.unwrap_or(Paint::Literal(Rgba::TRANSPARENT));
                let mut quad = Instance::quad(rect, fill);
                if style.radius > 0.0 {
                    quad = quad.radius(style.radius);
                }
                if let Some((w, p)) = style.border {
                    quad = quad.border(w, p);
                }
                // a float's layers paint over what lies below: all in fore
                if unit.in_float {
                    b.fore(quad);
                } else {
                    b.back(quad);
                }
            }
            if t.has(i, flag::TEXT) && !only_decoration {
                let (shaped, lines) = env.texts.parts(t.labels[t.decl[i].label as usize].slot);
                b.text(
                    Point::new(rect.x, rect.y),
                    shaped,
                    lines,
                    env.shaper,
                    env.atlas,
                    Scale(env.scale),
                );
            }
        });
        b.finish(Size::new(t.size[root][0], t.size[root][1]), env.arena)
    }

    /// Drops chunks of units that no frame used since the last sweep.
    pub fn sweep(&mut self) {
        let epoch = self.epoch;
        self.chunks.retain(|_, e| e.seen == epoch);
    }

    /// Draws the chunks of tree units (`floats == false`) or of floating
    /// layers, each with a slot for its origin and clip.
    pub fn draw(&mut self, env: &PaintEnv, frame: &mut Frame, floats: bool) {
        let units = &env.table.units;
        if self.slots.len() != units.len() {
            self.slots.clear();
            self.slots.resize(units.len(), SlotId(0));
        }
        for (u, unit) in units.iter().enumerate() {
            if unit.in_float != floats {
                continue;
            }
            // `Slot` reads an empty clip as no clip: skip what nothing shows
            self.slots[u] = SKIPPED;
            if empty(unit.clip) {
                continue;
            }
            let slot = frame.slot(Slot::new(unit.origin, unit.clip, 1.0));
            self.slots[u] = slot;
            if let Some(entry) = self.chunks.get(&unit.id) {
                frame.draw(&entry.chunk, slot);
            }
        }
    }

    /// Hover or press overlay and focus ring, as transient instances over
    /// the retained chunks. Overlays inside floats go in `over`, because
    /// the float's own fills are in `fore`.
    pub fn transients(
        &mut self,
        env: &PaintEnv,
        frame: &mut Frame,
        inter: &Interaction,
        theme: &Theme,
    ) {
        let table = env.table;
        let overlay = |id: Id, paint: Paint| {
            let i = table.find(id)?;
            table.has(i, flag::HIGHLIGHT).then_some((i, paint))
        };
        let pressed_here = inter.pressed.filter(|&p| inter.hover == Some(p));
        let shown = match pressed_here {
            Some(id) => overlay(id, theme.press),
            None => inter.hover.and_then(|id| overlay(id, theme.hover)),
        };
        if let Some(((rect, slot), i, paint)) =
            shown.and_then(|(i, p)| Some((self.local(env, i)?, i, p)))
        {
            let quad = Instance::quad(rect, paint).radius(table.style(i).radius);
            if table.has(i, flag::IN_FLOAT) {
                frame.over(quad, slot);
            } else {
                frame.mid(quad, slot);
            }
            self.emitted += 1;
        }
        if let Some(i) = inter.focus.and_then(|id| table.find(id)) {
            let Some((rect, slot)) = self.local(env, i) else {
                return;
            };
            let ring = Instance::quad(rect, Paint::Literal(Rgba::TRANSPARENT))
                .radius(table.style(i).radius)
                .border(theme.focus_width, theme.focus);
            frame.over(ring, slot);
            self.emitted += 1;
        }
    }

    /// A node's rectangle in its unit's coordinates, and the unit's slot;
    /// `None` when nothing of the node shows.
    fn local(&self, env: &PaintEnv, i: usize) -> Option<(Rect, SlotId)> {
        let t = env.table;
        let unit = t.decl[i].unit as usize;
        let o = t.units[unit].origin;
        let slot = self.slots[unit];
        if slot == SKIPPED || empty(t.clip[i]) {
            return None;
        }
        Some((
            Rect::new(
                t.pos[i][0] - o.x,
                t.pos[i][1] - o.y,
                t.size[i][0],
                t.size[i][1],
            ),
            slot,
        ))
    }
}

/// What the application's `paint` can use: this frame's rectangles and
/// the frame to draw into.
pub struct PaintCx<'f> {
    pub(crate) table: &'f Table,
    pub(crate) frame: &'f mut Frame,
    pub(crate) scale: Scale,
    pub(crate) request: &'f mut bool,
    pub(crate) request_at: &'f mut Option<ev_host::Time>,
    pub(crate) window: ev_host::WindowId,
    pub(crate) now: ev_host::Time,
}

impl PaintCx<'_> {
    /// The rectangle of a node of this frame, by the id it was declared
    /// with at the top level (ids inside scopes are scoped; use
    /// [`Response::rect`](crate::Response) or `Ui::scoped` for those).
    pub fn rect(&self, id: Id) -> Option<Rect> {
        self.table.rect_of(id)
    }

    /// The frame to draw into. The application's content lands above the
    /// toolkit's tree and below floating layers.
    pub fn frame(&mut self) -> &mut Frame {
        self.frame
    }

    /// The device scale.
    pub fn scale(&self) -> Scale {
        self.scale
    }

    /// Asks for another frame, for an animation inside a surface.
    pub fn request_frame(&mut self) {
        *self.request = true;
    }

    /// Asks for a frame at `time`; the driver keeps the earliest time and
    /// arms one host timer for it.
    pub fn request_frame_at(&mut self, time: ev_host::Time) {
        *self.request_at = Some(self.request_at.map_or(time, |t| t.min(time)));
    }

    /// The window being drawn.
    pub fn window(&self) -> ev_host::WindowId {
        self.window
    }

    /// When the frame started, in the host's timebase.
    pub fn now(&self) -> ev_host::Time {
        self.now
    }
}
