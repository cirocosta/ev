//! The data plane's perf cases: `cargo run --release -p ev-live --features
//! perf --example perf [CASE_PREFIX...] [--rounds=N]`. The baseline path
//! comes from `EV_LIVE_BASELINE`.

use ev_gauge::alloc::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

fn main() {
    let path =
        std::env::var("EV_LIVE_BASELINE").unwrap_or_else(|_| "/tmp/ev-live-baseline.json".into());
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(i32::from(ev_gauge::main(
        ev_live::perf::CASES,
        std::path::Path::new(&path),
        &args,
    )));
}
