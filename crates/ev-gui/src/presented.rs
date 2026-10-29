//! What the display reports about each frame presented: when it reached
//! the screen, or that the system dropped it.

use std::sync::OnceLock;

/// The display's report on one presented frame.
#[derive(Clone, Copy, Debug)]
pub struct Presented {
    /// Seconds from committing the frame to the GPU until it reached the
    /// screen; none when the system dropped it instead.
    pub latency: Option<f64>,
}

static OBSERVER: OnceLock<fn(Presented)> = OnceLock::new();

/// Has the renderer report every frame it presents to `observer`, which
/// may run on any thread. Only the first observer counts. Until one is
/// set, frames ask the display for nothing.
pub fn observe_presents(observer: fn(Presented)) {
    let _ = OBSERVER.set(observer);
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn present_observer() -> Option<fn(Presented)> {
    OBSERVER.get().copied()
}
