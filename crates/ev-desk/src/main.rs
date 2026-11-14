//! ev's desktop viewer. See docs/ev-desk/README.md.

use std::process::ExitCode;

// the counting allocator reports allocations per frame in the scripted
// run and in the perf cases; counting is a thread-local increment.
#[global_allocator]
static ALLOCATOR: ev_gauge::alloc::Counting = ev_gauge::alloc::Counting;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    ExitCode::from(ev_desk::entry::run(&args))
}
