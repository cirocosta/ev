//! ev's desktop viewer. See docs/ev-desk/README.md.

use std::process::ExitCode;

// perf builds count allocations per sample.
#[cfg(feature = "perf")]
#[global_allocator]
static ALLOCATOR: ev_gauge::alloc::Counting = ev_gauge::alloc::Counting;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    ExitCode::from(ev_desk::app::run(&args))
}
