//! Benchmark drawing waits for document resources outside the frame timer.

use ev_gui::{AnyWindowHandle, App, Entity, Render};
pub use ev_view_ui::bench::{Case, Sample, Timer, WINDOW, close, headless, represent, window};

/// Draws a frame after pending diagram layers have settled.
pub fn draw(cx: &mut App, window: impl Into<AnyWindowHandle>) -> Sample {
    crate::diagram::settle(cx);
    ev_view_ui::bench::draw(cx, window)
}

/// Renders a frame, as the display shows it, after pending diagram layers
/// have settled.
pub fn render(cx: &mut App, window: impl Into<AnyWindowHandle>) -> Sample {
    crate::diagram::settle(cx);
    ev_view_ui::bench::render(cx, window)
}

/// The first frame of `n` windows whose root views `build` makes, then
/// closes them. macOS draws a window's first frame as it opens, so each
/// sample times opening the hidden window, about 6 ms (`window.open`),
/// and drawing it until it is ready.
pub fn first_frames<V: Render + 'static>(
    cx: &mut App,
    n: usize,
    mut build: impl FnMut(&mut App) -> Entity<V>,
) -> Vec<Sample> {
    (0..n)
        .map(|_| {
            let view = build(cx);
            let start = Timer::start();
            let window = window(cx, |_, _| view);
            draw(cx, window);
            let took = start.stop();
            close(cx, window);
            took
        })
        .collect()
}
