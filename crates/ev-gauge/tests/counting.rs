//! The counting allocator and the instruction counter, installed for real.

use ev_gauge::alloc::{self, Counting};
use ev_gauge::{cpu, measure};

#[global_allocator]
static ALLOC: Counting = Counting;

#[test]
fn installed_is_detected() {
    assert!(alloc::installed());
}

#[test]
fn one_allocation_of_known_size() {
    let (v, sample) = measure(|| Vec::<u8>::with_capacity(64));
    assert_eq!(sample.allocs, 1);
    assert_eq!(sample.alloc_bytes, 64);
    drop(v);
}

#[test]
fn no_allocation_counts_zero() {
    let (_, sample) = measure(|| std::hint::black_box(1 + 1));
    assert_eq!(sample.allocs, 0);
    assert_eq!(sample.alloc_bytes, 0);
}

#[test]
fn other_threads_do_not_leak_in() {
    let ((), sample) = measure(|| {
        std::thread::spawn(|| {
            let v: Vec<u64> = Vec::with_capacity(1000);
            std::hint::black_box(v);
        })
        .join()
        .unwrap();
    });
    // spawning and joining allocate on this thread too, but the
    // other thread's 8000 bytes are not among them.
    assert!(sample.alloc_bytes < 8000, "{sample:?}");
}

#[test]
fn realloc_counts_once() {
    let mut v: Vec<u8> = Vec::with_capacity(8);
    let ((), sample) = measure(|| v.reserve_exact(4096));
    assert_eq!(sample.allocs, 1);
}

#[cfg(target_os = "macos")]
#[test]
fn instructions_grow_with_work() {
    let before = cpu::thread_instructions().expect("per-thread counters");
    let mut x = 0u64;
    for i in 0..1_000_000u64 {
        x = std::hint::black_box(x.wrapping_add(i));
    }
    let after = cpu::thread_instructions().unwrap();
    assert!(after - before > 1_000_000, "{before} -> {after}");
    let ((), sample) = measure(|| {
        for i in 0..100_000u64 {
            x = std::hint::black_box(x.wrapping_add(i));
        }
    });
    assert!(sample.instructions > 100_000, "{sample:?}");
}

#[cfg(not(target_os = "macos"))]
#[test]
fn instructions_are_optional() {
    // Linux reads none; the call must still be safe.
    let _ = cpu::thread_instructions();
}
