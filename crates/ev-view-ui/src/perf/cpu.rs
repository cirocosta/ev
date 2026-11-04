//! Instructions and cycles the calling thread retired, from the
//! kernel's per-thread counters. `ev-view perf` reads them around each
//! sample: like allocation counts, instructions hardly move with the
//! machine's load, so they compare builds on a busy machine where
//! timings cannot, and cycles on the efficiency cores show when a run
//! was moved off the fast ones. A Chrome trace reads them for each
//! frame, phase and ev-gui span.
#![allow(unsafe_code)]

#[cfg(target_os = "macos")]
use std::ffi::{c_int, c_void};

/// What a thread retired, in total and on the efficiency cores.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Count {
    pub instructions: u64,
    pub cycles: u64,
    pub e_cycles: u64,
}

impl std::ops::Add for Count {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            instructions: self.instructions + other.instructions,
            cycles: self.cycles + other.cycles,
            e_cycles: self.e_cycles + other.e_cycles,
        }
    }
}

impl std::ops::Sub for Count {
    type Output = Self;

    fn sub(self, earlier: Self) -> Self {
        Self {
            instructions: self.instructions.saturating_sub(earlier.instructions),
            cycles: self.cycles.saturating_sub(earlier.cycles),
            e_cycles: self.e_cycles.saturating_sub(earlier.e_cycles),
        }
    }
}

impl std::ops::Div<u32> for Count {
    type Output = Self;

    fn div(self, n: u32) -> Self {
        Self {
            instructions: self.instructions / u64::from(n),
            cycles: self.cycles / u64::from(n),
            e_cycles: self.e_cycles / u64::from(n),
        }
    }
}

/// `PROC_PIDTHREADCOUNTS` from xnu's `sys/proc_info.h` (macOS 13 and
/// later): one record per core type, performance cores first.
#[cfg(target_os = "macos")]
const PROC_PIDTHREADCOUNTS: c_int = 34;
/// Core types this reads; Apple silicon has two.
#[cfg(target_os = "macos")]
const LEVELS: usize = 2;

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct LevelCounts {
    instructions: u64,
    cycles: u64,
    user_time_mach: u64,
    system_time_mach: u64,
    energy_nj: u64,
}

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Default)]
struct ThreadCounts {
    len: u16,
    reserved0: u16,
    reserved1: u32,
    counts: [LevelCounts; LEVELS],
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn proc_pidinfo(pid: c_int, flavor: c_int, arg: u64, buffer: *mut c_void, size: c_int)
    -> c_int;
    fn pthread_threadid_np(thread: *mut c_void, id: *mut u64) -> c_int;
}

/// What the calling thread has retired so far; zeros where the kernel
/// keeps no counters.
#[cfg(target_os = "macos")]
pub fn counted() -> Count {
    let mut tid = 0u64;
    let mut counts = ThreadCounts::default();
    #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
    let size = std::mem::size_of::<ThreadCounts>() as c_int;
    // SAFETY: a null thread names the caller, and the kernel writes at
    // most `size` bytes into `counts`, which lives across the call.
    let read = unsafe {
        pthread_threadid_np(std::ptr::null_mut(), &raw mut tid) == 0
            && proc_pidinfo(
                std::process::id().cast_signed(),
                PROC_PIDTHREADCOUNTS,
                tid,
                (&raw mut counts).cast(),
                size,
            ) > 0
    };
    if !read {
        return Count::default();
    }
    let levels = &counts.counts[..usize::from(counts.len).min(LEVELS)];
    Count {
        instructions: levels.iter().map(|l| l.instructions).sum(),
        cycles: levels.iter().map(|l| l.cycles).sum(),
        e_cycles: levels.iter().skip(1).map(|l| l.cycles).sum(),
    }
}

/// Asks the scheduler to treat this thread as drawing the UI, as a
/// window's main thread is: it then keeps to the performance cores
/// unless they are all busy, which steadies timings on a loaded machine.
#[cfg(all(feature = "perf", target_os = "macos"))]
pub fn interactive() -> bool {
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(class: u32, priority: c_int) -> c_int;
    }
    const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
    // SAFETY: changes only the calling thread's scheduling class.
    unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) == 0 }
}

#[cfg(not(target_os = "macos"))]
pub fn counted() -> Count {
    Count::default()
}

#[cfg(all(feature = "perf", not(target_os = "macos")))]
pub fn interactive() -> bool {
    false
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn counts_grow_with_work() {
        let before = counted();
        let mut x = 0u64;
        for i in 0..1_000_000u64 {
            x = std::hint::black_box(x.wrapping_add(i));
        }
        let spent = counted() - before;
        assert!(spent.instructions > 1_000_000, "{spent:?}");
        assert!(spent.cycles > 0, "{spent:?}");
    }
}
