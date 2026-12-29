//! The design's cases for the whole window (`docs/architecture.md`),
//! run by `ev-view perf` through `ev-gauge` together with the other
//! crates' cases.
//!
//! A sample is one frame of the real [`Desk`] as the UI thread pays for
//! it: the scripted host delivers the frame, the driver builds, lays out,
//! paints and encodes it. With a Metal device the frame is rendered with
//! Metal and CoreText into an offscreen 2400 x 1600 target (the GPU is
//! awaited after the sample, outside the timing); without one, with the
//! null presenter and the fixed-metrics shaper, and the numbers say less.
//! The data plane runs for real on its own threads: a firehose per case,
//! with the case's load. Prepared rows come from an inline pool that runs
//! between samples, so a sample never waits for a worker.
//!
//! Every world is built inside the case, once per round, so a case does
//! not inherit another's rows or tabs.

// fixture arithmetic on counts far below any precision limit
#![allow(clippy::cast_precision_loss)]

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use ev_draw::arena::{Arena, HeapBlocks};
use ev_draw::atlas::Atlas;
use ev_draw::render::NullRenderer;
use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
use ev_gauge::{Case, Run};
use ev_host::{Appearance, Event, Script, WindowId, WindowOptions};
use ev_live::{Firehose, Params, Status};
use ev_ui::surface::Pool;
use ev_ui::{Context, Driver, FrameStats, NullPresenter, Presentation, Presenter};

use crate::app::Desk;
use crate::showcase;

mod preview_expand;
mod review;
#[cfg(test)]
mod tests;

pub(crate) use review::CASES as REVIEW_CASES;

/// The window's cases, with p95 budgets in microseconds.
pub const CASES: &[Case] = &[
    Case::new("desk.firehose", 1500, firehose),
    Case::new("desk.scroll", 150, scroll).zero_alloc(),
    Case::new("desk.stream", 600, stream),
    Case::new("desk.search_tail_50k", 0, search_tail).report_only(),
    Case::new("desk.directory_50k", 20_000, directory_50k),
    Case::new("desk.open_300k", 8000, open_300k),
    Case::new("desk.tab_switch", 400, tab_switch),
    Case::new("desk.tab_catch_up", 4000, tab_catch_up),
    Case::new("desk.resize", 500, resize),
    Case::new("desk.idle", 30, idle).zero_alloc(),
    Case::new("desk.fetch_after_fold", 400, fetch_after_fold),
    Case::new("desk.palette_all_1k", 2000, palette_all_1k),
    Case::new("desk.palette_all_10k", 2000, palette_all_10k),
    Case::new("desk.palette_all_50k", 4000, palette_all_50k),
    Case::new("desk.palette_query_1k", 2000, palette_query_1k),
    Case::new("desk.palette_query_10k", 2000, palette_query_10k),
    Case::new("desk.palette_query_50k", 4000, palette_query_50k),
    Case::new("desk.palette_files_1k", 2000, palette_files_1k),
    Case::new("desk.palette_files_10k", 2000, palette_files_10k),
    Case::new("desk.palette_files_50k", 4000, palette_files_50k),
    Case::new("desk.palette_steady", 1500, palette_steady).zero_alloc(),
    Case::new("desk.palette_keystroke", 2000, palette_keystroke),
    Case::new("desk.palette_type", 2000, palette_type),
    Case::new("desk.mention_dir_keystroke", 1000, mention_dir_keystroke),
    Case::new("desk.terminal_busy", 1000, terminal_busy),
    // the editor's own budgets (`edit.type`, `edit.scroll`): measured with the
    // window around it, p95 was 54 us and 35 us (load 21), so the window adds
    // nothing to promise away
    Case::new("desk.draft_type_10k", 100, draft_type_10k),
    Case::new("desk.draft_scroll_10k", 60, draft_scroll_10k).zero_alloc(),
    // first measured report-only (load 6.9, M4 Pro): scrolling a preview
    // of 3405 lines at 46 us p95 with no allocation, an edit of a 205 KB
    // document shown at 2.7 ms p95.
    // keep the near-4k workload for comparisons with the measured baseline.
    Case::new("desk.preview_scroll_4k", 150, preview_scroll_4k).zero_alloc(),
    Case::new("desk.preview_edit_200k", 8000, preview_edit_200k),
    Case::new("desk.preview_edit_ui_50k", 0, |run| {
        preview_edit_ui(run, 50 * 1024);
    })
    .report_only(),
    Case::new("desk.preview_edit_ui_200k", 0, |run| {
        preview_edit_ui(run, 200 * 1024);
    })
    .report_only(),
    // existing open/resize budgets; no measured speed claim yet.
    Case::new("desk.preview_expand_open", 8000, preview_expand::open),
    Case::new("desk.preview_expand_resize", 500, preview_expand::resize),
    // moving the chart lays out the spans in view, a few per point
    Case::new("desk.timeline_pan_50k", 150, timeline_pan_50k).zero_alloc(),
    Case::new("desk.timeline_zoom_50k", 150, timeline_zoom_50k).zero_alloc(),
    Case::new("desk.timeline_overview_100", 150, timeline_overview_100).zero_alloc(),
    Case::new("desk.timeline_overview_100k", 150, timeline_overview_100k).zero_alloc(),
    Case::new(
        "desk.archives_10k_scroll",
        ARCHIVES_BUDGET,
        archives_10k_scroll,
    )
    .zero_alloc(),
    // first measured report-only (load 6.5, M4 Pro): the frame that takes
    // a poll with four full charts at 54 us p95, laying 482 quads; the
    // budget is that of its neighbour `desk.scroll`
    Case::new("desk.machine_page", 150, machine_page),
];

const WIDTH: f32 = 1200.0;
const HEIGHT: f32 = 800.0;
const SAMPLES: usize = 300;
/// Wheel steps of 40 px in the scroll case: 4,800 px, under the ten
/// screens a surface keeps prepared.
const STEPS: usize = 120;

/// What a world is made of.
#[derive(Copy, Clone)]
struct Spec {
    sessions: usize,
    summary: f64,
    follows: usize,
    events: f64,
    replay: usize,
    paused: bool,
    /// Archived sessions the source lists instead of the firehose's
    /// (zero: the firehose's own).
    archived: usize,
    /// A session of this many timed turns, about ten spans each, instead
    /// of the firehose's (zero: the firehose's own).
    timed: usize,
    directory_picker: bool,
    palette_wakes: bool,
}

const CALM: Spec = Spec {
    sessions: 5000,
    summary: 0.0,
    follows: 4,
    events: 2000.0,
    replay: 20_000,
    paused: true,
    archived: 0,
    timed: 0,
    directory_picker: false,
    palette_wakes: false,
};

impl Spec {
    fn params(self) -> Params {
        Params {
            seed: 11,
            sessions: self.sessions,
            summary_changes_per_sec: self.summary,
            replay_events: self.replay,
            events_per_sec: self.events,
            question_every: 0,
            client: "firehose".into(),
            rich: true,
        }
    }
}

/// A presenter the world can wait on after a sample.
trait Present: Presenter + 'static {
    /// A tracked presenter starts at zero before its first submission.
    fn gpu_serial(&self) -> Option<u64> {
        None
    }

    /// Waits until the GPU has finished what was submitted.
    fn idle(&self) {}
}

impl Present for NullPresenter {}

#[cfg(target_os = "macos")]
impl Present for ev_ui::MetalPresenter {
    fn gpu_serial(&self) -> Option<u64> {
        Some(self.serial())
    }

    fn idle(&self) {
        assert!(self.wait_idle(), "benchmark GPU wait timed out");
    }
}

/// The world, with its presenter hidden: what a case body drives.
trait Bench {
    fn desk(&mut self) -> &mut Desk;
    /// Delivers wakes, runs the pool, draws frames until none is asked.
    fn settle(&mut self, done: &mut dyn FnMut(&mut Desk) -> bool);
    /// One frame, sampled; wakes and the pool run before it.
    fn sample(&mut self, run: &mut Run, sums: &mut Sums) {
        self.measured().record(run, sums);
    }
    /// One frame, not sampled.
    fn frame(&mut self) -> bool;
    /// One frame, measured but not recorded; wakes and the pool run
    /// before it.
    fn measured(&mut self) -> Measured;
    /// Asks for a frame without changing anything.
    fn nudge(&mut self);
    /// Sends one event to the window.
    fn send(&mut self, event: Event);
    /// Types text into whatever has the keyboard.
    fn text(&mut self, text: &str);
    /// A live resize step, sampled.
    fn resize(&mut self, run: &mut Run, sums: &mut Sums, width: f32);
    fn stats(&self) -> FrameStats;
    fn rect(&self, id: ev_ui::Id) -> Option<ev_draw::geom::Rect>;
    /// Whether the last frame placed a node with this label.
    fn placed(&self, label: &str) -> bool;
    fn frames(&self) -> u64;
    fn wake(&mut self) -> bool;
    fn palette_tick(&mut self);
    fn take_palette_wakes(&mut self) -> PaletteWakes;
}

struct World<P: Present> {
    script: Script<Driver<Desk, P>>,
    window: WindowId,
    pool: Arc<Pool>,
    // the firehose stops with the world
    _firehose: Arc<Firehose>,
    clock: Option<PaletteClock>,
}

/// The pieces of the stack that do not depend on the presenter.
struct Parts {
    shaper: Arc<dyn Shaper>,
    atlas: Atlas,
    arena: Arena,
    pool: Arc<Pool>,
}

fn build<P: Present>(spec: Spec, parts: &Parts, scale: f32, presenter: P) -> World<P> {
    let (mut setup, firehose) = showcase::setup(spec.params(), spec.follows);
    setup.persist = None;
    if spec.directory_picker {
        setup.source = Arc::new(crate::staged::home_folders(2_000));
        setup.open.clear();
    }
    if spec.archived > 0 {
        setup.source = Arc::new(Archived(spec.archived));
    }
    if spec.timed > 0 {
        setup.source = Arc::new(Timed::new(spec.timed));
        setup.open = vec![ev_live::SessionKey::new("local", TIMED)];
    }
    if spec.paused {
        firehose.pause_live();
    }
    // the script already coalesces wakes. one token suffices to interrupt
    // a changing palette's wait, even if several publishers wake at once.
    let mut clock = None;
    let notify: Arc<dyn Fn() + Send + Sync> = if spec.palette_wakes {
        let (tx, rx) = mpsc::sync_channel(1);
        clock = Some(PaletteClock {
            signal: rx,
            wakes: PaletteWakes::default(),
        });
        Arc::new(move || {
            let _ = tx.try_send(());
        })
    } else {
        Arc::new(|| {})
    };
    let mut script = Script::with_wake_signal(notify, |waker| {
        let context = Context {
            shaper: Arc::clone(&parts.shaper),
            shapes: Arc::new(ShapeCache::new(ev_draw::text::DEFAULT_CACHE_BYTES)),
            atlas: parts.atlas.clone(),
            arena: parts.arena.clone(),
            pool: Arc::clone(&parts.pool),
            scale,
            waker,
            appearance: Appearance::Dark,
        };
        let desk = Desk::new(&context, setup);
        let theme = desk.theme();
        let options = WindowOptions {
            size: (WIDTH, HEIGHT),
            ..WindowOptions::default()
        };
        Driver::new(
            desk,
            presenter,
            Arc::clone(&parts.shaper),
            parts.atlas.clone(),
            parts.arena.clone(),
            options,
            theme,
        )
    });
    let window = script.windows()[0];
    script.send(
        window,
        Event::Resized {
            size: (WIDTH, HEIGHT),
            scale,
        },
    );
    World {
        script,
        window,
        pool: Arc::clone(&parts.pool),
        _firehose: firehose,
        clock,
    }
}

/// A refresh can be a no-op, for example while draining reset frames.
struct Measured {
    sample: ev_gauge::Sample,
    stats: Option<FrameStats>,
}

impl Measured {
    fn record(self, run: &mut Run, sums: &mut Sums) {
        let stats = self.stats.expect("benchmark sample did not build a frame");
        sums.add(&stats, self.sample.allocs);
        run.record(self.sample);
    }
}

/// The frame counters just before the timed work.
struct FrameStart {
    frames: u64,
    serial: Option<u64>,
}

impl FrameStart {
    fn observed(
        &self,
        stats: &FrameStats,
        presentation: Option<Presentation>,
        serial: u64,
        gpu_time: Option<Duration>,
    ) -> Option<FrameStats> {
        if stats.frames != self.frames + 1 {
            return None;
        }
        // the driver's GPU time can belong to an earlier submission.
        // these samples never request captures. require one completion
        // per Metal submission, including the first, or fail the round.
        let mut stats = *stats;
        stats.gpu_time = match presentation {
            Some(Presentation::Submitted) => self.serial.map(|before| {
                assert_eq!(
                    before.checked_add(1),
                    Some(serial),
                    "expected exactly one Metal submission after serial {before}"
                );
                gpu_time
                    .filter(|elapsed| !elapsed.is_zero())
                    .expect("Metal submission has no valid GPU time")
            }),
            None => None,
            Some(outcome) => panic!("benchmark draw did not submit: {outcome:?}"),
        };
        Some(stats)
    }
}

/// Phases and draw counts cover every measured frame, including reuse.
/// GPU times cover only submissions with a matching completion.
#[derive(Default)]
struct Sums {
    frames: f64,
    phases: [f64; 6],
    allocs: f64,
    worst_allocs: u64,
    draw_calls: f64,
    instances: f64,
    submitted_frames: u32,
    gpu_frames: u32,
    gpu_time: Duration,
}

impl Sums {
    fn add(&mut self, stats: &FrameStats, allocs: u64) {
        let p = &stats.phases;
        let all = [p.input, p.build, p.layout, p.hash, p.paint, p.render];
        for (sum, v) in self.phases.iter_mut().zip(all) {
            *sum += v as f64;
        }
        self.frames += 1.0;
        self.allocs += allocs as f64;
        self.worst_allocs = self.worst_allocs.max(allocs);
        self.draw_calls += f64::from(stats.render.draw_calls);
        self.instances += f64::from(stats.render.instances);
        self.submitted_frames += u32::from(!stats.render.skipped);
        if let Some(gpu) = stats.gpu_time {
            self.gpu_frames += 1;
            self.gpu_time += gpu;
        }
    }

    fn notes(&self, mut note: impl FnMut(&'static str, f64)) {
        if self.frames == 0.0 {
            return;
        }
        let names = [
            "input_us",
            "build_us",
            "layout_us",
            "hash_us",
            "paint_us",
            "render_us",
        ];
        for (name, sum) in names.into_iter().zip(self.phases) {
            note(name, sum / self.frames / 1000.0);
        }
        note("allocs_per_frame", self.allocs / self.frames);
        note("allocs_worst_frame", self.worst_allocs as f64);
        note("draw_calls", self.draw_calls / self.frames);
        note("instances", self.instances / self.frames);
        note("submitted_frames", f64::from(self.submitted_frames));
        note("gpu_frames", f64::from(self.gpu_frames));
        if self.gpu_frames != 0 {
            note(
                "gpu_us",
                self.gpu_time.as_secs_f64() * 1e6 / f64::from(self.gpu_frames),
            );
        }
    }
}

impl<P: Present> World<P> {
    fn deliver(&mut self) {
        self.pool.run_pending(usize::MAX);
        if let Some(clock) = &mut self.clock {
            clock.wakes.deliver(|| self.script.wake_pending());
        } else {
            self.script.wake_pending();
        }
    }

    fn measure(
        &mut self,
        work: impl FnOnce(&mut Script<Driver<Desk, P>>, WindowId) -> bool,
    ) -> Measured {
        self.deliver();
        let driver = self.script.handler();
        let before = FrameStart {
            frames: driver.stats().frames,
            serial: driver.presenter().gpu_serial(),
        };
        let (_, sample) = ev_gauge::measure(|| work(&mut self.script, self.window));
        let driver = self.script.handler();
        let presenter = driver.presenter();
        presenter.idle();
        let stats = before.observed(
            driver.stats(),
            driver.last_presentation(),
            presenter.serial(),
            presenter.gpu_time(),
        );
        Measured { sample, stats }
    }
}

impl<P: Present> Bench for World<P> {
    fn desk(&mut self) -> &mut Desk {
        self.script.handler_mut().app_mut()
    }

    fn settle(&mut self, done: &mut dyn FnMut(&mut Desk) -> bool) {
        let started = Instant::now();
        loop {
            for _ in 0..400 {
                self.deliver();
                if !self.script.frame(self.window) {
                    break;
                }
            }
            if done(self.desk()) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "benchmark world did not become ready within 60 seconds"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn frame(&mut self) -> bool {
        self.deliver();
        self.script.frame(self.window)
    }

    fn measured(&mut self) -> Measured {
        self.measure(Script::frame)
    }

    fn nudge(&mut self) {
        self.script.send(self.window, Event::Visibility(true));
    }

    fn send(&mut self, event: Event) {
        self.script.send(self.window, event);
    }

    fn text(&mut self, text: &str) {
        self.script.send(
            self.window,
            Event::Text(
                ev_host::TextEvent::Commit(text.to_owned()),
                ev_host::Time::default(),
            ),
        );
    }

    fn resize(&mut self, run: &mut Run, sums: &mut Sums, width: f32) {
        self.measure(|script, window| script.resize(window, (width, HEIGHT), 2.0))
            .record(run, sums);
    }

    fn rect(&self, id: ev_ui::Id) -> Option<ev_draw::geom::Rect> {
        self.script.handler().geometry().rect(id)
    }

    fn placed(&self, label: &str) -> bool {
        self.script
            .handler()
            .geometry()
            .iter()
            .any(|node| node.label() == label)
    }

    fn stats(&self) -> FrameStats {
        *self.script.handler().stats()
    }

    fn frames(&self) -> u64 {
        self.script.frames_delivered(self.window)
    }

    fn wake(&mut self) -> bool {
        self.script.wake_pending()
    }

    fn palette_tick(&mut self) {
        let tick = Duration::from_millis(10);
        let Some(clock) = &mut self.clock else {
            std::thread::sleep(tick);
            return;
        };
        // let completed ranks reach the desk before the next directory
        // change can supersede them. leave drawing to the next frame.
        let end = Instant::now() + tick;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            if clock.signal.recv_timeout(left).is_err() {
                break;
            }
            clock.wakes.deliver(|| self.script.wake_pending());
        }
    }

    fn take_palette_wakes(&mut self) -> PaletteWakes {
        self.clock
            .as_mut()
            .map(|clock| std::mem::take(&mut clock.wakes))
            .unwrap_or_default()
    }
}

/// A world of `spec`: Metal when there is a device, else the null
/// presenter.
fn make(spec: Spec) -> Box<dyn Bench> {
    #[cfg(target_os = "macos")]
    if let Some(world) = metal(spec) {
        return Box::new(world);
    }
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap.clone(), 1 << 20);
    let atlas = Atlas::default();
    let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
    let pool = Arc::new(Pool::inline(
        Arc::clone(&shaper),
        atlas.clone(),
        arena.clone(),
    ));
    let renderer = NullRenderer::new(arena.clone(), heap, atlas.clone());
    let parts = Parts {
        shaper,
        atlas,
        arena,
        pool,
    };
    Box::new(build(spec, &parts, 2.0, NullPresenter(renderer)))
}

/// Runs `body` on a world of `spec`, built for this call.
fn with_world(spec: Spec, run: &mut Run, body: impl FnOnce(&mut dyn Bench, &mut Run)) {
    let mut world = make(spec);
    body(&mut *world, run);
}

thread_local! {
    // Metal objects stay on their thread, and a case that must not
    // allocate measures best on one world that rounds share: the
    // allocation of a second world's first frames is the setup's, not
    // the frame's
    static LONG: std::cell::RefCell<Option<Box<dyn Bench>>> = const { std::cell::RefCell::new(None) };
}

/// Like [`with_world`], on the world every round of the case shares.
fn with_shared(
    slot: &'static std::thread::LocalKey<std::cell::RefCell<Option<Box<dyn Bench>>>>,
    spec: Spec,
    run: &mut Run,
    body: impl FnOnce(&mut dyn Bench, &mut Run),
) {
    slot.with(|cell| {
        let mut held = cell.borrow_mut();
        let world = held.get_or_insert_with(|| make(spec));
        body(&mut **world, run);
    });
}

#[cfg(target_os = "macos")]
fn metal(spec: Spec) -> Option<World<ev_ui::MetalPresenter>> {
    use ev_draw::metal::{MetalBlocks, MetalRenderer};
    use ev_draw::text::CoreTextShaper;

    let device = MetalRenderer::system_device()?;
    let blocks = Arc::new(MetalBlocks::new(device.clone()));
    let arena = Arena::new(blocks.clone(), 1 << 22);
    let atlas = Atlas::default();
    let shaper: Arc<dyn Shaper> = Arc::new(CoreTextShaper::new());
    let pool = Arc::new(Pool::inline(
        Arc::clone(&shaper),
        atlas.clone(),
        arena.clone(),
    ));
    let renderer = MetalRenderer::new(device.clone(), arena.clone(), blocks, atlas.clone()).ok()?;
    let presenter = ev_ui::MetalPresenter::offscreen(device, renderer, 2400, 1600).ok()?;
    let parts = Parts {
        shaper,
        atlas,
        arena,
        pool,
    };
    Some(build(spec, &parts, 2.0, presenter))
}

/// The tabs are live and their rows are in view and prepared.
fn quiet(desk: &mut Desk) -> bool {
    !desk.sidebar().is_empty()
        && desk.feed().is_none_or(|f| {
            matches!(f.snapshot().status, Status::Live)
                && f.view().layout().is_some_and(|l| {
                    !l.rows_in_view.is_empty() && !l.needs_frame && l.placeholders == 0
                })
        })
}

fn finish(bench: &mut dyn Bench, run: &mut Run, sums: &Sums) {
    sums.notes(|name, value| run.note(name, value));
    note_retired(bench, run);
}

fn note_retired(bench: &mut dyn Bench, run: &mut Run) {
    // how the hand-off of replaced snapshots fared (see `Hub::retire`).
    let retired = bench.desk().hub().retire_stats();
    run.note("retire_peak_backlog", retired.peak_backlog as f64);
    run.note("retire_caller_frees", retired.caller_frees as f64);
    run.note("retire_runtime_frees", retired.runtime_frees as f64);
}

/// `desk.firehose`: 5,000 sessions whose summaries change, 4 tabs
/// streaming, 100,000 events a second. A sample is a frame drawn because
/// something in view moved.
fn firehose(run: &mut Run) {
    let spec = Spec {
        summary: 2000.0,
        events: 25_000.0,
        paused: false,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        let mut sums = Sums::default();
        bench.settle(&mut |d| quiet(d));
        for _ in 0..SAMPLES {
            // the traffic is real: wait for the next publish to show
            std::thread::sleep(Duration::from_millis(2));
            bench.nudge();
            bench.sample(run, &mut sums);
        }
        let events: u64 = bench
            .desk()
            .tabs()
            .iter()
            .map(|t| t.data.slot().load().events)
            .sum();
        run.note("events_folded", events as f64);
        finish(bench, run, &sums);
    });
}

/// `desk.scroll`: a 300,000-event session, wheel steps.
fn scroll(run: &mut Run) {
    let spec = Spec {
        follows: 1,
        replay: 300_000,
        ..CALM
    };
    with_shared(&LONG, spec, run, |bench, run| {
        let mut sums = Sums::default();
        bench.settle(&mut |d| quiet(d));
        // walk the path once so that every row on it is prepared; the
        // walk is no longer than the surface retains (ten screens)
        for _ in 0..STEPS {
            scroll_by(bench, -40.0);
            bench.nudge();
            bench.settle(&mut |d| quiet(d));
        }
        for _ in 0..STEPS {
            scroll_by(bench, 40.0);
            bench.nudge();
            bench.settle(&mut |d| quiet(d));
        }
        // frames of the measured kind, not sampled: the first ones after
        // a settle build per-frame scratch that later frames reuse
        for _ in 0..24 {
            scroll_by(bench, -40.0);
            bench.nudge();
            bench.frame();
        }
        for _ in 0..STEPS - 24 {
            scroll_by(bench, -40.0);
            bench.nudge();
            bench.sample(run, &mut sums);
        }
        finish(bench, run, &sums);
    });
}

fn scroll_by(bench: &mut dyn Bench, dy: f32) {
    if let Some(feed) = bench.desk().feed() {
        feed.view().surface_mut().scroll_by(dy);
    }
}

/// `desk.stream`: one streaming answer in view.
fn stream(run: &mut Run) {
    let spec = Spec {
        follows: 1,
        events: 500.0,
        paused: false,
        sessions: 200,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        let mut sums = Sums::default();
        bench.settle(&mut |d| quiet(d));
        for _ in 0..SAMPLES {
            std::thread::sleep(Duration::from_millis(2));
            bench.nudge();
            bench.sample(run, &mut sums);
        }
        finish(bench, run, &sums);
    });
}

/// The search worker alone, not a frame. One answer changes under a
/// query that already has 500 matches in the preceding 49,999 rows.
fn search_tail(run: &mut Run) {
    use crate::feed::paint::find;
    use crate::feed::search::{CAP, MatchSet};
    use ev_live::row::model::Role;
    use ev_live::{Fold, Row, RowBody, RowId, Tree};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    let answer = |id, text| {
        let parsed = ev_live::row::internals::parse(text, Role::Answer);
        Row {
            id: RowId(id),
            rev: 1,
            depth: 1,
            fold: Fold::None,
            body: Arc::new(RowBody::Text(parsed.blocks.into_iter().next().unwrap())),
        }
    };
    let mut rows: Tree<_> = (1..=50_000)
        .map(|id| {
            answer(
                id,
                if id % 100 == 1 {
                    "Found a needle."
                } else {
                    "Another answer."
                },
            )
        })
        .collect();
    let cancel = AtomicBool::new(false);
    let scanned = AtomicU64::new(0);
    let mut before = find::scan(
        &rows,
        "needle",
        CAP,
        &cancel,
        &scanned,
        &MatchSet::default(),
        0,
    )
    .unwrap();
    scanned.store(0, Ordering::Relaxed);
    for n in 0..SAMPLES {
        let hit = n % 2 == 0;
        rows.set(
            49_999,
            answer(50_000, if hit { "A needle" } else { "A need" }),
        );
        // The feed widens the edited range by one neighboring row.
        before = run.sample(|| {
            find::scan(&rows, "needle", CAP, &cancel, &scanned, &before, 49_998).unwrap()
        });
        assert_eq!(before.len(), 500 + usize::from(hit));
    }
    run.note(
        "rows_per_scan",
        scanned.load(Ordering::Relaxed) as f64 / SAMPLES as f64,
    );
}

/// `desk.terminal_busy`: a terminal tab on a full-screen program that
/// redraws every line 60 times a second (the synthetic shell's `top`). A
/// sample is the frame that follows one of its publishes: the window takes
/// the snapshot and the grid builds the lines that changed, which is all
/// of them. The shell's bytes are parsed on the data plane's runtime, so
/// none of that is in the sample.
fn terminal_busy(run: &mut Run) {
    let spec = Spec {
        follows: 1,
        sessions: 200,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        let mut sums = Sums::default();
        bench.settle(&mut |d| quiet(d));
        bench.desk().open_terminal();
        bench.settle(&mut |d| {
            d.terms()
                .shown_tab()
                .is_some_and(|t| t.snapshot().status.is_live() && t.focused())
        });
        bench.text("top\n");
        let published = |bench: &mut dyn Bench| {
            bench
                .desk()
                .terms()
                .shown_tab()
                .map_or(0, crate::term_tabs::TermTab::published)
        };
        let mut seen = published(bench);
        // the first frames of a screen build what later frames reuse
        for n in 0..SAMPLES + 20 {
            let started = Instant::now();
            while published(bench) == seen && started.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(1));
            }
            seen = published(bench);
            bench.nudge();
            if n < 20 {
                bench.frame();
            } else {
                bench.sample(run, &mut sums);
            }
        }
        if let Some(tab) = bench.desk().terms().shown_tab() {
            run.note("lines_built", tab.view().stats().built as f64);
        }
        finish(bench, run, &sums);
    });
}

/// `desk.directory_50k`: a new listing of 50,000 sessions; the samples
/// are the frames from the first until the sidebar has the lot.
fn directory_50k(run: &mut Run) {
    let spec = Spec {
        sessions: 50_000,
        follows: 0,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        let mut sums = Sums::default();
        let started = Instant::now();
        let mut shown = false;
        while started.elapsed() < Duration::from_secs(30) {
            bench.nudge();
            bench.sample(run, &mut sums);
            // Child sessions count toward the listing but share a sidebar row.
            if bench.desk().sidebar().snapshot().total == 50_000 {
                shown = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(
            shown,
            "the directory did not list 50,000 sessions within 30 s"
        );
        for _ in 0..20 {
            bench.nudge();
            bench.sample(run, &mut sums);
        }
        run.note("listed", f64::from(u8::from(shown)));
        finish(bench, run, &sums);
    });
}

/// `desk.open_300k`: opening a 300,000-event session: every frame from
/// the open until it is live, so the worst of them and the time to the
/// first frame with rows in view are in the notes. The rows arrive with
/// the replay and are built by a worker (`feed::view::catch_up`), so no
/// frame's work grows with them: the frame with the most instructions
/// is in the notes too.
fn open_300k(run: &mut Run) {
    let spec = Spec {
        follows: 0,
        replay: 300_000,
        sessions: 200,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        let mut sums = Sums::default();
        bench.settle(&mut |d| !d.sidebar().is_empty());
        let key = bench.desk().sidebar().key_at(0).expect("a session");
        let started = Instant::now();
        bench.desk().open_session(&key);
        let mut first = None;
        // the frame that did the most work: a frame slow with few
        // instructions waited for the machine, not for the frame
        let mut most = 0;
        while started.elapsed() < Duration::from_secs(30) {
            bench.nudge();
            let measured = bench.measured();
            most = most.max(measured.sample.instructions);
            measured.record(run, &mut sums);
            if first.is_none()
                && bench
                    .desk()
                    .feed()
                    .and_then(|f| f.view().layout().map(|l| !l.rows_in_view.is_empty()))
                    .unwrap_or(false)
            {
                first = Some(started.elapsed());
            }
            if bench
                .desk()
                .feed()
                .is_some_and(|f| matches!(f.snapshot().status, Status::Live))
            {
                break;
            }
        }
        // a hang must not pass for a number
        assert!(
            bench
                .desk()
                .feed()
                .is_some_and(|f| matches!(f.snapshot().status, Status::Live) && !f.catching()),
            "the session did not open within 30 s"
        );
        assert!(first.is_some(), "no frame showed rows");
        run.note(
            "first_frame_ms",
            first.map_or(-1.0, |d| d.as_secs_f64() * 1e3),
        );
        run.note("kinstr_worst_frame", most as f64 / 1000.0);
        finish(bench, run, &sums);
    });
}

/// `desk.tab_switch`: switching between open tabs.
fn tab_switch(run: &mut Run) {
    with_world(CALM, run, |bench, run| {
        let mut sums = Sums::default();
        // every tab at its tail, prepared
        for tab in (0..4).rev() {
            bench.desk().activate_tab(tab);
            bench.settle(&mut |d| quiet(d));
        }
        let mut tab = 0;
        for _ in 0..SAMPLES {
            tab = (tab + 1) % 4;
            bench.desk().activate_tab(tab);
            bench.nudge();
            bench.sample(run, &mut sums);
        }
        finish(bench, run, &sums);
    });
}

/// `desk.tab_catch_up`: showing a tab for the first time after its
/// session replayed while hidden: about 20,000 rows the tab missed. A
/// sample is the costliest frame (by instructions) from the switch until
/// the tab shows the newest snapshot with its rows in view prepared: the
/// frame that takes the snapshot, or the one that takes the rows a worker
/// built for it (`feed::view::catch_up`). `desk.tab_switch` switches
/// between tabs that are prepared and at their tails, so it never pays
/// this. The slowest of those frames by time is in the notes. The budget
/// is that of the frame that first shows rows the tab never prepared:
/// up to the surface's 2 ms of prepares on this thread for the rows in
/// view (`ev_ui::DEFAULT_BUDGET`), the chrome around them, and a
/// margin for a loaded machine; the rows it missed cost it nothing.
fn tab_catch_up(run: &mut Run) {
    const TABS: usize = 12;
    let spec = Spec {
        follows: TABS,
        replay: 20_000,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        let mut sums = Sums::default();
        // the first tab is shown; the others replay their history unseen
        bench.settle(&mut |d| {
            quiet(d)
                && d.tabs()
                    .iter()
                    .all(|t| matches!(t.data.slot().load().status, Status::Live))
        });
        let (mut slowest, mut frames) = (0u64, 0u64);
        // what the costliest frame of each switch prepared on this thread
        // and drew: the rows in view, not the rows the tab missed
        let (mut prepared, mut drawn) = (0u64, 0u64);
        let inline = |bench: &mut dyn Bench| {
            bench.desk().feed().map_or((0, 0), |f| {
                let view = f.view();
                let rows = view.layout().map_or(0, |l| u64::from(l.visible_rows));
                (view.surface().stats().prepares_inline, rows)
            })
        };
        for tab in 1..TABS {
            bench.desk().activate_tab(tab);
            bench.nudge();
            let mut costliest: Option<(Measured, u64, u64)> = None;
            let started = Instant::now();
            loop {
                let (before, _) = inline(bench);
                let measured = bench.measured();
                let (after, rows) = inline(bench);
                frames += 1;
                slowest = slowest.max(measured.sample.nanos);
                if costliest
                    .as_ref()
                    .is_none_or(|(c, ..)| measured.sample.instructions > c.sample.instructions)
                {
                    costliest = Some((measured, after.saturating_sub(before), rows));
                }
                let done = bench
                    .desk()
                    .feed()
                    .is_some_and(|f| !f.stale() && !f.catching());
                if done && quiet(bench.desk()) {
                    break;
                }
                // a hang must not pass for a number
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "tab {tab} did not catch up within 30 s"
                );
                std::thread::sleep(Duration::from_millis(1));
                bench.nudge();
            }
            if let Some((measured, inline_rows, rows)) = costliest {
                measured.record(run, &mut sums);
                prepared += inline_rows;
                drawn += rows;
            }
        }
        run.note("slowest_frame_us", slowest as f64 / 1000.0);
        run.note("frames_per_switch", frames as f64 / (TABS - 1) as f64);
        let switches = (TABS - 1) as f64;
        run.note("costliest_prepared_inline", prepared as f64 / switches);
        run.note("costliest_visible_rows", drawn as f64 / switches);
        finish(bench, run, &sums);
    });
}

/// `desk.resize`: a live resize of a long session.
fn resize(run: &mut Run) {
    let spec = Spec {
        follows: 1,
        replay: 100_000,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        let mut sums = Sums::default();
        bench.settle(&mut |d| quiet(d));
        for n in 0..SAMPLES {
            let width = 1100.0 + 4.0 * (n % 50) as f32;
            bench.resize(run, &mut sums, width);
        }
        finish(bench, run, &sums);
    });
}

/// `desk.idle`: background traffic and nothing in view changes: the
/// frames drawn are zero, and what a sample costs is what a wake costs.
fn idle(run: &mut Run) {
    let spec = Spec {
        summary: 2000.0,
        events: 2000.0,
        paused: false,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        bench.settle(&mut |d| quiet(d));
        // Settings covers the feed and the sidebar is hidden: every slot
        // is off screen
        bench.desk().set_settings_open(true);
        bench.desk().set_sidebar_open(false);
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(30));
            bench.frame();
        }
        let before = bench.frames();
        let mut wakes = 0;
        for _ in 0..SAMPLES {
            std::thread::sleep(Duration::from_millis(1));
            // a wake is delivered when traffic published; whether or not
            // one came, no frame may follow
            wakes += u32::from(run.sample(|| bench.wake()));
            // not sampled: if the wake asked for a frame, it is drawn here
            // and counted below
            bench.frame();
        }
        let drawn = bench.frames() - before;
        run.note("wakes_delivered", f64::from(wakes));
        run.note("frames_drawn", drawn as f64);
        assert_eq!(drawn, 0, "an idle window drew frames");
    });
}

fn folded_call_fixture(hidden_rows: u64) -> (crate::feed::FeedList, u64) {
    use ev_live::row::model::{OutputChunk, OutputKind, Role, ToolLine, ToolState};
    use ev_live::{Fold, Row, RowBody, RowId, Tree};

    use crate::feed::{FeedList, Folds};
    let answer = |id: u64| {
        let parsed = ev_live::row::internals::parse("An answer.", Role::Answer);
        Row {
            id: RowId(id),
            rev: 1,
            depth: 1,
            fold: Fold::None,
            body: Arc::new(RowBody::Text(
                parsed.blocks.into_iter().next().expect("a block"),
            )),
        }
    };
    let call = Row {
        id: RowId(2),
        rev: 1,
        depth: 1,
        fold: Fold::Closed,
        body: Arc::new(RowBody::Tool(ToolLine {
            name: "shell".into(),
            verb: "Ran".into(),
            hint: "ls".into(),
            path_hint_line: None,
            file_target: None,
            agent_targets: None,
            state: ToolState::Done,
            reason: None,
            duration_ms: None,
            output_lines: None,
            added: 0,
            removed: 0,
            tests: None,
            process: None,
            process_has_reports: false,
            output_warning: false,
            recorded_edit: None,
        })),
    };
    let result = |id: u64| Row {
        id: RowId(id),
        rev: 1,
        depth: 2,
        fold: Fold::None,
        body: Arc::new(RowBody::Output(OutputChunk {
            kind: OutputKind::Result,
            source: "line".into(),
            range: 0..4,
            first_line: 1,
            lines: 1,
            preview: false,
            more: false,
            remaining: 0,
        })),
    };
    let first_visible_after_call = 3 + hidden_rows;
    let mut rows = vec![answer(1), call];
    rows.extend((0..hidden_rows).map(|k| result(3 + k)));
    rows.extend((0..40).map(|k| answer(first_visible_after_call + k)));
    let tree: Tree<Row> = rows.into_iter().collect();
    (
        FeedList::new(tree, Arc::new(Folds::default())),
        first_visible_after_call,
    )
}

/// `desk.fetch_after_fold`: the rows in view, which follow a closed call
/// with 100,000 result rows under it, are fetched and prepared again at a
/// new width every frame. Fetching a row finds the row shown above it,
/// which for the first of them is the call: the frame must not depend on
/// how many rows the call hides. The painter is a stub, so a sample is the
/// feed's own fetch and the surface's.
fn fetch_after_fold(run: &mut Run) {
    use ev_draw::geom::{Rect, Scale, Size};
    use ev_ui::surface::{Anchor, Change, Prepare, PrepareCx, Prepared, RowList, Surface};

    use crate::feed::FeedRow;

    struct Stub;

    impl Prepare for Stub {
        type Row = FeedRow;

        fn estimate(&self, _: &FeedRow, _: f32) -> f32 {
            100.0
        }

        fn prepare(&self, _: &FeedRow, cx: &mut PrepareCx<'_>) -> Prepared {
            Prepared {
                height: 100.0,
                chunk: cx.builder.finish(Size::new(cx.width, 100.0), cx.arena),
            }
        }
    }

    const HIDDEN_ROWS: u64 = 100_000;
    let (list, first_visible_after_call) = folded_call_fixture(HIDDEN_ROWS);
    let heap = Arc::new(HeapBlocks::new());
    let arena = Arena::new(heap, 1 << 16);
    let pool = Pool::inline(Arc::new(FixedShaper), Atlas::default(), arena);
    let mut surface = Surface::new(Arc::new(Stub), &pool);
    surface.set_rows(
        list.clone(),
        &[Change {
            old: 0..0,
            new: 0..list.len(),
        }],
    );
    // the tab mirrors the folds into the surface
    surface.set_folded(2, true);
    surface.scroll_to(Anchor::Row {
        id: first_visible_after_call,
        offset: 0.0,
    });
    let budget = Duration::from_millis(10);
    surface.layout(Rect::new(0.0, 0.0, 600.0, 800.0), Scale(1.0), budget);
    for n in 0..SAMPLES {
        let view = Rect::new(0.0, 0.0, 600.0 + (n % 200) as f32, 800.0);
        run.sample(|| surface.layout(view, Scale(1.0), budget));
    }
    run.note("hidden_rows", HIDDEN_ROWS as f64);
    run.note("reads", list.reads() as f64);
}

/// What an open palette is measured over.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Over {
    /// The All scope, nothing typed.
    Empty,
    /// The All scope with a query typed.
    Typed,
    /// The Files scope.
    Files,
}

/// The typed cases match both session titles and metadata.
const QUERY: &str = "session 1";

impl Over {
    fn session_query(self) -> Option<&'static str> {
        match self {
            Self::Empty => Some(""),
            Self::Typed => Some(QUERY),
            Self::Files => None,
        }
    }
}

// allow coalescing, but reject a quarter of the round's worth of directory
// changes without a single new result. idle ticks do not add to the gap.
const RANK_STALL: usize = PALETTE_SAMPLES / 4;

#[derive(Default)]
struct PaletteProgress {
    generations: usize,
    ranked: usize,
    pending: usize,
    longest: usize,
}

impl PaletteProgress {
    fn observe(&mut self, changed: bool, adopted: bool) {
        self.generations += usize::from(changed);
        if adopted {
            self.ranked += 1;
            self.pending = 0;
        } else if changed {
            self.pending += 1;
            self.longest = self.longest.max(self.pending);
        }
    }

    fn advanced(&self, over: Over) -> bool {
        self.generations > 0
            && (over == Over::Files || (self.ranked > 0 && self.longest < RANK_STALL))
    }
}

struct PaletteClock {
    signal: mpsc::Receiver<()>,
    wakes: PaletteWakes,
}

/// Script callbacks outside the frame timer, including the final
/// pre-frame delivery, but excluding the wait for a signal.
#[derive(Default)]
struct PaletteWakes {
    delivered: u32,
    nanos: u64,
    allocs: u64,
    instructions: u64,
}

impl PaletteWakes {
    fn deliver(&mut self, wake: impl FnOnce() -> bool) {
        let (delivered, work) = ev_gauge::measure(wake);
        // the preceding frame may already have consumed this signal.
        if delivered {
            self.delivered += 1;
            self.nanos += work.nanos;
            self.allocs += work.allocs;
            self.instructions += work.instructions;
        }
    }

    fn notes(&self, run: &mut Run) {
        let frames = PALETTE_SAMPLES as f64;
        run.note("wakes_delivered", f64::from(self.delivered));
        run.note("wake_us_per_frame", self.nanos as f64 / 1000.0 / frames);
        run.note("wake_allocs_per_frame", self.allocs as f64 / frames);
        run.note(
            "wake_instructions_per_frame",
            self.instructions as f64 / frames,
        );
    }
}

fn palette_spec(sessions: usize, change: bool) -> Spec {
    Spec {
        sessions,
        follows: 1,
        replay: 200,
        summary: if change { 100.0 } else { 0.0 },
        palette_wakes: change,
        ..CALM
    }
}

/// A world with the palette open over it.
fn palette_world(spec: Spec, over: Over, bench: &mut dyn Bench) {
    bench.settle(&mut |d| quiet(d) && d.sidebar().snapshot().total as usize >= spec.sessions);
    let scope = if over == Over::Files {
        crate::palette::Scope::Files
    } else {
        crate::palette::Scope::All
    };
    bench.desk().toggle_palette(scope);
    bench.nudge();
    bench.settle(&mut |d| d.palette().is_some());
    if over == Over::Typed {
        bench.text(QUERY);
    }
    // the first listing, and whatever the palette builds for it, is
    // not the steady state
    for step in 0..30 {
        bench.nudge();
        bench.frame();
        if step == 0
            && spec.palette_wakes
            && let Some(wanted) = over.session_query()
        {
            // finish the first listing without delivering another
            // directory change that could supersede its rank.
            let palette = bench.desk().palette_mut().expect("open palette");
            let started = Instant::now();
            while !palette_result(Some(palette), wanted, spec.sessions) {
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "initial palette rank for {wanted:?} timed out"
                );
                if !palette.ready() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                palette.poll();
            }
        }
        bench.palette_tick();
    }
}

fn ranked_version(bench: &mut dyn Bench, over: Over, sessions: usize) -> u64 {
    let palette = bench
        .desk()
        .palette()
        .expect("palette closed during benchmark");
    if let Some(wanted) = over.session_query() {
        assert!(
            palette_result(Some(palette), wanted, sessions),
            "palette does not show {wanted:?} over {sessions} sessions"
        );
        assert_eq!(palette.parsed().text(), wanted);
        // the selected session may close, which leaves none selected.
        assert!(palette.selected().is_some() || palette.disarmed());
        assert!(palette.len() >= crate::palette::SHOWN);
    } else {
        assert_eq!(palette.scope(), crate::palette::Scope::Files);
        assert_eq!(palette.ranked_sessions(), 0);
    }
    palette.ranked_corpus_id()
}

/// An open palette on a 10 ms tick. With changes, the firehose sends
/// 100 summary updates a second. A sample is the frame after a tick.
fn palette_run(sessions: usize, over: Over, change: bool, run: &mut Run) {
    let spec = palette_spec(sessions, change);
    with_world(spec, run, |bench, run| {
        palette_world(spec, over, bench);
        bench.take_palette_wakes();
        let mut sums = Sums::default();
        let (mut built, mut worst) = (0u64, 0u64);
        let mut last = bench.desk().sidebar().snapshot().generation;
        let mut ranked = ranked_version(bench, over, sessions);
        let mut progress = PaletteProgress::default();
        for _ in 0..PALETTE_SAMPLES {
            let before = crate::palette::built_here();
            bench.palette_tick();
            bench.nudge();
            bench.sample(run, &mut sums);
            let now = crate::palette::built_here() - before;
            built += now;
            worst = worst.max(now);
            let generation = bench.desk().sidebar().snapshot().generation;
            let next = ranked_version(bench, over, sessions);
            progress.observe(generation != last, next != ranked);
            last = generation;
            ranked = next;
        }
        if change {
            // the gauge keeps only the best round's notes. log each
            // measured round after collecting its last frame.
            if over != Over::Files {
                if !run.warming() {
                    eprintln!(
                        "palette {over:?} {sessions}: directory={} ranked={} longest_rank_gap={}",
                        progress.generations, progress.ranked, progress.longest
                    );
                }
                run.note("longest_rank_gap", progress.longest as f64);
            }
            assert!(
                progress.advanced(over),
                "palette {over:?} stalled with {} directory changes, {} ranked changes and a gap of {}",
                progress.generations,
                progress.ranked,
                progress.longest
            );
            bench.take_palette_wakes().notes(run);
        }
        let palette = bench.desk().palette().expect("open palette");
        run.note("ranked_sessions", palette.ranked_sessions() as f64);
        run.note("ranked_generations", progress.ranked as f64);
        run.note("sessions", sessions as f64);
        run.note("generations", progress.generations as f64);
        run.note(
            "items_built_per_frame",
            built as f64 / PALETTE_SAMPLES as f64,
        );
        run.note("items_built_worst_frame", worst as f64);
        finish(bench, run, &sums);
    });
}

const PALETTE_SAMPLES: usize = 200;

fn palette_all_1k(run: &mut Run) {
    palette_run(1_000, Over::Empty, true, run);
}

fn palette_all_10k(run: &mut Run) {
    palette_run(10_000, Over::Empty, true, run);
}

fn palette_all_50k(run: &mut Run) {
    palette_run(50_000, Over::Empty, true, run);
}

fn palette_query_1k(run: &mut Run) {
    palette_run(1_000, Over::Typed, true, run);
}

fn palette_query_10k(run: &mut Run) {
    palette_run(10_000, Over::Typed, true, run);
}

fn palette_query_50k(run: &mut Run) {
    palette_run(50_000, Over::Typed, true, run);
}

fn palette_files_1k(run: &mut Run) {
    palette_run(1_000, Over::Files, true, run);
}

fn palette_files_10k(run: &mut Run) {
    palette_run(10_000, Over::Files, true, run);
}

fn palette_files_50k(run: &mut Run) {
    palette_run(50_000, Over::Files, true, run);
}

/// `desk.palette_steady`: the palette open over 10,000 sessions and
/// nothing changes: a frame costs what the palette's own drawing costs.
fn palette_steady(run: &mut Run) {
    palette_run(10_000, Over::Typed, false, run);
}

fn palette_result(
    palette: Option<&crate::palette::Palette>,
    wanted: &str,
    sessions: usize,
) -> bool {
    let palette = palette.expect("palette closed while waiting for ranked rows");
    palette.text() == wanted
        && palette.current()
        && palette.scope() == crate::palette::Scope::All
        && palette.ranked_sessions() == sessions
}

fn wait_for_palette(bench: &mut dyn Bench, wanted: &str, sessions: usize) {
    let started = Instant::now();
    loop {
        bench.frame();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "palette did not show results for {wanted:?} over {sessions} sessions within 5 seconds"
        );
        if palette_result(bench.desk().palette(), wanted, sessions) {
            return;
        }
        std::thread::yield_now();
    }
}

/// `desk.palette_keystroke` measures from the frame that takes the
/// input through adoption of its ranked results over 50,000 sessions.
fn palette_keystroke(run: &mut Run) {
    let spec = palette_spec(50_000, false);
    with_world(spec, run, |bench, run| {
        palette_world(spec, Over::Empty, bench);
        let mut frames = 0;
        // start each search from all the rows so it cannot narrow the
        // previous result while the empty query is still being ranked.
        let queries = [
            "s",
            "se",
            "ses",
            "sess",
            "sessi",
            "sessio",
            "session",
            "session 1",
        ];
        for n in 0..PALETTE_SAMPLES {
            let palette = bench
                .desk()
                .palette_mut()
                .expect("palette closed before reset");
            palette.query.set_text("");
            palette.filter("");
            bench.nudge();
            wait_for_palette(bench, "", spec.sessions);
            let wanted = queries[n % queries.len()];
            bench.text(wanted);
            let before = bench.frames();
            run.sample(|| wait_for_palette(bench, wanted, spec.sessions));
            frames += bench.frames() - before;
        }
        // each sample covers the entire query, potentially several frames.
        run.note("sessions", spec.sessions as f64);
        run.note(
            "frames_per_keystroke",
            frames as f64 / PALETTE_SAMPLES as f64,
        );
        note_retired(bench, run);
    });
}

/// `desk.palette_type`: a query typed one character at a time and
/// deleted again, as a reader does. A sample is what the window's thread
/// spends on a character: the frame that takes it and the frame that
/// shows its rows, without the wait for the worker between the two.
fn palette_type(run: &mut Run) {
    let spec = palette_spec(10_000, false);
    with_world(spec, run, |bench, run| {
        palette_world(spec, Over::Empty, bench);
        let mut sums = Sums::default();
        let (mut shaped, mut typed) = (0, String::new());
        for n in 0..PALETTE_SAMPLES {
            // up the query and down again
            let step = n % (2 * QUERY.len());
            if let Some(next) = QUERY.get(step..=step) {
                typed.push_str(next);
                bench.text(next);
            } else {
                typed.pop();
                bench.send(Event::Key(
                    ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::Backspace)
                        .with_code(ev_host::code::BACKSPACE),
                ));
            }
            let edit = bench.measured();
            let started = Instant::now();
            while !bench
                .desk()
                .palette()
                .is_some_and(|p| p.current() || p.ready())
            {
                assert!(started.elapsed() < Duration::from_secs(5), "rank timed out");
                std::thread::yield_now();
            }
            bench.nudge();
            let rows = bench.measured();
            assert!(
                palette_result(bench.desk().palette(), &typed, spec.sessions),
                "the second frame shows the rows for {typed:?}"
            );
            let mut sample = edit.sample;
            sample.nanos += rows.sample.nanos;
            sample.allocs += rows.sample.allocs;
            sample.alloc_bytes += rows.sample.alloc_bytes;
            sample.instructions += rows.sample.instructions;
            for frame in [&edit, &rows] {
                let stats = frame.stats.as_ref().expect("each frame is built");
                sums.add(stats, frame.sample.allocs);
                shaped += stats.texts_shaped;
            }
            run.record(sample);
        }
        run.note(
            "texts_shaped_per_key",
            f64::from(shaped) / PALETTE_SAMPLES as f64,
        );
        finish(bench, run, &sums);
    });
}

/// Keystroke through the results frame with a warm 2,000-name listing.
fn mention_dir_keystroke(run: &mut Run) {
    let spec = Spec {
        sessions: 0,
        follows: 0,
        replay: 0,
        directory_picker: true,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        bench
            .desk()
            .stage_home(Vec::new(), "fix the picker @dir:~/workspace/project-");
        bench.settle(&mut |desk| desk.home_first_folder() == Some("project-0000"));
        let mut sums = Sums::default();
        let mut worst_ns = 0;
        let mut repaints = 0;
        for n in 0..120 {
            let text = if n % 2 == 0 { "0" } else { "1" };
            bench.text(text);
            let measured = bench.measured();
            let expected = if text == "0" {
                "project-0000"
            } else {
                "project-1000"
            };
            // the frame that was timed placed the new first row, and no
            // later frame was needed for it
            assert!(bench.placed(expected), "{expected} is in the timed frame");
            repaints += u32::from(bench.frame());
            worst_ns = worst_ns.max(measured.sample.nanos);
            measured.record(run, &mut sums);
            assert_eq!(bench.desk().home_first_folder(), Some(expected));
            bench.send(Event::Key(
                ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::Backspace)
                    .with_code(ev_host::code::BACKSPACE),
            ));
            // Wait outside the measured frame so a tight scripted loop
            // cannot fill the GPU queue with unsampled reset frames.
            bench.measured();
            bench.measured();
            bench.send(Event::Key(
                ev_host::KeyEvent::new(ev_host::KeyState::Up, ev_host::Key::Backspace)
                    .with_code(ev_host::code::BACKSPACE),
            ));
        }
        run.note("worst_key_frame_us", worst_ns as f64 / 1000.0);
        run.note("follow_up_frames", f64::from(repaints));
        finish(bench, run, &sums);
    });
}

/// Lines of the large draft the editor cases open.
const DRAFT_LINES: usize = 10_000;

fn draft_lines() -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(DRAFT_LINES * 50);
    for i in 0..DRAFT_LINES {
        let _ = writeln!(text, "fn f{i}(a: u32) -> u32 {{ a + {i} }} // line {i}");
    }
    text
}

/// A window whose box holds a draft of 10,000 lines and whose draft editor
/// is open on it, loaded, with the keyboard in it.
fn draft_world(bench: &mut dyn Bench) {
    bench.settle(&mut |d| quiet(d));
    if let Some(feed) = bench.desk().feed() {
        feed.composer.field.set_text(&draft_lines());
    }
    bench.desk().open_draft();
    bench.nudge();
    bench.settle(&mut |d| {
        d.keyboard_in_draft()
            && d.feed()
                .and_then(|f| f.composer.draft.as_ref())
                .is_some_and(|x| *x.host.phase() == crate::document::Phase::Ready)
    });
}

fn draft_editor(bench: &mut dyn Bench) -> &mut ev_edit::editor::Editor {
    bench
        .desk()
        .feed()
        .and_then(|f| f.composer.draft.as_mut())
        .expect("the draft editor is open")
        .host
        .editor_mut()
}

/// One wheel step over the middle of the editor's text, through the
/// window's event path, wherever the layout put the draft.
fn wheel(bench: &mut dyn Bench, dy: f32) {
    let text = draft_editor(bench).text_rect();
    let at = (text.x + text.w / 2.0, text.y + text.h / 2.0);
    let scroll = ev_host::Scroll::new((0.0, dy), ev_host::ScrollUnit::Pixels).with_position(at);
    bench.send(Event::Scroll(scroll));
}

fn key_event(key: ev_host::Key) -> Event {
    Event::Key(ev_host::KeyEvent::new(ev_host::KeyState::Down, key))
}

/// `desk.draft_type_10k`: one character typed in the middle of a draft of
/// 10,000 lines in the draft editor, the frame of the whole window. The
/// editor alone has `edit.type`; this one adds the feed, the box and the
/// split. The backspace that keeps the draft the same size runs between
/// samples.
fn draft_type_10k(run: &mut Run) {
    let spec = Spec {
        follows: 1,
        replay: 200,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        draft_world(bench);
        draft_editor(bench).document_mut().goto_line(5000);
        bench.send(Event::Key(
            ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::char('i')).with_text("i"),
        ));
        bench.settle(&mut |_| true);
        for _ in 0..40 {
            bench.text("x");
            bench.frame();
            bench.send(key_event(ev_host::Key::Backspace));
            bench.frame();
        }
        let mut sums = Sums::default();
        for _ in 0..SAMPLES {
            bench.text("x");
            bench.sample(run, &mut sums);
            bench.send(key_event(ev_host::Key::Backspace));
            bench.frame();
        }
        finish(bench, run, &sums);
    });
}

/// `desk.draft_scroll_10k`: a steady scroll over lines of the draft that
/// are built, with the window around the editor: no frame allocates.
fn draft_scroll_10k(run: &mut Run) {
    let spec = Spec {
        follows: 1,
        replay: 200,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        draft_world(bench);
        // build the region the samples cross, then come back
        for _ in 0..SAMPLES + 20 {
            wheel(bench, -3.0);
            bench.frame();
        }
        let walked = draft_editor(bench).visible_lines().start;
        assert!(walked > 0, "the wheel events reached the editor");
        for _ in 0..SAMPLES + 20 {
            wheel(bench, 3.0);
            bench.frame();
        }
        bench.settle(&mut |_| true);
        let mut sums = Sums::default();
        for _ in 0..SAMPLES {
            wheel(bench, -3.0);
            bench.sample(run, &mut sums);
        }
        finish(bench, run, &sums);
    });
}

/// The p95 budget of a scroll frame over 10,000 archived records, in
/// microseconds. Measured with the null presenter on an M4 Pro, on a
/// host whose load was 17 to 24 (the gauge warns above 6): p50 32 to 96
/// µs and p95 132 to 184 µs over 5 and 9 rounds, 217 kilo-instructions a
/// frame, no allocation (a stray 2 once came from the sidebar settling
/// after the listing, which the case now waits out). The
/// budget is about twice the slowest p95 seen, so a quiet host passes
/// with room and a frame that reads the records pays for it. The old
/// viewer's case for the same list had a budget of 8,333 µs. It is never
/// raised to pass.
const ARCHIVES_BUDGET: u64 = 400;

/// A source that lists `0` archived sessions of one machine: half of
/// them reviewed, with a summary and labels, as the old viewer's case
/// had them.
struct Archived(usize);

impl ev_live::Source for Archived {
    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let n = self.0;
        Box::pin(async move {
            let sessions = (0..n)
                .map(|i| {
                    let reviewed = i % 2 == 0;
                    ev_live::Summary {
                        incarnation: None,
                        key: ev_live::SessionKey::new("local", &format!("archived-{i:06}")),
                        title: format!(
                            "Investigate retry ordering and preserve request cancellation {i}"
                        )
                        .as_str()
                        .into(),
                        status: ev_live::SessionStatus::Closed,
                        updated_ms: 1_700_000_000_000 - i64::try_from(i).unwrap_or(0) * 60_000,
                        parent: None,
                        depth: 0,
                        cwd: "".into(),
                        activity: "".into(),
                        last_turn: None,
                        extra: reviewed.then(|| {
                            Arc::new(ev_live::Extra {
                                archive: Some(Arc::new(ev_live::ArchiveLine {
                                    reviewed: true,
                                    summary: "Requests preserve cancellation and return the original response.".into(),
                                    labels: Arc::from([Arc::<str>::from("reliability")]),
                                    ..ev_live::ArchiveLine::default()
                                })),
                                ..ev_live::Extra::default()
                            })
                        }),
                    }
                })
                .collect();
            let _ = out
                .send(ev_live::DirectoryUpdate::Listing {
                    machine: "local".into(),
                    sessions,
                })
                .await;
            cancel.cancelled().await;
        })
    }
}

/// `desk.archives_10k_scroll`: the Archives page over 10,000 records,
/// wheel steps. The UI thread reads only the rows in view: the hub
/// filtered and sorted the records, and the surface prepares what
/// scrolls in. A sample is a frame after one step.
fn archives_10k_scroll(run: &mut Run) {
    let spec = Spec {
        sessions: 1,
        follows: 0,
        replay: 0,
        archived: 10_000,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        let mut sums = Sums::default();
        bench.settle(&mut |d| d.sidebar().snapshot().total >= 10_000);
        bench.desk().open_archives();
        bench.nudge();
        bench.settle(&mut |d| d.archive_records() == Some(10_000) && d.archive_ready());
        // the hub answers the sidebar's filter after the listing: its rows
        // and totals settle in frames of their own, and a sample must not
        // be one of them (the allocation trap found those, at the
        // sidebar's `title_line` and `thousands`, never the page)
        let mut held = (0, 0);
        bench.settle(&mut |d| {
            let generation = d.sidebar().snapshot().generation;
            held = if held.0 == generation {
                (generation, held.1 + 1)
            } else {
                (generation, 0)
            };
            held.1 >= 3
        });
        // walk the path once so that every row on it is prepared
        for _ in 0..STEPS {
            bench.desk().archive_scroll(40.0);
            bench.nudge();
            bench.settle(&mut |d| d.archive_ready());
        }
        for _ in 0..STEPS {
            bench.desk().archive_scroll(-40.0);
            bench.nudge();
            bench.settle(&mut |d| d.archive_ready());
        }
        for _ in 0..24 {
            bench.desk().archive_scroll(40.0);
            bench.nudge();
            bench.frame();
        }
        for _ in 0..STEPS - 24 {
            bench.desk().archive_scroll(40.0);
            bench.nudge();
            bench.sample(run, &mut sums);
        }
        run.note("records", 10_000.0);
        finish(bench, run, &sums);
    });
}

fn completed_poll(slot: &ev_live::Slot<ev_live::MachineHealth>, previous: u64) -> Option<u64> {
    let report = slot.load();
    (report.polls > previous && !report.polling).then_some(report.polls)
}

/// The machine page with its four charts full (40 samples each): a
/// sample is the frame that takes a new poll, which moves every chart,
/// so the four lines are laid again and the page's unit is painted anew.
fn machine_page(run: &mut Run) {
    let spec = Spec {
        sessions: 200,
        follows: 1,
        replay: 2000,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        let mut sums = Sums::default();
        bench.settle(&mut |d| {
            d.feed()
                .is_some_and(|f| matches!(f.snapshot().status, Status::Live))
        });
        bench.desk().open_machine_page("alpha");
        bench.nudge();
        bench.settle(&mut |d| d.machine_page_polls() >= 1);
        // fill the charts' rings
        while bench.desk().machine_page_polls() < 41 {
            let polls = bench.desk().machine_page_polls();
            bench.desk().poll_machine_page();
            bench.settle(&mut |d| d.machine_page_polls() > polls);
        }
        let slot = bench.desk().machine_page_slot().expect("machine watch");
        for _ in 0..60 {
            let polls = bench.desk().machine_page_polls();
            bench.desk().poll_machine_page();
            // starting a poll also publishes a snapshot. only a completed
            // poll moves the charts, and its wake may still be in flight.
            let started = Instant::now();
            let completed = loop {
                if let Some(next) = completed_poll(&slot, polls) {
                    break next;
                }
                assert!(started.elapsed() < Duration::from_secs(10), "no poll");
                std::thread::yield_now();
            };
            bench.nudge();
            bench.sample(run, &mut sums);
            assert!(
                bench.desk().machine_page_polls() >= completed,
                "the sampled frame did not adopt poll {completed}"
            );
        }
        let quads: usize = bench.desk().machine_chart_quads().iter().sum();
        #[allow(clippy::cast_precision_loss)] // a few hundred quads
        run.note("chart_quads", quads as f64);
        finish(bench, run, &sums);
    });
}

/// A Markdown document of `bytes` bytes or more, in sections of a
/// heading, a long paragraph with marks and a link, a list and code.
pub fn markdown_document(bytes: usize) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("---\ntitle: A long document\nowner: docs\n---\n");
    let mut n = 0;
    while out.len() < bytes {
        let _ = write!(
            out,
            "## Section {n}\n\nSome *prose* with `code` and a [link](https://example.com/{n}), \
             long enough to wrap in the reading column at least once, and then some more \
             words so that a line holds about what a written paragraph holds. A second \
             sentence says what the section is about, with **bold** words in it, and a \
             third one closes the paragraph with a few more words of plain prose so that \
             the paragraph wraps over several lines of the column.\n\n"
        );
        // a list and a code block every third section
        if n % 3 == 0 {
            let _ = write!(
                out,
                "- first item {n}\n- second item\n\n```rust\nfn f{n}() -> u32 {{ {n} }}\n```\n\n"
            );
        }
        n += 1;
    }
    out
}

/// The preview on screen shows the editor's text as it is now, its rows
/// in view prepared.
fn preview_drawn(desk: &mut Desk) -> bool {
    let Some(revision) = desk
        .views
        .shown
        .and_then(|serial| desk.preview_revision(serial))
    else {
        return false;
    };
    desk.shown_preview()
        .is_some_and(|p| p.shown() == Some(revision.number) && !p.asking() && p.drawn())
}

/// A Markdown file tab with `text`, shown as its preview, drawn.
fn preview_world(bench: &mut dyn Bench, text: &str) {
    bench.settle(&mut |d| quiet(d));
    bench
        .desk()
        .stage_file("README.md", text, crate::file_tabs::Staged::Normal);
    bench.desk().switch_preview_tab();
    bench.nudge();
    bench.settle(&mut preview_drawn);
}

/// `desk.preview_scroll_4k`: scrolling the preview of a Markdown file
/// with close to 4,000 lines.
fn preview_scroll_4k(run: &mut Run) {
    let spec = Spec {
        follows: 1,
        replay: 200,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        let text = markdown_document(240 * 1024);
        let lines = text.lines().count();
        assert!(
            lines < 4000 && text.len() < 256 * 1024,
            "{lines} lines, {} bytes: the workload has grown",
            text.len()
        );
        preview_world(bench, &text);
        let mut sums = Sums::default();
        let step = |bench: &mut dyn Bench, dy: f32| {
            if let Some(preview) = bench.desk().shown_preview_mut() {
                preview.scroll_by(dy);
            }
            bench.nudge();
        };
        for _ in 0..STEPS {
            step(bench, 40.0);
            bench.settle(&mut preview_drawn);
        }
        for _ in 0..STEPS {
            step(bench, -40.0);
            bench.settle(&mut preview_drawn);
        }
        for _ in 0..24 {
            step(bench, 40.0);
            bench.frame();
        }
        for _ in 0..STEPS - 24 {
            step(bench, 40.0);
            bench.sample(run, &mut sums);
        }
        #[allow(clippy::cast_precision_loss)] // a line count
        run.note("lines", lines as f64);
        finish(bench, run, &sums);
    });
}

/// The session of the Timeline cases.
const TIMED: &str = "71e000000000000000000000000000e7";

/// A finished session of timed turns: each turn four calls, each a model
/// call that asks for a tool and the tool's run, and a closing answer:
/// ten spans a turn.
struct Timed {
    events: Vec<ev_protocol::Event>,
}

impl Timed {
    fn new(turns: usize) -> Self {
        use serde_json::json;
        let base = chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").expect("a time");
        let at = |ms: i64| (base + chrono::Duration::milliseconds(ms)).to_rfc3339();
        let mut lines = vec![json!({"seq": 1, "time": at(0), "type": "session",
            "session": {"id": TIMED, "cwd": "/work", "title": "Run for a long time"}})];
        let mut push = |ms: i64, kind: &str, body: serde_json::Value| {
            let mut line = json!({"seq": lines.len() + 1, "time": at(ms), "type": kind});
            line[kind.replace('.', "_")] = body;
            lines.push(line);
        };
        let call = |start: i64, ms: i64| {
            json!({"start": at(start), "duration_ms": ms, "first_output_ms": ms / 2,
                "usage": {"input_tokens": 1000, "output_tokens": 50}})
        };
        let mut t = 0i64;
        for turn in 0..turns {
            let id = format!("t{turn}");
            push(t, "turn.start", json!({"id": id}));
            push(
                t,
                "message",
                json!({"role": "user", "text": format!("step {turn}")}),
            );
            for n in 0..4 {
                let call_id = format!("c{turn}-{n}");
                let ms = 1500 + i64::try_from((turn * 7 + n * 3) % 11).unwrap_or(0) * 300;
                push(
                    t + ms,
                    "message",
                    json!({"role": "assistant", "call": call(t, ms), "tool_calls": [{
                        "id": call_id, "name": "shell",
                        "arguments": {"action": "run", "command": format!("cargo test {n}")}}]}),
                );
                t += ms;
                let run = 800 + i64::try_from((turn + n) % 9).unwrap_or(0) * 400;
                push(
                    t + run,
                    "message",
                    json!({"role": "tool", "tool_call_id": call_id, "text": "ok",
                        "run": {"start": at(t), "duration_ms": run}}),
                );
                t += run;
            }
            push(
                t + 1200,
                "message",
                json!({"role": "assistant", "call": call(t, 1200), "text": "done"}),
            );
            t += 1200;
            push(t, "turn.end", json!({"id": id, "status": "done"}));
            t += 2000;
        }
        Self {
            events: lines
                .into_iter()
                .map(|line| serde_json::from_value(line).expect("an event"))
                .collect(),
        }
    }
}

impl ev_live::Source for Timed {
    fn follow(
        &self,
        _: ev_live::SessionKey,
        _: u64,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let mut signals = vec![ev_live::Signal::Connected];
        signals.extend(
            self.events
                .iter()
                .map(|e| ev_live::Signal::Event(Box::new(e.clone()))),
        );
        let live: ev_protocol::Event = serde_json::from_value(serde_json::json!({
            "seq": 0, "time": "2026-10-18T10:00:00Z", "type": "live",
            "live": {"status": {"activity": ""}, "controller": "", "text": ""}}))
        .expect("a live frame");
        signals.push(ev_live::Signal::Event(Box::new(live)));
        Box::pin(async move {
            let _ = out.send(ev_live::Batch::now(signals)).await;
            cancel.cancelled().await;
        })
    }
}

/// The Timeline view on screen shows its spans with every word drawn.
fn timeline_ready(desk: &mut Desk) -> bool {
    desk.shown_timeline_mut()
        .is_some_and(|v| v.snapshot().ready && v.snapshot().spans > 0)
        && desk.timeline_drawn()
}

/// exact navigation and source identity of one point on a gauge's path.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TimelinePoint {
    window: (f64, f64),
    generation: u64,
    full: f64,
    spans: usize,
    ready: bool,
}

impl TimelinePoint {
    fn read(bench: &mut dyn Bench) -> Self {
        let view = bench.desk().shown_timeline_mut().expect("timeline fixture");
        Self {
            window: view.window(),
            generation: view.snapshot().generation,
            full: view.full(),
            spans: view.snapshot().spans,
            ready: view.snapshot().ready,
        }
    }

    fn restore(self, bench: &mut dyn Bench) {
        let view = bench.desk().shown_timeline_mut().expect("timeline fixture");
        view.reset();
        view.zoom_to(self.window.0, self.window.1);
        assert_eq!(Self::read(bench), self, "restore the actual case seed");
    }

    fn assert_fixture(self, seed: Self) {
        assert_eq!(
            (self.generation, self.full, self.spans, self.ready),
            (seed.generation, seed.full, seed.spans, seed.ready),
            "timeline fixture changed during its path"
        );
    }
}

/// Frames that each move the Timeline of 50,000 spans by `step`, over a
/// path walked twice first so that its words are built.
fn timeline_frames(run: &mut Run, step: fn(&mut crate::timeline::TimelineView, bool)) {
    let spec = Spec {
        sessions: 0,
        follows: 0,
        replay: 0,
        timed: 5000,
        ..CALM
    };
    with_shared(&LONG_TIMELINE, spec, run, |bench, run| {
        let mut sums = Sums::default();
        bench.desk().run(crate::keys::Action::ToggleSidebar);
        bench.desk().open_timeline_view();
        bench.nudge();
        bench.settle(&mut timeline_ready);
        if let Some(view) = bench.desk().shown_timeline_mut()
            && !view.zoomed()
        {
            // a slice of about forty turns: a pan has room, a zoom too
            view.zoom_about(120.0, 0.5);
        }
        bench.nudge();
        let seed = TimelinePoint::read(bench);
        assert!(
            seed.ready && seed.spans == 50_000,
            "complete fixed timeline fixture"
        );
        let walk = |bench: &mut dyn Bench| {
            seed.restore(bench);
            bench.nudge();
            bench.settle(&mut timeline_ready);
            let mut path = [seed; STEPS + 1];
            path[0] = TimelinePoint::read(bench);
            for (i, point) in path.iter_mut().enumerate().skip(1) {
                step(
                    bench.desk().shown_timeline_mut().expect("timeline fixture"),
                    i <= STEPS / 2,
                );
                bench.nudge();
                // A later position can cancel the current glyph job.
                // Warm the exact painted position before moving on.
                bench.frame();
                bench.settle(&mut timeline_ready);
                *point = TimelinePoint::read(bench);
                point.assert_fixture(seed);
            }
            path
        };
        let path = walk(bench);
        bench.settle(&mut timeline_ready);
        let repeated = walk(bench);
        bench.settle(&mut timeline_ready);
        for (i, (first, second)) in path.iter().zip(&repeated).enumerate() {
            assert_eq!(first, second, "warm window {i} is identical");
        }
        seed.restore(bench);
        bench.nudge();
        bench.settle(&mut timeline_ready);
        assert_eq!(
            TimelinePoint::read(bench),
            path[0],
            "measurement starts at the warmed seed"
        );
        for (i, expected) in path.iter().enumerate().skip(1) {
            step(
                bench.desk().shown_timeline_mut().expect("timeline fixture"),
                i <= STEPS / 2,
            );
            bench.nudge();
            bench.sample(run, &mut sums);
            assert_eq!(
                TimelinePoint::read(bench),
                *expected,
                "measured window {i} was warmed"
            );
        }
        let spans = seed.spans;
        #[allow(clippy::cast_precision_loss)] // a count
        run.note("spans", spans as f64);
        finish(bench, run, &sums);
    });
}

/// Shows `text` as a preview, and returns an edit of its source.
fn preview_editor(bench: &mut dyn Bench, text: &str) -> impl Fn(&mut dyn Bench) + use<> {
    preview_world(bench, text);
    let cx = ev_edit::doc::Cx::default();
    let desk = bench.desk();
    let source = desk.preview_source(desk.views.shown.unwrap()).unwrap();
    move |bench| {
        if let Some(tab) = bench.desk().views.file_mut(source) {
            let doc = tab.host.editor_mut().document_mut();
            doc.goto_line(400);
            let key = ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::char('i'))
                .with_text("i");
            doc.key(&key, &cx);
            doc.text_event(&ev_host::TextEvent::Commit("x".into()), &cx);
            let escape = ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::Escape);
            doc.key(&escape, &cx);
        }
    }
}

/// `desk.preview_edit_ui`: the part of `desk.preview_edit_200k` that the UI
/// thread pays: the edit and every frame until the preview shows it, without
/// the wait for the runtime between them.
fn preview_edit_ui(run: &mut Run, bytes: usize) {
    let spec = Spec {
        follows: 1,
        replay: 200,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        let text = markdown_document(bytes);
        let edit = preview_editor(bench, &text);
        let (mut worst, mut frames, mut wall) = (0, 0_u32, Duration::ZERO);
        for warm in (0..80).map(|n| n < 20) {
            let started = Instant::now();
            let ((), mut sum) = ev_gauge::measure(|| edit(bench));
            bench.nudge();
            loop {
                let Measured { sample, stats } = bench.measured();
                if stats.is_some() {
                    sum.nanos += sample.nanos;
                    sum.allocs += sample.allocs;
                    sum.alloc_bytes += sample.alloc_bytes;
                    sum.instructions += sample.instructions;
                    if !warm {
                        worst = worst.max(sample.nanos);
                        frames += 1;
                    }
                }
                if preview_drawn(bench.desk()) {
                    break;
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            if !warm {
                wall += started.elapsed();
                run.record(sum);
            }
        }
        run.note("bytes", text.len() as f64);
        run.note("worst_frame_us", worst as f64 / 1000.0);
        // the wait polls every 200 us
        run.note("shown_after_us", wall.as_secs_f64() * 1e6 / 60.0);
        run.note("frames_per_edit", f64::from(frames) / 60.0);
    });
}

/// `desk.preview_edit_200k`: from an edit of a 200 KiB Markdown file to
/// its preview showing it: the frame that asks, the derivation on the
/// runtime (its limits, the parse, the rows, the region that changed),
/// the answer, and the frames that draw the changed rows.
fn preview_edit_200k(run: &mut Run) {
    let spec = Spec {
        follows: 1,
        replay: 200,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        let text = markdown_document(200 * 1024);
        let edit = preview_editor(bench, &text);
        for _ in 0..20 {
            edit(bench);
            bench.nudge();
            bench.settle(&mut preview_drawn);
        }
        for _ in 0..60 {
            run.sample(|| {
                edit(bench);
                bench.nudge();
                bench.settle(&mut preview_drawn);
            });
        }
        #[allow(clippy::cast_precision_loss)] // a byte count
        run.note("bytes", text.len() as f64);
    });
}

thread_local! {
    static LONG_TIMELINE: std::cell::RefCell<Option<Box<dyn Bench>>> = const { std::cell::RefCell::new(None) };
    static OVERVIEW_100: std::cell::RefCell<Option<Box<dyn Bench>>> = const { std::cell::RefCell::new(None) };
    static OVERVIEW_100K: std::cell::RefCell<Option<Box<dyn Bench>>> = const { std::cell::RefCell::new(None) };
}

fn timeline_overview(
    run: &mut Run,
    turns: usize,
    shared: &'static std::thread::LocalKey<std::cell::RefCell<Option<Box<dyn Bench>>>>,
) {
    let spec = Spec {
        sessions: 0,
        follows: 0,
        replay: 0,
        timed: turns,
        ..CALM
    };
    with_shared(shared, spec, run, |bench, run| {
        // Every round uses the wider, higher-work chart. This world is
        // reused, so toggling here would alternate the measured width.
        bench.desk().set_sidebar_open(false);
        bench.desk().open_timeline_view();
        bench.nudge();
        bench.settle(&mut timeline_ready);
        // each of the frames in flight grows its lists once
        for _ in 0..4 {
            bench.nudge();
            bench.frame();
        }
        let signature = |bench: &mut dyn Bench| {
            // Read the paint counters before inspecting the window:
            // the fixture's axis lookups also increment the probe.
            let view = bench.desk().shown_timeline_mut().expect("timeline");
            let chart = view.chart.expect("timeline chart");
            let visits = view.traversal();
            let fixture = TimelinePoint::read(bench);
            assert!(!bench.desk().sidebar_open());
            assert_eq!(fixture.spans, turns * 10);
            assert_eq!(fixture.window, (0.0, fixture.full));
            let rect = bench.rect(chart).expect("laid-out timeline chart");
            (
                fixture,
                rect,
                bench.stats().render.instances,
                (
                    visits.spans,
                    visits.span_predicates,
                    visits.busy_pieces,
                    visits.breaks,
                    visits.axis_predicates,
                    visits.break_predicates,
                ),
            )
        };
        let expected = signature(bench);
        assert!(expected.1.w > 0.0 && expected.1.h > 0.0);
        run.note("chart_width", f64::from(expected.1.w));
        run.note("chart_height", f64::from(expected.1.h));
        let mut sums = Sums::default();
        for _ in 0..STEPS {
            bench.nudge();
            bench.sample(run, &mut sums);
            assert_eq!(signature(bench), expected, "fixed overview work");
        }
        if let Some(view) = bench.desk().shown_timeline_mut() {
            run.note("spans", view.snapshot().spans as f64);
            let (spans, predicates, pieces, breaks, axis, break_predicates) = expected.3;
            run.note("span_visits", spans as f64);
            run.note("span_predicates", predicates as f64);
            run.note("busy_pieces", pieces as f64);
            run.note("break_visits", breaks as f64);
            run.note("axis_predicates", axis as f64);
            run.note("break_predicates", break_predicates as f64);
            let snap = view.snapshot();
            run.note(
                "index_bytes",
                snap.endpoints.iter().map(|row| row.bytes()).sum::<usize>() as f64,
            );
            let memory = snap.index_probe.memory();
            run.note("index_handle_capacity", snap.endpoints.capacity() as f64);
            run.note(
                "index_handle_bytes",
                (snap.endpoints.capacity()
                    * std::mem::size_of::<Arc<ev_live::timeline::RowIndex>>())
                    as f64,
            );
            run.note("index_live_arrays", memory.arrays as f64);
            run.note("index_live_bytes", memory.bytes as f64);
            run.note("index_peak_arrays", memory.peak_arrays as f64);
            run.note("index_peak_bytes", memory.peak_bytes as f64);
        }
        finish(bench, run, &sums);
    });
}

fn timeline_overview_100(run: &mut Run) {
    timeline_overview(run, 10, &OVERVIEW_100);
}
fn timeline_overview_100k(run: &mut Run) {
    timeline_overview(run, 10_000, &OVERVIEW_100K);
}

/// `desk.timeline_pan_50k`: panning a zoomed slice of a timeline of
/// 50,000 spans, a fiftieth of the window a frame.
fn timeline_pan_50k(run: &mut Run) {
    timeline_frames(run, |view, forth| {
        view.pan(if forth { 0.02 } else { -0.02 });
    });
}

/// `desk.timeline_zoom_50k`: zooming in and out of a slice of a timeline
/// of 50,000 spans, five percent a frame about its middle.
fn timeline_zoom_50k(run: &mut Run) {
    timeline_frames(run, |view, forth| {
        view.zoom_about(if forth { 1.05 } else { 1.0 / 1.05 }, 0.5);
    });
}
