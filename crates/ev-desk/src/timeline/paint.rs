//! Painting the chart: the spans of the rows in view as instanced quads,
//! their labels, the axis's ticks and breaks, the picked span's edge and a
//! drag's slice. Binary searches skip subpixel detail in screen buckets,
//! preserving exact source endpoints. Per visible row the work is bounded
//! by screen width with logarithmic span/axis lookups; the full-overview
//! cases `desk.timeline_overview_100` and `desk.timeline_overview_100k`
//! measure this path. Nothing allocates after the frame's lists have grown.

use ev_draw::color::{Paint, PaletteIndex};
use ev_draw::frame::{Slot, SlotId};
use ev_draw::geom::{Point, Rect};
use ev_draw::instance::Instance;
use ev_live::timeline::{Kind, Span};
use ev_ui::PaintCx;

use super::labels::Look;
use super::overview::{Breaks, Buckets, NARROW};
use super::{PITCH, ROW, TimelineView, write_clock, write_duration};
use crate::theme::{radius, role, space};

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
    clip: Rect,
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
    #[cfg(feature = "probe")]
    view.traversal.set(super::Traversal::default());
    #[cfg(feature = "probe")]
    view.axis_labels.clear();
    #[cfg(feature = "probe")]
    ev_live::timeline::Axis::reset_lookup_comparisons();
    view.labels.set_scale(cx.scale().0);
    let Some(chart) = view.chart.and_then(|id| cx.rect(id)) else {
        let visible_header = view
            .range_text
            .and_then(|id| {
                cx.rect(id)
                    .map(|rect| rect.intersect(cx.clip(id).unwrap_or_default()))
            })
            .is_some_and(|rect| rect.w > 0.0 && rect.h > 0.0);
        if view.snapshot().ready && view.snapshot().spans == 0 && !view.stale() && visible_header {
            // the fresh empty Chart declares a header but needs no owned
            // glyphs. completing its empty set also cancels old demand.
            let (from, to) = view.window();
            view.labels.paint_position(from, to, view.scroll);
            view.labels.begin_paint();
            view.labels.flush();
        } else {
            view.labels.abort_paint();
        }
        return;
    };
    let visible = chart.intersect(view.chart.and_then(|id| cx.clip(id)).unwrap_or_default());
    if visible.is_empty() {
        view.labels.abort_paint();
        return;
    }
    view.chart_height = chart.h;
    view.scroll_by(0.0);
    let (from, to) = view.window();
    view.labels.paint_position(from, to, view.scroll);
    view.labels.begin_paint();
    let map = Map {
        rect: chart,
        clip: visible,
        from,
        scale: f64::from(chart.w.max(1.0)) / (to - from).max(f64::MIN_POSITIVE),
    };
    let clip = cx.frame().slot(Slot::new(Point::default(), visible, 1.0));
    ticks(view, cx, &map);
    breaks(view, cx, &map);
    rows(view, cx, &map, clip);
    brush(view, cx, &map, clip);
    range(view, cx);
    view.labels.flush();
    if view.snapshot().running && view.snapshot().ready && view.labels.settled() {
        #[cfg(feature = "probe")]
        view.labels.clock_deadline();
        cx.request_frame_at(ev_host::Time::from_nanos(
            cx.now()
                .as_nanos()
                .saturating_add(crate::timeline_ops::TICK_NANOS),
        ));
    }
}

/// The spans of the rows in view.
fn rows(view: &mut TimelineView, cx: &mut PaintCx, map: &Map, clip: SlotId) {
    let rect = map.rect;
    let snap = std::sync::Arc::clone(view.snapshot());
    let axis = &snap.axis;
    let now = view.now;
    let (from, to) = view.window();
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
            heading(view, cx, Point::new(rect.x, y), map.clip);
            continue;
        };
        let Some(spans) = snap.row(row) else { continue };
        let Some(endpoints) = snap.endpoints.get(row) else {
            continue;
        };
        let mut buckets = Buckets::new(endpoints, axis, (from, to), f64::from(rect.w), now);
        for bucket in buckets.by_ref() {
            let (x0, x1) = (map.x(bucket.from), map.x(bucket.to));
            quad(cx, (x0, x1, bucket.kind.unwrap_or(Kind::Tool)), y, clip);
            if bucket.end != bucket.first + 1 || x1 - x0 < NARROW {
                continue;
            }
            let Some(span) = spans.get(bucket.first) else {
                continue;
            };
            #[cfg(feature = "probe")]
            view.count(|counts| counts.spans += 1);
            let index = u32::try_from(bucket.first).unwrap_or(u32::MAX);
            let picked = selected.is_some_and(|at| at.row as usize == row && at.index == index);
            if picked {
                edge(cx, Rect::new(x0, y, x1 - x0, ROW), clip);
            }
            label(view, cx, span, (x0, x1, y), map.clip);
        }
        #[cfg(feature = "probe")]
        view.count(|counts| {
            counts.spans += buckets.visits;
            counts.span_predicates += buckets.predicates;
        });
        // a picked span too narrow for its own quad still shows its edge
        if let Some(at) = selected.filter(|at| at.row as usize == row)
            && let Some(span) = spans.get(at.index as usize)
        {
            #[cfg(feature = "probe")]
            view.count(|counts| counts.spans += 1);
            let mut hint = 0;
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
fn heading(view: &mut TimelineView, cx: &mut PaintCx, at: Point, clip: Rect) {
    let Some(label) = view.labels.get(Look::Faint, "Processes") else {
        return;
    };
    let top = Point::new(at.x, at.y + (ROW - label.size.h) / 2.0);
    let slot = cx.frame().slot(Slot::new(top, clip, 1.0));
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

/// fractional digits distinguish ticks at the chosen subsecond step.
fn write_tick(out: &mut String, ms: i64, step: i64) {
    use std::fmt::Write as _;
    write_clock(out, ms);
    if step < 1000 {
        let fraction = ms.max(0) % 1000;
        let _ = if step % 100 == 0 {
            write!(out, ".{}", fraction / 100)
        } else {
            write!(out, ".{:02}", fraction / 10)
        };
    }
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
    let visible = full.intersect(view.axis_row.and_then(|id| cx.clip(id)).unwrap_or_default());
    if visible.is_empty() {
        return;
    }
    let lines = cx.frame().slot(Slot::new(Point::default(), visible, 1.0));
    let start = snap.start;
    let room = f64::from(TICK_ROOM) / map.scale;
    let mut position = from;
    let mut previous_right = full.x - space::S4;
    while position <= to {
        let Some((a, b, _)) = snap.axis.busy_at_or_after(position, snap.end_at(view.now)) else {
            break;
        };
        #[cfg(feature = "probe")]
        view.count(|counts| counts.busy_pieces += 1);
        let mut hint = 0;
        let floor = snap.axis.time_before(position).max(a);
        let first = floor + i64::from(snap.axis.at(floor, &mut hint) < position);
        let aligned = start + (first - start + step - 1).div_euclid(step) * step;
        let t = if aligned <= b { aligned } else { first };
        let pos = snap.axis.at(t, &mut hint);
        if pos > to {
            break;
        }
        // rounding or jumping over an idle gap never reduces screen progress
        position = (position + room).max(pos + room).max(position.next_up());
        let x = map.x(pos);
        cx.frame().mid(
            Instance::quad(
                Rect::new(x.round(), row.y + row.h, 1.0, full.h - row.h),
                Paint::indexed(role::LINE),
            ),
            lines,
        );
        view.words.clear();
        write_tick(&mut view.words, t - start, step);
        let words = std::mem::take(&mut view.words);
        if let Some(label) = view.labels.get(Look::Faint, &words) {
            let left = (x + space::S4).min(full.x + full.w - label.size.w);
            // keep every grid tick; only whole, separated labels are drawn
            if left >= previous_right + space::S4 && label.size.h <= row.h {
                previous_right = left + label.size.w;
                let at = Point::new(left, row.y + (row.h - label.size.h) / 2.0);
                let slot = cx.frame().slot(Slot::new(at, visible, 1.0));
                cx.frame().draw(&label.chunk, slot);
                #[cfg(feature = "probe")]
                let placed = Rect::new(at.x, at.y, label.size.w, label.size.h);
                #[cfg(feature = "probe")]
                view.record_axis_label(&words, placed);
            }
        }
        view.words = words;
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
    let visible = full.intersect(view.axis_row.and_then(|id| cx.clip(id)).unwrap_or_default());
    if visible.is_empty() {
        return;
    }
    let lines = cx.frame().slot(Slot::new(Point::default(), visible, 1.0));
    let mut gaps = Breaks::new(&snap.axis.breaks, (from, to), f64::from(map.rect.w));
    for gap in gaps.by_ref() {
        #[cfg(feature = "probe")]
        view.count(|counts| counts.breaks += 1);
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
            let slot = cx.frame().slot(Slot::new(at, visible, 1.0));
            cx.frame().draw(&label.chunk, slot);
        }
        view.words = words;
    }
    #[cfg(feature = "probe")]
    view.count(|counts| counts.break_predicates += gaps.predicates);
}

/// A drag's slice: a light fill between two strong edges.
fn brush(view: &TimelineView, cx: &mut PaintCx, map: &Map, clip: SlotId) {
    let Some((from, to)) = view.brush_window() else {
        return;
    };
    let (a, b) = (map.x(from), map.x(to));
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
    let clip = rect.intersect(
        view.range_text
            .and_then(|id| cx.clip(id))
            .unwrap_or_default(),
    );
    if clip.is_empty() {
        return;
    }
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
        let slot = cx.frame().slot(Slot::new(at, clip, 1.0));
        cx.frame().draw(&label.chunk, slot);
        #[cfg(feature = "probe")]
        view.labels.range_painted(&words);
    }
    view.words = words;
}
