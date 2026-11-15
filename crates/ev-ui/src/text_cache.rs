//! Shaped text kept by node id, so a steady frame shapes nothing.
//!
//! A label's entry holds its string (compared byte for byte each frame,
//! never hashed), the style it was shaped with, the shaped glyphs, and
//! the lines for the width it was last wrapped to. Shaping reruns only
//! when the string, the font, the size or the line height differs; the
//! paint fields (color, underline, strike, background) are not part of
//! that key, so a change in any of them only rebuilds the shaped text
//! from the glyphs on hand (the backend is not asked again) and stamps a
//! new revision, which changes the paint hash. Wrapping reruns only when
//! the width, clamped to the natural width, differs: a
//! label that has room for its whole text breaks no line however wide its
//! box gets.
//!
//! A node's entry is found through a hint (the slot the node at the same
//! index had last frame) before the id map, so a steady frame does no
//! hashing.
//!
//! An entry that no label touched for a whole frame is dropped at commit.
//! Every shape or wrap stamps the entry with a fresh revision number, the
//! text identity that a paint unit's hash includes.
//!
//! Limits: text is left to right; the minimum width is computed from the
//! same break rules as `ev_draw::text` (whitespace, hyphen, CJK).

use std::sync::Arc;

use ev_draw::text::{Lines, Shaped, ShapedGlyph, Shaper, StyleRun, TextStyle, shape};
use rustc_hash::FxHashMap;

use crate::id::Id;

/// Widths within this much of the natural width do not wrap.
const EPSILON: f32 = 1e-3;

struct Entry {
    id: Id,
    live: bool,
    seen: u64,
    text: String,
    style: TextStyle,
    wrap: bool,
    shaped: Arc<Shaped>,
    lines: Arc<Lines>,
    natural: f32,
    min_content: f32,
    /// The width the lines were broken for; NaN when they are not.
    key: f32,
    rev: u64,
    /// For an entry whose shaped text and lines come from the owner (a
    /// text field's paragraphs): the owner's number for them.
    external: Option<u64>,
}

/// What a label needs from its entry to take part in layout.
#[derive(Copy, Clone)]
pub(crate) struct TextSizes {
    pub slot: u32,
    pub natural: f32,
    pub min_content: f32,
    pub height: f32,
    pub rev: u64,
}

/// The fields of a style that decide the glyphs and their positions.
#[derive(PartialEq)]
struct ShapeFields {
    font: ev_draw::text::FontId,
    size: u32,
    line_height: u32,
}

/// The fields of a style that only change how the glyphs are drawn.
#[derive(PartialEq)]
struct PaintFields {
    paint: ev_draw::color::Paint,
    underline: bool,
    strike: bool,
    background: Option<ev_draw::color::Paint>,
}

/// Splits a style into what shapes and what paints. The destructuring is
/// exhaustive on purpose: a field added to `TextStyle` does not compile
/// until it is put on one side, so it cannot be forgotten by the cache.
fn split(style: &TextStyle) -> (ShapeFields, PaintFields) {
    let TextStyle {
        font,
        size,
        line_height,
        paint,
        underline,
        strike,
        background,
    } = *style;
    (
        ShapeFields {
            font,
            size: size.to_bits(),
            line_height: line_height.to_bits(),
        },
        PaintFields {
            paint,
            underline,
            strike,
            background,
        },
    )
}

/// All labels' shaped text.
pub(crate) struct TextCache {
    map: FxHashMap<Id, u32>,
    entries: Vec<Entry>,
    free: Vec<u32>,
    /// The payload of a slot that holds nothing, shared by all of them.
    empty: (Arc<Shaped>, Arc<Lines>),
    epoch: u64,
    next_rev: u64,
    /// Counters for the frame being built.
    pub shaped: u32,
    pub wrapped: u32,
}

/// True when a line may break after `c`.
fn breaks_after(c: char) -> bool {
    c.is_whitespace()
        || c == '-'
        || matches!(u32::from(c),
            0x1100..=0x11FF | 0x2E80..=0x303E | 0x3041..=0xA4CF | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF | 0xFF00..=0xFF60 | 0x20000..=0x3FFFD)
}

/// The width of the longest run of glyphs between break opportunities;
/// spaces at a break hang and do not count.
fn min_content(text: &str, shaped: &Shaped) -> f32 {
    let (mut widest, mut run) = (0.0f32, 0.0f32);
    for g in shaped.glyphs() {
        let at = g.cluster as usize;
        // a newline between two glyphs ends the run
        if at > 0 && text.as_bytes().get(at - 1) == Some(&b'\n') {
            widest = widest.max(run);
            run = 0.0;
        }
        let c = text[at..].chars().next().unwrap_or(' ');
        if c.is_whitespace() {
            widest = widest.max(run);
            run = 0.0;
        } else {
            run += g.advance;
            if breaks_after(c) {
                widest = widest.max(run);
                run = 0.0;
            }
        }
    }
    widest.max(run)
}

impl TextCache {
    pub fn new() -> Self {
        Self {
            map: FxHashMap::default(),
            entries: Vec::new(),
            free: Vec::new(),
            empty: (
                Arc::new(shape(&NoShaper, "", &[])),
                Arc::new(Lines::default()),
            ),
            epoch: 0,
            next_rev: 1,
            shaped: 0,
            wrapped: 0,
        }
    }

    /// Starts a frame: resets the counters.
    pub fn begin(&mut self) {
        self.epoch += 1;
        self.shaped = 0;
        self.wrapped = 0;
    }

    fn stamp(&mut self) -> u64 {
        self.next_rev += 1;
        self.next_rev
    }

    /// The entry of label `id`, shaped again only if `text` or the shape
    /// of `style` differs from what it holds. `hint` is a slot to try
    /// before the id map.
    pub fn label(
        &mut self,
        shaper: &dyn Shaper,
        id: Id,
        hint: Option<u32>,
        text: &str,
        style: &TextStyle,
        wrap: bool,
    ) -> TextSizes {
        let hinted = hint.filter(|&h| {
            self.entries
                .get(h as usize)
                .is_some_and(|e| e.live && e.id == id)
        });
        let slot = match hinted {
            Some(slot) => slot,
            None => match self.map.get(&id) {
                Some(&slot) => slot,
                None => self.insert(id),
            },
        };
        let epoch = self.epoch;
        let e = &mut self.entries[slot as usize];
        e.seen = epoch;
        let ((held_shape, held_paint), (shape_now, paint_now)) = (split(&e.style), split(style));
        if e.text != text || held_shape != shape_now {
            e.text.clear();
            e.text.push_str(text);
            e.style = *style;
            let rev = self.stamp();
            Self::reshape(shaper, &mut self.entries[slot as usize], wrap, rev);
            self.shaped += 1;
        } else {
            if held_paint != paint_now {
                e.style = *style;
                let rev = self.stamp();
                let e = &mut self.entries[slot as usize];
                // the glyphs do not change: the lines on hand stay valid
                e.shaped = Arc::new(recolored(shaper, &e.text, &e.shaped, style));
                e.rev = rev;
            }
            // a color change and a line rule change can come together
            if self.entries[slot as usize].wrap != wrap {
                self.entries[slot as usize].wrap = wrap;
                if wrap {
                    // the lines on hand are the natural ones
                    let e = &mut self.entries[slot as usize];
                    e.key = e.natural;
                } else {
                    let rev = self.stamp();
                    Self::break_lines(&mut self.entries[slot as usize], None, rev);
                    self.wrapped += 1;
                }
            }
        }
        let e = &self.entries[slot as usize];
        TextSizes {
            slot,
            natural: e.natural,
            min_content: if wrap { e.min_content } else { e.natural },
            height: e.lines.size.h,
            rev: e.rev,
        }
    }

    /// The entry of a text whose glyphs and lines the owner made, such as
    /// a paragraph of a text field: nothing is shaped or wrapped here. The
    /// entry takes the new parts, and a new revision, only when
    /// `generation` differs from the one it holds. The text never wraps
    /// again in layout.
    pub fn external(
        &mut self,
        id: Id,
        hint: Option<u32>,
        shaped: &Arc<Shaped>,
        lines: &Arc<Lines>,
        generation: u64,
    ) -> TextSizes {
        let hinted = hint.filter(|&h| {
            self.entries
                .get(h as usize)
                .is_some_and(|e| e.live && e.id == id)
        });
        let slot = match hinted {
            Some(slot) => slot,
            None => match self.map.get(&id) {
                Some(&slot) => slot,
                None => self.insert(id),
            },
        };
        let epoch = self.epoch;
        let rev = if self.entries[slot as usize].external == Some(generation) {
            None
        } else {
            Some(self.stamp())
        };
        let e = &mut self.entries[slot as usize];
        e.seen = epoch;
        if let Some(rev) = rev {
            e.external = Some(generation);
            e.text.clear();
            e.wrap = false;
            e.shaped = Arc::clone(shaped);
            e.lines = Arc::clone(lines);
            e.natural = shaped.width();
            e.min_content = e.natural;
            e.key = f32::NAN;
            e.rev = rev;
        }
        TextSizes {
            slot,
            natural: e.natural,
            min_content: e.natural,
            height: e.lines.size.h,
            rev: e.rev,
        }
    }

    fn insert(&mut self, id: Id) -> u32 {
        let fresh = Entry {
            id,
            live: true,
            seen: self.epoch,
            text: String::new(),
            // never equal to a real style: the first label call shapes
            style: TextStyle {
                font: ev_draw::text::FontId(u16::MAX),
                size: f32::NAN,
                line_height: f32::NAN,
                paint: ev_draw::color::Paint::indexed(0),
                underline: false,
                strike: false,
                background: None,
            },
            wrap: false,
            shaped: Arc::clone(&self.empty.0),
            lines: Arc::clone(&self.empty.1),
            natural: 0.0,
            min_content: 0.0,
            key: f32::NAN,
            rev: 0,
            external: None,
        };
        let slot = if let Some(slot) = self.free.pop() {
            self.entries[slot as usize] = fresh;
            slot
        } else {
            self.entries.push(fresh);
            u32::try_from(self.entries.len() - 1).unwrap_or(u32::MAX)
        };
        self.map.insert(id, slot);
        slot
    }

    fn reshape(shaper: &dyn Shaper, e: &mut Entry, wrap: bool, rev: u64) {
        let runs = [StyleRun {
            len: u32::try_from(e.text.len()).unwrap_or(u32::MAX),
            style: e.style,
        }];
        let glyphs = shape(shaper, &e.text, &runs);
        e.natural = glyphs.width();
        e.min_content = min_content(&e.text, &glyphs);
        e.shaped = Arc::new(glyphs);
        e.wrap = wrap;
        // the natural lines; a narrower width wraps in the layout pass
        e.key = e.natural;
        Self::break_lines(e, None, rev);
    }

    /// Breaks into a fresh `Lines` (the old one may sit in a retained
    /// chunk) and stamps the entry.
    fn break_lines(e: &mut Entry, width: Option<f32>, rev: u64) {
        let mut lines = Lines::default();
        e.shaped.wrap(width, &mut lines);
        e.lines = Arc::new(lines);
        e.rev = rev;
    }

    /// Breaks a wrapping label for `width` and returns the text's height.
    /// Does nothing when the effective width is the one already used.
    pub fn wrap_to(&mut self, slot: u32, width: f32) -> f32 {
        let e = &self.entries[slot as usize];
        if e.wrap {
            let width = if width.is_nan() { 0.0 } else { width.max(0.0) };
            let fits = width >= e.natural - EPSILON;
            let key = if fits { e.natural } else { width };
            if e.key.is_nan() || (e.key - key).abs() > f32::EPSILON {
                let rev = self.stamp();
                let e = &mut self.entries[slot as usize];
                e.key = key;
                Self::break_lines(e, if fits { None } else { Some(key) }, rev);
                self.wrapped += 1;
            }
        }
        self.entries[slot as usize].lines.size.h
    }

    /// The revision that identifies this entry's glyphs and lines.
    pub fn rev(&self, slot: u32) -> u64 {
        self.entries[slot as usize].rev
    }

    /// The shaped text and its lines, for painting.
    pub fn parts(&self, slot: u32) -> (&Arc<Shaped>, &Arc<Lines>) {
        let e = &self.entries[slot as usize];
        (&e.shaped, &e.lines)
    }

    /// Marks an entry as used this frame, for a label that was copied
    /// rather than declared.
    pub fn touch(&mut self, slot: u32) {
        let epoch = self.epoch;
        if let Some(e) = self.entries.get_mut(slot as usize) {
            e.seen = epoch;
        }
    }

    /// Weak references to the payloads of the live entries.
    pub fn payloads(&self) -> Vec<(std::sync::Weak<Shaped>, std::sync::Weak<Lines>)> {
        self.entries
            .iter()
            .filter(|e| e.live)
            .map(|e| (Arc::downgrade(&e.shaped), Arc::downgrade(&e.lines)))
            .collect()
    }

    /// Drops the entries no label touched this frame. A freed slot keeps
    /// its place in the table but not its payload: the glyphs and lines
    /// of a large label go as soon as the retained chunks that draw them
    /// do, not when another label takes the slot.
    pub fn sweep(&mut self) {
        let epoch = self.epoch;
        let mut died = false;
        for (slot, e) in self.entries.iter_mut().enumerate() {
            if e.live && e.seen != epoch {
                e.live = false;
                e.text = String::new();
                e.shaped = Arc::clone(&self.empty.0);
                e.lines = Arc::clone(&self.empty.1);
                e.external = None;
                self.free.push(u32::try_from(slot).unwrap_or(u32::MAX));
                died = true;
            }
        }
        if died {
            let entries = &self.entries;
            self.map.retain(|_, &mut slot| entries[slot as usize].live);
        }
    }
}

/// A shaper that hands back glyphs it was given instead of shaping, to
/// rebuild a `Shaped` under another paint. It serves the calls that
/// `ev_draw::text::shape` makes for each paragraph of one text.
struct Replay<'a> {
    inner: &'a dyn Shaper,
    glyphs: &'a [ShapedGlyph],
    /// Where the whole text starts in memory: a paragraph is a slice of
    /// it, so the difference of addresses is its byte offset.
    base: usize,
}

impl Shaper for Replay<'_> {
    fn font(&self, family: &str, weight: u16, italic: bool) -> ev_draw::text::FontId {
        self.inner.font(family, weight, italic)
    }

    fn metrics(&self, font: ev_draw::text::FontId) -> ev_draw::text::FontMetrics {
        self.inner.metrics(font)
    }

    #[allow(clippy::cast_possible_truncation)] // texts are below 4 GiB
    fn shape(&self, text: &str, _runs: &[StyleRun], out: &mut Vec<ShapedGlyph>) {
        let start = text.as_ptr() as usize - self.base;
        let range = start as u32..(start + text.len()) as u32;
        out.extend(
            self.glyphs
                .iter()
                .filter(|g| range.contains(&g.cluster))
                .map(|g| ShapedGlyph {
                    cluster: g.cluster - range.start,
                    // one style run covers a label: the run is the first
                    run: 0,
                    ..*g
                }),
        );
    }

    fn rasterize(&self, key: ev_draw::atlas::GlyphKey, out: &mut ev_draw::atlas::Bitmap) {
        self.inner.rasterize(key, out);
    }
}

/// `old` with `style`'s paint: the same glyphs, no shaping.
fn recolored(shaper: &dyn Shaper, text: &str, old: &Shaped, style: &TextStyle) -> Shaped {
    let replay = Replay {
        inner: shaper,
        glyphs: old.glyphs(),
        base: text.as_ptr() as usize,
    };
    let runs = [StyleRun {
        len: u32::try_from(text.len()).unwrap_or(u32::MAX),
        style: *style,
    }];
    shape(&replay, text, &runs)
}

/// A shaper for the empty placeholder text only.
struct NoShaper;

impl Shaper for NoShaper {
    fn font(&self, _family: &str, _weight: u16, _italic: bool) -> ev_draw::text::FontId {
        ev_draw::text::FontId(0)
    }

    fn metrics(&self, _font: ev_draw::text::FontId) -> ev_draw::text::FontMetrics {
        ev_draw::text::FontMetrics {
            ascent: 0.0,
            descent: 0.0,
            line_gap: 0.0,
        }
    }

    fn shape(&self, _text: &str, _runs: &[StyleRun], _out: &mut Vec<ev_draw::text::ShapedGlyph>) {}

    fn rasterize(&self, _key: ev_draw::atlas::GlyphKey, _out: &mut ev_draw::atlas::Bitmap) {}
}

#[cfg(test)]
mod tests {
    use ev_draw::color::Paint;
    use ev_draw::text::{FixedShaper, FontId};

    use super::*;

    fn style() -> TextStyle {
        TextStyle {
            font: FontId(0),
            size: 10.0,
            line_height: 12.0,
            paint: Paint::indexed(3),
            underline: false,
            strike: false,
            background: None,
        }
    }

    #[test]
    fn a_label_is_shaped_once_until_its_text_or_style_changes() {
        let mut cache = TextCache::new();
        let id = Id::new("a");
        cache.begin();
        cache.label(&FixedShaper, id, None, "hello", &style(), false);
        assert_eq!(cache.shaped, 1);
        cache.begin();
        let sizes = cache.label(&FixedShaper, id, None, "hello", &style(), false);
        assert_eq!((cache.shaped, cache.wrapped), (0, 0));
        assert!((sizes.natural - 30.0).abs() < 1e-3 && (sizes.height - 12.0).abs() < 1e-3);
        cache.begin();
        cache.label(&FixedShaper, id, None, "hello!", &style(), false);
        assert_eq!(cache.shaped, 1);
        cache.begin();
        let bigger = TextStyle {
            size: 20.0,
            ..style()
        };
        cache.label(&FixedShaper, id, None, "hello!", &bigger, false);
        assert_eq!(cache.shaped, 1);
    }

    #[test]
    fn the_minimum_width_is_the_longest_unbreakable_segment() {
        let mut cache = TextCache::new();
        let sizes = cache.label(
            &FixedShaper,
            Id::new("a"),
            None,
            "aa bbbb-cc ddd",
            &style(),
            true,
        );
        // "bbbb-" is the longest segment: 5 glyphs of 6
        assert!(
            (sizes.min_content - 30.0).abs() < 1e-3,
            "{}",
            sizes.min_content
        );
        assert!((sizes.natural - 84.0).abs() < 1e-3);
        let across_lines =
            cache.label(&FixedShaper, Id::new("b"), None, "abcd\nef", &style(), true);
        assert!((across_lines.min_content - 24.0).abs() < 1e-3);
        let fixed = cache.label(&FixedShaper, Id::new("c"), None, "aa bb", &style(), false);
        assert!(
            (fixed.min_content - fixed.natural).abs() < 1e-3,
            "no wrap, no shrinking"
        );
    }

    #[test]
    fn wrapping_reruns_only_when_the_effective_width_changes() {
        let mut cache = TextCache::new();
        cache.begin();
        let slot = cache
            .label(
                &FixedShaper,
                Id::new("a"),
                None,
                "aaaa bbbb cccc",
                &style(),
                true,
            )
            .slot;
        assert!(
            (cache.wrap_to(slot, 200.0) - 12.0).abs() < 1e-3,
            "room for one line"
        );
        assert_eq!(cache.wrapped, 0, "the natural lines were already there");
        assert!((cache.wrap_to(slot, 60.0) - 24.0).abs() < 1e-3);
        assert_eq!(cache.wrapped, 1);
        cache.wrap_to(slot, 60.0);
        assert_eq!(cache.wrapped, 1, "same width");
        let rev = cache.rev(slot);
        cache.wrap_to(slot, 300.0);
        cache.wrap_to(slot, 400.0);
        assert_eq!(cache.wrapped, 2, "wider than the text: the same one line");
        assert_ne!(cache.rev(slot), rev);
        let before = cache.rev(slot);
        cache.wrap_to(slot, 1000.0);
        assert_eq!(cache.rev(slot), before);
    }

    #[test]
    fn untouched_entries_are_swept_and_their_slots_reused() {
        let mut cache = TextCache::new();
        cache.begin();
        let a = cache
            .label(&FixedShaper, Id::new("a"), None, "x", &style(), false)
            .slot;
        cache.label(&FixedShaper, Id::new("b"), None, "y", &style(), false);
        cache.sweep();
        cache.begin();
        cache.label(&FixedShaper, Id::new("b"), None, "y", &style(), false);
        assert_eq!(cache.shaped, 0);
        cache.sweep();
        cache.begin();
        let c = cache
            .label(&FixedShaper, Id::new("c"), None, "z", &style(), false)
            .slot;
        assert_eq!(c, a, "the freed slot is reused");
        assert_eq!(cache.shaped, 1);
    }

    /// Counts how often the backend shapes.
    struct Counting(std::sync::atomic::AtomicU32);

    impl Shaper for Counting {
        fn font(&self, family: &str, weight: u16, italic: bool) -> FontId {
            FixedShaper.font(family, weight, italic)
        }

        fn metrics(&self, font: FontId) -> ev_draw::text::FontMetrics {
            FixedShaper.metrics(font)
        }

        fn shape(&self, text: &str, runs: &[StyleRun], out: &mut Vec<ShapedGlyph>) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            FixedShaper.shape(text, runs, out);
        }

        fn rasterize(&self, key: ev_draw::atlas::GlyphKey, out: &mut ev_draw::atlas::Bitmap) {
            FixedShaper.rasterize(key, out);
        }
    }

    #[test]
    fn a_color_change_does_not_ask_the_backend_to_shape_again() {
        let shaper = Counting(std::sync::atomic::AtomicU32::new(0));
        let calls = || shaper.0.load(std::sync::atomic::Ordering::Relaxed);
        let mut cache = TextCache::new();
        let id = Id::new("a");
        let text = "one two\n\nthree";
        cache.begin();
        let first = cache.label(&shaper, id, None, text, &style(), true);
        let (shaped_calls, rev) = (calls(), first.rev);
        assert!(shaped_calls > 0);
        let before: Vec<_> = cache.parts(first.slot).0.glyphs().to_vec();

        let red = TextStyle {
            paint: Paint::indexed(7),
            ..style()
        };
        cache.begin();
        let again = cache.label(&shaper, id, None, text, &red, true);
        assert_eq!(calls(), shaped_calls, "the backend was not asked");
        assert_eq!(cache.shaped, 0, "not counted as a shaping");
        assert_ne!(again.rev, rev, "the paint hash must change");
        let (glyphs, _) = cache.parts(again.slot);
        assert_eq!(glyphs.glyphs(), &before[..], "the same glyphs");
        assert_eq!(glyphs.style(0).paint, Paint::indexed(7));
        assert!((again.natural - first.natural).abs() < 1e-6);
        assert!((again.height - first.height).abs() < 1e-6);

        // a different size is a different shape
        let bigger = TextStyle { size: 12.0, ..red };
        cache.begin();
        cache.label(&shaper, id, None, text, &bigger, true);
        assert!(calls() > shaped_calls);
        assert_eq!(cache.shaped, 1);
    }

    #[test]
    fn a_color_and_a_line_rule_change_together_both_apply() {
        let mut cache = TextCache::new();
        let id = Id::new("a");
        cache.begin();
        let text = "aaaa bbbb cccc";
        let slot = cache
            .label(&FixedShaper, id, None, text, &style(), false)
            .slot;
        cache.begin();
        let red = TextStyle {
            paint: Paint::indexed(7),
            ..style()
        };
        let sizes = cache.label(&FixedShaper, id, None, text, &red, true);
        assert!((sizes.min_content - 24.0).abs() < 1e-3, "it wraps now");
        assert!((cache.wrap_to(slot, 60.0) - 24.0).abs() < 1e-3);
    }

    #[test]
    fn a_hint_skips_the_map_when_it_names_the_label() {
        let mut cache = TextCache::new();
        let (a, b) = (Id::new("a"), Id::new("b"));
        cache.begin();
        let sa = cache
            .label(&FixedShaper, a, None, "x", &style(), false)
            .slot;
        let sb = cache
            .label(&FixedShaper, b, None, "y", &style(), false)
            .slot;
        cache.begin();
        let again = cache.label(&FixedShaper, b, Some(sb), "y", &style(), false);
        assert_eq!(again.slot, sb);
        assert_eq!(cache.shaped, 0);
        // a hint for another label is ignored
        let other = cache.label(&FixedShaper, a, Some(sb), "x", &style(), false);
        assert_eq!(other.slot, sa);
    }
}
