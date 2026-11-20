//! Offscreen and native diagnostic entry. The normal binary has a separate preview command.

#[cfg(target_os = "linux")]
#[global_allocator]
static COUNTER: ev_gauge::alloc::Counting = ev_gauge::alloc::Counting;

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    ev_desk::linux_desk::capture()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This diagnostic example runs on Linux only.");
    std::process::exit(2);
}
