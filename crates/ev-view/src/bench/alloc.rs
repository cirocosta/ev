//! Counts allocations for `ev-view perf`. A count does not move with
//! the machine's load, so it catches regressions that timings hide in
//! noise. Only the perf build installs this allocator. It wraps the
//! app's own allocator, so cases time what the app runs.
#![allow(unsafe_code)]

use mimalloc::MiMalloc;
use std::alloc::{GlobalAlloc, Layout};
use std::cell::Cell;

use super::sites;

/// Allocations (reallocations included) and the bytes they asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Count {
    pub allocs: u64,
    pub bytes: u64,
}

impl std::ops::Add for Count {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            allocs: self.allocs + other.allocs,
            bytes: self.bytes + other.bytes,
        }
    }
}

impl std::ops::Div<u32> for Count {
    type Output = Self;

    fn div(self, n: u32) -> Self {
        Self {
            allocs: self.allocs / u64::from(n),
            bytes: self.bytes / u64::from(n),
        }
    }
}

impl std::ops::Sub for Count {
    type Output = Self;

    fn sub(self, earlier: Self) -> Self {
        Self {
            allocs: self.allocs - earlier.allocs,
            bytes: self.bytes - earlier.bytes,
        }
    }
}

thread_local! {
    static COUNTED: Cell<Count> = const { Cell::new(Count { allocs: 0, bytes: 0 }) };
}

/// What this thread has allocated so far. Each thread counts its own,
/// so work on other threads leaves a frame's count alone.
pub fn counted() -> Count {
    COUNTED.with(Cell::get)
}

fn count(size: usize) {
    // a thread that is exiting has no counter left.
    let _ = COUNTED.try_with(|c| {
        let n = c.get();
        c.set(Count {
            allocs: n.allocs + 1,
            bytes: n.bytes + size as u64,
        });
    });
}

struct Counting;

// SAFETY: every call goes to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        if sites::on() {
            sites::alloc(layout.size());
        }
        unsafe { MiMalloc.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        if sites::on() {
            sites::alloc(layout.size());
        }
        unsafe { MiMalloc.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if sites::on() {
            sites::free();
        }
        unsafe { MiMalloc.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        if sites::on() {
            sites::realloc(layout.size(), new_size);
        }
        unsafe { MiMalloc.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static COUNTING: Counting = Counting;
