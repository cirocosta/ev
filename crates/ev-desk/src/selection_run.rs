//! Native selection latency in two showcase panes. The producer runs open
//! loop, and the frame clock and live feeds drive the window as usual.

mod edge;
mod mail;
mod persistence;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};

use ev_draw::geom::{Point, Rect};
use ev_draw::render::{RenderInterval, RenderTiming};
use ev_draw::text::Affinity;
use ev_host::mac::{DragEvent, PointerInjector, PointerReceipt};
use ev_host::{Button, FrameTime, Modifiers, PointerKind, Time};
use ev_live::row::model::{BlockKind, Role, RowBody};
use ev_live::{Firehose, SessionKey, Status};
use ev_ui::selection_measure::{self, DRAIN_TIMER, Source};
use ev_ui::surface::{Anchor, Surface};
use ev_ui::{EventCx, Id, Ui};

use crate::app::Desk;
use crate::cli::Showcase;
use crate::feed::{model::FeedList, paint::FeedPrepare};
use crate::meter::{FrameSample, Script};
use crate::panes::Resource;

const MOVES: usize = 240;
const PACKETS: usize = MOVES + 2;
const SWEEP: usize = 17;
const ANCHOR: usize = 5;
const END: usize = 12;
const PACE: Duration = Duration::from_nanos(1_000_000_000 / 120);
const DRAIN: Duration = Duration::from_millis(250);
const QUIET: Duration = Duration::from_millis(75);
const WATCHDOG: Duration = Duration::from_secs(20);
const FRAMES: usize = 2048;

pub fn run(args: &Showcase, capture: bool) -> ! {
    let mut params = crate::showcase::params(args);
    params.sessions = 2;
    params.replay_events = 20_000;
    params.events_per_sec = 120.0;
    params.summary_changes_per_sec = 0.0;
    let (mut setup, hose) = crate::showcase::setup(params, 1);
    setup.window_size = args.window;
    let mail = mail::Trial::configure(&mut setup, &hose);
    let persistence = persistence::Trial::configure(&mut setup);
    let edge = match std::env::var("EV_DESK_SELECTION_EDGE").as_deref() {
        Err(std::env::VarError::NotPresent) => false,
        Ok("top") if mail.is_none() && persistence.is_none() => true,
        Ok("top") => fail("edge timing uses the streaming workload alone"),
        _ => fail("EV_DESK_SELECTION_EDGE expects top"),
    };
    let script = SelectionRun {
        capture,
        right: hose.key(1).expect("two sessions").clone(),
        hose,
        setup: Setup::Split,
        edge,
        watchdog: false,
        draining: false,
        target: None,
        burst: None,
        previous: None,
        frames: Vec::with_capacity(FRAMES),
        mail,
        persistence,
    };
    crate::window::run(setup, Some(Box::new(script)), None)
}

#[allow(clippy::struct_excessive_bools)] // independent capture, edge, watchdog and drain switches of one run.
struct SelectionRun {
    capture: bool,
    right: SessionKey,
    hose: Arc<Firehose>,
    setup: Setup,
    edge: bool,
    watchdog: bool,
    draining: bool,
    target: Option<Target>,
    burst: Option<Burst>,
    previous: Option<FrameTime>,
    frames: Vec<Frame>,
    mail: Option<mail::Trial>,
    persistence: Option<persistence::Trial>,
}

#[derive(Debug)]
enum Setup {
    Split,
    History,
    Target,
    EdgePosition,
    Finished,
}

#[derive(Clone, Copy, Default)]
struct Frame {
    start: Time,
    refresh: u64,
    sample: FrameSample,
    left: u64,
    right: u64,
    tail: Option<(u64, u32)>,
    follow: bool,
    target_stable: bool,
    left_scroll: f32,
}

struct Target {
    serial: u64,
    feed: Id,
    row: u64,
    rev: u32,
    rect: Rect,
    gesture: Gesture,
    expected: String,
}

#[derive(Clone, Copy)]
enum Gesture {
    Sweep([Point; SWEEP]),
    Edge { press: Point, outside: Point },
}

impl Gesture {
    fn packets(self) -> usize {
        match self {
            Self::Sweep(_) => PACKETS,
            Self::Edge { .. } => 3,
        }
    }

    fn packet(self, index: usize) -> (DragEvent, Point) {
        match self {
            Self::Sweep(points) => packet(index, points),
            Self::Edge { press, outside } => match index {
                0 => (DragEvent::Down, press),
                1 => (DragEvent::Move, outside),
                _ => (DragEvent::Up, outside),
            },
        }
    }
}

type FeedSurface = Surface<FeedList, FeedPrepare>;

struct Burst {
    receipts: Receiver<Option<PointerReceipt>>,
    done: Arc<AtomicBool>,
}

impl Script for SelectionRun {
    fn frame(&mut self, desk: &mut Desk, ui: &mut Ui, sample: Option<&FrameSample>) {
        if matches!(self.setup, Setup::Finished) {
            return;
        }
        if matches!(self.setup, Setup::Split) {
            let origin = desk.panes().command();
            desk.open_session_beside(origin, &self.right);
            if let Some(right) = desk.tabs.find(&self.right) {
                desk.tabs
                    .get_mut(right)
                    .expect("right tab")
                    .data
                    .follow_latest();
                desk.activate_tab(0);
                self.setup = Setup::History;
            }
            ui.request_frame();
            return;
        }
        let Some(right) = desk.tabs.find(&self.right) else {
            return;
        };
        if matches!(self.setup, Setup::History) {
            if [0, right].into_iter().all(|index| {
                desk.tabs
                    .get(index)
                    .is_some_and(|tab| tab.data.snapshot().status == Status::Live)
            }) {
                if let Some(mail) = &mut self.mail {
                    mail.stage(desk);
                }
                let left = &mut desk.tabs.get_mut(0).expect("left tab").data;
                left.reader_scrolled();
                left.view().scroll_to_top(ui);
                self.setup = Setup::Target;
            }
            return;
        }
        if self.burst.is_some() {
            if let (Some(sample), Some(time)) = (sample, self.previous.replace(*ui.frame_time())) {
                if self.frames.len() == FRAMES {
                    fail("frame sample capacity exceeded");
                }
                if let Some(mail) = &mut self.mail {
                    mail.observe(desk, *sample);
                }
                // the meter and Desk state both describe the completed frame
                let mut frame = observe(desk, time, right, self.target.as_ref());
                frame.sample = *sample;
                self.frames.push(frame);
            }
            if let Some(persistence) = &mut self.persistence {
                persistence.pulse(desk);
            }
        } else if matches!(self.setup, Setup::EdgePosition) {
            let left = &mut desk.tabs.get_mut(0).expect("left tab").data;
            let target = self.target.as_mut().expect("edge target");
            if edge::place_press(target, left.view().surface(), ui) {
                self.setup = Setup::Target;
            }
        } else if self.target.is_none() {
            let observed = observe(desk, *ui.frame_time(), right, None);
            if observed.tail.is_some() && observed.follow {
                let left = desk.tabs.get_mut(0).expect("left tab");
                let tab = Id::new("tab").with(left.serial);
                let root = Id::within(tab, Id::new("resource-root"));
                let feed = Id::within(Id::within(root, tab), Id::new("feed"));
                let view = left.data.view();
                self.target = target(left.serial, view.surface(), ui, feed, self.edge);
                if self.edge && self.target.is_some() {
                    let node = ui.geometry().get(feed).expect("feed geometry");
                    let height = node.rect().intersect(node.clip()).h;
                    view.scroll_by(ui, edge::position_delta(height));
                    self.setup = Setup::EdgePosition;
                }
            }
        }
    }

    fn after_build(&mut self, cx: &mut EventCx) {
        if !self.watchdog {
            let at = cx.now() + WATCHDOG;
            cx.host().set_timer(at, DRAIN_TIMER);
            self.watchdog = true;
        }
        if let Some(burst) = &self.burst {
            if burst.done.load(Ordering::Acquire) && !self.draining {
                self.hose.pause_live();
                let at = cx.now() + DRAIN;
                cx.host().set_timer(at, DRAIN_TIMER);
                self.draining = true;
            }
            return;
        }
        let Some(target) = &self.target else { return };
        if matches!(self.setup, Setup::EdgePosition) {
            return;
        }
        let injector = cx
            .native_window()
            .and_then(PointerInjector::for_window)
            .unwrap_or_else(|| fail("measurement window is unavailable"));
        if self.capture {
            selection_measure::start(cx.window(), target.feed);
        }
        let release = self.mail.as_mut().and_then(mail::Trial::release);
        if let Some(persistence) = &mut self.persistence {
            persistence.start();
        }
        self.burst = Some(produce(injector, target.gesture, release));
    }

    fn drain(&mut self, desk: &mut Desk, cx: &mut EventCx) {
        if !self.draining {
            fail(&format!(
                "watchdog expired in {:?} before final input and a subsequent frame",
                self.setup
            ));
        }
        let trace = selection_measure::stop();
        if let Some(mail) = &self.mail {
            mail.verify_final(desk);
        }
        let quiet = cx.now() - self.previous.expect("last frame").now;
        if quiet < QUIET {
            fail(&format!(
                "live feeds did not settle before drain (quiet for {quiet:?})"
            ));
        }
        let target = self.target.take().expect("target");
        let burst = self.burst.take().expect("burst");
        let Some(index) = desk.tabs.find_serial(target.serial) else {
            fail("left tab closed")
        };
        let left = desk.tabs.get_mut(index).expect("left tab");
        if self.edge
            && left
                .data
                .view()
                .layout()
                .is_none_or(|layout| layout.scroll > 0.01)
        {
            fail("held edge drag did not stop at the top of the feed");
        }
        let picked = left.data.view().measured_selection();
        if picked.as_deref() != Some(&target.expected) {
            fail(&format!(
                "selection text mismatch: {picked:?}, wanted {:?}",
                target.expected
            ));
        }
        report(
            &burst,
            &self.frames,
            &target,
            trace.as_ref(),
            self.mail.as_ref(),
            self.persistence.as_ref(),
        );
        println!("quiet before report (ns)={}", quiet.as_nanos());
        self.setup = Setup::Finished;
        if std::env::var_os("EV_DESK_SELECTION_MEASURE_STAY").is_none() {
            cx.host().quit();
        }
    }
}

fn observe(desk: &mut Desk, time: FrameTime, right: usize, target: Option<&Target>) -> Frame {
    let left = &mut desk.tabs.get_mut(0).expect("left tab").data;
    let left_seq = left.snapshot().seq;
    let left_scroll = left.view().layout().map_or(0.0, |layout| layout.scroll);
    let target_stable = target.is_none_or(|target| {
        matches!(target.gesture, Gesture::Edge { .. }) || {
            left.view().surface().shown_rows().any(|shown| {
                shown.id == target.row
                    && shown.prepared_revision == Some(target.rev)
                    && shown.rect == target.rect
            })
        }
    });
    let tab = desk.tabs.get_mut(right).expect("right tab");
    let seq = tab.data.snapshot().seq;
    let serial = tab.serial;
    let follow = tab.data.following() && tab.data.anchor() == Anchor::Tail;
    let surface = tab.data.view().surface();
    let tail = surface
        .shown_rows()
        .last()
        .and_then(|shown| Some((shown.id, shown.prepared_revision?)));
    Frame {
        start: time.now,
        refresh: time.interval,
        left: left_seq,
        right: seq,
        tail,
        follow: follow && desk.resource_visible(Resource::Session(serial)),
        target_stable,
        left_scroll,
        ..Frame::default()
    }
}

fn target(serial: u64, surface: &FeedSurface, ui: &Ui, feed: Id, at_edge: bool) -> Option<Target> {
    let node = ui.geometry().get(feed)?;
    let area = node.rect().intersect(node.clip());
    surface.shown_rows().find_map(|row| {
        let data = surface.row_at(row.index)?;
        if data.row_id() != row.id
            || !matches!(data.body(), RowBody::Text(block)
                if block.role == Role::Answer && block.kind == BlockKind::Paragraph && !block.live)
        {
            return None;
        }
        let chunk = row.chunk?;
        chunk
            .texts()
            .iter()
            .filter(|text| text.selection_start == Some(0))
            .find_map(|text| {
                let source = text.shaped.source()?;
                text.lines.lines.iter().find_map(|line| {
                    let from = usize::try_from(line.bytes.start).ok()?;
                    let to = usize::try_from(line.bytes.end).ok()?;
                    if to - from < 24 || !source.get(from..to)?.is_ascii() {
                        return None;
                    }
                    let first = from + 3;
                    let mut points = [Point::default(); SWEEP];
                    for (point, byte) in points.iter_mut().zip(first..) {
                        let byte = u32::try_from(byte).ok()?;
                        let caret = text.lines.caret(&text.shaped, byte, Affinity::Downstream);
                        let local = Point::new(caret.x + 0.1, caret.y + caret.h * 0.5);
                        let within_row =
                            Point::new(text.origin.x + local.x, text.origin.y + local.y);
                        *point = Point::new(row.rect.x + within_row.x, row.rect.y + within_row.y);
                        if text.lines.index_at(&text.shaped, local).0 != byte
                            || chunk.hit(within_row).is_some()
                            || !area.contains(*point)
                            || ui.geometry().hit(*point).map(|node| node.id()) != Some(feed)
                        {
                            return None;
                        }
                    }
                    if (points[0].x - points[ANCHOR].x).abs() <= ui.theme().drag_threshold {
                        return None;
                    }
                    let (gesture, expected) = if at_edge {
                        edge::target(surface, area, row.index, points[ANCHOR], first + ANCHOR)?
                    } else {
                        (
                            Gesture::Sweep(points),
                            source[first + ANCHOR..first + END].into(),
                        )
                    };
                    Some(Target {
                        serial,
                        feed,
                        row: row.id,
                        rev: row.prepared_revision?,
                        rect: row.rect,
                        gesture,
                        expected,
                    })
                })
            })
    })
}

fn produce(
    injector: PointerInjector,
    gesture: Gesture,
    mut release: Option<mail::Release>,
) -> Burst {
    let packets = gesture.packets();
    let (send_receipt, receipts) = sync_channel(packets);
    let done = Arc::new(AtomicBool::new(false));
    let worker_done = Arc::clone(&done);
    std::thread::spawn(move || {
        let mut deadline = Instant::now() + Duration::from_millis(50);
        for i in 0..packets {
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
            let (event, point) = gesture.packet(i);
            let send = send_receipt.clone();
            let last = (i == packets - 1).then(|| Arc::clone(&worker_done));
            injector.send(event, (point.x, point.y), move |receipt| {
                let _ = send.try_send(receipt);
                if let Some(done) = last {
                    done.store(true, Ordering::Release);
                }
            });
            if i == MOVES / 2
                && let Some(release) = release.take()
            {
                release.send();
            }
            deadline += if matches!(gesture, Gesture::Edge { .. }) && i == 1 {
                edge::HOLD
            } else {
                PACE
            };
        }
    });
    Burst { receipts, done }
}

fn packet(index: usize, points: [Point; SWEEP]) -> (DragEvent, Point) {
    let cycle = 2 * (SWEEP - 1);
    match index {
        0 => (DragEvent::Down, points[ANCHOR]),
        i if i == PACKETS - 1 => (DragEvent::Up, points[END]),
        i => {
            let phase = (i - 1) % cycle;
            (DragEvent::Move, points[phase.min(cycle - phase)])
        }
    }
}

fn fail(message: &str) -> ! {
    eprintln!("selection measurement: {message}");
    std::process::exit(1);
}

fn report(
    burst: &Burst,
    frames: &[Frame],
    target: &Target,
    trace: Option<&selection_measure::Report>,
    mail: Option<&mail::Trial>,
    persistence: Option<&persistence::Trial>,
) {
    let receipts: Vec<_> = burst
        .receipts
        .try_iter()
        .collect::<Option<_>>()
        .unwrap_or_else(|| fail("native delivery failed"));
    let packets = target.gesture.packets();
    if receipts.len() != packets
        || !receipts.windows(2).all(|p| p[0].sent < p[1].sent)
        || !receipts
            .iter()
            .all(|r| r.sent == r.stamp && r.stamp <= r.entered && r.entered <= r.returned)
    {
        fail("native input was lost, reordered or retimestamped");
    }
    let start = receipts[0].sent;
    let end = receipts[packets - 1].sent;
    let active: Vec<_> = frames
        .iter()
        .filter(|f| (start..=end).contains(&f.start))
        .collect();
    let [first, .., last] = active.as_slice() else {
        fail("too few frames during input")
    };
    if active.iter().any(|frame| !frame.target_stable) {
        fail("selected row geometry or prepared revision changed during input");
    }
    if matches!(target.gesture, Gesture::Edge { .. }) {
        edge::scroll_report(&active);
    }
    let tail_changes = active
        .windows(2)
        .filter(|pair| {
            pair[0].tail.is_some() && pair[1].tail.is_some() && pair[0].tail != pair[1].tail
        })
        .count();
    if first.left >= last.left
        || first.right >= last.right
        || tail_changes == 0
        || active.iter().any(|frame| !frame.follow)
    {
        fail("both panes must adopt live events while the visible right pane follows its tail");
    }
    println!(
        "capture={} packets={packets} selected={:?}",
        trace.is_some(),
        target.expected
    );
    println!(
        "active frames={} left seq {}..{} right seq {}..{} visible tail changes={tail_changes}",
        active.len(),
        first.left,
        last.left,
        first.right,
        last.right
    );
    metrics(
        "producer gap (ns)",
        receipts
            .windows(2)
            .map(|p| (p[1].sent - p[0].sent).as_nanos()),
    );
    metrics(
        "producer to native selector (ns)",
        receipts.iter().map(|r| (r.entered - r.stamp).as_nanos()),
    );
    metrics(
        "native selector inclusive (ns)",
        receipts.iter().map(|r| (r.returned - r.entered).as_nanos()),
    );
    metrics(
        "host frame start gap (ns)",
        active.windows(2).map(|f| u128::from(f[0].sample.interval)),
    );
    metrics(
        "reported refresh interval (ns)",
        active.iter().map(|f| u128::from(f.refresh)),
    );
    metrics(
        "frame phases before render (ns)",
        active.iter().map(|f| u128::from(f.sample.cpu)),
    );
    metrics(
        "frame render phase (ns)",
        active.iter().map(|f| u128::from(f.sample.present)),
    );
    metrics(
        "UI allocations between frame starts",
        active.iter().map(|f| u128::from(f.sample.allocs)),
    );
    if let Some(trace) = trace {
        display_report(trace, &receipts, target.gesture, start..=end);
    }
    if let Some(mail) = mail {
        mail.report(&receipts, trace);
    }
    if let Some(persistence) = persistence {
        persistence.report(&receipts, trace);
    }
}

fn validate_packets(
    trace: &selection_measure::Report,
    receipts: &[PointerReceipt],
    gesture: Gesture,
) {
    let packets = gesture.packets();
    if trace.received.len() != packets || trace.applied.len() != packets {
        fail(&format!(
            "driver received {} packets and selection saw {}, expected {packets}",
            trace.received.len(),
            trace.applied.len()
        ));
    }
    for (index, ((read, applied), native)) in trace
        .received
        .iter()
        .zip(&trace.applied)
        .zip(receipts)
        .enumerate()
    {
        let (event, point) = gesture.packet(index);
        let (kind, clicks) = match event {
            DragEvent::Down => (PointerKind::Down, 1),
            DragEvent::Move => (PointerKind::Moved, 0),
            DragEvent::Up => (PointerKind::Up, 1),
        };
        let pointer = read.pointer;
        if pointer != applied.pointer
            || pointer.time != native.stamp
            || pointer.kind != kind
            || pointer.clicks != clicks
            || pointer.button != Some(Button::Left)
            || pointer.modifiers != Modifiers::NONE
            || (pointer.position.0 - point.x).abs() > 0.1
            || (pointer.position.1 - point.y).abs() > 0.1
        {
            fail(&format!(
                "packet {index} changed on its way to the selection: {pointer:?}"
            ));
        }
        if !(Some(native.entered) <= read.at && read.at <= applied.at) {
            fail("driver and selection timestamps are out of order");
        }
    }
}

#[allow(clippy::too_many_lines)] // one report: validate, then print every measured phase in order.
fn display_report(
    trace: &selection_measure::Report,
    receipts: &[PointerReceipt],
    gesture: Gesture,
    input: std::ops::RangeInclusive<Time>,
) {
    validate_packets(trace, receipts, gesture);
    let end = *input.end();
    if trace.overflow != 0 {
        fail("selection trace storage overflowed");
    }
    // The release can return to an extent that was already displayed.
    let final_applied = trace
        .applied
        .last()
        .and_then(|input| input.at)
        .expect("final application timestamp");
    let final_highlight = trace
        .draws
        .last()
        .filter(|draw| draw.begin >= final_applied)
        .and_then(|draw| draw.highlight)
        .unwrap_or_else(|| fail("final draw did not paint a selection"));
    let latest_reported = trace
        .draws
        .iter()
        .filter(|draw| draw.presented.is_some())
        .max_by_key(|draw| (draw.presented, draw.serial))
        .and_then(|draw| draw.highlight);
    if latest_reported.is_none_or(|shown| shown.generation != final_highlight.generation) {
        fail("latest reported presentation did not show the final painted selection");
    }
    println!(
        "final painted generation={} attributed to final release={}",
        final_highlight.generation,
        final_highlight.source == Source::Pointer(end)
    );
    let first = trace.first_presentations();
    for draw in &first {
        let h = draw.highlight.expect("first paint");
        let ordered = match h.source {
            Source::Pointer(input) => Some(input) <= h.applied,
            Source::Edge(_) => h.applied.is_some(),
        };
        if !(ordered
            && h.applied <= h.painted
            && h.painted <= Some(draw.begin)
            && Some(draw.begin) <= draw.presented)
        {
            fail("selected geometry and presentation timestamps are out of order");
        }
    }
    if matches!(gesture, Gesture::Edge { .. }) {
        edge::display_report(trace, &first);
    }
    coverage(trace, first.len(), &input);
    metal_report(&trace.draws, &first, &input);
    metrics(
        "native selector to driver (ns)",
        trace
            .received
            .iter()
            .zip(receipts)
            .map(|(r, native)| (r.at.expect("driver timestamp") - native.entered).as_nanos()),
    );
    metrics(
        "driver to selection (ns)",
        trace.received.iter().zip(&trace.applied).map(|(r, a)| {
            (a.at.expect("selection timestamp") - r.at.expect("driver timestamp")).as_nanos()
        }),
    );
    metrics(
        "selection to new painted extent (ns)",
        first.iter().map(|draw| {
            let h = draw.highlight.expect("first paint");
            (h.painted.expect("paint timestamp") - h.applied.expect("selection timestamp"))
                .as_nanos()
        }),
    );
    metrics(
        "render call begin to drawable reported (ns)",
        first
            .iter()
            .map(|draw| (draw.presented.expect("presentation timestamp") - draw.begin).as_nanos()),
    );
    metrics(
        "edge extent applied to display (ns)",
        first.iter().filter_map(|draw| {
            let highlight = draw.highlight?;
            let Source::Edge(_) = highlight.source else {
                return None;
            };
            Some((draw.presented? - highlight.applied?).as_nanos())
        }),
    );
    for after in [false, true] {
        let name = if after {
            "producer to display, after final input (ns)"
        } else {
            "producer to display, during input (ns)"
        };
        metrics(
            name,
            first.iter().filter_map(|draw| {
                let presented = draw.presented?;
                let Source::Pointer(input) = draw.highlight?.source else {
                    return None;
                };
                ((presented > end) == after).then(|| (presented - input).as_nanos())
            }),
        );
    }
}

fn coverage(
    trace: &selection_measure::Report,
    displayed: usize,
    input: &std::ops::RangeInclusive<Time>,
) {
    let painted: HashSet<_> = trace
        .draws
        .iter()
        .filter_map(|draw| draw.highlight.map(|h| h.source))
        .collect();
    let changed = trace.applied.iter().filter(|input| input.changed).count();
    let painted_edges = painted
        .iter()
        .filter(|s| matches!(s, Source::Edge(_)))
        .count();
    let painted_inputs = painted.len() - painted_edges;
    let submitted = trace
        .draws
        .iter()
        .filter(|draw| draw.serial.is_some())
        .count();
    let presented = trace
        .draws
        .iter()
        .filter(|draw| draw.presented.is_some())
        .count();
    let covered = trace
        .draws
        .iter()
        .filter(|draw| draw.skipped && draw.render_timing.is_none())
        .count();
    let skipped = trace.draws.iter().filter(|draw| draw.skipped).count() - covered;
    let no_serial = trace
        .draws
        .iter()
        .filter(|draw| !draw.skipped && draw.serial.is_none())
        .count();
    let active_submitted = trace
        .draws
        .iter()
        .filter(|draw| input.contains(&draw.time.now) && draw.serial.is_some());
    let active_missing = active_submitted
        .clone()
        .filter(|draw| draw.presented.is_none())
        .count();
    println!(
        "draws={} drawable misses={skipped} covered={covered} no serial={no_serial} submitted={submitted} reported={presented} missing={} evicted={} overflow={}",
        trace.draws.len(),
        submitted - presented,
        trace.evicted,
        trace.overflow
    );
    println!(
        "active submissions={} active missing={active_missing}",
        active_submitted.count()
    );
    println!(
        "pointer changes={changed} without new paint={} edge changes={} painted edge updates={painted_edges}",
        changed - painted_inputs,
        trace.edge_changes
    );
    println!(
        "painted updates={} first reported={} painted without a report={}",
        painted.len(),
        displayed,
        painted.len() - displayed
    );
}

fn metal_report(
    draws: &[selection_measure::Draw],
    first: &[&selection_measure::Draw],
    input: &std::ops::RangeInclusive<Time>,
) {
    type Stage = fn(&RenderTiming) -> Option<RenderInterval>;
    let stages: [(&str, Stage); 6] = [
        ("Metal atlas (ns)", |t| t.atlas),
        ("Metal drawable acquisition (ns)", |t| t.drawable),
        ("Metal command buffer creation (ns)", |t| t.command_buffer),
        ("Metal encoding (ns)", |t| t.encode),
        ("Metal commit call (ns)", |t| t.commit),
        ("Metal transactional scheduling wait (ns)", |t| {
            t.resize_wait
        }),
    ];
    let mut active = Vec::new();
    for draw in draws {
        if draw.skipped && draw.serial.is_none() && draw.render_timing.is_none() {
            continue;
        }
        let Some(timing) = &draw.render_timing else {
            fail("native render timing missing from a draw attempt");
        };
        if timing.commit.is_some() != draw.serial.is_some()
            || (draw.skipped && timing.drawable.is_none())
        {
            fail("Metal timing and submission disagreed");
        }
        let start = Duration::from_nanos(draw.begin.as_nanos());
        let end = Duration::from_nanos(draw.end.as_nanos());
        let mut previous = start;
        let mut named = Duration::ZERO;
        for stage in stages.iter().filter_map(|(_, read)| read(timing)) {
            if stage.begin < previous || stage.end < stage.begin || end < stage.end {
                fail("Metal stages overlap or fall outside the render call");
            }
            previous = stage.end;
            named += stage.end.saturating_sub(stage.begin);
        }
        if input.contains(&draw.time.now) {
            active.push((timing, end.saturating_sub(start).saturating_sub(named)));
        }
    }
    for (label, stage) in stages {
        metrics(
            label,
            active.iter().filter_map(|(timing, _)| {
                let interval = stage(timing)?;
                Some((interval.end.saturating_sub(interval.begin)).as_nanos())
            }),
        );
    }
    metrics(
        "Metal atlas batch lock wait, inside atlas (ns)",
        active.iter().map(|(t, _)| t.atlas_lock_wait.as_nanos()),
    );
    metrics(
        "Metal atlas bytes uploaded",
        active.iter().map(|(t, _)| t.atlas_uploaded_bytes as u128),
    );
    metrics(
        "render call outside named Metal stages (ns)",
        active.iter().map(|(_, residual)| residual.as_nanos()),
    );
    metrics(
        "Metal commit entry to displayed selection during input (ns)",
        first.iter().filter_map(|draw| {
            let presented = draw.presented?;
            let commit = draw.render_timing?.commit?;
            let at = Duration::from_nanos(presented.as_nanos());
            let Some(delay) = at.checked_sub(commit.begin) else {
                fail("drawable presented before its commit call");
            };
            input.contains(&presented).then_some(delay.as_nanos())
        }),
    );
}

pub(super) fn metrics(label: &str, samples: impl Iterator<Item = u128>) {
    let mut samples: Vec<_> = samples.collect();
    if samples.is_empty() {
        println!("{label}: n=0");
        return;
    }
    samples.sort_unstable();
    let at = |percent: usize| samples[(samples.len() * percent).div_ceil(100) - 1];
    println!(
        "{label}: n={} p50={} p95={} p99={} max={}",
        samples.len(),
        at(50),
        at(95),
        at(99),
        at(100)
    );
}
