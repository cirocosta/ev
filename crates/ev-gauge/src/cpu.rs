//! OS counters: retired instructions of the calling thread, and the
//! load average.
#![allow(unsafe_code)]

/// `PROC_PIDTHREADCOUNTS` from xnu's `sys/proc_info.h` (macOS 13 and
/// later): per-thread counts, one record per core type. Unprivileged,
/// unlike `kpc`, and per thread, unlike `getrusage`.
#[cfg(target_os = "macos")]
const PROC_PIDTHREADCOUNTS: std::ffi::c_int = 34;
/// Core types read; Apple silicon has two (performance, efficiency).
#[cfg(target_os = "macos")]
const LEVELS: usize = 2;

#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Level {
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
    levels: [Level; LEVELS],
}

/// Retired instructions of the calling thread, when the OS gives them
/// cheaply: on macOS from the kernel's per-thread counters. `None`
/// elsewhere, and when the kernel refuses.
#[cfg(target_os = "macos")]
pub fn thread_instructions() -> Option<u64> {
    let mut tid = 0u64;
    let mut counts = ThreadCounts::default();
    let size = std::ffi::c_int::try_from(std::mem::size_of::<ThreadCounts>()).ok()?;
    // SAFETY: `pthread_self` names the caller; the kernel writes at most
    // `size` bytes into `counts`, which outlives the call.
    let read = unsafe {
        libc::pthread_threadid_np(libc::pthread_self(), &raw mut tid) == 0
            && libc::proc_pidinfo(
                libc::getpid(),
                PROC_PIDTHREADCOUNTS,
                tid,
                (&raw mut counts).cast(),
                size,
            ) > 0
    };
    if !read {
        return None;
    }
    let levels = counts.levels.get(..usize::from(counts.len).min(LEVELS))?;
    Some(levels.iter().map(|l| l.instructions).sum())
}

/// Retired instructions of the calling thread. Not read on this OS.
#[cfg(not(target_os = "macos"))]
pub fn thread_instructions() -> Option<u64> {
    None
}

/// The 1-minute load average, if the OS reports it.
pub(crate) fn load_average() -> Option<f64> {
    let mut load = [0f64; 1];
    // SAFETY: the buffer holds the one sample requested.
    let n = unsafe { libc::getloadavg(load.as_mut_ptr(), 1) };
    (n == 1).then_some(load[0])
}
