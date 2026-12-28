//! Native scrolling over the pictures of a real session, with opt-in draw
//! timings: `EV_DESK_SCROLL_MEASURE=svg,source,far ev-view open --local ID`.
//!
//! Each block scrolls back and forth with native wheel events around one
//! place. `svg` keeps the session's first SVG on screen, `source` is the
//! same place with that row switched to its text, and `far` is prose away
//! from any picture. Blocks run in the order given, so repeating names
//! interleaves them. `EV_DESK_SCROLL_TRACE=DIR` keeps each block's trace.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ev_host::Time;
use ev_host::mac::ScrollInjector;
use ev_live::Status;
use ev_live::row::model::{BlockKind, RowBody};
use ev_ui::selection_measure::{self, DRAIN_TIMER, Report};
use ev_ui::surface::Anchor;
use ev_ui::{EventCx, Ui};

use crate::app::Desk;
use crate::meter::{FrameSample, Script};
use crate::selection_run::metrics;

/// A trackpad reports about this often.
const PACE: Duration = Duration::from_nanos(1_000_000_000 / 120);
const STEP: i32 = 6;
/// Events in one direction before the scroll turns around.
const LEG: usize = 40;
const WARM: Duration = Duration::from_millis(700);
const BLOCK: Duration = Duration::from_secs(4);
const DRAIN: Duration = Duration::from_millis(250);
const WATCHDOG: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Svg,
    Source,
    Far,
    /// `Svg` without a scroll: frames here are nobody's input.
    Idle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Placing,
    Warming(Time),
    Measuring(Time),
    Draining,
    Finished,
}

struct ScrollRun {
    places: Vec<Place>,
    at: usize,
    stage: Stage,
    since: Option<Time>,
    placed: bool,
    start: bool,
    drain: bool,
    svg: Option<u64>,
    injector: Option<Arc<AtomicBool>>,
    samples: Vec<FrameSample>,
    /// When the wheel stopped: later frames are not the scroll's.
    halted: Time,
    trace: Option<PathBuf>,
}

pub fn script() -> Option<Box<dyn Script>> {
    let list = std::env::var("EV_DESK_SCROLL_MEASURE").ok()?;
    let places = list
        .split(',')
        .map(|name| match name {
            "svg" => Place::Svg,
            "source" => Place::Source,
            "far" => Place::Far,
            "idle" => Place::Idle,
            _ => fail("EV_DESK_SCROLL_MEASURE expects svg, source, far or idle"),
        })
        .collect();
    Some(Box::new(ScrollRun {
        places,
        at: 0,
        stage: Stage::Placing,
        since: None,
        placed: false,
        start: false,
        drain: false,
        svg: None,
        injector: None,
        samples: Vec::with_capacity(4096),
        halted: Time::default(),
        trace: std::env::var_os("EV_DESK_SCROLL_TRACE").map(PathBuf::from),
    }))
}

impl Script for ScrollRun {
    fn frame(&mut self, desk: &mut Desk, ui: &mut Ui, sample: Option<&FrameSample>) {
        let now = ui.frame_time().now;
        let since = *self.since.get_or_insert(now);
        match self.stage {
            Stage::Placing => {
                ui.request_frame();
                if now.since(since) > WATCHDOG {
                    let layout = desk.feed().and_then(|f| f.view().layout().cloned());
                    fail(&format!("the session did not settle: {layout:?}"));
                }
                if self.place(desk, ui) {
                    if self.places[self.at] != Place::Idle {
                        self.inject();
                    }
                    self.stage = Stage::Warming(now);
                }
            }
            Stage::Warming(at) if now.since(at) >= WARM => {
                self.samples.clear();
                self.start = true;
                self.stage = Stage::Measuring(now);
            }
            Stage::Measuring(at) => {
                self.samples.extend(sample.copied());
                if now.since(at) >= BLOCK {
                    self.halt();
                    self.halted = now;
                    self.drain = true;
                    self.stage = Stage::Draining;
                }
            }
            _ => {}
        }
    }

    fn after_build(&mut self, cx: &mut EventCx) {
        // an idle block has no input to end it: one frame does
        if let Stage::Warming(at) = self.stage {
            cx.request_frame_at(at + WARM);
        }
        if std::mem::take(&mut self.start) {
            selection_measure::start_draws(cx.window());
            let end = cx.now() + BLOCK;
            cx.request_frame_at(end);
        }
        if std::mem::take(&mut self.drain) {
            let at = cx.now() + DRAIN;
            cx.host().set_timer(at, DRAIN_TIMER);
        }
    }

    fn drain(&mut self, _: &mut Desk, cx: &mut EventCx) {
        if self.stage != Stage::Draining {
            return;
        }
        let place = self.places[self.at];
        let trace = selection_measure::stop().unwrap_or_else(|| fail("no draw trace"));
        report(place, &trace, &self.samples, self.halted);
        if let Some(dir) = &self.trace {
            let path = dir.join(format!("{}-{place:?}.json", self.at));
            let written = std::fs::File::create(&path)
                .and_then(|file| trace.write_chrome_trace(std::io::BufWriter::new(file)));
            if let Err(error) = written {
                fail(&format!("cannot write {}: {error}", path.display()));
            }
        }
        self.at += 1;
        if self.at == self.places.len() {
            self.stage = Stage::Finished;
            cx.host().quit();
            return;
        }
        self.stage = Stage::Placing;
        self.since = None;
        self.placed = false;
        cx.request_frame();
    }
}

impl ScrollRun {
    /// Puts the block's row in the middle of the view. Returns whether the
    /// feed has settled there.
    fn place(&mut self, desk: &mut Desk, ui: &mut Ui) -> bool {
        let place = self.places[self.at];
        let Some(feed) = desk.feed() else {
            return false;
        };
        let snap = feed.snapshot();
        if snap.status != Status::Live || snap.rows.is_empty() {
            return false;
        }
        let rows = &snap.rows;
        let is_svg = |body: &RowBody| {
            matches!(body, RowBody::Text(t)
                if matches!(&t.kind, BlockKind::Code { lang, .. } if &**lang == "svg"))
        };
        let svg = rows
            .iter()
            .position(|row| is_svg(&row.body))
            .unwrap_or_else(|| fail("the session shows no SVG"));
        let id = rows.get(svg).expect("found").id.0;
        self.svg = Some(id);
        let target = if place == Place::Far {
            // the longest prose far from the pictures
            rows.iter()
                .enumerate()
                .filter(|(i, _)| i.abs_diff(svg) > 60)
                .filter_map(|(_, row)| match &*row.body {
                    RowBody::Text(t) if matches!(t.kind, BlockKind::Paragraph) => {
                        Some((t.text.len(), row.id.0))
                    }
                    _ => None,
                })
                .max()
                .unwrap_or_else(|| fail("no prose away from the SVG"))
                .1
        } else {
            id
        };
        if !self.placed {
            let Some(index) = feed.index_of(id) else {
                return false;
            };
            if feed.source_shown(id) != (place == Place::Source) {
                feed.toggle_source(index);
            }
            feed.reader_scrolled();
            feed.jump_to_row(target, ui);
            feed.view().surface_mut().scroll_to(Anchor::Row {
                id: target,
                offset: 220.0,
            });
            self.placed = true;
            return false;
        }
        feed.view()
            .layout()
            .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
    }

    fn inject(&mut self) {
        let injector =
            ScrollInjector::at_main_display_center().unwrap_or_else(|| fail("no display"));
        let live = Arc::new(AtomicBool::new(true));
        self.injector = Some(Arc::clone(&live));
        std::thread::spawn(move || {
            let begun = Instant::now();
            for n in 0usize.. {
                if !live.load(Ordering::Relaxed) {
                    return;
                }
                let away = (n / LEG).is_multiple_of(2);
                injector.scroll(if away { -STEP } else { STEP });
                let next = PACE * u32::try_from(n + 1).unwrap_or(u32::MAX);
                std::thread::sleep(next.saturating_sub(begun.elapsed()));
            }
        });
    }

    fn halt(&mut self) {
        if let Some(live) = self.injector.take() {
            live.store(false, Ordering::Relaxed);
        }
    }
}

fn fail(message: &str) -> ! {
    eprintln!("scroll measurement: {message}");
    std::process::exit(1);
}

#[allow(clippy::cast_precision_loss)] // counts and seconds of one block
fn report(place: Place, trace: &Report, samples: &[FrameSample], halted: Time) {
    if trace.overflow != 0 {
        fail("the draw trace overflowed");
    }
    let draws: Vec<_> = trace.draws.iter().filter(|d| d.time.now < halted).collect();
    let interval = draws.first().map_or(0, |d| d.time.interval).max(1);
    let mut shown: Vec<_> = draws.iter().filter_map(|d| d.presented).collect();
    shown.sort_unstable();
    let gaps: Vec<u128> = shown.windows(2).map(|p| (p[1] - p[0]).as_nanos()).collect();
    let refreshes = |gap: u128| (gap + u128::from(interval) / 2) / u128::from(interval);
    let missed: u128 = gaps.iter().map(|&g| refreshes(g).saturating_sub(1)).sum();
    // shown a refresh after the one it was drawn for
    let late = draws
        .iter()
        .filter(|d| {
            d.presented
                .is_some_and(|at| at.since(d.time.target).as_nanos() * 2 > u128::from(interval) * 3)
        })
        .count();
    let spent: u128 = gaps.iter().sum::<u128>().max(1);
    println!(
        "block={place:?} refresh_ns={interval} draws={} presented={} late={late} dropped={} skipped={} missed_refreshes={missed} fps={:.1} images={}",
        draws.len(),
        shown.len(),
        draws.iter().filter(|d| d.dropped).count(),
        draws.iter().filter(|d| d.skipped).count(),
        gaps.len() as f64 * 1e9 / spent as f64,
        draws
            .iter()
            .map(|d| d.render_stats.images)
            .max()
            .unwrap_or(0),
    );
    let mut causes = std::collections::BTreeMap::<String, usize>::new();
    for draw in &draws {
        let next = draw.next.map_or("none".to_owned(), |c| c.to_string());
        *causes.entry(next).or_default() += 1;
    }
    println!("  next frame asked by: {causes:?}");
    metrics("  display gap (ns)", gaps.into_iter());
    metrics(
        "  phases before render (ns)",
        samples.iter().map(|s| u128::from(s.cpu)),
    );
    metrics(
        "  render call (ns)",
        draws.iter().map(|d| (d.end - d.begin).as_nanos()),
    );
    metrics(
        "  drawable wait (ns)",
        draws.iter().filter_map(|d| {
            let wait = d.render_timing?.drawable?;
            Some(wait.end.checked_sub(wait.begin)?.as_nanos())
        }),
    );
    metrics(
        "  gpu (ns)",
        samples.iter().filter_map(|s| s.gpu.map(u128::from)),
    );
    metrics(
        "  time left at submit (ns)",
        draws.iter().map(|d| d.time.target.since(d.end).as_nanos()),
    );
}
