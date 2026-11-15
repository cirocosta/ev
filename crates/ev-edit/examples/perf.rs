//! `cargo run --release -p ev-edit --features perf --example perf [args]`.
//! The baseline path comes from `EV_EDIT_BASELINE`.

use ev_gauge::alloc::Counting;

#[global_allocator]
static ALLOC: Counting = Counting;

fn main() {
    let path =
        std::env::var("EV_EDIT_BASELINE").unwrap_or_else(|_| "/tmp/ev-edit-baseline.json".into());
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(i32::from(ev_gauge::main(
        ev_edit::perf::CASES,
        std::path::Path::new(&path),
        &args,
    )));
}
