//! Same-build native Browser pressure beside a following Desk feed.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ev_draw::geom::Rect;
use ev_host::Time;
use ev_live::{Firehose, Status};
use ev_ui::selection_measure::{self, DRAIN_TIMER, Report};
use ev_ui::{EventCx, Ui};

use crate::app::Desk;
use crate::cli::Showcase;
use crate::meter::{FrameSample, Script};
use crate::selection_run::metrics;
use crate::views::Body;

static MODE: OnceLock<&str> = OnceLock::new();
const WARMUP: Duration = Duration::from_secs(2);
const TRIAL: Duration = Duration::from_secs(8);
const DRAIN: Duration = Duration::from_millis(400);

pub fn placeholder() -> bool {
    MODE.get() == Some(&"placeholder")
}

pub fn hidden() -> bool {
    MODE.get() == Some(&"hidden")
}

pub fn run(args: &Showcase, mode: &str) -> u8 {
    let mode = match mode {
        "placeholder" => "placeholder",
        "quiet" => "quiet",
        "animated" => "animated",
        "hidden" => "hidden",
        _ => {
            eprintln!("EV_DESK_BROWSER_MEASURE expects placeholder, quiet, animated or hidden");
            return 2;
        }
    };
    let url = if mode == "placeholder" {
        ev_host::BROWSER_BLANK_URL.to_owned()
    } else {
        match std::env::var("EV_DESK_BROWSER_MEASURE_URL") {
            Ok(url) if url.starts_with("http://") || url.starts_with("https://") => url,
            _ => {
                eprintln!("EV_DESK_BROWSER_MEASURE_URL expects an HTTP(S) test page");
                return 2;
            }
        }
    };
    let _ = MODE.set(mode);
    let mut params = crate::showcase::params(args);
    params.sessions = 1;
    params.replay_events = 20_000;
    params.events_per_sec = 120.0;
    params.summary_changes_per_sec = 0.0;
    let (mut setup, hose) = crate::showcase::setup(params, 1);
    setup.browser_url = Some(url);
    crate::window::run(
        setup,
        Some(Box::new(BrowserRun {
            mode,
            hose,
            sequence: None,
            begin_seq: None,
            armed: false,
            pane: None,
            ready_at: None,
            ends: None,
            state: State::Warmup,
        })),
        None,
    )
}

#[derive(PartialEq, Eq)]
enum State {
    Warmup,
    Measuring,
    Draining,
}

struct BrowserRun {
    mode: &'static str,
    hose: Arc<Firehose>,
    sequence: Option<u64>,
    begin_seq: Option<u64>,
    armed: bool,
    pane: Option<Rect>,
    ready_at: Option<Time>,
    ends: Option<Time>,
    state: State,
}

impl Script for BrowserRun {
    fn frame(&mut self, desk: &mut Desk, ui: &mut Ui, _: Option<&FrameSample>) {
        if self.state == State::Draining {
            return;
        }
        if let Some(tab) = desk.tabs.get_mut(0) {
            let feed = &mut tab.data;
            if !feed.following() {
                feed.follow_latest();
            }
            if feed.snapshot().status == Status::Live {
                self.sequence = Some(feed.snapshot().seq);
            }
        }
        self.pane = desk.views.list.iter().find_map(|view| {
            let Body::Browser(tab) = &view.body else {
                return None;
            };
            Some(ui.geometry().get(tab.measurement_viewport()?)?.rect())
        });
        ui.request_frame();
    }

    fn after_build(&mut self, cx: &mut EventCx) {
        let now = cx.now();
        if !self.armed {
            cx.host()
                .set_timer(now + Duration::from_secs(30), DRAIN_TIMER);
            self.armed = true;
        }
        let Some(window) = cx.native_window() else {
            fail("no native window");
        };
        let visible = window.is_visible();
        let size = window.size();
        let scale = window.scale();
        if self.state == State::Measuring && (!visible || self.pane.is_none()) {
            fail("window or browser disappeared during the trial");
        }
        if self.state == State::Warmup
            && visible
            && self.sequence.is_some()
            && let Some(pane) = self.pane
        {
            let ready = *self.ready_at.get_or_insert(now);
            if now.since(ready) >= WARMUP {
                println!(
                    "start mode={} points={size:?} browser={pane:?} scale={scale}",
                    self.mode
                );
                self.begin_seq = self.sequence;
                self.ends = Some(now + TRIAL);
                self.state = State::Measuring;
                selection_measure::start_draws(cx.window());
            }
        }
        if self.state == State::Measuring && self.ends.is_some_and(|at| now >= at) {
            self.hose.pause_live();
            self.state = State::Draining;
            cx.host().set_timer(now + DRAIN, DRAIN_TIMER);
        }
    }

    fn drain(&mut self, _: &mut Desk, cx: &mut EventCx) {
        if self.state != State::Draining {
            fail("browser trial did not settle");
        }
        let start = self.begin_seq.expect("settled feed");
        let end = self.sequence.expect("measured feed");
        if end.saturating_sub(start) < 100 {
            fail("feed did not advance during trial");
        }
        println!("stop mode={} feed_seq={start}..{end}", self.mode);
        let report = selection_measure::stop().expect("active draw trace");
        summarize(&report, self.ends.expect("trial end"));
        cx.host().quit();
    }
}

fn summarize(report: &Report, ends: Time) {
    if report.overflow != 0 {
        fail("draw trace overflowed");
    }
    let draws: Vec<_> = report
        .draws
        .iter()
        .filter(|draw| draw.time.now < ends)
        .collect();
    let submitted = draws.iter().filter(|draw| draw.serial.is_some()).count();
    let skipped = draws.iter().filter(|draw| draw.skipped).count();
    let mut presented: Vec<_> = draws.iter().filter_map(|draw| draw.presented).collect();
    presented.sort_unstable();
    if presented.len() < 100 {
        fail("too few positive Metal reports");
    }
    let intervals = presented
        .windows(2)
        .map(|pair| pair[1].since(pair[0]).as_nanos());
    let refresh = draws[0].time.interval;
    let gaps = intervals
        .clone()
        .filter(|&gap| gap > u128::from(refresh) * 3 / 2)
        .count();
    println!(
        "draws={} submitted={submitted} presented={} skipped={skipped} missing={} evicted={} refresh_ns={refresh} gaps_over_1_5={gaps}",
        draws.len(),
        presented.len(),
        submitted - presented.len(),
        report.evicted
    );
    metrics("display gaps (ns)", intervals);
    metrics(
        "frame timestamp to display (ns)",
        draws
            .iter()
            .filter_map(|draw| Some(draw.presented?.since(draw.time.now).as_nanos())),
    );
    metrics(
        "frame timestamp to commit end (ns)",
        draws.iter().filter_map(|draw| {
            let commit = draw.render_timing?.commit?.end;
            draw.presented?;
            Some(
                commit
                    .saturating_sub(Duration::from_nanos(draw.time.now.as_nanos()))
                    .as_nanos(),
            )
        }),
    );
    metrics(
        "commit end to display (ns)",
        draws.iter().filter_map(|draw| {
            let commit = draw.render_timing?.commit?.end;
            let presented = Duration::from_nanos(draw.presented?.as_nanos());
            Some(presented.saturating_sub(commit).as_nanos())
        }),
    );
    metrics(
        "driver frame (ns)",
        draws
            .iter()
            .filter_map(|draw| draw.driver_ns.map(u128::from)),
    );
    metrics(
        "browser placement (ns)",
        draws
            .iter()
            .filter_map(|draw| draw.browser_placement_ns.map(u128::from)),
    );
    metrics(
        "presenter (ns)",
        draws
            .iter()
            .map(|draw| draw.end.since(draw.begin).as_nanos()),
    );
}

fn fail(message: &str) -> ! {
    eprintln!("browser trial failed: {message}");
    std::process::exit(1)
}
