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
//! Allocation: free ranges sit in size classes (two levels, 16 classes per
//! power of two, as in TLSF) and carry boundary tags beside each block, so
//! `upload`, `release` and `collect` cost O(1) per range however many
//! holes the arena has. An upload takes from the request's own class or
//! the next nonempty larger one (a good fit, not the first address); a
//! freed range merges with free neighbors through the tags. The tags are
//! 4 bytes of ordinary memory per instance (a 32-byte instance), allocated
//! zeroed with the block.
//!
//! Locking: one mutex guards the allocator state (free ranges, pending
//! list, counters) and is held for O(1) work: one allocation, one release,
//! or at most [`COLLECT_BATCH`] frees of a `collect`, which lets go of it
//! between batches. Copying data into a block happens after it is
//! released, under the block's own synchronization, and blocks are read
//! through a table that takes no lock. Opening a block calls the provider
//! (a GPU allocation) holding only a growth mutex that no other operation
//! takes, so uploads into existing blocks, `release`, `begin_frame` and
//! `collect` never wait for it. Blocks are never returned: a block that
//! becomes entirely free stays allocated and is reused before a new one
//! opens.
//!
//! Limits: a block holds at most `block_capacity` instances, an upload
//! larger than that panics, there are at most 65536 blocks, and blocks times
//! capacity stays within [`MAX_INSTANCES`], so a renderer may address
//! instances across blocks with 31 bits. Opening a block past that panics.

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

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
    /// the arena opens them, and only one is being created at a time) with
    /// room for `capacity` instances. A provider that keeps its own list
    /// indexes it by `id`. It may be slow: no other arena operation waits
    /// for it.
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
    /// Separate runs the free instances are split in.
    pub free_ranges: u64,
}

/// Pending releases that one lock hold of [`Arena::collect`] frees.
pub const COLLECT_BATCH: usize = 256;

struct State {
    free: FreeList,
    /// In release order, so serials never decrease.
    pending: VecDeque<(u64, Range)>,
    serial: u64,
    live: u64,
    pending_len: u64,
    blocks: u32,
}

/// Blocks by id, readable without a lock. Two levels keep an arena that
/// never grows cheap: a table for 65536 ids is 256 lazily made segments.
struct Table {
    segments: Box<[OnceLock<Box<Segment>>]>,
}

const SEGMENT: usize = 256;
type Segment = [OnceLock<Box<dyn Block>>; SEGMENT];

impl Table {
    fn new(max_blocks: usize) -> Self {
        Self {
            segments: (0..max_blocks.div_ceil(SEGMENT))
                .map(|_| OnceLock::new())
                .collect(),
        }
    }

    fn get(&self, id: u16) -> &dyn Block {
        let id = usize::from(id);
        let segment = self.segments[id / SEGMENT]
            .get()
            .expect("a range names an open block");
        &**segment[id % SEGMENT]
            .get()
            .expect("a range names an open block")
    }

    fn set(&self, id: u16, block: Box<dyn Block>) {
        let id = usize::from(id);
        let segment = self.segments[id / SEGMENT]
            .get_or_init(|| Box::new(std::array::from_fn(|_| OnceLock::new())));
        assert!(
            segment[id % SEGMENT].set(block).is_ok(),
            "a block opens once"
        );
    }
}

struct Inner {
    provider: Arc<dyn Blocks>,
    capacity: u32,
    /// Block `id` is set here before the state counts it, so every range
    /// the allocator hands out finds its block without a lock.
    table: Table,
    state: Mutex<State>,
    /// Held while a block is created; never held together with `state`
    /// across the provider call. One thread grows at a time, and only a
    /// thread that needs another block waits for it.
    growth: Mutex<()>,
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
        let by_space = MAX_INSTANCES / u64::from(block_capacity);
        let max_blocks = usize::try_from(by_space.clamp(1, 65536)).unwrap_or(65536);
        Self {
            inner: Arc::new(Inner {
                provider: blocks,
                capacity: block_capacity,
                table: Table::new(max_blocks),
                state: Mutex::new(State {
                    free: FreeList::default(),
                    pending: VecDeque::new(),
                    serial: 0,
                    live: 0,
                    pending_len: 0,
                    blocks: 0,
                }),
                growth: Mutex::new(()),
            }),
        }
    }

    /// Instances per block.
    pub fn block_capacity(&self) -> u32 {
        self.inner.capacity
    }

    /// Allocates a free range and writes `data`. Many threads may call it
    /// at once. It costs O(1) however many holes the arena has, unless no
    /// range fits and a block opens; opening a block asks the provider for
    /// memory outside the allocator lock, so uploads that fit in existing
    /// blocks, `release`, `begin_frame` and `collect` do not wait for it.
    /// A block that becomes entirely free stays allocated (blocks are
    /// never returned) and is reused before a new one opens. Panics when
    /// `data` is longer than a block.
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
        inner.table.get(range.block).write(range.start, data);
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
        st.pending.push_back((serial, range));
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
    /// been submitted, and merges neighbors. Each range costs O(1), and the
    /// lock is held for at most [`COLLECT_BATCH`] ranges at a time, so a
    /// burst of releases (a screenful of chunks dropped) never stalls an
    /// upload, `release` or `begin_frame` for long.
    pub fn collect(&self, completed_serial: u64) {
        loop {
            let mut st = self.inner.state.lock();
            for _ in 0..COLLECT_BATCH {
                match st.pending.front() {
                    Some(&(serial, range)) if serial <= completed_serial => {
                        st.pending.pop_front();
                        st.pending_len -= u64::from(range.len);
                        st.free.insert_merged(range, self.inner.capacity);
                    }
                    _ => return,
                }
            }
        }
    }

    pub fn stats(&self) -> ArenaStats {
        let st = self.inner.state.lock();
        let total = u64::from(st.blocks) * u64::from(self.inner.capacity);
        ArenaStats {
            blocks: st.blocks,
            live: st.live,
            free: total - st.live - st.pending_len,
            pending: st.pending_len,
            free_ranges: st.free.ranges,
        }
    }
}

/// True when `blocks` blocks of `capacity` instances stay addressable.
fn fits_address_space(blocks: u32, capacity: u32) -> bool {
    u64::from(blocks) * u64::from(capacity) <= MAX_INSTANCES
}

impl Inner {
    fn allocate(&self, len: u32) -> Range {
        loop {
            if let Some(range) = self.take(len) {
                return range;
            }
            if let Some(range) = self.grow(len) {
                return range;
            }
        }
    }

    fn take(&self, len: u32) -> Option<Range> {
        let mut st = self.state.lock();
        let range = st.free.take(len)?;
        st.live += u64::from(len);
        Some(range)
    }

    /// Opens a block unless another thread already made room, and takes
    /// `len` from the result. The provider runs under `growth` only.
    fn grow(&self, len: u32) -> Option<Range> {
        let _growing = self.growth.lock();
        // somebody may have opened a block or collected while we waited
        if let Some(range) = self.take(len) {
            return Some(range);
        }
        // only a holder of `growth` changes the count, so it is stable here
        let opened = self.state.lock().blocks;
        let Ok(id) = u16::try_from(opened) else {
            panic!("arena: more than 65536 blocks");
        };
        assert!(
            fits_address_space(opened + 1, self.capacity),
            "arena: {} blocks of {} instances exceed {MAX_INSTANCES} instances",
            opened + 1,
            self.capacity
        );
        let block = self.provider.new_block(id, self.capacity);
        debug_assert!(block.capacity() >= self.capacity);
        self.table.set(id, block);
        let tags = vec![0u32; self.capacity as usize].into_boxed_slice();
        let mut st = self.state.lock();
        st.blocks += 1;
        st.free.open_block(id, tags, self.capacity);
        // the fresh block is one run that holds any upload
        let range = st.free.take(len)?;
        st.live += u64::from(len);
        Some(range)
    }
}

const NIL: u32 = u32::MAX;
/// Subdivisions per power of two: `1 << SUB_BITS`.
const SUB_BITS: u32 = 4;
const SUBS: u32 = 1 << SUB_BITS;
const ROWS: usize = (32 - SUB_BITS + 1) as usize;
/// Free runs that `find` inspects in the request's own size class before
/// it moves to a larger one: the class holds runs both too small and big
/// enough for the request.
const OWN_CLASS_SCAN: usize = 16;
/// Tag marking the last position of a run longer than one; the low bits
/// hold the length minus one. Any other nonzero tag is a run's first
/// position and holds its node index plus one.
const END: u32 = 1 << 31;

#[derive(Copy, Clone)]
struct Node {
    block: u16,
    start: u32,
    len: u32,
    prev: u32,
    next: u32,
}

/// The free runs: size classes over linked nodes, and boundary tags beside
/// each block, so that taking, inserting and merging a run are O(1).
///
/// A block's tag array has one `u32` per instance. Tag `t` at position
/// `p` means: 0, `p` is no boundary of a free run; `END | (len - 1)`, `p`
/// is the last position of a free run of `len`; any other value, `p` is
/// the first position of the run held in node `t - 1` (a run of one
/// position has just this tag). Tags are set when a run is inserted and
/// cleared when it is removed, so a neighbor of a run is free exactly when
/// the tag next to it is nonzero.
struct FreeList {
    nodes: Vec<Node>,
    spare: Vec<u32>,
    tags: Vec<Box<[u32]>>,
    /// Class `(row, sub)` is `row * SUBS + sub`; each holds the head of a
    /// list of runs.
    heads: Vec<u32>,
    /// Bit `r` is set when row `r` has a nonempty class.
    rows: u32,
    /// Bit `s` of `subs[r]` is set when class `(r, s)` is nonempty.
    subs: [u16; ROWS],
    ranges: u64,
}

impl Default for FreeList {
    fn default() -> Self {
        Self {
            nodes: Vec::new(),
            spare: Vec::new(),
            tags: Vec::new(),
            heads: vec![NIL; ROWS * SUBS as usize],
            rows: 0,
            subs: [0; ROWS],
            ranges: 0,
        }
    }
}

/// The class `(row, sub)` of runs of `len`, rounded down. Lengths below
/// `SUBS` have a class each; above, every power of two splits in `SUBS`.
fn class_of(len: u32) -> (usize, usize) {
    if len < SUBS {
        return (0, len as usize);
    }
    let top = len.ilog2();
    let sub = (len >> (top - SUB_BITS)) & (SUBS - 1);
    ((top - SUB_BITS + 1) as usize, sub as usize)
}

impl FreeList {
    fn open_block(&mut self, id: u16, tags: Box<[u32]>, capacity: u32) {
        assert_eq!(self.tags.len(), usize::from(id), "blocks open in order");
        self.tags.push(tags);
        self.insert(id, 0, capacity);
    }

    fn insert(&mut self, block: u16, start: u32, len: u32) {
        let node = Node {
            block,
            start,
            len,
            prev: NIL,
            next: NIL,
        };
        let at = if let Some(at) = self.spare.pop() {
            self.nodes[at as usize] = node;
            at
        } else {
            self.nodes.push(node);
            u32::try_from(self.nodes.len() - 1).unwrap_or(NIL)
        };
        self.tag(at);
        self.link(at);
        self.ranges += 1;
    }

    /// Writes the boundary tags of node `at`.
    fn tag(&mut self, at: u32) {
        let Node {
            block, start, len, ..
        } = self.nodes[at as usize];
        let tags = &mut self.tags[usize::from(block)];
        if len > 1 {
            tags[(start + len - 1) as usize] = END | (len - 1);
        }
        tags[start as usize] = at + 1;
    }

    /// Puts node `at` first in the list of its size class.
    fn link(&mut self, at: u32) {
        let (row, sub) = class_of(self.nodes[at as usize].len);
        let class = row * SUBS as usize + sub;
        let head = self.heads[class];
        self.nodes[at as usize].prev = NIL;
        self.nodes[at as usize].next = head;
        if head != NIL {
            self.nodes[head as usize].prev = at;
        }
        self.heads[class] = at;
        self.rows |= 1 << row;
        self.subs[row] |= 1 << sub;
    }

    /// Takes node `at` out of its size class list; its tags stay.
    fn unlink(&mut self, at: u32) {
        let node = self.nodes[at as usize];
        let (row, sub) = class_of(node.len);
        if node.prev == NIL {
            self.heads[row * SUBS as usize + sub] = node.next;
            if node.next == NIL {
                self.subs[row] &= !(1 << sub);
                if self.subs[row] == 0 {
                    self.rows &= !(1 << row);
                }
            }
        } else {
            self.nodes[node.prev as usize].next = node.next;
        }
        if node.next != NIL {
            self.nodes[node.next as usize].prev = node.prev;
        }
    }

    fn remove(&mut self, at: u32) -> Node {
        self.unlink(at);
        let node = self.nodes[at as usize];
        let tags = &mut self.tags[usize::from(node.block)];
        tags[(node.start + node.len - 1) as usize] = 0;
        tags[node.start as usize] = 0;
        self.spare.push(at);
        self.ranges -= 1;
        node
    }

    /// Adds a freed run, merged with free neighbors in its block.
    fn insert_merged(&mut self, range: Range, capacity: u32) {
        let (mut start, mut len) = (range.start, range.len);
        let tags = &self.tags[usize::from(range.block)];
        let before = start.checked_sub(1).map(|p| tags[p as usize]);
        let after = (range.end() < capacity).then(|| tags[range.end() as usize]);
        let before = match before {
            Some(tag) if tag != 0 => Some(if tag & END != 0 {
                // an end tag names its length; the run's first tag is
                // `len` positions back
                tags[(start - ((tag & !END) + 1)) as usize] - 1
            } else {
                // the lone tag of a run of one
                tag - 1
            }),
            _ => None,
        };
        if let Some(at) = before {
            let prev = self.remove(at);
            start = prev.start;
            len += prev.len;
        }
        if let Some(tag @ 1..) = after {
            let next = self.remove(tag - 1);
            len += next.len;
        }
        self.insert(range.block, start, len);
    }

    /// Removes the free run that [`FreeList::find`] picks for `len` and
    /// returns its first `len` positions; the rest of it stays free.
    fn take(&mut self, len: u32) -> Option<Range> {
        let at = self.find(len)?;
        let node = self.nodes[at as usize];
        if node.len == len {
            self.remove(at);
        } else {
            // the rest keeps the node: only its start moves
            self.unlink(at);
            let tags = &mut self.tags[usize::from(node.block)];
            tags[node.start as usize] = 0;
            let rest = &mut self.nodes[at as usize];
            rest.start += len;
            rest.len -= len;
            self.tag(at);
            self.link(at);
        }
        Some(Range {
            block: node.block,
            start: node.start,
            len,
        })
    }

    /// A free run of at least `len`: a few from the request's own class
    /// first, then the head of the next nonempty larger class, where
    /// every run fits.
    fn find(&self, len: u32) -> Option<u32> {
        let (row, sub) = class_of(len);
        let mut at = self.heads[row * SUBS as usize + sub];
        for _ in 0..OWN_CLASS_SCAN {
            if at == NIL {
                break;
            }
            if self.nodes[at as usize].len >= len {
                return Some(at);
            }
            at = self.nodes[at as usize].next;
        }
        let same_row = self.subs[row] >> sub >> 1;
        let (row, sub) = if same_row == 0 {
            let above = self
                .rows
                .checked_shr(u32::try_from(row + 1).unwrap_or(32))
                .unwrap_or(0);
            if above == 0 {
                return None;
            }
            let row = row + 1 + above.trailing_zeros() as usize;
            (row, self.subs[row].trailing_zeros() as usize)
        } else {
            (row, sub + 1 + same_row.trailing_zeros() as usize)
        };
        Some(self.heads[row * SUBS as usize + sub])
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

    /// The free runs as (block, start, len), walked through the size
    /// classes, sorted.
    fn runs(free: &FreeList) -> Vec<(u16, u32, u32)> {
        let mut out = Vec::new();
        for head in &free.heads {
            let mut at = *head;
            while at != NIL {
                let n = free.nodes[at as usize];
                out.push((n.block, n.start, n.len));
                at = n.next;
            }
        }
        out.sort_unstable();
        out
    }

    fn free_with_block(capacity: u32) -> FreeList {
        let mut free = FreeList::default();
        free.open_block(0, vec![0; capacity as usize].into_boxed_slice(), capacity);
        free
    }

    #[test]
    fn insert_merged_joins_both_sides() {
        let r = |start, len| Range {
            block: 0,
            start,
            len,
        };
        let mut free = free_with_block(40);
        let whole = free.take(40).unwrap();
        assert_eq!(whole, r(0, 40));
        assert_eq!(runs(&free), Vec::<(u16, u32, u32)>::new());
        free.insert_merged(r(0, 10), 40);
        free.insert_merged(r(20, 10), 40);
        assert_eq!(runs(&free), vec![(0, 0, 10), (0, 20, 10)]);
        free.insert_merged(r(10, 10), 40);
        assert_eq!(runs(&free), vec![(0, 0, 30)]);
        free.insert_merged(r(30, 10), 40);
        assert_eq!(runs(&free), vec![(0, 0, 40)]);
        assert_eq!(free.ranges, 1);
    }

    #[test]
    fn runs_of_one_merge_through_their_lone_tag() {
        let r = |start, len| Range {
            block: 0,
            start,
            len,
        };
        let mut free = free_with_block(8);
        free.take(8).unwrap();
        free.insert_merged(r(1, 1), 8);
        free.insert_merged(r(3, 1), 8);
        free.insert_merged(r(2, 1), 8);
        assert_eq!(runs(&free), vec![(0, 1, 3)]);
        free.insert_merged(r(0, 1), 8);
        free.insert_merged(r(4, 4), 8);
        assert_eq!(runs(&free), vec![(0, 0, 8)]);
    }

    #[test]
    fn a_run_in_a_larger_class_serves_a_request() {
        let mut free = free_with_block(1000);
        // class boundaries: 100 and 103 share a class, 120 does not
        let a = free.take(100).unwrap();
        let b = free.take(1).unwrap();
        let c = free.take(103).unwrap();
        let d = free.take(1).unwrap();
        for r in [a, c] {
            free.insert_merged(r, 1000);
        }
        let _ = (b, d);
        // 100 and 103 share a class; only the 103 run holds 101
        let got = free.take(101).unwrap();
        assert_eq!(got.start, c.start, "a fitting run of the own class");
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
    fn class_of_rounds_down_and_is_monotone() {
        let mut last = (0, 0);
        for len in 1..100_000u32 {
            let class = class_of(len);
            assert!(class >= last, "{len}");
            last = class;
        }
        assert_eq!(class_of(15), (0, 15));
        assert_eq!(class_of(16), (1, 0));
        assert_eq!(class_of(31), (1, 15));
        assert_eq!(class_of(32), (2, 0));
        assert_eq!(class_of(1 << 31), (28, 0));
        assert_eq!(class_of(u32::MAX), (28, 15));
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
