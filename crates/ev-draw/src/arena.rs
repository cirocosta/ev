//! The instance arena: retained chunks keep their instances in blocks that
//! a GPU backend can back with GPU-visible memory, so prepare threads write
//! straight to where the GPU reads and the UI thread never touches them.
//!
//! Ranges are freed late: a GPU may still read a range in frames that were
//! submitted before its chunk was dropped, so [`Arena::release`] only queues
//! the range, and [`Arena::collect`] frees it once the renderer reports
//! those frames complete.
//!
//! Serials: [`Arena::begin_frame`] counts frames submitted (the first call
//! returns 1). A release after `n` frames were begun is tagged `n + 1`: the
//! frame being assembled may already name the range, and it becomes frame
//! `n + 1`. So `collect(done)` frees every range tagged `done` or less, and
//! a range is never freed while the frame that may read it is in flight.
//!
//! Locking: one mutex guards the allocator state (free list, pending list,
//! counters) and is held only to allocate or free ranges; copying data into
//! a block happens after it is released, under the block's own
//! synchronization. Adding a block briefly takes the block list's write
//! lock; writers hold its read lock while they copy.
//!
//! Limits: a block holds at most `block_capacity` instances, an upload
//! larger than that panics, there are at most 65536 blocks, and blocks times
//! capacity stays within [`MAX_INSTANCES`], so a renderer may address
//! instances across blocks with 31 bits. Opening a block past that panics.

use std::sync::Arc;

use parking_lot::{Mutex, RwLock};

use crate::instance::Instance;

/// The most instances an arena addresses across all its blocks: 2^31.
pub const MAX_INSTANCES: u64 = 1 << 31;

/// Instances per block unless the caller picks another.
pub const DEFAULT_BLOCK_CAPACITY: u32 = 1 << 16;

/// A fixed-capacity run of instance memory.
pub trait Block: Send + Sync {
    fn capacity(&self) -> u32;
    /// Copies `data` to instance index `at`. The arena guarantees `at +
    /// data.len() <= capacity` and that no two writes overlap.
    fn write(&self, at: u32, data: &[Instance]);
}

/// Where an arena gets its blocks, so a GPU backend can supply
/// GPU-visible ones.
pub trait Blocks: Send + Sync {
    /// Creates block number `id` (blocks are numbered from 0 in the order
    /// the arena opens them) with room for `capacity` instances. A provider
    /// that keeps its own list indexes it by `id`.
    fn new_block(&self, id: u16, capacity: u32) -> Box<dyn Block>;
}

struct HeapBlock {
    data: Mutex<Vec<Instance>>,
}

struct HeapHandle(Arc<HeapBlock>);

impl Block for HeapHandle {
    fn capacity(&self) -> u32 {
        u32::try_from(self.0.data.lock().len()).unwrap_or(u32::MAX)
    }

    fn write(&self, at: u32, data: &[Instance]) {
        let at = at as usize;
        self.0.data.lock()[at..at + data.len()].copy_from_slice(data);
    }
}

/// Blocks in ordinary memory, for headless use and tests. It keeps its
/// own handle on every block so that tests and the null renderer can read
/// instances back.
#[derive(Default)]
pub struct HeapBlocks {
    blocks: RwLock<Vec<Arc<HeapBlock>>>,
}

impl HeapBlocks {
    pub fn new() -> Self {
        Self::default()
    }

    /// The instance at `at` in `block`, or `None` out of bounds.
    pub fn get(&self, block: u16, at: u32) -> Option<Instance> {
        let block = Arc::clone(self.blocks.read().get(usize::from(block))?);
        block.data.lock().get(at as usize).copied()
    }

    /// A copy of the instances in `range`; empty when it is out of bounds.
    pub fn read(&self, range: Range) -> Vec<Instance> {
        let Some(block) = self.blocks.read().get(usize::from(range.block)).cloned() else {
            return Vec::new();
        };
        let data = block.data.lock();
        let (start, end) = (range.start as usize, (range.start + range.len) as usize);
        data.get(start..end).map(<[_]>::to_vec).unwrap_or_default()
    }
}

impl Blocks for HeapBlocks {
    fn new_block(&self, id: u16, capacity: u32) -> Box<dyn Block> {
        let block = Arc::new(HeapBlock {
            data: Mutex::new(vec![Instance::default(); capacity as usize]),
        });
        let mut blocks = self.blocks.write();
        assert_eq!(blocks.len(), usize::from(id), "blocks open in order");
        blocks.push(Arc::clone(&block));
        Box::new(HeapHandle(block))
    }
}

/// A run of instances in one block.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Range {
    pub block: u16,
    pub start: u32,
    pub len: u32,
}

impl Range {
    /// The empty range, which names no memory.
    pub const EMPTY: Range = Range {
        block: 0,
        start: 0,
        len: 0,
    };

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn end(&self) -> u32 {
        self.start + self.len
    }
}

/// Counters for tests and reports, in instances.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ArenaStats {
    pub blocks: u32,
    /// Allocated and not released.
    pub live: u64,
    /// Reusable now.
    pub free: u64,
    /// Released but possibly still read by a frame in flight.
    pub pending: u64,
}

#[derive(Default)]
struct State {
    /// Sorted by (block, start), coalesced.
    free: Vec<Range>,
    /// In release order, so serials never decrease.
    pending: Vec<(u64, Range)>,
    serial: u64,
    live: u64,
    pending_len: u64,
    blocks: u32,
}

struct Inner {
    provider: Arc<dyn Blocks>,
    capacity: u32,
    blocks: RwLock<Vec<Box<dyn Block>>>,
    state: Mutex<State>,
}

/// A shared allocator of instance memory. Cloning shares it.
#[derive(Clone)]
pub struct Arena {
    inner: Arc<Inner>,
}

impl Arena {
    /// An arena whose blocks hold `block_capacity` instances each.
    pub fn new(blocks: Arc<dyn Blocks>, block_capacity: u32) -> Self {
        assert!(block_capacity > 0, "an arena block must hold instances");
        Self {
            inner: Arc::new(Inner {
                provider: blocks,
                capacity: block_capacity,
                blocks: RwLock::new(Vec::new()),
                state: Mutex::new(State::default()),
            }),
        }
    }

    /// Instances per block.
    pub fn block_capacity(&self) -> u32 {
        self.inner.capacity
    }

    /// Allocates first-fit and writes `data`. Many threads may call it at
    /// once. Panics when `data` is longer than a block.
    pub fn upload(&self, data: &[Instance]) -> Range {
        if data.is_empty() {
            return Range::EMPTY;
        }
        let inner = &*self.inner;
        let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
        assert!(
            len <= inner.capacity,
            "arena: {len} instances do not fit in a block of {}",
            inner.capacity
        );
        let range = inner.allocate(len);
        // the allocator lock is gone; only this block's own sync remains
        inner.blocks.read()[usize::from(range.block)].write(range.start, data);
        range
    }

    /// Queues `range` to be freed by a later [`Arena::collect`]; it stays
    /// intact until the frame that begins next, and every earlier one, have
    /// completed.
    pub fn release(&self, range: Range) {
        if range.is_empty() {
            return;
        }
        let mut st = self.inner.state.lock();
        // the next frame to begin may read it: it can already hold the chunk
        let serial = st.serial + 1;
        st.pending.push((serial, range));
        st.live -= u64::from(range.len);
        st.pending_len += u64::from(range.len);
    }

    /// Counts a frame as submitted and returns the count.
    pub fn begin_frame(&self) -> u64 {
        let mut st = self.inner.state.lock();
        st.serial += 1;
        st.serial
    }

    /// Frees ranges released when `completed_serial` frames or fewer had
    /// been submitted, and merges neighbors.
    pub fn collect(&self, completed_serial: u64) {
        let mut st = self.inner.state.lock();
        let ready = st
            .pending
            .partition_point(|(serial, _)| *serial <= completed_serial);
        for i in 0..ready {
            let range = st.pending[i].1;
            st.pending_len -= u64::from(range.len);
            st.insert_free(range);
        }
        st.pending.drain(..ready);
    }

    pub fn stats(&self) -> ArenaStats {
        let st = self.inner.state.lock();
        let total = u64::from(st.blocks) * u64::from(self.inner.capacity);
        ArenaStats {
            blocks: st.blocks,
            live: st.live,
            free: total - st.live - st.pending_len,
            pending: st.pending_len,
        }
    }
}

/// True when `blocks` blocks of `capacity` instances stay addressable.
fn fits_address_space(blocks: u32, capacity: u32) -> bool {
    u64::from(blocks) * u64::from(capacity) <= MAX_INSTANCES
}

impl Inner {
    fn allocate(&self, len: u32) -> Range {
        let mut st = self.state.lock();
        let at = st.free.iter().position(|r| r.len >= len).or_else(|| {
            self.add_block(&mut st);
            st.free.iter().position(|r| r.len >= len)
        });
        let Some(at) = at else {
            unreachable!("a fresh block holds any upload that passed the capacity check");
        };
        let found = st.free[at];
        let range = Range { len, ..found };
        if found.len == len {
            st.free.remove(at);
        } else {
            st.free[at] = Range {
                start: found.start + len,
                len: found.len - len,
                ..found
            };
        }
        st.live += u64::from(len);
        range
    }

    fn add_block(&self, st: &mut State) {
        let Ok(id) = u16::try_from(st.blocks) else {
            panic!("arena: more than 65536 blocks");
        };
        assert!(
            fits_address_space(st.blocks + 1, self.capacity),
            "arena: {} blocks of {} instances exceed {MAX_INSTANCES} instances",
            st.blocks + 1,
            self.capacity
        );
        let block = self.provider.new_block(id, self.capacity);
        debug_assert!(block.capacity() >= self.capacity);
        self.blocks.write().push(block);
        st.blocks += 1;
        // the new block has the highest id, so it belongs at the end
        st.free.push(Range {
            block: id,
            start: 0,
            len: self.capacity,
        });
    }
}

impl State {
    fn insert_free(&mut self, range: Range) {
        let at = self
            .free
            .partition_point(|f| (f.block, f.start) < (range.block, range.start));
        let mut merged = range;
        let mut first = at;
        if at > 0 {
            let prev = self.free[at - 1];
            debug_assert!(prev.block != range.block || prev.end() <= range.start);
            if prev.block == range.block && prev.end() == range.start {
                merged = Range {
                    start: prev.start,
                    len: prev.len + range.len,
                    ..prev
                };
                first = at - 1;
            }
        }
        if let Some(next) = self.free.get(at).copied() {
            debug_assert!(next.block != range.block || range.end() <= next.start);
            if next.block == range.block && range.end() == next.start {
                merged.len += next.len;
                self.free.remove(at);
            }
        }
        if first < at {
            self.free[first] = merged;
        } else {
            self.free.insert(at, merged);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arena(capacity: u32) -> (Arena, Arc<HeapBlocks>) {
        let heap = Arc::new(HeapBlocks::new());
        (Arena::new(heap.clone(), capacity), heap)
    }

    fn marked(n: usize, mark: f32) -> Vec<Instance> {
        vec![
            Instance {
                rect: [mark, 0.0, 0.0, 0.0],
                ..Instance::default()
            };
            n
        ]
    }

    #[test]
    fn upload_writes_and_reads_back() {
        let (arena, heap) = arena(16);
        let range = arena.upload(&marked(3, 7.0));
        assert_eq!(
            range,
            Range {
                block: 0,
                start: 0,
                len: 3
            }
        );
        assert_eq!(heap.read(range), marked(3, 7.0));
        assert_eq!(heap.get(0, 2).map(|i| i.rect[0]), Some(7.0));
        assert_eq!(heap.get(0, 16), None);
        assert_eq!(arena.upload(&[]), Range::EMPTY);
    }

    #[test]
    #[should_panic(expected = "do not fit in a block of 4")]
    fn oversized_upload_panics_clearly() {
        let (arena, _) = arena(4);
        arena.upload(&marked(5, 0.0));
    }

    #[test]
    fn insert_free_merges_both_sides() {
        let mut st = State::default();
        let r = |start, len| Range {
            block: 0,
            start,
            len,
        };
        st.insert_free(r(0, 10));
        st.insert_free(r(20, 10));
        st.insert_free(r(10, 10));
        assert_eq!(st.free, vec![r(0, 30)]);
        st.insert_free(Range {
            block: 1,
            start: 0,
            len: 5,
        });
        assert_eq!(st.free.len(), 2);
    }

    #[test]
    fn the_address_space_limit_is_exact() {
        assert!(fits_address_space(2, 1 << 30));
        assert!(!fits_address_space(3, 1 << 30));
        assert!(fits_address_space(1, 1 << 31));
        assert!(!fits_address_space(65536, 1 << 16 | 1));
        assert!(fits_address_space(65536, 1 << 15));
    }

    #[test]
    fn a_provider_is_told_each_block_id() {
        use std::sync::atomic::{AtomicU32, Ordering};

        struct Ids(Mutex<Vec<u16>>, AtomicU32);
        struct Nothing;
        impl Block for Nothing {
            fn capacity(&self) -> u32 {
                2
            }
            fn write(&self, _: u32, _: &[Instance]) {}
        }
        impl Blocks for Ids {
            fn new_block(&self, id: u16, capacity: u32) -> Box<dyn Block> {
                self.0.lock().push(id);
                self.1.store(capacity, Ordering::Relaxed);
                Box::new(Nothing)
            }
        }
        let ids = Arc::new(Ids(Mutex::new(Vec::new()), AtomicU32::new(0)));
        let arena = Arena::new(ids.clone(), 2);
        let pair = [Instance::default(); 2];
        for _ in 0..3 {
            arena.upload(&pair);
        }
        assert_eq!(*ids.0.lock(), vec![0, 1, 2]);
        assert_eq!(ids.1.load(Ordering::Relaxed), 2);
    }
}
