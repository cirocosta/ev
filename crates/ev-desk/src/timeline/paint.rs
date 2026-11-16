//! Painting the chart: the spans of the rows in view as instanced quads,
//! their labels, the axis's ticks and breaks, the picked span's edge and a
//! drag's slice. Laid out each frame from the snapshot: per row in view, a
//! binary search finds the first span that ends after the window starts,
//! and the walk stops at the first that starts after it ends. Spans
//! narrower than a point that touch are drawn as one quad, so a zoomed-out
//! chart of 50,000 spans draws at most a few per point of width. Nothing
//! here allocates once the frame's lists have grown.

use ev_draw::color::{Paint, PaletteIndex};
use ev_draw::frame::{Slot, SlotId};
use ev_draw::geom::{Point, Rect};
use ev_draw::instance::Instance;
use ev_live::timeline::{Kind, Span};
use ev_ui::PaintCx;

use super::labels::Look;
use super::{PITCH, ROW, TimelineView, write_clock, write_duration};
use crate::theme::{radius, role, space};

/// Spans narrower than this, in points, merge with a neighbor they touch.
const NARROW: f32 = 1.5;
/// A label shows inside a span at least this wide when it does not fit
/// whole; narrower, only a label that fits whole shows.
const CLIPPED_LABEL: f32 = 48.0;
/// Where a label starts inside its span.
const LABEL_INSET: f32 = space::S4;
/// The least distance between two ticks, in points.
const TICK_ROOM: f32 = 96.0;

/// The fill of a span of `kind`: neutral tones of the palette, ordered
/// from the quietest (the turn under its steps) to the strongest; amber
/// only for a wait on the reader's decision.
pub fn fill(kind: Kind) -> Paint {
    let faint = |alpha| Paint::Indexed {
        index: PaletteIndex(role::TEXT_3),
        alpha,
    };
    match kind {
        Kind::Turn | Kind::Queued => Paint::indexed(role::FILL_1),
        Kind::Tool | Kind::Compact | Kind::Process => Paint::indexed(role::FILL_2),
        Kind::Model => Paint::indexed(role::FILL_3),
        Kind::Shell => faint(56),
        Kind::Subagent => faint(88),
        Kind::Approval => Paint::Indexed {
            index: PaletteIndex(role::ACCENT),
            alpha: 110,
        },
    }
}

/// What the chart maps through this frame.
struct Map {
    rect: Rect,
    from: f64,
    scale: f64,
}

impl Map {
    #[allow(clippy::cast_possible_truncation)] // points on screen
    fn x(&self, at: f64) -> f32 {
        self.rect.x + ((at - self.from) * self.scale) as f32
    }
}

/// Paints the view's chart, axis and range text, as of the frame's clock.
pub fn paint(view: &mut TimelineView, cx: &mut PaintCx) {
    view.labels.set_scale(cx.scale().0);
    let Some(chart) = view.chart.and_then(|id| cx.rect(id)) else {
        return;
    };
    view.chart_height = chart.h;
    let (from, to) = view.window();
    let map = Map {
        rect: chart,
        from,
        scale: f64::from(chart.w.max(1.0)) / (to - from).max(f64::MIN_POSITIVE),
    };
    let clip = cx.frame().slot(Slot::new(Point::default(), chart, 1.0));
    ticks(view, cx, &map);
    breaks(view, cx, &map);
    rows(view, cx, &map, clip);
    brush(view, cx, &map, clip);
    range(view, cx);
    view.labels.flush();
}

/// The spans of the rows in view.
fn rows(view: &mut TimelineView, cx: &mut PaintCx, map: &Map, clip: SlotId) {
    let rect = map.rect;
    let snap = std::sync::Arc::clone(view.snapshot());
    let axis = &snap.axis;
    let now = view.now;
    let (from, to) = view.window();
    let (t0, t1) = (axis.time_at(from), axis.time_at(to));
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // >= 0
    let first = (view.scroll / PITCH).floor().max(0.0) as usize;
    let selected = view.selected;
    for line in first..view.lines() {
        #[allow(clippy::cast_precision_loss)] // a row count
        let y = rect.y + line as f32 * PITCH - view.scroll;
        if y >= rect.y + rect.h {
            break;
        }
        let Some(row) = view.row_of_line(line) else {
            heading(view, cx, Point::new(rect.x, y));
            continue;
        };
        let Some(spans) = snap.row(row) else { continue };
        let start = spans.partition_point(|s| s.end_at(now) < t0);
        let mut hint = 0;
        // a run of narrow spans drawn as one quad: its ends and its kind
        let mut run: Option<(f32, f32, Kind)> = None;
        for (i, span) in spans.range(start..spans.len()).enumerate() {
            if span.start > t1 {
                break;
            }
            let x0 = map.x(axis.at(span.start, &mut hint));
            let x1 = map.x(axis.at(span.end_at(now), &mut hint)).max(x0);
            if x1 - x0 < NARROW {
                match &mut run {
                    Some((_, end, _)) if x0 <= *end + 1.0 => *end = x1.max(*end + 0.5),
                    _ => {
                        if let Some(done) = run.take() {
                            quad(cx, done, y, clip);
                        }
                        run = Some((x0, x1.max(x0 + 1.0), span.kind));
                    }
                }
                continue;
            }
            if let Some(done) = run.take() {
                quad(cx, done, y, clip);
            }
            let index = u32::try_from(start + i).unwrap_or(u32::MAX);
            let picked = selected.is_some_and(|at| at.row as usize == row && at.index == index);
            if picked {
                quad(cx, (x0, x1, span.kind), y, clip);
                edge(cx, Rect::new(x0, y, x1 - x0, ROW), clip);
            } else {
                quad(cx, (x0, x1, span.kind), y, clip);
            }
            label(view, cx, span, (x0, x1, y), rect);
        }
        if let Some(done) = run.take() {
            quad(cx, done, y, clip);
        }
        // a picked span too narrow for its own quad still shows its edge
        if let Some(at) = selected.filter(|at| at.row as usize == row)
            && let Some(span) = spans.get(at.index as usize)
        {
            let x0 = map.x(axis.at(span.start, &mut hint));
            let x1 = map.x(axis.at(span.end_at(now), &mut hint));
            if x1 - x0 < NARROW {
                edge(
                    cx,
                    Rect::new(x0 - 1.0, y, (x1 - x0).max(1.0) + 2.0, ROW),
                    clip,
                );
            }
        }
    }
}

fn quad(cx: &mut PaintCx, (x0, x1, kind): (f32, f32, Kind), y: f32, clip: SlotId) {
    let w = (x1 - x0).max(1.0);
    let r = radius::SMALL.min(w / 2.0);
    cx.frame().mid(
        Instance::quad(Rect::new(x0, y, w, ROW), fill(kind)).radius(r),
        clip,
    );
}

fn edge(cx: &mut PaintCx, rect: Rect, clip: SlotId) {
    let clear = Paint::Indexed {
        index: PaletteIndex(role::BG),
        alpha: 0,
    };
    cx.frame().over(
        Instance::quad(rect, clear)
            .radius(radius::SMALL.min(rect.w / 2.0))
            .border(1.0, Paint::indexed(role::TEXT_3)),
        clip,
    );
}

/// The span's label inside it, when it fits whole or the span is wide.
fn label(
    view: &mut TimelineView,
    cx: &mut PaintCx,
    span: &Span,
    (x0, x1, y): (f32, f32, f32),
    chart: Rect,
) {
    let room = x1 - x0 - 2.0 * LABEL_INSET;
    if room < space::S16 || span.label.is_empty() {
        return;
    }
    let Some(label) = view.labels.get(Look::Span, &span.label) else {
        return;
    };
    if label.size.w > room && x1 - x0 < CLIPPED_LABEL {
        return;
    }
    let inner = Rect::new(x0 + LABEL_INSET, y, room, ROW).intersect(chart);
    if inner.w <= 0.0 || inner.h <= 0.0 {
        return;
    }
    let at = Point::new(x0 + LABEL_INSET, y + (ROW - label.size.h) / 2.0);
    let slot = cx.frame().slot(Slot::new(at, inner, 1.0));
    cx.frame().draw(&label.chunk, slot);
}

/// The Processes lane's heading, on the line before its rows.
fn heading(view: &mut TimelineView, cx: &mut PaintCx, at: Point) {
    let Some(chart) = view.chart.and_then(|id| cx.rect(id)) else {
        return;
    };
    let Some(label) = view.labels.get(Look::Faint, "Processes") else {
        return;
    };
    let top = Point::new(at.x, at.y + (ROW - label.size.h) / 2.0);
    let slot = cx.frame().slot(Slot::new(top, chart, 1.0));
    cx.frame().draw(&label.chunk, slot);
}

/// A step between ticks of about [`TICK_ROOM`] points, in milliseconds:
/// a round clock step.
fn tick_step(scale: f64) -> i64 {
    const STEPS: [i64; 16] = [
        10, 50, 100, 250, 500, 1_000, 2_000, 5_000, 10_000, 15_000, 30_000, 60_000, 120_000,
        300_000, 600_000, 1_800_000,
    ];
    let want = f64::from(TICK_ROOM) / scale.max(f64::MIN_POSITIVE);
    #[allow(clippy::cast_precision_loss)]
    STEPS
        .iter()
        .copied()
        .find(|&s| s as f64 >= want)
        .unwrap_or(3_600_000)
}

/// The ticks of the busy stretches in the window: a hairline down the
/// chart and the clock from the session's start in the axis row.
fn ticks(view: &mut TimelineView, cx: &mut PaintCx, map: &Map) {
    let Some(row) = view.axis_row.and_then(|id| cx.rect(id)) else {
        return;
    };
    let snap = std::sync::Arc::clone(view.snapshot());
    let step = tick_step(map.scale);
    let (from, to) = view.window();
    let full = Rect::new(
        map.rect.x,
        row.y,
        map.rect.w,
        map.rect.y + map.rect.h - row.y,
    );
    let lines = cx.frame().slot(Slot::new(Point::default(), full, 1.0));
    let start = snap.start;
    let mut pieces = snap.axis.busy().peekable();
    while let Some((a, b, at)) = pieces.next() {
        // the last stretch runs on while a turn does
        let b = if pieces.peek().is_none() {
            b.max(snap.end_at(view.now))
        } else {
            b
        };
        #[allow(clippy::cast_precision_loss)]
        let (lo, hi) = (at, at + (b - a) as f64);
        if hi < from || lo > to {
            continue;
        }
        #[allow(clippy::cast_possible_truncation)]
        let first = a + (from - at).max(0.0) as i64;
        let mut t = start + (first - start + step - 1).div_euclid(step) * step;
        while t <= b {
            #[allow(clippy::cast_precision_loss)]
            let pos = at + (t - a) as f64;
            if pos > to {
                break;
            }
            let x = map.x(pos);
            cx.frame().mid(
                Instance::quad(
                    Rect::new(x.round(), row.y + row.h, 1.0, full.h - row.h),
                    Paint::indexed(role::LINE),
                ),
                lines,
            );
            view.words.clear();
            write_clock(&mut view.words, t - start);
            let words = std::mem::take(&mut view.words);
            if let Some(label) = view.labels.get(Look::Faint, &words) {
                let at = Point::new(x + space::S4, row.y + (row.h - label.size.h) / 2.0);
                let slot = cx.frame().slot(Slot::new(at, full, 1.0));
                cx.frame().draw(&label.chunk, slot);
            }
            view.words = words;
            t += step;
        }
    }
}

/// The folded idle gaps: a thin gap between two hairlines down the chart,
/// with "1m 12s idle" centered in the axis row when it fits.
fn breaks(view: &mut TimelineView, cx: &mut PaintCx, map: &Map) {
    let Some(row) = view.axis_row.and_then(|id| cx.rect(id)) else {
        return;
    };
    let snap = std::sync::Arc::clone(view.snapshot());
    let (from, to) = view.window();
    let full = Rect::new(
        map.rect.x,
        row.y,
        map.rect.w,
        map.rect.y + map.rect.h - row.y,
    );
    let lines = cx.frame().slot(Slot::new(Point::default(), full, 1.0));
    for gap in &snap.axis.breaks {
        if gap.end < from || gap.start > to {
            continue;
        }
        let (x0, x1) = (map.x(gap.start), map.x(gap.end));
        for x in [x0, x1] {
            cx.frame().mid(
                Instance::quad(
                    Rect::new(x.round(), row.y + row.h, 1.0, full.h - row.h),
                    Paint::indexed(role::LINE),
                ),
                lines,
            );
        }
        view.words.clear();
        write_duration(&mut view.words, gap.idle);
        view.words.push_str(" idle");
        let words = std::mem::take(&mut view.words);
        if let Some(label) = view.labels.get(Look::Faint, &words)
            && label.size.w + space::S8 <= x1 - x0
        {
            let at = Point::new(
                f32::midpoint(x0, x1) - label.size.w / 2.0,
                row.y + (row.h - label.size.h) / 2.0,
            );
            let slot = cx.frame().slot(Slot::new(at, full, 1.0));
            cx.frame().draw(&label.chunk, slot);
        }
        view.words = words;
    }
}

/// A drag's slice: a light fill between two strong edges.
fn brush(view: &TimelineView, cx: &mut PaintCx, map: &Map, clip: SlotId) {
    let Some(brush) = view.brush.filter(|b| b.moved) else {
        return;
    };
    let (a, b) = (map.x(brush.anchor), map.x(brush.current));
    let (x0, x1) = (a.min(b), a.max(b));
    let rect = map.rect;
    cx.frame().over(
        Instance::quad(
            Rect::new(x0, rect.y, (x1 - x0).max(1.0), rect.h),
            Paint::Indexed {
                index: PaletteIndex(role::TEXT_3),
                alpha: 36,
            },
        ),
        clip,
    );
    for x in [x0, x1] {
        cx.frame().over(
            Instance::quad(
                Rect::new(x.round(), rect.y, 1.0, rect.h),
                Paint::indexed(role::LINE_STRONG),
            ),
            clip,
        );
    }
}

/// The header's range: "0:00 – 4:12 of 12:40", from the session's start.
fn range(view: &mut TimelineView, cx: &mut PaintCx) {
    let Some(rect) = view.range_text.and_then(|id| cx.rect(id)) else {
        return;
    };
    let snap = std::sync::Arc::clone(view.snapshot());
    if snap.spans == 0 {
        return;
    }
    let (from, to) = view.window();
    let start = snap.start;
    view.words.clear();
    write_clock(&mut view.words, snap.axis.time_at(from) - start);
    view.words.push_str(" \u{2013} ");
    write_clock(&mut view.words, snap.axis.time_at(to) - start);
    view.words.push_str(" of ");
    write_clock(&mut view.words, snap.end_at(view.now) - start);
    let words = std::mem::take(&mut view.words);
    if let Some(label) = view.labels.get(Look::Range, &words) {
        let at = Point::new(rect.x, rect.y + (rect.h - label.size.h) / 2.0);
        let slot = cx.frame().slot(Slot::new(at, rect, 1.0));
        cx.frame().draw(&label.chunk, slot);
    }
    view.words = words;
}
