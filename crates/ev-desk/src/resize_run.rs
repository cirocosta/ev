//! Native window-edge resize with a live feed and opt-in draw timings.

use std::sync::Arc;
use std::time::Duration;

use ev_host::mac::MacWindow;
use ev_host::{FrameKind, FrameTime, Time};
use ev_live::{Firehose, Status};
use ev_ui::selection_measure::{self, DRAIN_TIMER, Report};
use ev_ui::{EventCx, Ui};

use crate::app::Desk;
use crate::cli::Showcase;
use crate::meter::{FrameSample, Script};
use crate::selection_run::metrics;

const WATCHDOG: Duration = Duration::from_secs(30);
const DRAIN: Duration = Duration::from_millis(250);
const QUIET: Duration = Duration::from_millis(75);
const MAX_DRAIN: Duration = Duration::from_secs(2);
const FRAME_LIMIT: usize = 8192;
const MIN_RESIZE_FRAMES: usize = 3;

pub fn run(args: &Showcase, capture: bool) -> ! {
    let continuous = match std::env::var("EV_DESK_RESIZE_TRIAL").as_deref() {
        Err(std::env::VarError::NotPresent) | Ok("settled") => false,
        Ok("continuous") if capture => true,
        Ok("continuous") => fail("continuous resize needs EV_DESK_RESIZE_MEASURE=on"),
        _ => fail("EV_DESK_RESIZE_TRIAL expects settled or continuous"),
    };
    let mut params = crate::showcase::params(args);
    params.sessions = 1;
    params.replay_events = 20_000;
    params.events_per_sec = 120.0;
    params.summary_changes_per_sec = 0.0;
    let (setup, hose) = crate::showcase::setup(params, 1);
    let setup = crate::app::Setup {
        browser_url: args.browser.then(|| ev_host::BROWSER_BLANK_URL.to_owned()),
        ..setup
    };
    let script = ResizeRun {
        capture,
        continuous,
        hose,
        stage: Stage::Waiting,
        resize_frames: 0,
        live_geometry: 0,
        timer_armed: false,
        next: None,
        frames: Vec::with_capacity(FRAME_LIMIT),
    };
    crate::window::run(setup, Some(Box::new(script)), None)
}

#[derive(Debug, PartialEq, Eq)]
enum Stage {
    Waiting,
    Watching,
    Draining { deadline: Time },
    Finished,
}

struct ResizeRun {
    capture: bool,
    continuous: bool,
    hose: Arc<Firehose>,
    stage: Stage,
    resize_frames: usize,
    live_geometry: usize,
    timer_armed: bool,
    next: Option<Frame>,
    frames: Vec<Frame>,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "feed following, live resize, transaction and geometry are independent observations"
)]
struct Frame {
    time: FrameTime,
    size: (f32, f32),
    seq: u64,
    tail: Option<(u64, u32)>,
    following: bool,
    live: bool,
    transaction: bool,
    gesture: usize,
    geometry: bool,
    released: Option<Time>,
    sample: Option<FrameSample>,
}

impl Frame {
    fn normal(&self) -> bool {
        self.time.kind != FrameKind::Resize && !self.live && !self.transaction
    }
}

impl Script for ResizeRun {
    fn frame(&mut self, desk: &mut Desk, ui: &mut Ui, sample: Option<&FrameSample>) {
        if self.stage == Stage::Finished {
            return;
        }
        if let Some(previous) = self.frames.last_mut() {
            previous.sample = sample.copied();
        }
        let Some(tab) = desk.tabs.get_mut(0) else {
            return;
        };
        let feed = &mut tab.data;
        if feed.snapshot().status != Status::Live {
            return;
        }
        if self.stage == Stage::Waiting && !feed.following() {
            feed.follow_latest();
        }
        let following = feed.following();
        let seq = feed.snapshot().seq;
        let tail = feed
            .view()
            .surface()
            .shown_rows()
            .filter_map(|row| Some((row.id, row.prepared_revision?)))
            .last();
        let size = ui.input().size;
        self.next = Some(Frame {
            time: *ui.frame_time(),
            size: (size.w, size.h),
            seq,
            tail,
            following,
            live: false,
            transaction: false,
            gesture: 0,
            geometry: false,
            released: None,
            sample: None,
        });
    }

    fn after_build(&mut self, cx: &mut EventCx) {
        if !self.timer_armed {
            let at = cx.now() + WATCHDOG;
            cx.host().set_timer(at, DRAIN_TIMER);
            self.timer_armed = true;
        }
        let Some(mut frame) = self.next.take() else {
            return;
        };
        let Some(window) = cx
            .native_window()
            .and_then(|window| window.as_any().downcast_ref::<MacWindow>())
        else {
            fail("measurement window is unavailable");
        };
        (frame.live, frame.transaction) = window.measured_resize_state();
        (frame.gesture, frame.released) = window.measured_resize_gesture();
        if self.stage == Stage::Waiting {
            if frame.tail.is_none() || !frame.following || !frame.normal() {
                return;
            }
            if self.capture {
                selection_measure::start_draws(cx.window());
            }
            self.stage = Stage::Watching;
            println!(
                "ready: resize the native window from {:?} points",
                frame.size
            );
        }
        // a fast drag can end before the clock draws the new size.
        if self.stage == Stage::Watching && frame.gesture != 0 {
            let previous = self.frames.last();
            if previous.is_some_and(|p| p.gesture != frame.gesture) {
                self.live_geometry = 0;
            }
            frame.geometry = previous.is_some_and(|p| p.size != frame.size);
            self.resize_frames += usize::from(frame.geometry);
            self.live_geometry += usize::from(frame.geometry && frame.live);
            let enough = if self.continuous {
                self.live_geometry >= MIN_RESIZE_FRAMES
            } else {
                self.resize_frames >= MIN_RESIZE_FRAMES
            };
            if frame.normal() && frame.released.is_some() && enough {
                self.hose.pause_live();
                self.stage = Stage::Draining {
                    deadline: cx.now() + MAX_DRAIN,
                };
                let at = cx.now() + DRAIN;
                cx.host().set_timer(at, DRAIN_TIMER);
            } else if frame.released.is_some()
                && previous.is_none_or(|p| p.gesture != frame.gesture || p.released.is_none())
            {
                println!(
                    "gesture {} ended with {} tracking geometry frames; resize again from {:?} points",
                    frame.gesture, self.live_geometry, frame.size
                );
            }
        }
        if self.frames.len() == FRAME_LIMIT {
            fail("frame sample capacity exceeded");
        }
        self.frames.push(frame);
    }

    fn drain(&mut self, _: &mut Desk, cx: &mut EventCx) {
        if self.stage == Stage::Finished {
            return;
        }
        let Stage::Draining { deadline } = self.stage else {
            fail(&format!("watchdog expired in {:?}", self.stage));
        };
        let now = cx.now();
        let quiet = now - self.frames.last().expect("last frame").time.now;
        if quiet < QUIET && now < deadline {
            cx.host()
                .set_timer((now + DRAIN).min(deadline), DRAIN_TIMER);
            return;
        }
        let trace = selection_measure::stop();
        report(&self.frames, trace.as_ref(), self.continuous);
        println!("quiet before report (ns)={}", quiet.as_nanos());
        if quiet < QUIET {
            fail("live output did not settle before the report");
        }
        self.stage = Stage::Finished;
        if std::env::var_os("EV_DESK_RESIZE_MEASURE_STAY").is_none() {
            cx.host().quit();
        }
    }
}

fn fail(message: &str) -> ! {
    eprintln!("resize measurement: {message}");
    std::process::exit(1);
}

fn tail_progress(resize: &[&Frame]) -> (usize, usize) {
    let tail_pairs = resize.windows(2).filter(|pair| {
        pair[0].tail.is_some() && pair[1].tail.is_some() && pair[0].tail != pair[1].tail
    });
    let changed = tail_pairs.clone().count();
    let within_gesture = tail_pairs
        .filter(|pair| {
            pair[0].live
                && pair[1].live
                && pair[0].gesture == pair[1].gesture
                && pair[0].seq < pair[1].seq
        })
        .count();
    (changed, within_gesture)
}

fn report(frames: &[Frame], trace: Option<&Report>, continuous: bool) {
    let gesture = frames.last().expect("recorded frames").gesture;
    let resize: Vec<_> = frames
        .iter()
        .filter(|frame| frame.geometry && (!continuous || frame.gesture == gesture))
        .collect();
    let [first, .., last] = resize.as_slice() else {
        fail("too few frames with changes to the native window size");
    };
    let size_changes = resize
        .windows(2)
        .filter(|pair| {
            (pair[0].size.0 - pair[1].size.0).abs() > 0.01
                || (pair[0].size.1 - pair[1].size.1).abs() > 0.01
        })
        .count();
    let (tail_changes, within_gesture) = tail_progress(&resize);
    if size_changes == 0 {
        fail("native resize did not change the content size");
    }
    if first.seq >= last.seq || tail_changes == 0 || resize.iter().any(|frame| !frame.following) {
        fail(&format!(
            "the visible feed did not advance across the trial (seq {}..{}, tail changes={tail_changes})",
            first.seq, last.seq
        ));
    }
    let normal: Vec<_> = frames
        .iter()
        .filter(|frame| frame.time.now >= last.time.now && frame.normal())
        .collect();
    let Some(resumed) = normal.first() else {
        fail("no normal frame followed the live resize");
    };
    println!(
        "capture={} continuous={} geometry frames={} during drag={} transactional={} last gesture={} size changes={size_changes} first resize={:?} last resize={:?} first normal={:?} stream seq {}..{} visible tail changes={tail_changes} within gesture={within_gesture}",
        trace.is_some(),
        continuous,
        resize.len(),
        resize.iter().filter(|frame| frame.live).count(),
        resize.iter().filter(|frame| frame.transaction).count(),
        last.gesture,
        first.size,
        last.size,
        resumed.size,
        first.seq,
        last.seq,
    );
    metrics(
        "host frame gap during live resize (ns)",
        resize
            .windows(2)
            .filter(|pair| pair[0].live && pair[1].live && pair[0].gesture == pair[1].gesture)
            .map(|pair| (pair[1].time.now - pair[0].time.now).as_nanos()),
    );
    metrics(
        "reported refresh interval (ns)",
        resize.iter().map(|f| u128::from(f.time.interval)),
    );
    metrics(
        "frame phases before render (ns)",
        resize
            .iter()
            .filter_map(|f| Some(u128::from(f.sample?.cpu))),
    );
    metrics(
        "frame render phase (ns)",
        resize
            .iter()
            .filter_map(|f| Some(u128::from(f.sample?.present))),
    );
    if let Some(trace) = trace {
        report_draws(trace, &resize, &normal, frames, continuous);
    }
}

fn report_draws(
    trace: &Report,
    resize: &[&Frame],
    normal: &[&Frame],
    frames: &[Frame],
    continuous: bool,
) {
    if trace.overflow != 0 || !trace.received.is_empty() || !trace.applied.is_empty() {
        fail("draw-only trace overflowed or retained pointer packets");
    }
    let find_draw = |frame: &&Frame| {
        trace
            .draws
            .iter()
            .find(|draw| draw.time == frame.time)
            .unwrap_or_else(|| fail("recorded native frame has no draw attempt"))
    };
    let draws: Vec<_> = resize.iter().map(find_draw).collect();
    let wait =
        |draw: &selection_measure::Draw| draw.render_timing.and_then(|timing| timing.resize_wait);
    for (frame, draw) in resize.iter().zip(&draws) {
        if frame.transaction != (draw.time.kind == FrameKind::Resize)
            || (frame.transaction && draw.serial.is_some()) != wait(draw).is_some()
        {
            fail("the resize scheduling stage does not match transactional submissions");
        }
        if let Some(scheduled) = wait(draw) {
            let commit = draw
                .render_timing
                .and_then(|timing| timing.commit)
                .unwrap_or_else(|| fail("transaction skipped its measured commit"));
            let begin = Duration::from_nanos(draw.begin.as_nanos());
            let end = Duration::from_nanos(draw.end.as_nanos());
            if !(begin <= commit.begin
                && commit.begin <= commit.end
                && commit.end <= scheduled.begin
                && scheduled.begin <= scheduled.end
                && scheduled.end <= end)
            {
                fail("resize scheduling wait falls outside its render call");
            }
        }
    }
    let submitted = draws.iter().filter(|draw| draw.serial.is_some()).count();
    let reported = draws.iter().filter(|draw| draw.presented.is_some()).count();
    println!(
        "resize attempts={} submitted={submitted} reported={reported} missing={} skipped={} trace evictions={}",
        draws.len(),
        submitted - reported,
        draws.iter().filter(|draw| draw.skipped).count(),
        trace.evicted,
    );
    metrics(
        "Metal drawable acquisition (ns)",
        draws.iter().filter_map(|draw| {
            let interval = draw.render_timing?.drawable?;
            Some(interval.end.checked_sub(interval.begin)?.as_nanos())
        }),
    );
    metrics(
        "Metal resize scheduling wait (ns)",
        draws.iter().filter_map(|draw| {
            let interval = wait(draw)?;
            let elapsed = interval
                .end
                .checked_sub(interval.begin)
                .unwrap_or_else(|| fail("Metal scheduling interval is reversed"));
            Some(elapsed.as_nanos())
        }),
    );
    if continuous {
        report_tracking(resize, &draws, frames, trace);
    }
    metrics(
        "resize callback to reported display (ns)",
        draws.iter().filter_map(|draw| {
            let at = draw.presented?;
            if at < draw.begin || draw.begin < draw.time.now {
                fail("native frame, measurement and display clocks disagree");
            }
            Some((at - draw.time.now).as_nanos())
        }),
    );
    let final_resize = *resize.last().expect("resize frame");
    let (frame, resumed) = std::iter::once(&final_resize)
        .chain(normal)
        .filter(|frame| frame.normal() && frame.size == final_resize.size)
        .map(|frame| (*frame, find_draw(frame)))
        .find(|(_, draw)| draw.presented.is_some())
        .unwrap_or_else(|| fail("missing a normal presentation at the final resize size"));
    println!(
        "ordinary resume serial={:?} size={:?}",
        resumed.serial, frame.size
    );
}

fn report_tracking(
    resize: &[&Frame],
    draws: &[&selection_measure::Draw],
    frames: &[Frame],
    trace: &Report,
) {
    let gesture = resize[0].gesture;
    let released = frames
        .iter()
        .find_map(|frame| {
            (frame.gesture == gesture)
                .then_some(frame.released)
                .flatten()
        })
        .unwrap_or_else(|| fail("continuous gesture has no native end marker"));
    let tracking = resize
        .iter()
        .zip(draws)
        .filter_map(|(frame, draw)| frame.live.then_some(*draw));
    let mut presented: Vec<_> = tracking
        .clone()
        .filter_map(|draw| draw.presented.filter(|at| *at <= released))
        .collect();
    presented.sort_unstable();
    let visible: Vec<_> = frames
        .iter()
        .filter(|frame| frame.live && frame.gesture == gesture)
        .filter_map(|frame| {
            let at = trace
                .draws
                .iter()
                .find(|draw| draw.time == frame.time)?
                .presented?;
            (at <= released).then_some((frame, at))
        })
        .collect();
    let held = visible
        .windows(2)
        .filter(|pair| {
            let (a, b) = (pair[0].0, pair[1].0);
            a.size == b.size && a.seq < b.seq && a.tail.zip(b.tail).is_some_and(|(a, b)| a != b)
        })
        .count();
    let attempted = tracking.clone().count();
    let unsubmitted = tracking
        .clone()
        .filter(|draw| draw.serial.is_none())
        .count();
    let unreported = tracking
        .clone()
        .filter(|draw| draw.serial.is_some() && draw.presented.is_none())
        .count();
    let after_release = attempted - presented.len() - unsubmitted - unreported;
    println!(
        "tracking geometry attempts={attempted} before release={} after release={after_release} unsubmitted={unsubmitted} unreported={unreported} presented held-size feed advances={held}",
        presented.len()
    );
    metrics(
        "tracking geometry presentation gap (ns)",
        presented
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).as_nanos()),
    );
    let mut all: Vec<_> = visible.into_iter().map(|(_, at)| at).collect();
    all.sort_unstable();
    metrics(
        "all tracking presentation gaps (ns)",
        all.windows(2).map(|pair| (pair[1] - pair[0]).as_nanos()),
    );
    if presented.len() < MIN_RESIZE_FRAMES || held == 0 {
        fail(
            "continuous trial needs three presented tracking sizes and feed progress during the hold",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_between_single_frame_gestures_is_not_continuous() {
        let mut frames = [1, 2, 3].map(|gesture| {
            let seq = gesture as u64;
            let time = FrameTime::new(Time::from_nanos(seq), Time::from_nanos(seq + 1), 1);
            Frame {
                time: time.with_kind(FrameKind::Resize),
                size: (900.0, 650.0),
                seq,
                tail: Some((seq, 0)),
                following: true,
                live: true,
                transaction: true,
                gesture,
                geometry: true,
                released: None,
                sample: None,
            }
        });
        assert_eq!(tail_progress(&[&frames[0], &frames[1], &frames[2]]), (2, 0));
        frames[2].gesture = frames[1].gesture;
        assert_eq!(tail_progress(&[&frames[0], &frames[1], &frames[2]]), (2, 1));
        frames[2].live = false;
        assert_eq!(tail_progress(&[&frames[0], &frames[1], &frames[2]]), (2, 0));
    }
}
