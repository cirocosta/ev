//! The scripted runs: `showcase --auto` and the hidden `--auto-real`.
//!
//! `showcase --auto` steers the real window through phases on firehose
//! data, with no human, and prints one line per phase: frames drawn,
//! missed refreshes, UI-thread CPU percentiles, allocations per frame,
//! placeholders, and the hub's numbers. Each phase runs on its own world
//! (its own firehose and hub, built by [`Desk::restart`]), so the load of
//! one does not leak into the next. With `--screenshot DIR` it first takes
//! PNG screenshots of the main states in light and dark.
//!
//! Nothing here sends OS input: the phases move the views through the
//! window's public methods, so there is no input-to-present latency to
//! report (the status bar shows it with `EV_VIEW_TRACE`).
//!
//! The run exits non-zero if an idle phase drew a frame, or a world did
//! not settle.

// the run reports counts and times as floats; steps are small
#![allow(clippy::cast_precision_loss, clippy::too_many_lines)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_host::Time;
use ev_live::{Firehose, Params, SessionKey, Status};
use ev_ui::Ui;
use ev_ui::surface::Anchor;

use crate::app::{Desk, Setup};
use crate::cli::Showcase;
use crate::meter::{FrameSample, Script};
use crate::showcase;
use crate::window::write_png;

/// A world: one firehose and what the window opens on it.
#[derive(Copy, Clone, PartialEq)]
struct World {
    sessions: usize,
    summary: f64,
    follows: usize,
    events: f64,
    replay: usize,
    /// Live events are paused: only the replay arrives.
    paused: bool,
    approval_every: u32,
}

impl World {
    fn params(&self) -> Params {
        Params {
            seed: 7,
            sessions: self.sessions,
            summary_changes_per_sec: self.summary,
            replay_events: self.replay,
            events_per_sec: self.events,
            approval_every: self.approval_every,
            question_every: 0,
            client: "firehose".into(),
            rich: true,
        }
    }

    /// The firehose and the sessions to open, with live events paused
    /// before any follow can start when the world asks.
    fn build(&self) -> (Arc<Firehose>, Vec<SessionKey>) {
        let firehose = Arc::new(Firehose::new(self.params()));
        if self.paused {
            firehose.pause_live();
        }
        let keys = showcase::follows(&firehose, self.follows);
        (firehose, keys)
    }
}

/// Nothing changes in view: a still world.
const STILL: World = World {
    sessions: 5000,
    summary: 0.0,
    follows: 4,
    events: 2000.0,
    replay: 20_000,
    paused: true,
    approval_every: 0,
};
/// Traffic everywhere: the directory churns and four follows stream.
const BUSY: World = World {
    summary: 2000.0,
    paused: false,
    ..STILL
};
/// One long session.
const LONG: World = World {
    follows: 1,
    replay: 100_000,
    paused: true,
    ..STILL
};
/// The design's biggest session.
const HUGE: World = World {
    follows: 1,
    replay: 300_000,
    paused: true,
    ..STILL
};
/// `desk.firehose`: 5,000 sessions whose summaries change, 4 tabs
/// streaming, 100,000 events a second in all.
const FIREHOSE: World = World {
    events: 25_000.0,
    summary: 2000.0,
    paused: false,
    ..STILL
};
/// A small world that is calm enough to look at.
const CALM: World = World {
    sessions: 300,
    follows: 4,
    replay: 400,
    ..STILL
};
/// A session that asks for approvals.
const ASKING: World = World {
    sessions: 60,
    follows: 1,
    events: 60.0,
    replay: 60,
    paused: false,
    approval_every: 2,
    ..STILL
};
/// Many tabs.
const TABS: World = World {
    sessions: 300,
    follows: 12,
    replay: 300,
    ..STILL
};

#[derive(Copy, Clone, PartialEq)]
enum Kind {
    /// Nothing is asked for: no frame may be drawn.
    Idle,
    /// Like `Idle`, with the sidebar hidden and Settings covering the
    /// feed, so every traffic is off screen.
    IdleHidden,
    /// Frames at the display's rate, the feed at its tail.
    Steady,
    /// Scrolling up through the feed.
    Scroll(f32),
    /// Switching tabs.
    Tabs,
    /// Scrolling the sidebar.
    Sidebar,
    /// Opening a session.
    Open,
    /// Everything at once.
    Mixed,
}

struct Def {
    name: &'static str,
    /// The world to start, or `None` to keep the last one.
    world: Option<World>,
    kind: Kind,
    seconds: f64,
}

const PHASES: [Def; 10] = [
    Def {
        name: "idle (paused follows, still directory)",
        world: Some(STILL),
        kind: Kind::Idle,
        seconds: 2.0,
    },
    Def {
        name: "idle (all traffic off screen)",
        world: Some(BUSY),
        kind: Kind::IdleHidden,
        seconds: 2.0,
    },
    Def {
        name: "steady streaming, active tab",
        world: Some(BUSY),
        kind: Kind::Steady,
        seconds: 3.0,
    },
    Def {
        name: "scroll up 2000 px/s",
        world: Some(LONG),
        kind: Kind::Scroll(2000.0),
        seconds: 3.0,
    },
    Def {
        name: "fling up 40000 px/s",
        world: None,
        kind: Kind::Scroll(40_000.0),
        seconds: 2.5,
    },
    Def {
        name: "tab switch every 250 ms",
        world: Some(BUSY),
        kind: Kind::Tabs,
        seconds: 3.0,
    },
    Def {
        name: "sidebar 3000 px/s, summaries churn",
        world: None,
        kind: Kind::Sidebar,
        seconds: 3.0,
    },
    Def {
        name: "open a 300,000-event session",
        world: Some(HUGE),
        kind: Kind::Open,
        seconds: 6.0,
    },
    Def {
        name: "desk.firehose (100,000 events/s)",
        world: Some(FIREHOSE),
        kind: Kind::Mixed,
        seconds: 5.0,
    },
    Def {
        name: "steady streaming after the load",
        world: None,
        kind: Kind::Steady,
        seconds: 2.0,
    },
];

/// How a screenshot is arranged.
#[derive(Copy, Clone)]
enum Pose {
    /// As the world opens.
    Plain,
    /// The first foldable tool output opened and shown.
    Folded,
    /// Scrolled up from the tail, so the jump button shows.
    ScrolledUp,
    /// The approval that waits.
    Approval,
    /// The sidebar hidden.
    NoSidebar,
    /// The Settings page.
    Settings,
}

struct Shot {
    name: &'static str,
    world: World,
    dark: bool,
    pose: Pose,
}

const SHOTS: [Shot; 11] = [
    Shot {
        name: "01-feed-light",
        world: CALM,
        dark: false,
        pose: Pose::Plain,
    },
    Shot {
        name: "02-feed-dark",
        world: CALM,
        dark: true,
        pose: Pose::Plain,
    },
    Shot {
        name: "03-tool-output-light",
        world: CALM,
        dark: false,
        pose: Pose::Folded,
    },
    Shot {
        name: "04-tool-output-dark",
        world: CALM,
        dark: true,
        pose: Pose::Folded,
    },
    Shot {
        name: "05-scrolled-up-light",
        world: CALM,
        dark: false,
        pose: Pose::ScrolledUp,
    },
    Shot {
        name: "06-scrolled-up-dark",
        world: CALM,
        dark: true,
        pose: Pose::ScrolledUp,
    },
    Shot {
        name: "07-approval-light",
        world: ASKING,
        dark: false,
        pose: Pose::Approval,
    },
    Shot {
        name: "08-approval-dark",
        world: ASKING,
        dark: true,
        pose: Pose::Approval,
    },
    Shot {
        name: "09-sidebar-hidden-dark",
        world: CALM,
        dark: true,
        pose: Pose::NoSidebar,
    },
    Shot {
        name: "10-settings-light",
        world: CALM,
        dark: false,
        pose: Pose::Settings,
    },
    Shot {
        name: "11-twelve-tabs-dark",
        world: TABS,
        dark: true,
        pose: Pose::Plain,
    },
];

#[derive(Default)]
struct Samples {
    cpu: Vec<u64>,
    gpu: Vec<u64>,
    allocs: Vec<u64>,
    placeholders: Vec<u64>,
    missed: u32,
    frames: u32,
}

impl Samples {
    fn new() -> Samples {
        let room = 4096;
        Samples {
            cpu: Vec::with_capacity(room),
            gpu: Vec::with_capacity(room),
            allocs: Vec::with_capacity(room),
            placeholders: Vec::with_capacity(room),
            missed: 0,
            frames: 0,
        }
    }
}

enum Stage {
    /// Start the world of shot `n`.
    ShotWorld(usize),
    /// Wait for the shot's world, pose it, capture it.
    Shot {
        n: usize,
        ready: u32,
        posed: u32,
    },
    /// Start the world of phase `n`.
    PhaseWorld(usize),
    /// Wait for the world to settle.
    Settle {
        n: usize,
        ready: u32,
        since: Time,
    },
    /// The phase runs.
    Phase,
    Done,
}

/// The scripted run.
struct Auto {
    shots: Option<PathBuf>,
    stage: Stage,
    index: usize,
    started: Time,
    last: Time,
    wall: Instant,
    first_frame: Option<Duration>,
    samples: Samples,
    frames0: u64,
    events0: u64,
    lag_max: Duration,
    switches: u32,
    report: Vec<String>,
    failures: Vec<String>,
    display: u64,
}

impl Auto {
    fn new(shots: Option<PathBuf>) -> Auto {
        Auto {
            shots,
            stage: Stage::ShotWorld(0),
            index: 0,
            started: Time::default(),
            last: Time::default(),
            wall: Instant::now(),
            first_frame: None,
            samples: Samples::new(),
            frames0: 0,
            events0: 0,
            lag_max: Duration::ZERO,
            switches: 0,
            report: Vec::new(),
            failures: Vec::new(),
            display: 0,
        }
    }

    /// Replaces the window's world.
    fn start(desk: &mut Desk, world: &World) {
        let (firehose, keys) = world.build();
        desk.restart(firehose.clone(), firehose, &keys);
    }

    /// The feed and the sidebar have their rows prepared, and the active
    /// session is caught up with its source.
    fn ready(desk: &mut Desk, pose: Option<Pose>) -> bool {
        let sidebar_ok = !desk.sidebar_open()
            || desk.sidebar().view().layout().is_some_and(|l| {
                !l.needs_frame && l.placeholders == 0 && !l.rows_in_view.is_empty()
            });
        if desk.settings_open() || desk.tabs().is_empty() {
            return sidebar_ok;
        }
        let Some(feed) = desk.feed() else {
            return sidebar_ok;
        };
        let live = matches!(feed.snapshot().status, Status::Live);
        let asked = !matches!(pose, Some(Pose::Approval)) || feed.snapshot().approval.is_some();
        let view = feed
            .view()
            .layout()
            .is_some_and(|l| !l.needs_frame && l.placeholders == 0 && !l.rows_in_view.is_empty());
        sidebar_ok && live && asked && view
    }

    fn events(desk: &Desk) -> u64 {
        desk.tabs()
            .iter()
            .map(|t| t.data.slot().load().events)
            .sum()
    }

    fn lag(desk: &Desk) -> Duration {
        desk.tabs()
            .iter()
            .map(|t| t.data.slot().load().lag)
            .max()
            .unwrap_or_default()
    }

    fn record(&mut self, desk: &mut Desk, sample: &FrameSample) {
        let s = &mut self.samples;
        s.frames += 1;
        s.cpu.push(sample.cpu);
        if let Some(gpu) = sample.gpu {
            s.gpu.push(gpu);
        }
        s.allocs.push(sample.allocs);
        let placeholders = desk
            .feed()
            .and_then(|f| f.view().layout().map(|l| l.placeholders))
            .unwrap_or(0);
        s.placeholders.push(u64::from(placeholders));
        // the first two frames of a phase follow a change of rhythm
        let continuous = !matches!(PHASES[self.index].kind, Kind::Idle | Kind::IdleHidden);
        if s.frames > 2 && continuous && sample.interval > self.display * 3 / 2 {
            s.missed += 1;
        }
        self.lag_max = self.lag_max.max(Self::lag(desk));
    }

    fn begin_phase(&mut self, desk: &mut Desk, ui: &mut Ui) {
        let def = &PHASES[self.index];
        self.samples = Samples::new();
        self.started = ui.frame_time().now;
        self.last = self.started;
        self.frames0 = ui.stats().frames;
        self.events0 = Self::events(desk);
        self.lag_max = Duration::ZERO;
        self.switches = 0;
        self.wall = Instant::now();
        self.first_frame = None;
        match def.kind {
            Kind::Steady | Kind::Mixed => {
                if let Some(feed) = desk.feed() {
                    feed.jump_to_latest();
                }
            }
            Kind::Sidebar => desk.sidebar().view().surface_mut().scroll_to_top(),
            Kind::Idle | Kind::IdleHidden | Kind::Scroll(_) | Kind::Tabs | Kind::Open => {}
        }
        self.drive(desk, ui, Duration::ZERO, 0.0);
    }

    fn end_phase(&mut self, desk: &mut Desk, ui: &Ui) {
        let def = &PHASES[self.index];
        let seconds = ui.frame_time().now.since(self.started).as_secs_f64();
        let folded = Self::events(desk).saturating_sub(self.events0) as f64 / seconds.max(0.001);
        let hub = format!(
            "hub events/s {folded:.0}  publish lag max {:.1} ms",
            self.lag_max.as_secs_f64() * 1e3
        );
        if matches!(def.kind, Kind::Idle | Kind::IdleHidden) {
            // the frame that ends the phase is the timer's own
            let drawn = ui.stats().frames.saturating_sub(self.frames0 + 1);
            self.report
                .push(format!("{:<42} frames drawn {drawn}  {hub}", def.name));
            if drawn != 0 {
                self.failures
                    .push(format!("{} drew {drawn} frames", def.name));
            }
            return;
        }
        let s = &mut self.samples;
        let first = self
            .first_frame
            .map(|d| format!("  first frame {:.0} ms", d.as_secs_f64() * 1e3))
            .unwrap_or_default();
        let line = format!(
            "{:<42} frames {:>4}  missed {:>3}  cpu us p50/p95/p99/max {}  allocs p50/max {}/{}  gpu us p50 {}  placeholders mean/max {}  {hub}{first}",
            def.name,
            s.frames,
            s.missed,
            percentiles(&mut s.cpu, 1000.0),
            percentile(&mut s.allocs, 50),
            percentile(&mut s.allocs, 100),
            percentile(&mut s.gpu, 50) / 1000,
            mean_max(&s.placeholders),
        );
        self.report.push(line);
    }

    fn finish(&mut self) -> ! {
        println!("ev-desk showcase --auto report");
        println!("input-to-present: n/a (scripted phases send no input events)");
        println!(
            "display refresh {:.2} ms; one world (firehose and hub) per phase",
            self.display as f64 / 1e6
        );
        for line in &self.report {
            println!("{line}");
        }
        for failure in &self.failures {
            println!("FAIL: {failure}");
        }
        std::process::exit(i32::from(!self.failures.is_empty()));
    }

    fn drive(&mut self, desk: &mut Desk, ui: &mut Ui, elapsed: Duration, dt: f64) {
        let def = &PHASES[self.index];
        match def.kind {
            Kind::Idle | Kind::IdleHidden => {
                ui.request_frame_at(self.started + Duration::from_secs_f64(def.seconds));
            }
            Kind::Steady => ui.request_frame(),
            Kind::Scroll(speed) => {
                if let Some(feed) = desk.feed() {
                    #[allow(clippy::cast_possible_truncation)]
                    feed.view()
                        .surface_mut()
                        .scroll_by(-(f64::from(speed) * dt) as f32);
                }
                ui.request_frame();
            }
            Kind::Tabs => {
                #[allow(clippy::cast_possible_truncation)]
                let due = (elapsed.as_millis() / 250) as u32;
                if due > self.switches {
                    self.switches = due;
                    let next = (desk.tabs().active().unwrap_or(0) + 1) % desk.tabs().len().max(1);
                    desk.activate_tab(next);
                }
                ui.request_frame();
            }
            Kind::Sidebar => {
                #[allow(clippy::cast_possible_truncation)]
                desk.sidebar()
                    .view()
                    .surface_mut()
                    .scroll_by((3000.0 * dt) as f32);
                ui.request_frame();
            }
            Kind::Open => {
                if self.first_frame.is_none()
                    && desk
                        .feed()
                        .and_then(|f| f.view().layout().map(|l| !l.rows_in_view.is_empty()))
                        .unwrap_or(false)
                {
                    self.first_frame = Some(self.wall.elapsed());
                }
                ui.request_frame();
            }
            Kind::Mixed => {
                #[allow(clippy::cast_possible_truncation)]
                desk.sidebar()
                    .view()
                    .surface_mut()
                    .scroll_by((1500.0 * dt) as f32);
                #[allow(clippy::cast_possible_truncation)]
                let due = (elapsed.as_millis() / 1000) as u32;
                if due > self.switches {
                    self.switches = due;
                    let next = (desk.tabs().active().unwrap_or(0) + 1) % desk.tabs().len().max(1);
                    desk.activate_tab(next);
                }
                ui.request_frame();
            }
        }
    }

    /// Poses the window for a screenshot.
    fn pose(desk: &mut Desk, pose: Pose) {
        match pose {
            Pose::Plain | Pose::Approval => {}
            Pose::Folded => {
                if let Some(feed) = desk.feed() {
                    let found = feed
                        .snapshot()
                        .rows
                        .iter()
                        .enumerate()
                        .find_map(|(at, row)| {
                            (row.fold == ev_live::Fold::Closed
                                && matches!(*row.body, ev_live::RowBody::Tool(_)))
                            .then_some((at, row.id.0))
                        });
                    if let Some((at, id)) = found {
                        feed.toggle(at);
                        feed.view()
                            .surface_mut()
                            .scroll_to(Anchor::Row { id, offset: 140.0 });
                    }
                }
            }
            Pose::ScrolledUp => {
                if let Some(feed) = desk.feed() {
                    feed.view().surface_mut().scroll_by(-1400.0);
                }
            }
            Pose::NoSidebar => desk.set_sidebar_open(false),
            Pose::Settings => desk.set_settings_open(true),
        }
    }
}

fn percentile(v: &mut [u64], p: usize) -> u64 {
    if v.is_empty() {
        return 0;
    }
    v.sort_unstable();
    v[(v.len() - 1) * p / 100]
}

#[allow(clippy::cast_precision_loss)]
fn percentiles(v: &mut [u64], unit: f64) -> String {
    let mut f = |p| percentile(v, p) as f64 / unit;
    format!("{:.0}/{:.0}/{:.0}/{:.0}", f(50), f(95), f(99), f(100))
}

#[allow(clippy::cast_precision_loss)]
fn mean_max(v: &[u64]) -> String {
    let max = v.iter().copied().max().unwrap_or(0);
    let mean = v.iter().sum::<u64>() as f64 / v.len().max(1) as f64;
    format!("{mean:.1}/{max}")
}

/// The longest a world gets to settle.
const SETTLE: Duration = Duration::from_secs(40);

impl Script for Auto {
    fn frame(&mut self, desk: &mut Desk, ui: &mut Ui, sample: Option<&FrameSample>) {
        let ft = *ui.frame_time();
        self.display = ft.interval;
        if let (Some(sample), Stage::Phase) = (sample, &self.stage) {
            self.record(desk, sample);
        }
        match self.stage {
            Stage::ShotWorld(n) => {
                if self.shots.is_none() || n >= SHOTS.len() {
                    self.stage = Stage::PhaseWorld(0);
                    return self.frame(desk, ui, None);
                }
                Self::start(desk, &SHOTS[n].world);
                desk.set_sidebar_open(true);
                desk.set_settings_open(false);
                ui.request_frame();
                self.started = ft.now;
                self.stage = Stage::Shot {
                    n,
                    ready: 0,
                    posed: 0,
                };
            }
            Stage::Shot { n, ready, posed } => {
                let shot = &SHOTS[n];
                ui.request_frame();
                desk.set_dark(ui, shot.dark);
                let ok = Self::ready(desk, Some(shot.pose));
                let ready = if ok { ready + 1 } else { 0 };
                if ready == 20 && posed == 0 {
                    Self::pose(desk, shot.pose);
                }
                let posed = if ready >= 20 { posed + 1 } else { 0 };
                // the pose needs a few frames to be prepared and drawn
                if posed == 12 {
                    ui.capture(n as u64);
                    self.stage = Stage::ShotWorld(n + 1);
                } else if ft.now.since(self.started) > SETTLE && ready == 0 {
                    self.failures.push(format!("{} never settled", shot.name));
                    self.stage = Stage::ShotWorld(n + 1);
                } else {
                    self.stage = Stage::Shot { n, ready, posed };
                }
            }
            Stage::PhaseWorld(n) => {
                let def = &PHASES[n];
                if let Some(world) = &def.world {
                    Self::start(desk, world);
                }
                // the sample of the frame that started the world is not
                // this phase's
                let hidden = def.kind == Kind::IdleHidden;
                desk.set_sidebar_open(!hidden);
                desk.set_settings_open(hidden);
                desk.set_dark(ui, true);
                ui.request_frame();
                self.started = ft.now;
                self.stage = Stage::Settle {
                    n,
                    ready: 0,
                    since: ft.now,
                };
            }
            Stage::Settle { n, ready, since } => {
                let def = &PHASES[n];
                // an opening is measured from the start: no settling
                let ok = def.kind == Kind::Open
                    || (def.kind == Kind::IdleHidden && ready > 30)
                    || Self::ready(desk, None);
                let ready = if ok || def.kind == Kind::IdleHidden {
                    ready + 1
                } else {
                    0
                };
                // the frames that settle the world are asked for here; the
                // frame that starts an idle phase must not ask for one
                if !(def.kind == Kind::Open || ready >= 40) {
                    ui.request_frame();
                }
                if def.kind == Kind::Open || ready >= 40 {
                    self.index = n;
                    self.stage = Stage::Phase;
                    self.begin_phase(desk, ui);
                } else if ft.now.since(since) > SETTLE {
                    self.failures.push(format!("{} never settled", def.name));
                    self.index = n;
                    self.stage = Stage::Phase;
                    self.begin_phase(desk, ui);
                } else {
                    self.stage = Stage::Settle { n, ready, since };
                }
            }
            Stage::Phase => {
                let elapsed = ft.now.since(self.started);
                let dt = ft.now.since(self.last).as_secs_f64().min(0.05);
                self.last = ft.now;
                if elapsed.as_secs_f64() >= PHASES[self.index].seconds {
                    self.end_phase(desk, ui);
                    if self.index + 1 == PHASES.len() {
                        self.stage = Stage::Done;
                        self.finish();
                    }
                    self.stage = Stage::PhaseWorld(self.index + 1);
                    return self.frame(desk, ui, None);
                }
                self.drive(desk, ui, elapsed, dt);
            }
            Stage::Done => {}
        }
    }
}

/// `showcase --auto`: the scripted phases and their report. Does not
/// return: the process exits when the run is over.
pub fn run(args: &Showcase) -> u8 {
    let shots = args.screenshot.as_ref().map(PathBuf::from);
    if let Some(dir) = &shots
        && let Err(error) = std::fs::create_dir_all(dir)
    {
        eprintln!("ev-desk: cannot create {}: {error}", dir.display());
        return 2;
    }
    let (setup, _) = showcase::setup(STILL.params(), STILL.follows);
    let sink = shots.clone().map(|dir| -> crate::meter::Sink {
        Box::new(move |tag, capture| {
            let name = usize::try_from(tag)
                .ok()
                .and_then(|n| SHOTS.get(n))
                .map_or("shot", |s| s.name);
            if let Err(error) = write_png(&dir.join(format!("{name}.png")), capture) {
                eprintln!("ev-desk: cannot write {name}: {error}");
            }
        })
    });
    crate::window::run(setup, Some(Box::new(Auto::new(shots))), sink)
}

/// `--auto-real`: opens the first session the server lists, waits for it
/// to be live, takes a screenshot into `dir` and exits 0; exits 1 when
/// that does not happen within a minute.
pub fn run_real(setup: Setup, dir: &str) -> u8 {
    let dir = PathBuf::from(dir);
    if let Err(error) = std::fs::create_dir_all(&dir) {
        eprintln!("ev-desk: cannot create {}: {error}", dir.display());
        return 2;
    }
    let sink: crate::meter::Sink = {
        let dir = dir.clone();
        Box::new(move |_, capture| {
            let path = dir.join("real.png");
            match write_png(&path, capture) {
                Ok(()) => println!("screenshot: {}", path.display()),
                Err(error) => {
                    eprintln!("ev-desk: cannot write {}: {error}", path.display());
                    std::process::exit(1);
                }
            }
        })
    };
    crate::window::run(setup, Some(Box::new(Real::default())), Some(sink))
}

/// The script of `--auto-real`.
#[derive(Default)]
struct Real {
    started: Option<Time>,
    opened: bool,
    settled: u32,
    captured: bool,
    after: u32,
}

impl Script for Real {
    fn frame(&mut self, desk: &mut Desk, ui: &mut Ui, _: Option<&FrameSample>) {
        let now = ui.frame_time().now;
        let started = *self.started.get_or_insert(now);
        ui.request_frame();
        if self.captured {
            // the capture is delivered after its frame
            self.after += 1;
            if self.after > 20 {
                let line = desk
                    .feed()
                    .map(|f| {
                        let s = f.snapshot();
                        format!(
                            "session {} title {:?} status {:?} rows {} events {}",
                            f.key().id,
                            s.title,
                            s.status,
                            s.rows.len(),
                            s.events
                        )
                    })
                    .unwrap_or_default();
                println!("{line}");
                std::process::exit(0);
            }
            return;
        }
        if now.since(started) > Duration::from_secs(60) {
            eprintln!("ev-desk: no live session within 60 s");
            std::process::exit(1);
        }
        if !self.opened {
            let key = desk.sidebar().key_at(0);
            if let Some(key) = key {
                desk.open_session(&key);
                self.opened = true;
            }
            return;
        }
        let total = desk.sidebar().snapshot().total;
        let ready = Self::live(desk);
        self.settled = if ready { self.settled + 1 } else { 0 };
        if self.settled >= 30 {
            println!("sessions listed: {total}");
            ui.capture(0);
            self.captured = true;
        }
    }
}

impl Real {
    fn live(desk: &mut Desk) -> bool {
        let Some(feed) = desk.feed() else {
            return false;
        };
        let live = matches!(feed.snapshot().status, Status::Live);
        live && feed
            .view()
            .layout()
            .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
    }
}
