//! Render timings and frame counters. `EV_VIEW_TRACE` turns tracing on;
//! it takes a comma-separated list of outputs:
//!
//! - `1` (or anything else): a line a second on stderr sums the frames,
//!   their phases and the parts of each render, so regressions in
//!   smoothness show as numbers; `json` writes the same as one JSON
//!   object per line, for comparisons.
//! - `signpost`: `os_signpost` intervals for each frame, phase and span,
//!   which Instruments shows in its Points of Interest track and `log
//!   stream --signpost` prints.
//! - `chrome:PATH`: a Chrome trace event file of the same intervals,
//!   with the instructions each frame retired and the GPU's busy time,
//!   for Perfetto (ui.perfetto.dev).
//! - `presentations`: only with a successfully opened `chrome:PATH`, adds
//!   bounded submission/callback details. Zero native times mean unavailable;
//!   loss counters and unmatched sequences mean incomplete coverage. Drains
//!   need subsequent activity; neither CPU-only tracing nor idle frames change.
//!   Match renderer/sequence pairs and sort positive `presentation` timestamps
//!   for cadence; reused scenes do not imply changing pixels. Clock uncertainty
//!   is a single bracket, not a drift estimate or a GPU execution measurement.
//!
//! A frame's phases come from the root view: `layout` from its render
//! until the first element prepaints (nested views render as they are
//! laid out), `prepaint` until the last element prepaints, `paint` from
//! the first element's paint to the last's. A build with the `trace`
//! feature adds GPUI's own spans: `gpui draw`, `gpui present` (handing
//! the scene to Metal) and `gpui event` (dispatching an input event).
//! Once a second, the trace reads the GPU time the process used.
//!
//! With tracing on, the steps of startup print once each, with the time
//! since `main` began: the fonts, the window, the first frame, the first
//! listing, and the first frame that draws it.
//!
//! The counters run always: the idle check in the tests asserts that a
//! window with nothing running draws no frames.

mod chrome;
pub mod cpu;
#[cfg(target_os = "macos")]
mod gpu;
#[cfg(feature = "trace")]
mod gpui_spans;
mod presentations;
#[cfg(target_os = "macos")]
mod signpost;
#[cfg(not(target_os = "macos"))]
mod unavailable;
#[cfg(not(target_os = "macos"))]
use unavailable::{gpu, signpost};

use std::cell::{Cell, RefCell};
use std::ffi::CStr;
use std::fmt::Write as _;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use ev_gui::{Animation, AnimationElement, AnimationExt, ElementId, IntoElement};

use chrome::Chrome;
use signpost::Signposts;

/// A frame at 120 Hz.
const FRAME_BUDGET: Duration = Duration::from_micros(8333);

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

/// What the per-second lines on stderr look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Print {
    Off,
    Text,
    Json,
}

/// An interval being timed: when it began, its signpost's id, and
/// what the thread had retired then, for intervals whose instructions
/// a Chrome trace shows.
#[derive(Clone, Copy)]
struct Open {
    name: &'static CStr,
    start: Instant,
    signpost: u64,
    cpu: Option<cpu::Count>,
}

/// Whether an interval's instructions and cycles go into the trace:
/// a frame's, its phases' and GPUI's, not each view's.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Counted {
    Yes,
    No,
}

/// The frame being drawn, from the root's render.
struct Frame {
    open: Open,
    /// The phase it is in.
    phase: Option<Open>,
}

struct Trace {
    on: bool,
    print: Print,
    signposts: Option<Signposts>,
    chrome: Option<Chrome>,
    presentations: Option<presentations::Presentations>,
    since: Instant,
    parts: Vec<(&'static CStr, Tally)>,
    frame: Option<Frame>,
    frames: Tally,
    /// Frames of the last second longer than [`FRAME_BUDGET`].
    slow: u32,
    animated: u64,
    /// The process's GPU time: where to read it, and the last reading.
    gpu: Option<gpu::Gpu>,
    gpu_ns: Option<u64>,
    /// GPUI spans entered and not yet left.
    #[cfg(feature = "trace")]
    gpui: Vec<Open>,
    /// Startup steps printed so far, and the one the next frame ends.
    steps: Vec<&'static str>,
    next_frame_step: Option<&'static str>,
}

/// When `main` began.
static STARTED: OnceLock<Instant> = OnceLock::new();

/// What the display reported since the last line: frames presented and
/// dropped, and the presented ones' time from commit to the screen.
#[derive(Default)]
struct DisplayReports {
    presented: u64,
    dropped: u64,
    total_us: u64,
    worst_us: u64,
}

static DISPLAY_REPORTS: Mutex<DisplayReports> = Mutex::new(DisplayReports {
    presented: 0,
    dropped: 0,
    total_us: 0,
    worst_us: 0,
});

/// Notes a display report; the renderer calls it on any thread.
fn presented(report: ev_gui::Presented) {
    let mut reports = DISPLAY_REPORTS.lock().unwrap();
    match report.latency {
        Some(seconds) => {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let us = (seconds.max(0.) * 1e6) as u64;
            reports.presented += 1;
            reports.total_us += us;
            reports.worst_us = reports.worst_us.max(us);
        }
        None => {
            reports.dropped += 1;
        }
    }
}

/// The display's reports since the last call: presented, dropped, and the
/// mean and worst time to the screen.
fn display_reports() -> (u64, u64, Duration, Duration) {
    // a report's count and latency belong to the same reporting interval.
    let reports = std::mem::take(&mut *DISPLAY_REPORTS.lock().unwrap());
    let mean = reports.total_us.checked_div(reports.presented).unwrap_or(0);
    (
        reports.presented,
        reports.dropped,
        Duration::from_micros(mean),
        Duration::from_micros(reports.worst_us),
    )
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
        on: false,
        print: Print::Off,
        signposts: None,
        chrome: None,
        presentations: None,
        since: Instant::now(),
        parts: Vec::new(),
        frame: None,
        frames: Tally::default(),
        slow: 0,
        animated: 0,
        gpu: None,
        gpu_ns: None,
        #[cfg(feature = "trace")]
        gpui: Vec::new(),
        steps: Vec::new(),
        next_frame_step: None,
    });
    static COUNTERS: Cell<Counters> = const {
        Cell::new(Counters { frames: 0, animated: 0 })
    };
}

pub fn counters() -> Counters {
    COUNTERS.get()
}

/// Whether render timings are on, so a frame can add what measures it.
pub fn tracing() -> bool {
    TRACE.with(|t| t.borrow().on)
}

/// Notes when the process began and sets up the outputs
/// `EV_VIEW_TRACE` asks for, on the thread that draws; `main` calls it
/// first.
pub fn started() {
    let since = *STARTED.get_or_init(Instant::now);
    let Ok(spec) = std::env::var("EV_VIEW_TRACE") else {
        return;
    };
    TRACE.with(|t| {
        let mut t = t.borrow_mut();
        t.on = true;
        let mut print = None;
        for output in spec.split(',').map(str::trim) {
            if output == "signpost" {
                t.signposts = Signposts::new();
            } else if let Some(path) = output.strip_prefix("chrome:") {
                match Chrome::create(path, since) {
                    Ok(chrome) => t.chrome = Some(chrome),
                    Err(err) => eprintln!("ev-view trace: {path}: {err}"),
                }
            } else if output == "presentations" {
                // activated below, only after the Chrome sink opened.
            } else if output == "json" {
                print = Some(Print::Json);
            } else {
                print = Some(Print::Text);
            }
        }
        ev_gui::observe_presents(presented);
        if presentations::requested(&spec, t.chrome.is_some()) {
            t.presentations = Some(presentations::Presentations::enable());
        }
        let quiet = t.signposts.is_some() || t.chrome.is_some();
        t.print = print.unwrap_or(if quiet { Print::Off } else { Print::Text });
        let mut gpu = gpu::Gpu::new();
        t.gpu_ns = gpu.busy_ns();
        t.gpu = Some(gpu);
    });
    #[cfg(feature = "trace")]
    gpui_spans::install();
}

/// Prints, once, that startup reached `step`.
pub fn startup(step: &'static str) {
    TRACE.with(|t| t.borrow_mut().step(step));
}

/// Prints, once, that startup reached `step` when the next frame ends.
pub fn startup_frame(step: &'static str) {
    TRACE.with(|t| {
        let mut t = t.borrow_mut();
        if t.on && !t.steps.contains(&step) && t.next_frame_step.is_none() {
            t.next_frame_step = Some(step);
        }
    });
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
        if t.on {
            let open = t.open(c"frame", Counted::Yes);
            t.frame = Some(Frame { open, phase: None });
            t.phase(Some(c"layout"));
        }
    });
}

/// The frame's elements begin to prepaint: layout is done.
pub fn prepaint_start() {
    TRACE.with(|t| t.borrow_mut().phase(Some(c"prepaint")));
}

/// The frame's last element prepainted.
pub fn prepaint_end() {
    TRACE.with(|t| t.borrow_mut().phase(None));
}

/// The frame's elements begin to paint.
pub fn paint_start() {
    TRACE.with(|t| t.borrow_mut().phase(Some(c"paint")));
}

/// Ends the frame [`frame_start`] began, once the last element painted.
pub fn frame_end() {
    TRACE.with(|t| {
        let mut t = t.borrow_mut();
        t.phase(None);
        let Some(frame) = t.frame.take() else { return };
        let took = frame.open.start.elapsed();
        t.frames.add(took);
        t.close(frame.open, "frame", false);
        if took > FRAME_BUDGET {
            t.slow += 1;
        }
        t.step("first frame");
        if let Some(step) = t.next_frame_step.take() {
            t.step(step);
        }
        t.flush();
    });
}

/// GPUI entered one of its spans that a trace shows.
#[cfg(feature = "trace")]
fn enter_gpui(name: &'static CStr) {
    TRACE.with(|t| {
        let mut t = t.borrow_mut();
        let open = t.open(name, Counted::Yes);
        t.gpui.push(open);
    });
}

/// GPUI left one of its spans.
#[cfg(feature = "trace")]
fn exit_gpui(name: &'static CStr) {
    TRACE.with(|t| {
        let mut t = t.borrow_mut();
        if let Some(i) = t.gpui.iter().rposition(|open| open.name == name) {
            let open = t.gpui.remove(i);
            t.close(open, "gpui", true);
        }
    });
}

/// Animates `element` like `with_animation`, counting the frames it asks
/// for, so that an animation left running in an idle window fails the
/// idle check. Use it for every animation in the viewer.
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
            count_animated();
        }
        animator(element, delta)
    })
}

/// Asks for another frame that draws `view` again, for work spread over
/// frames, counted as an animation frame so the idle check sees it.
pub fn next_frame(window: &mut ev_gui::Window, view: ev_gui::EntityId) {
    count_animated();
    window.on_next_frame(move |_, cx| cx.notify(view));
}

fn count_animated() {
    COUNTERS.with(|c| {
        let mut n = c.get();
        n.animated += 1;
        c.set(n);
    });
    TRACE.with(|t| t.borrow_mut().animated += 1);
}

/// Times one render of `part`; the result is recorded when it drops.
pub struct Span {
    open: Option<Open>,
}

pub fn span(part: &'static CStr) -> Span {
    let open = TRACE.with(|t| {
        let mut t = t.borrow_mut();
        t.on.then(|| t.open(part, Counted::No))
    });
    Span { open }
}

impl Drop for Span {
    fn drop(&mut self) {
        let Some(open) = self.open else { return };
        TRACE.with(|t| {
            let mut t = t.borrow_mut();
            t.close(open, "view", true);
            t.flush();
        });
    }
}

fn ms(d: Duration) -> f64 {
    (d.as_secs_f64() * 1e5).round() / 1e2
}

/// A part's name, for the lines on stderr and the Chrome trace.
fn name(part: &CStr) -> &str {
    part.to_str().unwrap_or("?")
}

impl Trace {
    /// Starts timing an interval named `name`.
    fn open(&mut self, name: &'static CStr, counted: Counted) -> Open {
        let signpost = self.signposts.as_mut().map_or(0, |s| s.begin(name));
        let cpu = (counted == Counted::Yes && self.chrome.is_some())
            .then(cpu::counted)
            .filter(|count| count.instructions > 0);
        Open {
            name,
            start: Instant::now(),
            signpost,
            cpu,
        }
    }

    /// Ends an interval [`Trace::open`] began, in the outputs and, if
    /// `tally`, in its part's tally.
    fn close(&mut self, open: Open, cat: &str, tally: bool) {
        let took = open.start.elapsed();
        if let Some(signposts) = &self.signposts {
            signposts.end(open.name, open.signpost);
        }
        if let Some(chrome) = &mut self.chrome {
            let args = open.cpu.map_or_else(String::new, |was| {
                let spent = cpu::counted() - was;
                format!(
                    "\"instructions\":{},\"cycles\":{},\"e_cycles\":{}",
                    spent.instructions, spent.cycles, spent.e_cycles
                )
            });
            chrome.complete(name(open.name), cat, open.start, &args);
        }
        if !tally {
            return;
        }
        let index = if let Some(i) = self.parts.iter().position(|(p, _)| *p == open.name) {
            i
        } else {
            self.parts.push((open.name, Tally::default()));
            self.parts.len() - 1
        };
        self.parts[index].1.add(took);
    }

    /// Ends the frame's phase, if one is open, and begins `next`.
    fn phase(&mut self, next: Option<&'static CStr>) {
        let Some(frame) = &mut self.frame else { return };
        let ended = frame.phase.take();
        if let Some(open) = ended {
            self.close(open, "phase", true);
        }
        if let Some(next) = next {
            let open = self.open(next, Counted::Yes);
            if let Some(frame) = &mut self.frame {
                frame.phase = Some(open);
            }
        }
    }

    fn step(&mut self, step: &'static str) {
        if !self.on || self.steps.contains(&step) {
            return;
        }
        self.steps.push(step);
        if let Some(chrome) = &mut self.chrome {
            chrome.instant(step);
        }
        let since = STARTED.get().map_or(Duration::ZERO, Instant::elapsed);
        match self.print {
            Print::Off => {}
            Print::Text => eprintln!("ev-view startup: {step} at {:.1}ms", ms(since)),
            Print::Json => {
                let unix = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default();
                let line = serde_json::json!({
                    "startup": step,
                    "ms": ms(since),
                    "unix_ms": ms(unix),
                });
                eprintln!("{line}");
            }
        }
    }

    /// Prints the last second, once a second has passed.
    fn flush(&mut self) {
        if self.since.elapsed() < Duration::from_secs(1) {
            return;
        }
        let gpu_ns = self.gpu.as_mut().and_then(gpu::Gpu::busy_ns);
        let gpu = match (self.gpu_ns, gpu_ns) {
            (Some(was), Some(now)) => Some(Duration::from_nanos(now.saturating_sub(was))),
            _ => None,
        };
        self.gpu_ns = gpu_ns;
        let (presents, dropped, glass, glass_worst) = display_reports();
        if let Some(chrome) = &mut self.chrome {
            if let Some(presentations) = &mut self.presentations {
                presentations.drain(chrome);
            }
            if let Some(gpu) = gpu {
                chrome.counter("gpu", &format!("\"busy_ms\":{:.2}", ms(gpu)));
            }
            chrome.counter(
                "display",
                &format!("\"presented\":{presents},\"dropped\":{dropped}"),
            );
            chrome.flush();
        }
        let parts = self.parts.iter().filter(|(_, n)| n.count > 0);
        match self.print {
            Print::Off => {}
            Print::Text => {
                let mut line = format!(
                    "frames {}x worst {:.2}ms slow {} anim {} gpu {}",
                    self.frames.count,
                    ms(self.frames.worst),
                    self.slow,
                    self.animated,
                    gpu.map_or_else(|| "n/a".into(), |gpu| format!("{:.2}ms", ms(gpu))),
                );
                if presents + dropped > 0 {
                    let _ = write!(
                        line,
                        " | shown {presents} dropped {dropped} to glass {:.2}ms worst {:.2}ms",
                        ms(glass),
                        ms(glass_worst),
                    );
                }
                for (p, n) in parts {
                    let _ = write!(
                        line,
                        " | {} {}x {:.2}ms worst {:.2}ms",
                        name(p),
                        n.count,
                        ms(n.total),
                        ms(n.worst)
                    );
                }
                eprintln!("ev-view trace: {line}");
            }
            Print::Json => {
                let parts: serde_json::Map<String, serde_json::Value> = parts
                    .map(|(p, n)| {
                        let tally = serde_json::json!({
                            "count": n.count,
                            "total_ms": ms(n.total),
                            "worst_ms": ms(n.worst),
                        });
                        (name(p).to_string(), tally)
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
                    "gpu_ms": gpu.map(ms),
                    "presented": presents,
                    "dropped": dropped,
                    "to_glass_ms": ms(glass),
                    "to_glass_worst_ms": ms(glass_worst),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_reports_keep_each_frames_latency_with_its_count() {
        let _ = display_reports();
        let ready = std::sync::Barrier::new(2);
        let mut total = 0;
        std::thread::scope(|scope| {
            scope.spawn(|| {
                ready.wait();
                for _ in 0..100_000 {
                    presented(ev_gui::Presented {
                        latency: Some(0.001),
                    });
                }
            });
            ready.wait();
            for _ in 0..100_000 {
                let (count, dropped, mean, worst) = display_reports();
                total += count;
                assert_eq!(dropped, 0);
                let expected = Duration::from_micros(if count == 0 { 0 } else { 1000 });
                assert_eq!(mean, expected);
                assert_eq!(worst, expected);
            }
        });
        total += display_reports().0;
        assert_eq!(total, 100_000);
    }
}
