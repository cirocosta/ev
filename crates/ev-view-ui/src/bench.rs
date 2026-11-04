//! Shared UI benchmark samples, timers, and hidden-window helpers.

use std::time::{Duration, Instant};

use ev_gui::{
    AnyWindowHandle, App, Bounds, Entity, Render, Window, WindowBounds, WindowHandle,
    WindowOptions, px, size,
};

use crate::perf::cpu;

pub mod alloc;
pub mod headless;
#[cfg(feature = "alloc-sites")]
pub mod sites;
/// Without the `alloc-sites` feature, sampling is off and costs the
/// counting allocator nothing.
#[cfg(not(feature = "alloc-sites"))]
pub mod sites {
    pub fn start() -> bool {
        if std::env::var_os("EV_ALLOC_SITES").is_some() {
            eprintln!("ev-view perf: EV_ALLOC_SITES needs --features alloc-sites");
            std::process::exit(2);
        }
        false
    }
    pub const fn on() -> bool {
        false
    }
    pub fn timing(_: bool) {}
    pub fn report(_: &str, _: bool) {}
    pub fn alloc(_: usize) {}
    pub fn realloc(_: usize, _: usize) {}
    pub fn free() {}
}

/// Default permitted allocation drift for a case.
const ALLOC_TOLERANCE: f64 = 0.01;

/// One thing to time.
#[must_use]
pub struct Case {
    /// `area.what`, the key in the baseline.
    pub name: &'static str,
    /// The p95 a case must stay under, whatever the baseline says.
    pub budget: Duration,
    /// Overrides the runner's timing tolerance for a noisy case.
    pub tolerance: Option<f64>,
    /// Overrides [`ALLOC_TOLERANCE`]; `None` reports allocations
    /// without a gate, for work that a time budget splits into frames.
    pub alloc_tolerance: Option<f64>,
    /// Returns one sample per frame or unit of work.
    pub run: fn(&mut App) -> Vec<Sample>,
}

impl Case {
    pub const fn new(name: &'static str, budget_us: u64, run: fn(&mut App) -> Vec<Sample>) -> Self {
        Self {
            name,
            budget: Duration::from_micros(budget_us),
            tolerance: None,
            alloc_tolerance: Some(ALLOC_TOLERANCE),
            run,
        }
    }

    /// Allows `fraction` more allocations than the baseline, for work
    /// that a time budget splits into frames.
    pub const fn allocs_vary(self, fraction: f64) -> Self {
        Self {
            alloc_tolerance: Some(fraction),
            ..self
        }
    }

    /// Reports allocations without a gate, for samples whose work a
    /// time budget cuts, such as each frame of a layout over frames.
    pub const fn allocs_ungated(self) -> Self {
        Self {
            alloc_tolerance: None,
            ..self
        }
    }
}

/// The size of the window the cases draw in, as the app opens.
pub const WINDOW: (f32, f32) = (1440., 900.);

/// Opens a hidden window whose root view `build` makes.
pub fn window<V: Render + 'static>(
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> WindowHandle<V> {
    let bounds = Bounds::centered(None, size(px(WINDOW.0), px(WINDOW.1)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            show: false,
            focus: false,
            ..Default::default()
        },
        |window, cx| build(window, cx),
    )
    .expect("open a window")
}

/// Draws a frame of `window` as ev-gui does for the display: render,
/// layout, prepaint and paint, then drops the frame's elements.
pub fn draw(cx: &mut App, window: impl Into<AnyWindowHandle>) -> Sample {
    window
        .into()
        .update(cx, |_, window, cx| {
            let start = Timer::start();
            window.draw(cx).clear();
            start.stop()
        })
        .expect("draw the window")
}

/// Draws a frame of `window` as [`draw`] does, then renders it as
/// presenting it would, off the screen; the sample holds the CPU work of
/// both and how long the GPU took.
pub fn render(cx: &mut App, window: impl Into<AnyWindowHandle>) -> Sample {
    window
        .into()
        .update(cx, |_, window, cx| {
            let start = Timer::start();
            window.draw(cx).clear();
            let gpu = window.draw_offscreen();
            let mut sample = start.stop();
            sample.gpu = gpu.unwrap_or_default();
            sample
        })
        .expect("render the window")
}

/// Renders the last frame of `window` again, as the display link does
/// for a second after input, without drawing a new one.
pub fn represent(cx: &mut App, window: impl Into<AnyWindowHandle>) -> Sample {
    window
        .into()
        .update(cx, |_, window, _| {
            let start = Timer::start();
            let gpu = window.draw_offscreen();
            let mut sample = start.stop();
            sample.gpu = gpu.unwrap_or_default();
            sample
        })
        .expect("render the window")
}

/// One sample of a case: how long it took and what it allocated.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sample {
    pub took: Duration,
    /// On the thread that timed it: the work of a frame runs there.
    pub allocs: alloc::Count,
    /// What that thread retired meanwhile.
    pub cpu: cpu::Count,
    /// How long the GPU took to draw it, for cases that render.
    pub gpu: Duration,
}

impl std::ops::Add for Sample {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            took: self.took + other.took,
            allocs: self.allocs + other.allocs,
            cpu: self.cpu + other.cpu,
            gpu: self.gpu + other.gpu,
        }
    }
}

/// The average of a sample that ran its work `n` times.
impl std::ops::Div<u32> for Sample {
    type Output = Self;

    fn div(self, n: u32) -> Self {
        Self {
            took: self.took / n,
            allocs: self.allocs / n,
            cpu: self.cpu / n,
            gpu: self.gpu / n,
        }
    }
}

impl std::iter::Sum for Sample {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::default(), |a, b| a + b)
    }
}

impl<'a> std::iter::Sum<&'a Sample> for Sample {
    fn sum<I: Iterator<Item = &'a Self>>(iter: I) -> Self {
        iter.copied().sum()
    }
}

/// Times one sample of a case and counts what it allocates.
pub struct Timer {
    allocs: alloc::Count,
    cpu: cpu::Count,
    start: Instant,
}

impl Timer {
    pub fn start() -> Self {
        sites::timing(true);
        let cpu = cpu::counted();
        Self {
            allocs: alloc::counted(),
            cpu,
            start: Instant::now(),
        }
    }

    pub fn stop(self) -> Sample {
        let took = self.start.elapsed();
        sites::timing(false);
        let allocs = alloc::counted() - self.allocs;
        Sample {
            took,
            allocs,
            cpu: cpu::counted() - self.cpu,
            gpu: Duration::ZERO,
        }
    }
}

/// Closes a window a case opened.
pub fn close(cx: &mut App, window: impl Into<AnyWindowHandle>) {
    let _ = window
        .into()
        .update(cx, |_, window, _| window.remove_window());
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
