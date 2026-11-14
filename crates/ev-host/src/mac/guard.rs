//! The panic firewall. A panic must never unwind into Objective-C frames,
//! where it is undefined behavior, so every method that `AppKit` or
//! `QuartzCore` can call wraps its body in [`guard`]. A panic then prints
//! what happened and ends the process.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Runs `f`; if it panics, reports the panic and aborts.
pub(super) fn guard<R>(f: impl FnOnce() -> R) -> R {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(payload) => die(payload.as_ref()),
    }
}

/// Prints the panic message and aborts the process.
pub(super) fn die(payload: &dyn Any) -> ! {
    let what = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("(non-string payload)");
    eprintln!("ev-host: a callback panicked ({what}); aborting rather than unwind through AppKit");
    std::process::abort()
}
