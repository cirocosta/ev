//! A counting allocator. It counts per thread, so a sample sees only
//! what the measuring thread allocated, whatever other threads do.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    // const init and no destructor: touching these never allocates.
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
    static BYTES: Cell<u64> = const { Cell::new(0) };
}

/// A `GlobalAlloc` that forwards to the system allocator and counts, per
/// thread, allocations and requested bytes. `alloc`, `alloc_zeroed` and
/// `realloc` each count as one allocation; `dealloc` is not counted.
pub struct Counting;

fn count(bytes: usize) {
    // try_with: a thread that is exiting may have lost its TLS, and an
    // allocator must not panic.
    let _ = ALLOCS.try_with(|a| a.set(a.get() + 1));
    let _ = BYTES.try_with(|b| b.set(b.get() + bytes as u64));
}

// SAFETY: every method forwards to `System` with the caller's arguments,
// so `System`'s contract carries over; counting touches only
// thread-local cells.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: the caller upholds `GlobalAlloc::alloc_zeroed`'s contract.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        // SAFETY: the caller upholds `GlobalAlloc::realloc`'s contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds `GlobalAlloc::dealloc`'s contract.
        unsafe { System.dealloc(ptr, layout) }
    }
}

/// `(allocations, bytes)` made by the current thread since it started.
/// Zero when `Counting` is not the global allocator.
pub fn thread_counts() -> (u64, u64) {
    let allocs = ALLOCS.try_with(Cell::get).unwrap_or(0);
    let bytes = BYTES.try_with(Cell::get).unwrap_or(0);
    (allocs, bytes)
}

/// True when `Counting` is the global allocator: a small allocation
/// changes the count.
pub fn installed() -> bool {
    let before = thread_counts().0;
    drop(std::hint::black_box(Box::new(0u8)));
    thread_counts().0 != before
}
