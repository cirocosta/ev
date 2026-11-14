//! GPU-visible memory: the arena's blocks and the mapped buffers the
//! renderer writes each frame.
//!
//! Every buffer has shared storage and untracked hazards: Metal does no
//! dependency tracking on it, so the encode path pays nothing for it. The
//! price is that the code, not the driver, must never write a range that an
//! unfinished frame reads. Each user below states why it holds.

use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, Ordering};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_metal::{MTLBuffer, MTLDevice, MTLResourceOptions};
use parking_lot::Mutex;

use super::{Device, MetalError};
use crate::arena::{Block, Blocks};
use crate::instance::Instance;

/// A Metal buffer.
pub(super) type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;

const OPTIONS: MTLResourceOptions =
    MTLResourceOptions::StorageModeShared.union(MTLResourceOptions::HazardTrackingModeUntracked);

/// A shared-storage buffer and its CPU address.
pub(super) struct Mapped {
    pub(super) buffer: Buffer,
    ptr: NonNull<u8>,
    len: usize,
}

// SAFETY: the pointer is the buffer's `contents()`, valid for as long as
// `buffer` lives, which `Mapped` owns. Metal documents buffers as safe to
// use from any thread; what remains is data races between our own
// writes, which each user of `Mapped` rules out (see the arena's `Block`
// contract and the renderer's frame ring).
unsafe impl Send for Mapped {}
// SAFETY: as above; `&Mapped` only reads the pointer value, never the bytes.
unsafe impl Sync for Mapped {}

impl Mapped {
    /// Allocates `len` bytes (at least one page).
    pub(super) fn new(device: &Device, len: usize, what: &str) -> Result<Self, MetalError> {
        let len = len.max(16);
        let buffer = device
            .newBufferWithLength_options(len, OPTIONS)
            .ok_or_else(|| MetalError::new(format!("allocating {len} bytes for {what}")))?;
        let ptr = NonNull::new(buffer.contents().as_ptr().cast::<u8>())
            .ok_or_else(|| MetalError::new(format!("{what} has no CPU address")))?;
        Ok(Self { buffer, ptr, len })
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    /// Copies the first `bytes` of `other` into this buffer.
    pub(super) fn copy_from(&self, other: &Mapped, bytes: usize) {
        assert!(
            bytes <= self.len && bytes <= other.len,
            "copy exceeds a buffer"
        );
        // SAFETY: both ranges are inside their buffers (checked above) and
        // the buffers are distinct allocations, so they cannot overlap. The
        // caller owns `self`, which no frame reads yet.
        unsafe { std::ptr::copy_nonoverlapping(other.ptr.as_ptr(), self.ptr.as_ptr(), bytes) };
    }

    /// Copies `data` to byte `offset`. Panics when it does not fit: callers
    /// size their buffers from the same counts they copy.
    pub(super) fn write<T: Copy>(&self, offset: usize, data: &[T]) {
        let bytes = std::mem::size_of_val(data);
        assert!(
            offset.checked_add(bytes).is_some_and(|end| end <= self.len),
            "write of {bytes} bytes at {offset} exceeds a buffer of {}",
            self.len
        );
        // SAFETY: the destination lies inside the buffer (checked above)
        // and cannot overlap `data`, which is ordinary Rust memory. `T` is
        // `Copy`, so a byte copy of it is valid. The caller owns this range
        // of the buffer for the write (no frame in flight reads it).
        unsafe {
            std::ptr::copy_nonoverlapping(
                data.as_ptr().cast::<u8>(),
                self.ptr.as_ptr().add(offset),
                bytes,
            );
        }
    }

    /// The `count` index pairs at byte `offset`, for the caller to fill.
    /// Offset must be a multiple of 8.
    #[allow(clippy::cast_ptr_alignment)] // checked: 8-aligned offset from a page-aligned base
    pub(super) fn pairs_mut(&mut self, offset: usize, count: usize) -> &mut [[u32; 2]] {
        assert!(
            offset.is_multiple_of(8) && offset + count * 8 <= self.len,
            "{count} pairs at {offset} exceed a buffer of {}",
            self.len
        );
        // SAFETY: in bounds and 8-aligned (checked above; `contents()` is
        // page aligned); `[u32; 2]` is valid for any bits; `&mut self`
        // makes this the only Rust reference into the buffer, and the
        // caller picked the buffer because no frame in flight reads it.
        unsafe {
            std::slice::from_raw_parts_mut(self.ptr.as_ptr().add(offset).cast::<[u32; 2]>(), count)
        }
    }
}

/// One arena block: a buffer of `capacity` instances.
struct MetalBlock {
    mapped: Mapped,
    capacity: u32,
}

impl Block for MetalBlock {
    fn capacity(&self) -> u32 {
        self.capacity
    }

    /// Soundness. The arena hands each `write` a range no other writer
    /// holds, so concurrent writes from prepare threads are disjoint. The
    /// GPU reads other ranges of this buffer while this one is written:
    /// the range was either never referenced by a frame, or released by its
    /// chunk and freed only after the renderer reported the last frame
    /// that could read it complete (`Arena::collect` with the serial that
    /// command buffer completion handlers record). A range that is being
    /// written is therefore never read.
    fn write(&self, at: u32, data: &[Instance]) {
        self.mapped.write(at as usize * size_of::<Instance>(), data);
    }
}

/// Where the arena gets GPU-visible blocks. Hand it to `Arena::new` and to
/// `MetalRenderer::new`, which binds the buffers it creates.
///
/// A large `block_capacity` is cheap: shared buffers map address space
/// and commit pages when first written, so 1 << 22 instances (128 MiB)
/// costs resident memory only for the instances written.
pub struct MetalBlocks {
    device: Shareable<Device>,
    // indexed by block id
    buffers: Mutex<Vec<Option<Shareable<Buffer>>>>,
    count: AtomicU32,
}

/// A Metal object that threads share.
struct Shareable<T>(T);

// SAFETY: the devices and buffers held in this type are Metal objects,
// which Apple documents as safe to use from any thread (a device creates
// resources concurrently, and a buffer's contents pointer is plain memory).
// They are only cloned, created from, or read as a pointer here; data races
// on contents are ruled out by the arena's ownership of ranges.
unsafe impl<T> Send for Shareable<T> {}
// SAFETY: as for `Send`.
unsafe impl<T> Sync for Shareable<T> {}

impl MetalBlocks {
    pub fn new(device: Device) -> Self {
        Self {
            device: Shareable(device),
            buffers: Mutex::new(Vec::new()),
            count: AtomicU32::new(0),
        }
    }

    /// Blocks created so far.
    pub(super) fn count(&self) -> u32 {
        self.count.load(Ordering::Acquire)
    }

    /// The buffer of block `id`, if it exists.
    pub(super) fn buffer(&self, id: u32) -> Option<Buffer> {
        self.buffers
            .lock()
            .get(id as usize)?
            .as_ref()
            .map(|b| b.0.clone())
    }
}

impl Blocks for MetalBlocks {
    /// Panics when the system cannot allocate the buffer: the trait has no
    /// way to report it, and an arena without memory cannot go on.
    fn new_block(&self, id: u16, capacity: u32) -> Box<dyn Block> {
        let bytes = capacity as usize * size_of::<Instance>();
        let mapped = Mapped::new(&self.device.0, bytes, "an arena block")
            .unwrap_or_else(|error| panic!("metal arena: {error}"));
        let mut buffers = self.buffers.lock();
        let at = usize::from(id);
        if buffers.len() <= at {
            buffers.resize_with(at + 1, || None);
        }
        buffers[at] = Some(Shareable(mapped.buffer.clone()));
        self.count.store(
            u32::try_from(buffers.len()).unwrap_or(u32::MAX),
            Ordering::Release,
        );
        Box::new(MetalBlock { mapped, capacity })
    }
}
