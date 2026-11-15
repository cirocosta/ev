//! The glyph atlas: glyphs and small images rasterize into shared CPU
//! pages. Instances name a slot, never coordinates, so the atlas may grow
//! or repack without rebuilding a chunk; a renderer resolves slots through
//! the slot table that [`Atlas::take_updates`] keeps it informed of.
//!
//! Limits: at most `max_pages` pages per kind (mask and color), 16 unless
//! the atlas is built with [`Atlas::with_page_limit`] (the Metal renderer
//! binds 16). The memory that bounds is `max_pages * page_size^2` bytes of
//! masks plus four times that of colors: 64 MiB and 256 MiB at the defaults
//! (16 pages of 2048 pixels), on the CPU, and the same again in a renderer's
//! textures. A bitmap larger than a page gets an empty slot (it draws
//! nothing) rather than failing.
//!
//! Epochs: when a bitmap fits a page but no page of its kind has room and
//! the kind is at its limit, the atlas starts a new epoch: it drops every
//! page and the key map and bumps [`Atlas::epoch`]. The invariant:
//!
//! 1. Slot ids never repeat in the life of an atlas. Epoch `n` hands out
//!    the ids from its base (the number of slots made before it) up, and
//!    the entry table a renderer keeps covers only `base..base + count`.
//! 2. So a slot id below the current base is stale: it names a bitmap that
//!    no longer exists, and a renderer must draw nothing for it. An id at
//!    or above `base + count` was made after the last `take_updates` and
//!    draws nothing either. [`Atlas::entry`] answers both with an empty
//!    entry, never with another glyph's.
//! 3. [`Atlas::epoch`] only grows, and changes after the key map and pages
//!    were dropped. A chunk records the epoch it read before it asked for
//!    its first slot (`ChunkBuilder::use_atlas`), so any bump during or
//!    after its build makes `chunk.atlas_epoch() != atlas.epoch()`: the
//!    chunk is stale, its glyphs draw nothing, and its owner rebuilds it.
//!    A stale chunk is never mistaken for a fresh one, and a fresh one only
//!    holds slots of the current epoch.
//! 4. [`Atlas::take_updates`] sets `reset` when the epoch changed since its
//!    last call: the renderer drops its pages and entry table (frames in
//!    flight keep reading their own), then applies the updates, which hold
//!    every page and entry of the new epoch.
//!
//! Images from [`Atlas::image`] are slots too, and go stale the same way:
//! call `ChunkBuilder::use_atlas` before packing them. A working set of
//! glyphs larger than the atlas makes chunks go stale as fast as they are
//! built; size the limit for the largest screen's glyph set.
//!
//! Locking, so that nothing waits behind a rasterization:
//!
//! - the key map is split in 16 shards, each a read-mostly lock padded to
//!   128 bytes so that shards never share a cache line. A hit takes
//!   one shard's read lock for a lookup and nothing else.
//! - a miss inserts an empty once-cell under the shard's write lock, drops
//!   the lock, and rasterizes inside the cell. Threads that ask for the same
//!   key meanwhile wait on that cell (they need its result, and hold no
//!   lock); threads that ask for other keys, and `take_updates`, never see
//!   it, so one rasterization happens per key.
//! - packing and copying into a page happen under one `core` mutex, after
//!   the rasterizer has finished. That section copies one bitmap, so
//!   `take_updates` and `entry` wait at most for that.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;

use crate::text::FontId;

/// The default page edge, in pixels.
pub const DEFAULT_PAGE_SIZE: u16 = 2048;

/// The default most pages per kind (mask, color).
pub const DEFAULT_MAX_PAGES: u16 = 16;

const SHARDS: usize = 16;
/// Empty pixels kept between bitmaps so filtering never bleeds a neighbor.
const GAP: u32 = 1;
const MASK: u16 = 0;
const COLOR: u16 = 1;

/// A stable name for an atlas bitmap. Instances store it plus one, so zero
/// means a plain rectangle.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct GlyphSlot(pub u32);

/// Where a slot's bitmap lives.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
#[repr(C)]
pub struct SlotEntry {
    pub page: u16,
    /// 0 mask (A8), 1 color (RGBA8).
    pub kind: u16,
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    /// Offset from the glyph origin to the bitmap's left edge, in device
    /// pixels.
    pub left: i16,
    /// Offset from the baseline up to the bitmap's top edge, in device
    /// pixels (positive is above the baseline).
    pub top: i16,
}

/// What identifies a rasterized glyph.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct GlyphKey {
    pub font: FontId,
    pub glyph: u32,
    /// Device pixels times four.
    pub size_q: u16,
    /// The x offset of the pen in quarter pixels, 0..4.
    pub subpixel: u8,
}

/// A rasterizer's output, in a buffer the atlas reuses between calls.
#[derive(Clone, Debug, Default)]
pub struct Bitmap {
    pub width: u16,
    pub height: u16,
    pub left: i16,
    pub top: i16,
    /// True for RGBA8 pixels (emoji); false for A8 coverage.
    pub color: bool,
    /// `width * height` rows of pixels, tightly packed.
    pub data: Vec<u8>,
}

impl Bitmap {
    fn reset(&mut self) {
        self.width = 0;
        self.height = 0;
        self.left = 0;
        self.top = 0;
        self.color = false;
        self.data.clear();
    }

    fn is_complete(&self) -> bool {
        let bpp = if self.color { 4 } else { 1 };
        self.data.len() >= usize::from(self.width) * usize::from(self.height) * bpp
    }
}

/// A page a renderer must create.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct NewPage {
    pub page: u16,
    pub kind: u16,
    /// The edge in pixels; pages are square.
    pub size: u16,
}

/// A region of a page to upload; its pixels are in `AtlasUpdates::bytes`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    pub page: u16,
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    /// Where the rows start in `AtlasUpdates::bytes`, tightly packed.
    pub offset: usize,
}

/// Everything a renderer must apply since the last [`Atlas::take_updates`].
/// Keep one and pass it again: its buffers are reused.
#[derive(Clone, Debug, Default)]
pub struct AtlasUpdates {
    pub new_pages: Vec<NewPage>,
    pub rects: Vec<DirtyRect>,
    pub bytes: Vec<u8>,
    /// Slot-table entries that were added.
    pub entries: Vec<(GlyphSlot, SlotEntry)>,
    /// True when the epoch changed since the last call: drop every page and
    /// entry first. `new_pages` and `entries` then hold all of the new
    /// epoch's.
    pub reset: bool,
    /// The atlas epoch these updates bring a renderer to.
    pub epoch: u64,
    /// The first slot id of that epoch: the entry table starts there.
    pub slot_base: u32,
    /// How long the last `take_updates` waited for the atlas lock, for
    /// reports.
    pub lock_wait: Duration,
}

impl AtlasUpdates {
    fn clear(&mut self) {
        self.new_pages.clear();
        self.rects.clear();
        self.bytes.clear();
        self.entries.clear();
        self.reset = false;
    }

    /// True when there is nothing to apply.
    pub fn is_empty(&self) -> bool {
        self.new_pages.is_empty() && self.rects.is_empty() && self.entries.is_empty() && !self.reset
    }
}

/// Counters for tests and reports.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct AtlasStats {
    pub pages: u32,
    pub slots: u32,
    /// Bitmaps rasterized (cache misses).
    pub misses: u64,
    pub page_bytes: u64,
    /// See [`Atlas::epoch`].
    pub epoch: u64,
}

#[derive(Copy, Clone)]
struct Resolved {
    slot: GlyphSlot,
    entry: SlotEntry,
}

/// One shard of the key map, padded to 128 bytes (a cache line pair on
/// Apple silicon) so that threads hitting different shards do not
/// contend on a shared line.
#[repr(align(128))]
struct Shard(RwLock<FxHashMap<GlyphKey, Arc<OnceLock<Resolved>>>>);

struct Shelf {
    y: u32,
    h: u32,
    /// The next free x.
    x: u32,
}

struct Page {
    kind: u16,
    pixels: Vec<u8>,
    shelves: Vec<Shelf>,
    next_y: u32,
}

#[derive(Default)]
struct Core {
    pages: Vec<Page>,
    /// The entries of the current epoch: slot id `base + i` is `entries[i]`.
    entries: Vec<SlotEntry>,
    /// The first slot id of the current epoch.
    base: u32,
    epoch: u64,
    dirty: Vec<DirtyRect>,
    reported_pages: usize,
    reported_entries: usize,
    reported_epoch: u64,
}

struct Inner {
    page_size: u16,
    max_pages: u16,
    /// A copy of `Core::epoch` that is readable without its lock. It is
    /// stored last when an epoch starts, after the key map and pages were
    /// dropped.
    epoch: AtomicU64,
    shards: [Shard; SHARDS],
    core: Mutex<Core>,
    pool: Mutex<Vec<Bitmap>>,
    misses: AtomicU64,
}

/// A shared glyph cache. Cloning shares it.
#[derive(Clone)]
pub struct Atlas {
    inner: Arc<Inner>,
}

impl Default for Atlas {
    fn default() -> Self {
        Self::new(DEFAULT_PAGE_SIZE)
    }
}

#[allow(clippy::cast_possible_truncation)] // the shard index is four bits
fn shard_of(key: &GlyphKey) -> usize {
    let mixed = key.glyph
        ^ (u32::from(key.font.0) << 20)
        ^ (u32::from(key.size_q) << 4)
        ^ u32::from(key.subpixel);
    (mixed.wrapping_mul(0x9E37_79B1) >> 28) as usize
}

#[allow(clippy::cast_possible_truncation)] // a page id is bounded when pages open
fn page_id(i: usize) -> u16 {
    i as u16
}

#[allow(clippy::cast_possible_truncation)] // slot ids are bounded by memory long before 2^32
fn slot_id(i: usize) -> GlyphSlot {
    GlyphSlot(i as u32)
}

/// The id that new slots get once 2^32 have been made: no entry, so it
/// draws nothing.
const EXHAUSTED: GlyphSlot = GlyphSlot(u32::MAX - 1);

fn bytes_per_pixel(kind: u16) -> usize {
    if kind == COLOR { 4 } else { 1 }
}

impl Atlas {
    /// An atlas whose pages are `page_size` pixels square, with at most
    /// [`DEFAULT_MAX_PAGES`] pages per kind.
    pub fn new(page_size: u16) -> Self {
        Self::with_page_limit(page_size, DEFAULT_MAX_PAGES)
    }

    /// An atlas with at most `max_pages` pages of `page_size` pixels per
    /// kind (mask, color). When one is needed beyond that, a new epoch
    /// starts (see the module docs). Panics when `max_pages` is zero.
    pub fn with_page_limit(page_size: u16, max_pages: u16) -> Self {
        assert!(
            (1..=16384).contains(&max_pages),
            "an atlas holds 1 to 16384 pages per kind, not {max_pages}"
        );
        Self {
            inner: Arc::new(Inner {
                page_size,
                max_pages,
                epoch: AtomicU64::new(0),
                shards: std::array::from_fn(|_| Shard(RwLock::new(FxHashMap::default()))),
                core: Mutex::new(Core::default()),
                pool: Mutex::new(Vec::new()),
                misses: AtomicU64::new(0),
            }),
        }
    }

    /// The current epoch: 0 at first, and one more each time the atlas
    /// ran out of pages and started over. Slots from an earlier epoch draw
    /// nothing; see the module docs.
    pub fn epoch(&self) -> u64 {
        self.inner.epoch.load(Ordering::Acquire)
    }

    /// Pages per kind, at most.
    pub fn page_limit(&self) -> u16 {
        self.inner.max_pages
    }

    /// The pages' edge in pixels.
    pub fn page_size(&self) -> u16 {
        self.inner.page_size
    }

    /// The slot for `key`. On a miss `rasterize` runs once, outside every
    /// lock, on the thread that got there first.
    pub fn glyph(&self, key: GlyphKey, rasterize: &mut dyn FnMut(&mut Bitmap)) -> GlyphSlot {
        self.glyph_entry(key, rasterize).0
    }

    /// Like [`Atlas::glyph`], and also returns the slot's entry from the
    /// same lookup, so a chunk builder pays one shard lock per glyph and
    /// not a second one on the slot table.
    pub fn glyph_entry(
        &self,
        key: GlyphKey,
        rasterize: &mut dyn FnMut(&mut Bitmap),
    ) -> (GlyphSlot, SlotEntry) {
        let shard = &self.inner.shards[shard_of(&key)];
        let pending = {
            let map = shard.0.read();
            match map.get(&key) {
                Some(cell) => match cell.get() {
                    Some(r) => return (r.slot, r.entry),
                    None => Some(Arc::clone(cell)),
                },
                None => None,
            }
        };
        let cell = pending.unwrap_or_else(|| {
            let mut map = shard.0.write();
            Arc::clone(map.entry(key).or_default())
        });
        let r = cell.get_or_init(|| self.inner.produce(rasterize));
        (r.slot, r.entry)
    }

    /// Packs an RGBA8 image (an icon) and returns its slot. A buffer shorter
    /// than `width * height * 4`, or an image larger than a page, gets an
    /// empty slot.
    pub fn image(&self, width: u16, height: u16, rgba: &[u8]) -> GlyphSlot {
        let complete = rgba.len() >= usize::from(width) * usize::from(height) * 4;
        debug_assert!(complete, "image buffer is shorter than its size");
        let mut core = self.inner.core.lock();
        let entry = if complete {
            let bitmap = Placed {
                kind: COLOR,
                w: width,
                h: height,
                left: 0,
                top: 0,
                data: rgba,
            };
            self.inner.place(&mut core, &bitmap)
        } else {
            SlotEntry {
                kind: COLOR,
                ..SlotEntry::default()
            }
        };
        core.push_entry(entry)
    }

    /// Moves what a renderer must upload into `out` (clearing it first).
    /// Holds the core lock only while copying the dirty bytes, never during
    /// a rasterization, so a frame can call it on the UI thread.
    pub fn take_updates(&self, out: &mut AtlasUpdates) {
        out.clear();
        let waiting = Instant::now();
        let mut core = self.inner.core.lock();
        out.lock_wait = waiting.elapsed();
        let size = self.inner.page_size;
        if core.reported_epoch != core.epoch {
            out.reset = true;
            core.reported_epoch = core.epoch;
        }
        out.epoch = core.epoch;
        out.slot_base = core.base;
        for (i, page) in core.pages.iter().enumerate().skip(core.reported_pages) {
            out.new_pages.push(NewPage {
                page: page_id(i),
                kind: page.kind,
                size,
            });
        }
        core.reported_pages = core.pages.len();
        let edge = usize::from(size);
        for rect in &core.dirty {
            let page = &core.pages[usize::from(rect.page)];
            let bpp = bytes_per_pixel(page.kind);
            let row = usize::from(rect.w) * bpp;
            out.rects.push(DirtyRect {
                offset: out.bytes.len(),
                ..*rect
            });
            for y in 0..usize::from(rect.h) {
                let start = ((usize::from(rect.y) + y) * edge + usize::from(rect.x)) * bpp;
                out.bytes
                    .extend_from_slice(&page.pixels[start..start + row]);
            }
        }
        core.dirty.clear();
        for (i, entry) in core.entries.iter().enumerate().skip(core.reported_entries) {
            out.entries.push((slot_id(core.base as usize + i), *entry));
        }
        core.reported_entries = core.entries.len();
    }

    /// The slot table entry for `slot`; a default (empty) entry when the
    /// slot is unknown or from an earlier epoch.
    pub fn entry(&self, slot: GlyphSlot) -> SlotEntry {
        let core = self.inner.core.lock();
        slot.0
            .checked_sub(core.base)
            .and_then(|i| core.entries.get(i as usize))
            .copied()
            .unwrap_or_default()
    }

    pub fn stats(&self) -> AtlasStats {
        let core = self.inner.core.lock();
        AtlasStats {
            pages: u32::try_from(core.pages.len()).unwrap_or(u32::MAX),
            slots: u32::try_from(core.entries.len()).unwrap_or(u32::MAX),
            misses: self.inner.misses.load(Ordering::Relaxed),
            page_bytes: core.pages.iter().map(|p| p.pixels.len() as u64).sum(),
            epoch: core.epoch,
        }
    }
}

/// A bitmap on its way into a page.
struct Placed<'a> {
    kind: u16,
    w: u16,
    h: u16,
    left: i16,
    top: i16,
    data: &'a [u8],
}

impl Inner {
    /// Rasterizes into a pooled buffer, then packs it.
    fn produce(&self, rasterize: &mut dyn FnMut(&mut Bitmap)) -> Resolved {
        let mut bitmap = self.pool.lock().pop().unwrap_or_default();
        bitmap.reset();
        rasterize(&mut bitmap);
        self.misses.fetch_add(1, Ordering::Relaxed);
        debug_assert!(bitmap.is_complete(), "rasterizer left too few pixels");
        let kind = if bitmap.color { COLOR } else { MASK };
        let mut core = self.core.lock();
        let entry = if bitmap.is_complete() {
            self.place(
                &mut core,
                &Placed {
                    kind,
                    w: bitmap.width,
                    h: bitmap.height,
                    left: bitmap.left,
                    top: bitmap.top,
                    data: &bitmap.data,
                },
            )
        } else {
            SlotEntry {
                kind,
                ..SlotEntry::default()
            }
        };
        let slot = core.push_entry(entry);
        drop(core);
        self.pool.lock().push(bitmap);
        Resolved { slot, entry }
    }
}

impl Inner {
    /// Places a bitmap; when its kind has no room and is at its page
    /// limit, starts a new epoch first. The caller holds the core lock.
    fn place(&self, core: &mut Core, bitmap: &Placed) -> SlotEntry {
        if let Some(entry) = core.place(self.page_size, self.max_pages, bitmap) {
            return entry;
        }
        self.new_epoch(core);
        // an empty page takes any bitmap that fits one
        core.place(self.page_size, self.max_pages, bitmap)
            .unwrap_or_default()
    }

    /// Drops every page, entry and key. Order matters to readers without
    /// the core lock: the key map goes first and the epoch last, so a
    /// reader that sees the new epoch finds no key of the old one, and a
    /// reader that still sees the old one is stale by the time it is done.
    fn new_epoch(&self, core: &mut Core) {
        for shard in &self.shards {
            shard.0.write().clear();
        }
        core.base = core
            .base
            .saturating_add(u32::try_from(core.entries.len()).unwrap_or(u32::MAX));
        core.entries.clear();
        core.pages.clear();
        core.dirty.clear();
        core.reported_pages = 0;
        core.reported_entries = 0;
        core.epoch += 1;
        self.epoch.store(core.epoch, Ordering::Release);
    }
}

impl Core {
    fn push_entry(&mut self, entry: SlotEntry) -> GlyphSlot {
        let id = u32::try_from(self.entries.len())
            .ok()
            .and_then(|n| self.base.checked_add(n))
            .filter(|id| *id < EXHAUSTED.0);
        let Some(id) = id else {
            return EXHAUSTED;
        };
        self.entries.push(entry);
        GlyphSlot(id)
    }

    /// Packs and copies a bitmap. An empty or oversized one gets a
    /// zero-size entry and no space. `None` means the bitmap fits a page
    /// but its kind is at the page limit and full.
    fn place(&mut self, page_size: u16, max_pages: u16, bitmap: &Placed) -> Option<SlotEntry> {
        let (w, h) = (bitmap.w, bitmap.h);
        let mut entry = SlotEntry {
            kind: bitmap.kind,
            left: bitmap.left,
            top: bitmap.top,
            ..SlotEntry::default()
        };
        if w == 0 || h == 0 || w > page_size || h > page_size {
            // nothing to draw, or too big for any page: the slot stays valid
            return Some(entry);
        }
        let (page, x, y) = self.pack(
            page_size,
            max_pages,
            bitmap.kind,
            u32::from(w),
            u32::from(h),
        )?;
        let bpp = bytes_per_pixel(bitmap.kind);
        let edge = usize::from(page_size);
        let row = usize::from(w) * bpp;
        let pixels = &mut self.pages[usize::from(page)].pixels;
        for r in 0..usize::from(h) {
            let dst = ((usize::from(y) + r) * edge + usize::from(x)) * bpp;
            pixels[dst..dst + row].copy_from_slice(&bitmap.data[r * row..(r + 1) * row]);
        }
        entry.page = page;
        entry.x = x;
        entry.y = y;
        entry.w = w;
        entry.h = h;
        self.mark_dirty(DirtyRect {
            page,
            x,
            y,
            w,
            h,
            offset: 0,
        });
        Some(entry)
    }

    /// Neighbors on one shelf merge into a single upload.
    fn mark_dirty(&mut self, rect: DirtyRect) {
        if let Some(last) = self.dirty.last_mut() {
            let end = u32::from(last.x) + u32::from(last.w);
            if last.page == rect.page
                && last.y == rect.y
                && end <= u32::from(rect.x)
                && end + GAP >= u32::from(rect.x)
            {
                last.w = rect.x + rect.w - last.x;
                last.h = last.h.max(rect.h);
                return;
            }
        }
        self.dirty.push(rect);
    }

    /// Shelf packing: best-fit among the open shelves of pages of `kind`,
    /// else a new shelf, else a new page unless the kind has `max_pages`.
    /// The bitmap must fit a page.
    #[allow(clippy::cast_possible_truncation)] // coordinates stay below the page size
    fn pack(
        &mut self,
        page_size: u16,
        max_pages: u16,
        kind: u16,
        w: u32,
        h: u32,
    ) -> Option<(u16, u16, u16)> {
        let edge = u32::from(page_size);
        let mut best: Option<(usize, usize)> = None;
        let mut best_h = u32::MAX;
        for (pi, page) in self
            .pages
            .iter()
            .enumerate()
            .filter(|(_, p)| p.kind == kind)
        {
            for (si, shelf) in page.shelves.iter().enumerate() {
                if shelf.h >= h && shelf.x + w <= edge && shelf.h < best_h {
                    best = Some((pi, si));
                    best_h = shelf.h;
                }
            }
        }
        if let Some((pi, si)) = best {
            let target = &mut self.pages[pi].shelves[si];
            let (x, y) = (target.x, target.y);
            target.x += w + GAP;
            return Some((page_id(pi), x as u16, y as u16));
        }
        for (pi, page) in self
            .pages
            .iter_mut()
            .enumerate()
            .filter(|(_, p)| p.kind == kind)
        {
            if let Some(y) = page.open_shelf(edge, w, h) {
                return Some((page_id(pi), 0, y as u16));
            }
        }
        if self.pages.iter().filter(|p| p.kind == kind).count() >= usize::from(max_pages) {
            return None;
        }
        let mut page = Page {
            kind,
            pixels: vec![0; (edge * edge) as usize * bytes_per_pixel(kind)],
            shelves: Vec::new(),
            next_y: 0,
        };
        let y = page.open_shelf(edge, w, h)?;
        self.pages.push(page);
        Some((page_id(self.pages.len() - 1), 0, y as u16))
    }
}

impl Page {
    /// Starts a shelf for a `w` by `h` bitmap at x = 0 and returns its y.
    /// Shelves are a little taller than the first bitmap so that similar
    /// glyphs share them.
    fn open_shelf(&mut self, edge: u32, w: u32, h: u32) -> Option<u32> {
        let shelf_h = (h + 3).min(edge.saturating_sub(self.next_y)).max(h);
        if self.next_y + shelf_h > edge {
            return None;
        }
        let y = self.next_y;
        self.next_y += shelf_h + GAP;
        self.shelves.push(Shelf {
            y,
            h: shelf_h,
            x: w + GAP,
        });
        Some(y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(glyph: u32) -> GlyphKey {
        GlyphKey {
            font: FontId(1),
            glyph,
            size_q: 40,
            subpixel: 0,
        }
    }

    fn boxed(w: u16, h: u16) -> impl FnMut(&mut Bitmap) {
        move |b| {
            b.width = w;
            b.height = h;
            b.left = 1;
            b.top = i16::try_from(h).unwrap_or(0);
            b.data.resize(usize::from(w) * usize::from(h), 255);
        }
    }

    #[test]
    fn shards_do_not_share_cache_lines() {
        assert_eq!(align_of::<Shard>(), 128);
        assert_eq!(size_of::<Shard>() % 128, 0);
        let atlas = Atlas::new(64);
        let at = |i: usize| &raw const atlas.inner.shards[i] as usize;
        assert!(at(1) - at(0) >= 128);
    }

    #[test]
    fn hit_returns_the_same_slot_and_entry() {
        let atlas = Atlas::new(64);
        let (s1, e1) = atlas.glyph_entry(key(1), &mut boxed(5, 7));
        let (s2, e2) = atlas.glyph_entry(key(1), &mut |_| panic!("hit must not rasterize"));
        assert_eq!((s1, e1), (s2, e2));
        assert_eq!(atlas.entry(s1), e1);
        assert_eq!((e1.w, e1.h, e1.left, e1.top), (5, 7, 1, 7));
    }

    #[test]
    fn empty_bitmap_is_a_valid_zero_slot() {
        let atlas = Atlas::new(64);
        let slot = atlas.glyph(key(32), &mut |_| {});
        let entry = atlas.entry(slot);
        assert_eq!((entry.w, entry.h), (0, 0));
        assert_eq!(atlas.stats().pages, 0);
    }

    #[test]
    fn image_goes_to_a_color_page() {
        let atlas = Atlas::new(64);
        let slot = atlas.image(2, 2, &[7; 16]);
        let entry = atlas.entry(slot);
        assert_eq!((entry.kind, entry.w, entry.h), (1, 2, 2));
        let mut up = AtlasUpdates::default();
        atlas.take_updates(&mut up);
        assert_eq!(up.bytes, vec![7; 16]);
    }

    #[test]
    fn oversized_bitmap_gets_an_empty_slot() {
        let atlas = Atlas::new(8);
        let slot = atlas.glyph(key(1), &mut boxed(9, 2));
        assert_eq!(atlas.entry(slot).w, 0);
    }
}
