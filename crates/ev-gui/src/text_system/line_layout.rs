use crate::{FontId, GlyphId, Pixels, PlatformTextSystem, Point, SharedString, Size, point, px};
use hashbrown::HashTable;
use parking_lot::Mutex;
use rustc_hash::FxHasher;
use smallvec::SmallVec;
use std::{
    hash::{Hash, Hasher},
    ops::Range,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

use super::{LineWrapper, WrapPoints};

/// A laid out and styled line of text
#[derive(Default, Debug)]
pub struct LineLayout {
    /// The font size for this line
    pub font_size: Pixels,
    /// The width of the line
    pub width: Pixels,
    /// The ascent of the line
    pub ascent: Pixels,
    /// The descent of the line
    pub descent: Pixels,
    /// The shaped runs that make up this line
    pub runs: Vec<ShapedRun>,
    /// The length of the line in utf-8 bytes
    pub len: usize,
}

/// A run of text that has been shaped .
#[derive(Debug, Clone)]
pub struct ShapedRun {
    /// The font id for this run
    pub font_id: FontId,
    /// The glyphs that make up this run
    pub glyphs: Vec<ShapedGlyph>,
}

/// A single glyph, ready to paint.
#[derive(Clone, Debug)]
pub struct ShapedGlyph {
    /// The ID for this glyph, as determined by the text system.
    pub id: GlyphId,

    /// The position of this glyph in its containing line.
    pub position: Point<Pixels>,

    /// The index of this glyph in the original text.
    pub index: usize,

    /// Whether this glyph is an emoji
    pub is_emoji: bool,
}

impl LineLayout {
    /// The index for the character at the given x coordinate
    pub fn index_for_x(&self, x: Pixels) -> Option<usize> {
        if x >= self.width {
            None
        } else {
            for run in self.runs.iter().rev() {
                for glyph in run.glyphs.iter().rev() {
                    if glyph.position.x <= x {
                        return Some(glyph.index);
                    }
                }
            }
            Some(0)
        }
    }

    /// closest_index_for_x returns the character boundary closest to the given x coordinate
    /// (e.g. to handle aligning up/down arrow keys)
    pub fn closest_index_for_x(&self, x: Pixels) -> usize {
        let mut prev_index = 0;
        let mut prev_x = px(0.);

        for run in self.runs.iter() {
            for glyph in run.glyphs.iter() {
                if glyph.position.x >= x {
                    if glyph.position.x - x < x - prev_x {
                        return glyph.index;
                    } else {
                        return prev_index;
                    }
                }
                prev_index = glyph.index;
                prev_x = glyph.position.x;
            }
        }

        if self.len == 1 {
            if x > self.width / 2. {
                return 1;
            } else {
                return 0;
            }
        }

        self.len
    }

    /// The x position of the character at the given index
    pub fn x_for_index(&self, index: usize) -> Pixels {
        for run in &self.runs {
            for glyph in &run.glyphs {
                if glyph.index >= index {
                    return glyph.position.x;
                }
            }
        }
        self.width
    }

    pub(crate) fn compute_wrap_boundaries(
        &self,
        text: &str,
        wrap_width: Pixels,
        max_lines: Option<usize>,
    ) -> SmallVec<[WrapBoundary; 1]> {
        let mut boundaries = SmallVec::new();
        let mut first_non_whitespace_ix = None;
        let mut last_candidate_ix = None;
        let mut last_candidate_x = px(0.);
        let mut last_boundary = WrapBoundary {
            run_ix: 0,
            glyph_ix: 0,
        };
        let mut last_boundary_x = px(0.);
        let mut prev_ch = '\0';
        let mut glyphs = self
            .runs
            .iter()
            .enumerate()
            .flat_map(move |(run_ix, run)| {
                run.glyphs.iter().enumerate().map(move |(glyph_ix, glyph)| {
                    let character = text[glyph.index..].chars().next().unwrap();
                    (
                        WrapBoundary { run_ix, glyph_ix },
                        character,
                        glyph.position.x,
                    )
                })
            })
            .peekable();

        while let Some((boundary, ch, x)) = glyphs.next() {
            if ch == '\n' {
                continue;
            }

            // Here is very similar to `LineWrapper::wrap_line` to determine text wrapping,
            // but there are some differences, so we have to duplicate the code here.
            if LineWrapper::is_word_char(ch) {
                if prev_ch == ' ' && ch != ' ' && first_non_whitespace_ix.is_some() {
                    last_candidate_ix = Some(boundary);
                    last_candidate_x = x;
                }
            } else {
                if ch != ' ' && first_non_whitespace_ix.is_some() {
                    last_candidate_ix = Some(boundary);
                    last_candidate_x = x;
                }
            }

            if ch != ' ' && first_non_whitespace_ix.is_none() {
                first_non_whitespace_ix = Some(boundary);
            }

            let next_x = glyphs.peek().map_or(self.width, |(_, _, x)| *x);
            let width = next_x - last_boundary_x;

            if width > wrap_width && boundary > last_boundary {
                // When used line_clamp, we should limit the number of lines.
                if let Some(max_lines) = max_lines
                    && boundaries.len() >= max_lines - 1
                {
                    break;
                }

                if let Some(last_candidate_ix) = last_candidate_ix.take() {
                    last_boundary = last_candidate_ix;
                    last_boundary_x = last_candidate_x;
                } else {
                    last_boundary = boundary;
                    last_boundary_x = x;
                }
                boundaries.push(last_boundary);
            }
            prev_ch = ch;
        }

        boundaries
    }
}

/// A line of text that has been wrapped to fit a given width
#[derive(Default, Debug)]
pub struct WrappedLineLayout {
    /// The line layout, pre-wrapping.
    pub unwrapped_layout: Arc<LineLayout>,

    /// The boundaries at which the line was wrapped
    pub wrap_boundaries: SmallVec<[WrapBoundary; 1]>,

    /// The width of the line, if it was wrapped
    pub wrap_width: Option<Pixels>,
    /// Width of the final row when a clamp prevents further wrapping.
    pub clamp_width: Option<Pixels>,
}

/// A boundary at which a line was wrapped
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WrapBoundary {
    /// The index in the run just before the line was wrapped
    pub run_ix: usize,
    /// The index of the glyph just before the line was wrapped
    pub glyph_ix: usize,
}

impl WrappedLineLayout {
    /// The length of the underlying text, in utf8 bytes.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.unwrapped_layout.len
    }

    /// The width of this line, in pixels, whether or not it was wrapped.
    pub fn width(&self) -> Pixels {
        self.wrap_width
            .unwrap_or(Pixels::MAX)
            .min(self.unwrapped_layout.width)
    }

    /// The size of the whole wrapped text, for the given line_height.
    /// can span multiple lines if there are multiple wrap boundaries.
    pub fn size(&self, line_height: Pixels) -> Size<Pixels> {
        Size {
            width: self.width(),
            height: line_height * (self.wrap_boundaries.len() + 1),
        }
    }

    /// The wrap boundaries in this layout
    pub fn wrap_boundaries(&self) -> &[WrapBoundary] {
        &self.wrap_boundaries
    }

    /// The runs in this layout, sans wrapping
    pub fn runs(&self) -> &[ShapedRun] {
        &self.unwrapped_layout.runs
    }

    /// The index corresponding to a given position in this layout for the given line height.
    pub fn index_for_position(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
    ) -> Result<usize, usize> {
        self._index_for_position(position, line_height, false)
    }

    fn _index_for_position(
        &self,
        mut position: Point<Pixels>,
        line_height: Pixels,
        closest: bool,
    ) -> Result<usize, usize> {
        let wrapped_line_ix = (position.y / line_height) as usize;

        let wrapped_line_start_index;
        let wrapped_line_start_x;
        if wrapped_line_ix > 0 {
            let Some(line_start_boundary) = self.wrap_boundaries.get(wrapped_line_ix - 1) else {
                return Err(0);
            };
            let run = &self.unwrapped_layout.runs[line_start_boundary.run_ix];
            let glyph = &run.glyphs[line_start_boundary.glyph_ix];
            wrapped_line_start_index = glyph.index;
            wrapped_line_start_x = glyph.position.x;
        } else {
            wrapped_line_start_index = 0;
            wrapped_line_start_x = Pixels::ZERO;
        };

        let wrapped_line_end_index;
        let wrapped_line_end_x;
        if wrapped_line_ix < self.wrap_boundaries.len() {
            let next_wrap_boundary_ix = wrapped_line_ix;
            let next_wrap_boundary = self.wrap_boundaries[next_wrap_boundary_ix];
            let run = &self.unwrapped_layout.runs[next_wrap_boundary.run_ix];
            let glyph = &run.glyphs[next_wrap_boundary.glyph_ix];
            wrapped_line_end_index = glyph.index;
            wrapped_line_end_x = glyph.position.x;
        } else {
            wrapped_line_end_x = self
                .clamp_width
                .map_or(self.unwrapped_layout.width, |width| {
                    (wrapped_line_start_x + width).min(self.unwrapped_layout.width)
                });
            wrapped_line_end_index = self
                .unwrapped_layout
                .index_for_x(wrapped_line_end_x)
                .unwrap_or(self.len());
        };

        let mut position_in_unwrapped_line = position;
        position_in_unwrapped_line.x += wrapped_line_start_x;
        if position_in_unwrapped_line.x < wrapped_line_start_x {
            Err(wrapped_line_start_index)
        } else if position_in_unwrapped_line.x >= wrapped_line_end_x {
            Err(wrapped_line_end_index)
        } else {
            if closest {
                Ok(self
                    .unwrapped_layout
                    .closest_index_for_x(position_in_unwrapped_line.x)
                    .min(wrapped_line_end_index))
            } else {
                Ok(self
                    .unwrapped_layout
                    .index_for_x(position_in_unwrapped_line.x)
                    .unwrap())
            }
        }
    }

    /// Returns the pixel position for the given byte index.
    pub fn position_for_index(&self, index: usize, line_height: Pixels) -> Option<Point<Pixels>> {
        let mut line_start_ix = 0;
        let mut line_end_indices = self
            .wrap_boundaries
            .iter()
            .map(|wrap_boundary| {
                let run = &self.unwrapped_layout.runs[wrap_boundary.run_ix];
                let glyph = &run.glyphs[wrap_boundary.glyph_ix];
                glyph.index
            })
            .chain([self.len()])
            .enumerate();
        for (ix, line_end_ix) in line_end_indices {
            let line_y = ix as f32 * line_height;
            if index < line_start_ix {
                break;
            } else if index > line_end_ix
                || (self.clamp_width.is_some()
                    && index == line_end_ix
                    && ix < self.wrap_boundaries.len())
            {
                line_start_ix = line_end_ix;
                continue;
            } else {
                let line_start_x = self.unwrapped_layout.x_for_index(line_start_ix);
                let x = self.unwrapped_layout.x_for_index(index) - line_start_x;
                if ix == self.wrap_boundaries.len()
                    && self
                        .clamp_width
                        .is_some_and(|width| x > width || (x == width && index < self.len()))
                {
                    return None;
                }
                return Some(point(x, line_y));
            }
        }

        None
    }
}

/// A line to look up. When the line is all of `owner`, a miss keeps
/// `owner` instead of copying the text.
#[derive(Clone, Copy)]
pub(crate) struct LineText<'a> {
    pub text: &'a str,
    pub owner: Option<&'a SharedString>,
}

impl<'a> From<&'a str> for LineText<'a> {
    fn from(text: &'a str) -> Self {
        Self { text, owner: None }
    }
}

impl<'a> From<&'a SharedString> for LineText<'a> {
    fn from(owner: &'a SharedString) -> Self {
        Self {
            text: owner,
            owner: Some(owner),
        }
    }
}

impl LineText<'_> {
    fn to_shared(self) -> SharedString {
        match self.owner {
            Some(owner) if same_str(owner, self.text) => owner.clone(),
            _ => SharedString::new(self.text),
        }
    }
}

/// When the shared line layout cache drops layouts. Frames are counted
/// across windows: each window's finished frame advances the clock.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LineLayoutEviction {
    /// Frames between visits to a shard. Compatible periods split their
    /// maintenance across up to four shards.
    pub sweep_frames: u32,
    /// A sweep drops layouts unused for longer than this many frames.
    pub idle_frames: u32,
    /// Over this estimate of retained bytes, a sweep also drops layouts
    /// unused since the previous sweep.
    pub byte_budget: usize,
}

impl Default for LineLayoutEviction {
    fn default() -> Self {
        Self {
            sweep_frames: 64,
            // about half a minute at 60 fps, so text scrolled away and
            // back, or shown again in a moment, is not shaped again.
            idle_frames: 1800,
            byte_budget: 16 << 20,
        }
    }
}

/// Counters for the shared line layout cache.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineLayoutCacheStats {
    /// Lookups answered from the cache.
    pub hits: u64,
    /// Lines the platform shaped.
    pub shaped: u64,
    /// Lines given wrap boundaries.
    pub wrapped: u64,
    /// Shaped lines held.
    pub lines: usize,
    /// Wrapped lines held.
    pub wrapped_lines: usize,
    /// Estimated bytes held.
    pub bytes: usize,
}

/// Shaped and wrapped lines for the whole app, shared by its windows.
/// A layout lives until it goes unused for a while (see
/// [`LineLayoutEviction`]), so text that leaves the screen for a few
/// frames, or shows in another window, is not shaped again.
pub(crate) struct LineLayoutCache {
    platform_text_system: Arc<dyn PlatformTextSystem>,
    eviction: LineLayoutEviction,
    sweep_step: u32,
    shard_count: usize,
    frame: AtomicU32,
    state: Mutex<CacheState>,
}

const LINE_CACHE_SHARDS: usize = 4;

#[derive(Default)]
struct CacheState {
    shards: [CacheShard; LINE_CACHE_SHARDS],
    sweep_cursor: usize,
    bytes: usize,
    stats: LineLayoutCacheStats,
}

#[derive(Default)]
struct CacheShard {
    lines: HashTable<Arc<LineEntry>>,
    wrapped: HashTable<Arc<WrappedEntry>>,
}

pub(crate) struct LineEntry {
    hash: u64,
    text: SharedString,
    font_size: Pixels,
    runs: SmallVec<[FontRun; 1]>,
    force_width: Option<Pixels>,
    layout: Arc<LineLayout>,
    // built on the first wrap; None when wrapping needs the glyph walk.
    wrap_points: OnceLock<Option<WrapPoints>>,
    bytes: usize,
    last_used: AtomicU32,
}

pub(crate) struct WrappedEntry {
    hash: u64,
    // the unwrapped line, which also holds the text, size, and runs.
    line: Arc<LineEntry>,
    wrap_width: Option<Pixels>,
    max_lines: Option<usize>,
    layout: Arc<WrappedLineLayout>,
    bytes: usize,
    last_used: AtomicU32,
}

impl LineEntry {
    fn matches(
        &self,
        text: &str,
        font_size: Pixels,
        runs: &[FontRun],
        force_width: Option<Pixels>,
    ) -> bool {
        same_str(&self.text, text)
            && self.font_size == font_size
            && self.runs.as_slice() == runs
            && self.force_width == force_width
    }

    fn touch(&self, frame: u32) {
        self.last_used.store(frame, Ordering::Relaxed);
    }

    fn same_key(&self, other: &LineEntry) -> bool {
        std::ptr::eq(self, other)
            || self.matches(&other.text, other.font_size, &other.runs, other.force_width)
    }

    pub fn text(&self) -> &SharedString {
        &self.text
    }

    pub fn width(&self) -> Pixels {
        self.layout.width
    }

    fn wrap_points(&self) -> Option<&WrapPoints> {
        self.wrap_points
            .get_or_init(|| WrapPoints::new(&self.layout, &self.text))
            .as_ref()
    }

    fn wrap_boundaries(
        &self,
        wrap_width: Pixels,
        max_lines: Option<usize>,
    ) -> SmallVec<[WrapBoundary; 1]> {
        match self.wrap_points() {
            Some(points) => points.boundaries(&self.layout, wrap_width, max_lines),
            None => self
                .layout
                .compute_wrap_boundaries(&self.text, wrap_width, max_lines),
        }
    }
}

impl WrappedEntry {
    pub fn layout(&self) -> &Arc<WrappedLineLayout> {
        &self.layout
    }

    pub fn line(&self) -> &Arc<LineEntry> {
        &self.line
    }

    fn touch(&self, frame: u32) {
        self.last_used.store(frame, Ordering::Relaxed);
        // keep the unwrapped line too, so a new wrap width does not shape.
        self.line.touch(frame);
    }
}

/// A layout a window used in a frame. A window whose prepaint is reused
/// marks these used again without looking them up.
#[derive(Clone)]
enum UsedLayout {
    Line(Arc<LineEntry>),
    Wrapped(Arc<WrappedEntry>),
}

impl UsedLayout {
    fn touch(&self, frame: u32) {
        match self {
            UsedLayout::Line(entry) => entry.touch(frame),
            UsedLayout::Wrapped(entry) => entry.touch(frame),
        }
    }
}

/// The layouts one window used in its current and previous frame.
#[derive(Default)]
pub(crate) struct LayoutUses {
    current: Vec<UsedLayout>,
    previous: Vec<UsedLayout>,
}

#[derive(Clone, Default)]
pub(crate) struct LineLayoutIndex(usize);

impl LayoutUses {
    pub fn index(&self) -> LineLayoutIndex {
        LineLayoutIndex(self.current.len())
    }

    pub fn reuse(&mut self, range: Range<LineLayoutIndex>, cache: &LineLayoutCache) {
        let frame = cache.frame();
        let reused = &self.previous[range.start.0..range.end.0];
        for used in reused {
            used.touch(frame);
        }
        self.current.extend_from_slice(reused);
    }

    pub fn truncate(&mut self, index: LineLayoutIndex) {
        self.current.truncate(index.0);
    }

    pub fn finish_frame(&mut self) {
        std::mem::swap(&mut self.previous, &mut self.current);
        self.current.clear();
    }
}

impl LineLayoutCache {
    pub fn new(platform_text_system: Arc<dyn PlatformTextSystem>) -> Self {
        Self::with_eviction(platform_text_system, LineLayoutEviction::default())
    }

    pub fn with_eviction(
        platform_text_system: Arc<dyn PlatformTextSystem>,
        eviction: LineLayoutEviction,
    ) -> Self {
        let period = eviction.sweep_frames.max(1);
        let shard_count = 1 << period.trailing_zeros().min(2);
        Self {
            platform_text_system,
            eviction,
            sweep_step: period / shard_count,
            shard_count: shard_count as usize,
            frame: AtomicU32::new(0),
            state: Mutex::default(),
        }
    }

    fn shard(&self, line_hash: u64) -> usize {
        // keep the table's low bucket bits and high tag bits independent.
        ((line_hash >> 32) as usize) & (self.shard_count - 1)
    }

    fn frame(&self) -> u32 {
        self.frame.load(Ordering::Relaxed)
    }

    pub fn stats(&self) -> LineLayoutCacheStats {
        let state = self.state.lock();
        LineLayoutCacheStats {
            lines: state.shards.iter().map(|shard| shard.lines.len()).sum(),
            wrapped_lines: state.shards.iter().map(|shard| shard.wrapped.len()).sum(),
            bytes: state.bytes,
            ..state.stats
        }
    }

    pub fn clear(&self) {
        let state = &mut *self.state.lock();
        for shard in &mut state.shards {
            shard.wrapped.clear();
            shard.lines.clear();
        }
        state.sweep_cursor = 0;
        state.bytes = 0;
    }

    /// Advances the frame clock; called once per window frame. A sweep
    /// visits one shard, spreading cache maintenance across frames.
    pub fn finish_frame(&self) {
        let frame = self.frame.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        if frame % self.sweep_step == 0 {
            self.sweep(frame);
        }
    }

    fn sweep(&self, frame: u32) {
        let state = &mut *self.state.lock();
        // pressure is sampled for each shard; freeing one can restore
        // the longer idle age before the next shard is visited.
        let idle_frames = if state.bytes > self.eviction.byte_budget {
            self.eviction.sweep_frames
        } else {
            self.eviction.idle_frames
        };
        let keep = |last_used: &AtomicU32| {
            frame.wrapping_sub(last_used.load(Ordering::Relaxed)) <= idle_frames
        };
        let cursor = state.sweep_cursor;
        state.sweep_cursor = (cursor + 1) & (self.shard_count - 1);
        let shard = &mut state.shards[cursor];
        let mut removed_bytes = 0;
        // a wrapped line touches its unwrapped line, so keeping a wrapped
        // line keeps the line it holds. both use the unwrapped line's shard.
        shard.wrapped.retain(|entry| {
            let kept = keep(&entry.last_used);
            removed_bytes += if kept { 0 } else { entry.bytes };
            kept
        });
        shard.lines.retain(|entry| {
            let kept = keep(&entry.last_used);
            removed_bytes += if kept { 0 } else { entry.bytes };
            kept
        });
        state.bytes -= removed_bytes;
    }

    pub fn layout_wrapped_line(
        &self,
        text: LineText<'_>,
        font_size: Pixels,
        runs: &[FontRun],
        wrap_width: Option<Pixels>,
        max_lines: Option<usize>,
        uses: &mut LayoutUses,
    ) -> Arc<WrappedEntry> {
        let text_ref = text.text;
        let max_lines = wrap_limit(wrap_width, max_lines);
        let line_hash = line_hash(text_ref, font_size, runs, None);
        let hash = wrapped_hash(line_hash, wrap_width, max_lines);
        let frame = self.frame();
        let eq = |entry: &Arc<WrappedEntry>| {
            entry.wrap_width == wrap_width
                && entry.max_lines == max_lines
                && entry.line.matches(text_ref, font_size, runs, None)
        };
        if let Some(entry) = self.find_wrapped(line_hash, hash, eq, frame, uses) {
            return entry;
        }

        let line = self.line_entry(text, line_hash, font_size, runs, None, frame);
        self.insert_wrapped(line, hash, wrap_width, max_lines, frame, uses)
    }

    /// Wraps a line this cache shaped, without hashing its text again.
    pub fn wrap_line(
        &self,
        line: &Arc<LineEntry>,
        wrap_width: Option<Pixels>,
        max_lines: Option<usize>,
        uses: &mut LayoutUses,
    ) -> Arc<WrappedEntry> {
        debug_assert!(
            line.force_width.is_none(),
            "wrapped lines have no forced width"
        );
        let max_lines = wrap_limit(wrap_width, max_lines);
        let hash = wrapped_hash(line.hash, wrap_width, max_lines);
        let frame = self.frame();
        let eq = |entry: &Arc<WrappedEntry>| {
            entry.wrap_width == wrap_width
                && entry.max_lines == max_lines
                && entry.line.same_key(line)
        };
        if let Some(entry) = self.find_wrapped(line.hash, hash, eq, frame, uses) {
            return entry;
        }
        self.insert_wrapped(line.clone(), hash, wrap_width, max_lines, frame, uses)
    }

    fn find_wrapped(
        &self,
        line_hash: u64,
        hash: u64,
        eq: impl FnMut(&Arc<WrappedEntry>) -> bool,
        frame: u32,
        uses: &mut LayoutUses,
    ) -> Option<Arc<WrappedEntry>> {
        let state = &mut *self.state.lock();
        let entry = state.shards[self.shard(line_hash)].wrapped.find(hash, eq)?;
        state.stats.hits += 1;
        entry.touch(frame);
        uses.current.push(UsedLayout::Wrapped(entry.clone()));
        Some(entry.clone())
    }

    fn insert_wrapped(
        &self,
        line: Arc<LineEntry>,
        hash: u64,
        wrap_width: Option<Pixels>,
        max_lines: Option<usize>,
        frame: u32,
        uses: &mut LayoutUses,
    ) -> Arc<WrappedEntry> {
        let wrap_boundaries = if let Some(wrap_width) = wrap_width {
            line.wrap_boundaries(wrap_width, max_lines)
        } else {
            SmallVec::new()
        };
        let clamp_width = max_lines
            .filter(|limit| *limit == wrap_boundaries.len() + 1)
            .and(wrap_width);
        let layout = Arc::new(WrappedLineLayout {
            clamp_width,
            unwrapped_layout: line.layout.clone(),
            wrap_boundaries,
            wrap_width,
        });
        let bytes = size_of::<WrappedEntry>()
            + size_of::<WrappedLineLayout>()
            + if layout.wrap_boundaries.spilled() {
                layout.wrap_boundaries.len() * size_of::<WrapBoundary>()
            } else {
                0
            };
        let entry = Arc::new(WrappedEntry {
            hash,
            line,
            wrap_width,
            max_lines,
            layout,
            bytes,
            last_used: AtomicU32::new(frame),
        });

        let state = &mut *self.state.lock();
        state.stats.wrapped += 1;
        // another thread may have added it while the lock was released.
        let eq = |existing: &Arc<WrappedEntry>| {
            existing.wrap_width == wrap_width
                && existing.max_lines == max_lines
                && existing.line.same_key(&entry.line)
        };
        let shard = self.shard(entry.line.hash);
        let entry = match state.shards[shard].wrapped.find(hash, eq) {
            Some(existing) => existing.clone(),
            None => {
                state.bytes += entry.bytes;
                state.shards[shard]
                    .wrapped
                    .insert_unique(hash, entry.clone(), |entry| entry.hash);
                entry
            }
        };
        uses.current.push(UsedLayout::Wrapped(entry.clone()));
        entry
    }

    pub fn layout_line(
        &self,
        text: LineText<'_>,
        font_size: Pixels,
        runs: &[FontRun],
        force_width: Option<Pixels>,
        uses: &mut LayoutUses,
    ) -> Arc<LineLayout> {
        let hash = line_hash(text.text, font_size, runs, force_width);
        let entry = self.line_entry(text, hash, font_size, runs, force_width, self.frame());
        let layout = entry.layout.clone();
        uses.current.push(UsedLayout::Line(entry));
        layout
    }

    fn line_entry(
        &self,
        text: LineText<'_>,
        hash: u64,
        font_size: Pixels,
        runs: &[FontRun],
        force_width: Option<Pixels>,
        frame: u32,
    ) -> Arc<LineEntry> {
        {
            let state = &mut *self.state.lock();
            let eq =
                |entry: &Arc<LineEntry>| entry.matches(text.text, font_size, runs, force_width);
            if let Some(entry) = state.shards[self.shard(hash)].lines.find(hash, eq) {
                state.stats.hits += 1;
                entry.touch(frame);
                return entry.clone();
            }
        }

        let text = text.to_shared();
        let mut layout = self
            .platform_text_system
            .layout_line(&text, font_size, runs);

        if let Some(force_width) = force_width {
            let mut glyph_pos = 0;
            for run in layout.runs.iter_mut() {
                for glyph in run.glyphs.iter_mut() {
                    if (glyph.position.x - glyph_pos * force_width).abs() > px(1.) {
                        glyph.position.x = glyph_pos * force_width;
                    }
                    glyph_pos += 1;
                }
            }
        }

        let bytes = size_of::<LineEntry>()
            + size_of::<LineLayout>()
            + text.len()
            + layout
                .runs
                .iter()
                .map(|run| {
                    // the wrap points, if built, take a little per glyph too.
                    let glyph = size_of::<ShapedGlyph>() + WrapPoints::GLYPH_BYTES;
                    size_of::<ShapedRun>() + run.glyphs.len() * glyph
                })
                .sum::<usize>();
        let entry = Arc::new(LineEntry {
            hash,
            text,
            font_size,
            runs: SmallVec::from(runs),
            force_width,
            layout: Arc::new(layout),
            wrap_points: OnceLock::new(),
            bytes,
            last_used: AtomicU32::new(frame),
        });

        let state = &mut *self.state.lock();
        state.stats.shaped += 1;
        let eq =
            |existing: &Arc<LineEntry>| existing.matches(&entry.text, font_size, runs, force_width);
        let shard = self.shard(hash);
        if let Some(existing) = state.shards[shard].lines.find(hash, eq) {
            return existing.clone();
        }
        state.bytes += entry.bytes;
        state.shards[shard]
            .lines
            .insert_unique(hash, entry.clone(), |entry| entry.hash);
        entry
    }
}

fn line_hash(text: &str, font_size: Pixels, runs: &[FontRun], force_width: Option<Pixels>) -> u64 {
    let mut hasher = FxHasher::default();
    text.hash(&mut hasher);
    font_size.hash(&mut hasher);
    runs.hash(&mut hasher);
    force_width.hash(&mut hasher);
    hasher.finish()
}

// a line limit only matters when wrapping. text without a clamp passes
// a limit near usize::MAX that never applies; dropping it lets the lines
// of unclamped text share entries.
fn wrap_limit(wrap_width: Option<Pixels>, max_lines: Option<usize>) -> Option<usize> {
    wrap_width.and(max_lines.filter(|&n| n <= u32::MAX as usize))
}

fn wrapped_hash(line_hash: u64, wrap_width: Option<Pixels>, max_lines: Option<usize>) -> u64 {
    let mut hasher = FxHasher::default();
    hasher.write_u64(line_hash);
    wrap_width.hash(&mut hasher);
    max_lines.hash(&mut hasher);
    hasher.finish()
}

// the same allocation needs no byte compare.
fn same_str(a: &str, b: &str) -> bool {
    a.len() == b.len() && (a.as_ptr() == b.as_ptr() || a == b)
}

/// A run of text with a single font.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct FontRun {
    pub(crate) len: usize,
    pub(crate) font_id: FontId,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Hsla, NoopTextSystem, TextRun, TextSystem, WindowTextSystem, blue, font, red};

    #[test]
    fn clamped_suffix_at_the_exact_edge_has_no_visible_position() {
        let layout = WrappedLineLayout {
            unwrapped_layout: Arc::new(LineLayout {
                width: px(40.),
                len: 4,
                runs: vec![ShapedRun {
                    font_id: FontId(1),
                    glyphs: (0..4)
                        .map(|index| ShapedGlyph {
                            id: crate::GlyphId(1),
                            position: point(px(index as f32 * 10.), px(0.)),
                            index,
                            is_emoji: false,
                        })
                        .collect(),
                }],
                ..Default::default()
            }),
            wrap_width: Some(px(20.)),
            clamp_width: Some(px(20.)),
            ..Default::default()
        };
        assert!(layout.position_for_index(1, px(20.)).is_some());
        assert!(layout.position_for_index(2, px(20.)).is_none());
        assert_eq!(
            layout.index_for_position(point(px(21.), px(0.)), px(20.)),
            Err(2)
        );
    }

    const RUNS: &[FontRun] = &[FontRun {
        len: 5,
        font_id: FontId(1),
    }];

    fn cache(eviction: LineLayoutEviction) -> LineLayoutCache {
        LineLayoutCache::with_eviction(Arc::new(NoopTextSystem), eviction)
    }

    fn frames(cache: &LineLayoutCache, uses: &mut LayoutUses, n: u32) {
        for _ in 0..n {
            uses.finish_frame();
            cache.finish_frame();
        }
    }

    const QUICK: LineLayoutEviction = LineLayoutEviction {
        sweep_frames: 4,
        idle_frames: 8,
        byte_budget: usize::MAX,
    };

    #[test]
    fn lines_survive_frames_off_screen() {
        let cache = cache(LineLayoutEviction::default());
        let uses = &mut LayoutUses::default();
        let first = cache.layout_line(LineText::from("hello"), px(12.), RUNS, None, uses);
        // gone from the screen for a few sweeps, then back.
        frames(&cache, uses, 200);
        let again = cache.layout_line(LineText::from("hello"), px(12.), RUNS, None, uses);
        assert!(Arc::ptr_eq(&first, &again));
        let stats = cache.stats();
        assert_eq!((stats.shaped, stats.hits, stats.lines), (1, 1, 1));
    }

    #[test]
    fn idle_lines_are_evicted() {
        let cache = cache(QUICK);
        let uses = &mut LayoutUses::default();
        cache.layout_line(LineText::from("hello"), px(12.), RUNS, None, uses);
        cache.layout_wrapped_line(
            LineText::from("hello"),
            px(12.),
            RUNS,
            Some(px(20.)),
            None,
            uses,
        );
        frames(&cache, uses, 8);
        assert_eq!((cache.stats().lines, cache.stats().wrapped_lines), (1, 1));
        frames(&cache, uses, 8);
        let stats = cache.stats();
        assert_eq!((stats.lines, stats.wrapped_lines, stats.bytes), (0, 0, 0));
        cache.layout_line(LineText::from("hello"), px(12.), RUNS, None, uses);
        assert_eq!(cache.stats().shaped, 2);
    }

    #[test]
    fn over_budget_keeps_only_recent_lines() {
        let cache = cache(LineLayoutEviction {
            byte_budget: 0,
            idle_frames: 1000,
            ..QUICK
        });
        let uses = &mut LayoutUses::default();
        cache.layout_line(LineText::from("old"), px(12.), RUNS, None, uses);
        frames(&cache, uses, 6);
        cache.layout_line(LineText::from("new"), px(12.), RUNS, None, uses);
        // the sweep at frame 8 finds "old" unused for 8 frames.
        frames(&cache, uses, 2);
        assert_eq!(cache.stats().lines, 1);
        cache.layout_line(LineText::from("new"), px(12.), RUNS, None, uses);
        assert_eq!(cache.stats().shaped, 2);
    }

    #[test]
    fn reused_prepaint_keeps_its_lines() {
        let cache = cache(QUICK);
        let uses = &mut LayoutUses::default();
        let start = uses.index();
        cache.layout_wrapped_line(
            LineText::from("hello"),
            px(12.),
            RUNS,
            Some(px(20.)),
            None,
            uses,
        );
        let end = uses.index();
        for _ in 0..32 {
            uses.finish_frame();
            cache.finish_frame();
            uses.reuse(start.clone()..end.clone(), &cache);
        }
        // a new width shapes nothing: the wrapped line kept its line.
        cache.layout_wrapped_line(
            LineText::from("hello"),
            px(12.),
            RUNS,
            Some(px(30.)),
            None,
            uses,
        );
        assert_eq!(cache.stats().shaped, 1);
    }

    #[test]
    fn keys_hold_everything_that_shapes() {
        let cache = cache(LineLayoutEviction::default());
        let uses = &mut LayoutUses::default();
        let other_font = &[FontRun {
            len: 5,
            font_id: FontId(2),
        }];
        let split = &[
            FontRun {
                len: 2,
                font_id: FontId(1),
            },
            FontRun {
                len: 3,
                font_id: FontId(1),
            },
        ];
        cache.layout_line(LineText::from("hello"), px(12.), RUNS, None, uses);
        cache.layout_line(LineText::from("hellp"), px(12.), RUNS, None, uses);
        cache.layout_line(LineText::from("hello"), px(13.), RUNS, None, uses);
        cache.layout_line(LineText::from("hello"), px(12.), other_font, None, uses);
        cache.layout_line(LineText::from("hello"), px(12.), split, None, uses);
        cache.layout_line(LineText::from("hello"), px(12.), RUNS, Some(px(7.)), uses);
        assert_eq!((cache.stats().shaped, cache.stats().hits), (6, 0));
        let copy = String::from("hello");
        cache.layout_line(LineText::from(copy.as_str()), px(12.), RUNS, None, uses);
        assert_eq!((cache.stats().shaped, cache.stats().hits), (6, 1));

        let wrapped = |width, max_lines, uses: &mut LayoutUses| {
            cache
                .layout_wrapped_line(
                    LineText::from("hello"),
                    px(12.),
                    RUNS,
                    width,
                    max_lines,
                    uses,
                )
                .layout()
                .clone()
        };
        let narrow = wrapped(Some(px(10.)), None, uses);
        assert_eq!(narrow.wrap_boundaries.len(), 4);
        let clamped = wrapped(Some(px(10.)), Some(2), uses);
        assert_eq!(clamped.wrap_boundaries.len(), 1);
        wrapped(Some(px(20.)), None, uses);
        wrapped(None, None, uses);
        assert_eq!(cache.stats().wrapped, 4);
        // limits that cannot apply share the entry without one.
        assert!(Arc::ptr_eq(
            &narrow,
            &wrapped(Some(px(10.)), Some(usize::MAX - 3), uses)
        ));
        wrapped(None, Some(2), uses);
        assert_eq!(cache.stats().wrapped, 4);
    }

    const SHARD_RUNS: &[FontRun] = &[FontRun {
        len: 10,
        font_id: FontId(1),
    }];

    fn text_in_shard(cache: &LineLayoutCache, shard: usize) -> SharedString {
        (0..10_000)
            .map(|i| SharedString::new(format!("item {i:05}")))
            .find(|text| cache.shard(line_hash(text, px(12.), SHARD_RUNS, None)) == shard)
            .expect("a key in every active shard")
    }

    fn assert_retained_bytes(cache: &LineLayoutCache) {
        let state = cache.state.lock();
        let bytes: usize = state
            .shards
            .iter()
            .map(|shard| {
                shard.lines.iter().map(|entry| entry.bytes).sum::<usize>()
                    + shard.wrapped.iter().map(|entry| entry.bytes).sum::<usize>()
            })
            .sum();
        assert_eq!(state.bytes, bytes);
    }

    #[test]
    fn a_lines_wrap_variants_share_its_shard() {
        let cache = cache(QUICK);
        let uses = &mut LayoutUses::default();
        for shard in 0..cache.shard_count {
            let text = text_in_shard(&cache, shard);
            for width in [px(20.), px(40.)] {
                cache.layout_wrapped_line(
                    LineText::from(&text),
                    px(12.),
                    SHARD_RUNS,
                    Some(width),
                    None,
                    uses,
                );
            }
            let state = cache.state.lock();
            assert_eq!(state.shards[shard].lines.len(), 1);
            assert_eq!(state.shards[shard].wrapped.len(), 2);
        }
        assert_eq!(cache.stats().shaped, cache.shard_count as u64);
        assert_retained_bytes(&cache);
    }

    #[test]
    fn sweep_cursor_visits_all_shards_across_frame_wrap() {
        for period in [0u32, 1, 2, 3, 4, 6, 12, 64, 96] {
            let normalized = period.max(1);
            let cache = cache(LineLayoutEviction {
                sweep_frames: period,
                idle_frames: normalized * 2,
                byte_budget: usize::MAX,
            });
            let start_frame = u32::MAX - normalized - 4;
            cache.frame.store(start_frame, Ordering::Relaxed);
            let texts: Vec<_> = (0..cache.shard_count)
                .map(|shard| text_in_shard(&cache, shard))
                .collect();
            let uses = &mut LayoutUses::default();
            let mut visits = vec![None; cache.shard_count];
            for tick in 0..normalized * 4 + 32 {
                for text in &texts {
                    cache.layout_wrapped_line(
                        LineText::from(text),
                        px(12.),
                        SHARD_RUNS,
                        Some(px(30.)),
                        None,
                        uses,
                    );
                }
                uses.finish_frame();
                let cursor = cache.state.lock().sweep_cursor;
                let scheduled = cache.frame().wrapping_add(1) % cache.sweep_step == 0;
                cache.finish_frame();
                if scheduled {
                    if let Some(previous) = visits[cursor].replace(tick) {
                        assert!(tick - previous <= normalized, "period {period}");
                    }
                    assert_eq!(
                        cache.state.lock().sweep_cursor,
                        (cursor + 1) & (cache.shard_count - 1),
                    );
                }
                assert_eq!(cache.stats().lines, cache.shard_count);
                assert_eq!(cache.stats().wrapped_lines, cache.shard_count);
                assert_retained_bytes(&cache);
            }
            assert!(cache.frame() < start_frame);
            assert!(visits.iter().all(Option::is_some));
            assert_eq!(cache.stats().shaped, cache.shard_count as u64);
            frames(&cache, uses, normalized * 3 + 8);
            assert_eq!(cache.stats().lines, 0);
            assert_eq!(cache.stats().wrapped_lines, 0);
            assert_eq!(cache.stats().bytes, 0);
        }
    }

    #[test]
    fn each_shard_observes_current_byte_pressure() {
        let mut cache = cache(LineLayoutEviction {
            idle_frames: 1000,
            ..QUICK
        });
        let uses = &mut LayoutUses::default();
        for shard in 0..2 {
            let text = text_in_shard(&cache, shard);
            cache.layout_wrapped_line(
                LineText::from(&text),
                px(12.),
                SHARD_RUNS,
                Some(px(30.)),
                None,
                uses,
            );
        }
        cache.eviction.byte_budget = cache.stats().bytes - 1;
        cache.frame.store(100, Ordering::Relaxed);
        cache.finish_frame();
        assert_eq!(cache.stats().lines, 1);
        assert_retained_bytes(&cache);
        assert!(cache.stats().bytes <= cache.eviction.byte_budget);
        // the next shard uses the longer age after pressure was relieved.
        cache.finish_frame();
        assert_eq!(cache.stats().lines, 1);
        assert_eq!(cache.stats().wrapped_lines, 1);
        assert_retained_bytes(&cache);
    }

    #[test]
    fn clear_drops_every_shard_and_restarts_accounting() {
        let cache = cache(QUICK);
        let uses = &mut LayoutUses::default();
        let text = text_in_shard(&cache, 0);
        let first =
            cache.layout_wrapped_line(LineText::from(&text), px(12.), SHARD_RUNS, None, None, uses);
        for shard in 1..cache.shard_count {
            cache.layout_wrapped_line(
                LineText::from(&text_in_shard(&cache, shard)),
                px(12.),
                SHARD_RUNS,
                None,
                None,
                uses,
            );
        }
        cache.clear();
        assert_eq!(cache.stats().lines, 0);
        assert_eq!(cache.stats().wrapped_lines, 0);
        assert_eq!(cache.stats().bytes, 0);
        let again =
            cache.layout_wrapped_line(LineText::from(&text), px(12.), SHARD_RUNS, None, None, uses);
        assert!(!Arc::ptr_eq(&first, &again));
        assert_eq!(first.line.text(), again.line.text());
        assert_retained_bytes(&cache);
    }

    #[test]
    fn concurrent_duplicates_admit_one_line_and_wrap() {
        let cache = cache(QUICK);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                let cache = &cache;
                scope.spawn(move || {
                    let uses = &mut LayoutUses::default();
                    for _ in 0..16 {
                        cache.layout_wrapped_line(
                            LineText::from("hello"),
                            px(12.),
                            RUNS,
                            Some(px(20.)),
                            None,
                            uses,
                        );
                    }
                });
            }
        });
        assert_eq!(cache.stats().lines, 1);
        assert_eq!(cache.stats().wrapped_lines, 1);
        assert_retained_bytes(&cache);
    }

    #[test]
    fn windows_share_lines() {
        let text_system = Arc::new(TextSystem::new(Arc::new(NoopTextSystem)));
        let windows = [
            WindowTextSystem::new(text_system.clone()),
            WindowTextSystem::new(text_system.clone()),
        ];
        let run = TextRun {
            len: 11,
            font: font("Helvetica"),
            color: Default::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        for window in &windows {
            let lines = window
                .shape_text("hello\nworld".into(), px(12.), &[run.clone()], None, None)
                .unwrap();
            assert_eq!(lines.len(), 2);
            window.finish_frame();
        }
        let stats = text_system.line_layout_cache_stats();
        assert_eq!((stats.shaped, stats.wrapped, stats.hits), (2, 2, 2));
    }

    #[test]
    fn runs_carry_across_lines() {
        let window = WindowTextSystem::new(Arc::new(TextSystem::new(Arc::new(NoopTextSystem))));
        let run = |len, color| TextRun {
            len,
            font: font("Helvetica"),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = [
            run(0, blue()),
            run(3, red()),
            run(2, blue()),
            run(2, red()),
            run(2, blue()),
        ];
        let text: SharedString = "ab\ncd\n\nef".into();
        for _ in 0..2 {
            let lines = window
                .shape_text(text.clone(), px(12.), &runs, None, None)
                .unwrap();
            let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
            assert_eq!(texts, ["ab", "cd", "", "ef"]);
            let decorations: Vec<Vec<(u32, Hsla)>> = lines
                .iter()
                .map(|line| {
                    let runs = line.decoration_runs.iter();
                    runs.map(|run| (run.len, run.color)).collect()
                })
                .collect();
            let expected: [&[(u32, Hsla)]; 4] =
                [&[(2, red())], &[(2, blue())], &[], &[(2, blue())]];
            assert_eq!(decorations, expected);
            window.finish_frame();
        }
        let stats = window.line_layout_cache_stats();
        assert_eq!((stats.shaped, stats.hits), (4, 4));
    }
}
