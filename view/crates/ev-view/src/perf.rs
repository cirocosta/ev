//! Render timings and frame counters. With `EV_VIEW_TRACE` set, a line
//! a second sums the frames and the parts of each render, so regressions
//! in smoothness show as numbers; `EV_VIEW_TRACE=json` writes the same as
//! one JSON object per line, for comparisons.
//!
//! The counters run always: the idle check in the tests asserts that a
//! window with nothing running draws no frames.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use gpui::{Animation, AnimationElement, AnimationExt, ElementId, IntoElement};

/// A frame at 120 Hz.
pub const FRAME_BUDGET: Duration = Duration::from_micros(8333);

#[derive(Default)]
struct Tally {
    count: u32,
    total: Duration,
    worst: Duration,
}

impl Tally {
    fn add(&mut self, took: Duration) {
        self.count += 1;
        self.total += took;
        self.worst = self.worst.max(took);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    Text,
    Json,
}

struct Trace {
    mode: Mode,
    since: Instant,
    parts: Vec<(&'static str, Tally)>,
    /// When the frame being drawn started, from the root's render.
    frame_start: Option<Instant>,
    frames: Tally,
    /// Frames of the last second longer than [`FRAME_BUDGET`].
    slow: u32,
    animated: u64,
}

/// What the window did since it opened.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counters {
    /// Frames drawn: each renders the root view.
    pub frames: u64,
    /// Frames an animation asked for, through [`animate`].
    pub animated: u64,
}

thread_local! {
    static TRACE: RefCell<Trace> = RefCell::new(Trace {
        mode: match std::env::var("EV_VIEW_TRACE").as_deref() {
            Err(_) => Mode::Off,
            Ok("json") => Mode::Json,
            Ok(_) => Mode::Text,
        },
        since: Instant::now(),
        parts: Vec::new(),
        frame_start: None,
        frames: Tally::default(),
        slow: 0,
        animated: 0,
    });
    static COUNTERS: Cell<Counters> = const {
        Cell::new(Counters { frames: 0, animated: 0 })
    };
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn counters() -> Counters {
    COUNTERS.get()
}

/// Whether render timings are on, so a frame can add what measures it.
pub fn tracing() -> bool {
    TRACE.with(|t| t.borrow().mode != Mode::Off)
}

/// Starts a frame; the root view calls it first thing in its render.
pub fn frame_start() {
    COUNTERS.with(|c| {
        let mut n = c.get();
        n.frames += 1;
        c.set(n);
    });
    TRACE.with(|t| {
        let mut t = t.borrow_mut();
        if t.mode != Mode::Off {
            t.frame_start = Some(Instant::now());
        }
    });
}

/// Ends the frame [`frame_start`] began, once the last element painted.
pub fn frame_end() {
    TRACE.with(|t| {
        let mut t = t.borrow_mut();
        if let Some(start) = t.frame_start.take() {
            let took = start.elapsed();
            t.frames.add(took);
            if took > FRAME_BUDGET {
                t.slow += 1;
            }
            t.flush();
        }
    });
}

/// Animates `element` like `with_animation`, counting the frames it asks
/// for, so that an animation left running in an idle window fails the
/// idle check. Use it for every animation in the viewer.
#[cfg_attr(not(test), allow(dead_code))]
pub fn animate<E: IntoElement + 'static>(
    element: E,
    id: impl Into<ElementId>,
    animation: Animation,
    animator: impl Fn(E, f32) -> E + 'static,
) -> AnimationElement<E> {
    let repeats = !animation.oneshot;
    element.with_animation(id, animation, move |element, delta| {
        // a finished one-shot animation draws its end without asking for
        // more frames.
        if repeats || delta < 1.0 {
            COUNTERS.with(|c| {
                let mut n = c.get();
                n.animated += 1;
                c.set(n);
            });
            TRACE.with(|t| t.borrow_mut().animated += 1);
        }
        animator(element, delta)
    })
}

/// Asks for another frame of the view being drawn, for work spread over
/// frames, counted as an animation frame so the idle check sees it.
pub fn next_frame(window: &mut gpui::Window) {
    COUNTERS.with(|c| {
        let mut n = c.get();
        n.animated += 1;
        c.set(n);
    });
    TRACE.with(|t| t.borrow_mut().animated += 1);
    window.request_animation_frame();
}

/// Times one render of `part`; the result is recorded when it drops.
pub struct Span {
    part: &'static str,
    start: Option<Instant>,
}

pub fn span(part: &'static str) -> Span {
    Span {
        part,
        start: tracing().then(Instant::now),
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some(start) = self.start else { return };
        let took = start.elapsed();
        TRACE.with(|t| {
            let mut t = t.borrow_mut();
            let index = if let Some(i) = t.parts.iter().position(|(p, _)| *p == self.part) {
                i
            } else {
                t.parts.push((self.part, Tally::default()));
                t.parts.len() - 1
            };
            t.parts[index].1.add(took);
            t.flush();
        });
    }
}

fn ms(d: Duration) -> f64 {
    (d.as_secs_f64() * 1e5).round() / 1e2
}

impl Trace {
    /// Prints the last second, once a second has passed.
    fn flush(&mut self) {
        if self.since.elapsed() < Duration::from_secs(1) {
            return;
        }
        let parts = self.parts.iter().filter(|(_, n)| n.count > 0);
        match self.mode {
            Mode::Off => {}
            Mode::Text => {
                let mut line = vec![format!(
                    "frames {}x worst {:.2}ms slow {} anim {}",
                    self.frames.count,
                    ms(self.frames.worst),
                    self.slow,
                    self.animated
                )];
                line.extend(parts.map(|(p, n)| {
                    format!(
                        "{p} {}x {:.2}ms worst {:.2}ms",
                        n.count,
                        ms(n.total),
                        ms(n.worst)
                    )
                }));
                eprintln!("ev-view trace: {}", line.join(" | "));
            }
            Mode::Json => {
                let parts: serde_json::Map<String, serde_json::Value> = parts
                    .map(|(p, n)| {
                        let tally = serde_json::json!({
                            "count": n.count,
                            "total_ms": ms(n.total),
                            "worst_ms": ms(n.worst),
                        });
                        ((*p).to_string(), tally)
                    })
                    .collect();
                let line = serde_json::json!({
                    "time": chrono::Utc::now().to_rfc3339(),
                    "frames": self.frames.count,
                    "frame_total_ms": ms(self.frames.total),
                    "frame_worst_ms": ms(self.frames.worst),
                    "frames_slow": self.slow,
                    "frame_budget_ms": ms(FRAME_BUDGET),
                    "animated": self.animated,
                    "parts": parts,
                });
                eprintln!("{line}");
            }
        }
        self.parts.clear();
        self.frames = Tally::default();
        self.slow = 0;
        self.animated = 0;
        self.since = Instant::now();
    }
}
