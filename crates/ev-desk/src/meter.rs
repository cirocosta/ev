//! What a frame cost, as the scripted run, the trace line, and the perf
//! cases read it: CPU time of the UI thread's phases before the present,
//! the GPU time of the newest finished frame, and allocations on the UI
//! thread.
//!
//! A [`Script`], when one is installed, is called at the start of every
//! frame with the sample of the frame before, and steers the window
//! through its public methods; the window knows nothing about the run.

use std::fmt::Write as _;
use std::time::Duration;

use ev_host::Time;
use ev_ui::{Capture, FrameStats, Ui};

use crate::app::Desk;

/// What one finished frame cost, as the next frame sees it.
#[derive(Copy, Clone, Debug, Default)]
pub struct FrameSample {
    /// CPU time of the UI thread's phases before the present (input,
    /// build, layout, hash, paint), in nanoseconds.
    pub cpu: u64,
    /// GPU time of the newest completed frame, in nanoseconds.
    pub gpu: Option<u64>,
    /// Allocations on the UI thread between the previous frame's start
    /// and this one's: the whole previous frame cycle.
    pub allocs: u64,
    /// Time since the previous frame began, in nanoseconds.
    pub interval: u64,
    /// The present phase: encoding, and the wait for a drawable.
    pub present: u64,
    /// Time the window's callbacks took on the UI thread outside those
    /// phases, from the previous frame's start to this one's: wakes,
    /// events, timers, and what a frame does around its phases.
    pub between: u64,
}

/// Steers the window from frame callbacks.
pub trait Script {
    /// Called at the start of every frame, before the tree is built.
    /// `sample` describes the frame before, once there is one.
    fn frame(&mut self, desk: &mut Desk, ui: &mut Ui, sample: Option<&FrameSample>);

    #[cfg(all(target_os = "macos", feature = "perf"))]
    fn after_build(&mut self, _cx: &mut ev_ui::EventCx) {}

    #[cfg(all(target_os = "macos", feature = "perf"))]
    fn drain(&mut self, _desk: &mut Desk, _cx: &mut ev_ui::EventCx) {}
}

/// Where a captured frame goes.
pub type Sink = Box<dyn FnMut(u64, &Capture)>;

/// How often the trace line is rewritten.
const TRACE_EVERY: Duration = Duration::from_millis(250);
const WINDOW: usize = 128;

/// Measures frames and formats the trace line.
pub struct Meter {
    cpu: Vec<u64>,
    next: usize,
    allocs_before: u64,
    last_allocs: u64,
    /// Time in callbacks since the last sample.
    callbacks: Duration,
    previous_start: Option<Time>,
    text: String,
    text_at: Option<Time>,
    shown: bool,
}

impl Meter {
    /// A meter; `shown` says whether the trace line is kept.
    pub fn new(shown: bool) -> Self {
        Self {
            cpu: vec![0; WINDOW],
            next: 0,
            allocs_before: 0,
            last_allocs: 0,
            callbacks: Duration::ZERO,
            previous_start: None,
            text: String::with_capacity(200),
            text_at: None,
            shown,
        }
    }

    /// Adds the time one of the window's callbacks took.
    pub fn callback(&mut self, spent: Duration) {
        self.callbacks += spent;
    }

    /// What the frame before cost, from the stats and the allocator.
    #[allow(clippy::cast_possible_truncation)] // nanoseconds of a frame
    pub fn sample(&mut self, ui: &Ui) -> Option<FrameSample> {
        let allocs_now = ev_gauge::alloc::thread_counts().0;
        let delta = allocs_now - self.allocs_before;
        self.allocs_before = allocs_now;
        let start = ui.frame_time().now;
        let interval = self
            .previous_start
            .map_or(0, |p| start.since(p).as_nanos() as u64);
        self.previous_start = Some(start);
        let callbacks = std::mem::take(&mut self.callbacks).as_nanos() as u64;
        let stats: &FrameStats = ui.stats();
        if stats.frames == 0 {
            return None;
        }
        self.last_allocs = delta;
        let p = &stats.phases;
        // the present phase is left out: it blocks for the next drawable
        let cpu = p.input + p.build + p.layout + p.hash + p.paint;
        self.cpu[self.next] = cpu;
        self.next = (self.next + 1) % WINDOW;
        Some(FrameSample {
            cpu,
            gpu: stats.gpu_time.map(|d| d.as_nanos() as u64),
            allocs: delta,
            interval,
            present: p.render,
            between: callbacks.saturating_sub(cpu + p.render),
        })
    }

    /// The trace line, rewritten at most four times a second: its text
    /// changes, so it is shaped again, which is why it is not every frame.
    /// It ends with the driver's cause. For a wake, `woke` names the app
    /// check that requested a frame or the driver handling its own work.
    #[allow(clippy::cast_precision_loss)]
    pub fn line(&mut self, ui: &Ui, woke: &'static str) -> Option<&str> {
        if !self.shown {
            return None;
        }
        let now = ui.frame_time().now;
        if self.text_at.is_none_or(|t| now.since(t) >= TRACE_EVERY) {
            self.text_at = Some(now);
            let mut sorted = self.cpu.clone();
            sorted.sort_unstable();
            let at = |p: usize| sorted[(sorted.len() - 1) * p / 100] as f64 / 1e6;
            let stats = ui.stats();
            let gpu = stats.gpu_time.map_or(0.0, |d| d.as_secs_f64() * 1e3);
            self.text.clear();
            let _ = write!(
                self.text,
                "cpu {:.2}/{:.2} ms  gpu {gpu:.2} ms  frames {}  draws {}  instances {}  allocs {}",
                at(50),
                at(95),
                stats.frames,
                stats.render.draw_calls,
                stats.render.instances,
                self.last_allocs,
            );
            let cause = stats.cause;
            let _ = write!(self.text, "  why {cause}");
            if cause.kind == "wake" {
                let _ = write!(self.text, " {woke}");
            }
        }
        Some(&self.text)
    }
}
