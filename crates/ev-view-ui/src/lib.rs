//! Shared GPUI controls, text input, assets, and viewer instrumentation.

#[cfg(feature = "perf")]
pub mod bench;
pub mod border;
pub mod controls;
pub mod conversation;
pub mod editor;
pub mod icons;
pub mod perf;
pub mod selection;
pub mod theme;

// headless workload tests count allocations in their own test executable.
#[cfg(all(test, feature = "perf"))]
#[global_allocator]
static ALLOCATOR: bench::alloc::Counting = bench::alloc::Counting;
