//! The Timeline view's state: where a session's time went, as spans in
//! rows (a [`TimelineWatch`] of the data plane derives and lays them
//! out), the slice of the axis on screen, the zoom history, and the
//! picked span.
//!
//! Zoom history keeps real timestamps, projected onto the current axis
//! (`ev_live::timeline::Axis`): busy time at one unit a millisecond, idle
//! gaps folded. Unzoomed, the whole axis grows with a running turn. A drag, a
//! double-click, Zoom, the wheel with Cmd or a pinch push or change a
//! zoomed window; Back pops one, Reset all.
//!
//! What the frame draws is laid out in `paint`: the spans of the rows in
//! view between the window's ends, found by a binary search per row, so a
//! frame costs what is on screen. Labels are glyph chunks built off the UI
//! thread (`labels`) and kept by their text.

use std::sync::Arc;

use ev_live::timeline::{Kind, Span};
use ev_live::{Hub, SessionKey, TimelineSnap, TimelineWatch, Tree};
use ev_ui::{Context, FrameRequest, Id};

use crate::theme::{Styles, height, space};
use crate::wiring::Inbox;

pub(crate) mod breakdown;
pub(crate) mod labels;
#[cfg(test)]
mod nearest_tests;
mod overview;
pub(crate) mod paint;

pub(crate) use labels::Labels;
#[cfg(feature = "probe")]
pub use labels::probe::{
    Gate as LabelsGate, LabelsProbe, Phase as LabelsPhase, Work as LabelsWork,
};

/// The height of a span.
pub const ROW: f32 = height::INLINE;
/// From the top of one row to the top of the next.
pub const PITCH: f32 = ROW + space::S4;
/// Where the chart, the axis and the header start and end: the chrome
/// inset.
pub const EDGE: f32 = space::S16;
/// The narrowest window, in axis units (milliseconds of work).
pub const MIN_WINDOW: f64 = 50.0;
/// How far a drag goes before it is a slice, not a click, in points.
pub const DRAG: f32 = 3.0;

/// Work performed by the last chart frame and hit, for tests and gauges.
#[cfg(feature = "probe")]
#[derive(Clone, Copy, Debug, Default)]
pub struct Traversal {
    pub spans: usize,
    pub span_predicates: usize,
    pub break_predicates: usize,
    pub busy_pieces: usize,
    pub breaks: usize,
    pub hit_predicates: usize,
    pub axis_predicates: u64,
}

/// one complete label submitted by the actual axis painter.
#[cfg(feature = "probe")]
#[derive(Debug)]
pub struct AxisLabel {
    pub rect: ev_draw::geom::Rect,
    text: [u8; 32],
    len: usize,
}

#[cfg(feature = "probe")]
impl AxisLabel {
    pub fn text(&self) -> &str {
        std::str::from_utf8(&self.text[..self.len]).expect("clock text is ASCII")
    }
}

/// What the view shows.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Operations over time.
    Chart,
    /// Aggregate call time; parallel work adds.
    Graph,
}

/// A span by its place in a snapshot: its row (both lanes, operations
/// first) and its index in the row.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct At {
    pub row: u32,
    pub index: u32,
}

/// What finds the picked span again in a newer snapshot.
#[derive(Clone, Debug, PartialEq)]
struct Picked {
    row: u32,
    start: i64,
    kind: Kind,
}

/// A drag across the chart: where it started and where it is, in axis
/// units, and whether it went far enough to be a slice.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Brush {
    pub anchor: f64,
    pub current: f64,
    pub moved: bool,
}

/// A drag keeps the mapping the pointer first saw, even when a publish
/// rescales idle gaps before the button comes up.
struct DragBasis {
    snap: Arc<TimelineSnap>,
    from: f64,
    per_point: f64,
    left: f32,
}

/// One open Timeline view.
pub struct TimelineView {
    /// The session whose time it shows.
    pub session: SessionKey,
    watch: TimelineWatch,
    snap: Arc<TimelineSnap>,
    seen: u64,
    watched: bool,
    pub mode: Mode,
    pub(crate) breakdown: breakdown::Breakdown,
    /// Subagent calls open into their sessions' work.
    pub details: bool,
    /// Zoomed windows, the newest last; empty: the whole axis.
    zoom: Vec<(i64, i64)>,
    /// How far the rows are scrolled, in points.
    pub scroll: f32,
    pub selected: Option<At>,
    picked: Option<Picked>,
    pub brush: Option<Brush>,
    drag_basis: Option<DragBasis>,
    pub(crate) labels: Labels,
    /// The keyboard goes to the chart at the next frame.
    pub(crate) grab: bool,
    /// The scoped ids of the chart, the axis and the range text, for the
    /// paint to find their rectangles.
    pub(crate) chart: Option<Id>,
    pub(crate) axis_row: Option<Id>,
    pub(crate) range_text: Option<Id>,
    /// The clock of the frame, in milliseconds since the epoch.
    pub(crate) now: i64,
    /// The chart's height at the last frame, to clamp the scroll.
    pub(crate) chart_height: f32,
    /// The detail strip's words for the picked span, made when it changes.
    detail: (Option<At>, u64, String, String),
    /// Scratch for words made each frame (ticks, breaks, the range).
    pub(crate) words: String,
    /// A screenshot's arrangement, made once the spans arrive.
    #[cfg(target_os = "macos")]
    pub(crate) posing: Option<crate::auto::TimelinePose>,
    #[cfg(feature = "probe")]
    pub(crate) traversal: std::cell::Cell<Traversal>,
    #[cfg(feature = "probe")]
    pub(crate) axis_labels: Vec<AxisLabel>,
}

impl Drop for TimelineView {
    fn drop(&mut self) {
        self.clear_brush();
        let old = std::mem::replace(&mut self.snap, Arc::new(TimelineSnap::default()));
        self.watch.retire(old);
        self.breakdown.stop(&self.watch);
    }
}

impl TimelineView {
    /// A view of `session`'s timeline: runtime demand begins when shown.
    pub fn new(
        hub: &Hub,
        cx: &Context,
        styles: &Styles,
        session: &SessionKey,
        inbox: Arc<Inbox>,
    ) -> Self {
        let watch = hub.watch_timeline_paused(session);
        let (snap, seen) = watch.slot().load_with_generation();
        Self {
            session: session.clone(),
            watch,
            snap,
            seen,
            watched: false,
            mode: Mode::Chart,
            breakdown: breakdown::Breakdown::default(),
            details: false,
            zoom: Vec::new(),
            scroll: 0.0,
            selected: None,
            picked: None,
            brush: None,
            drag_basis: None,
            labels: Labels::new(hub, cx, styles, inbox),
            grab: true,
            chart: None,
            axis_row: None,
            range_text: None,
            now: 0,
            chart_height: 0.0,
            detail: (None, 0, String::new(), String::new()),
            words: String::with_capacity(64),
            #[cfg(target_os = "macos")]
            posing: None,
            #[cfg(feature = "probe")]
            traversal: std::cell::Cell::default(),
            #[cfg(feature = "probe")]
            axis_labels: Vec::with_capacity(16),
        }
    }

    /// The layout on screen.
    pub fn snapshot(&self) -> &Arc<TimelineSnap> {
        &self.snap
    }

    #[cfg(feature = "probe")]
    pub fn traversal(&self) -> Traversal {
        let mut counts = self.traversal.get();
        counts.axis_predicates = ev_live::timeline::Axis::lookup_comparisons();
        counts
    }

    #[cfg(feature = "probe")]
    pub fn axis_labels(&self) -> &[AxisLabel] {
        &self.axis_labels
    }

    #[cfg(feature = "probe")]
    pub(crate) fn record_axis_label(&mut self, text: &str, rect: ev_draw::geom::Rect) {
        let mut bytes = [0; 32];
        bytes[..text.len()].copy_from_slice(text.as_bytes());
        self.axis_labels.push(AxisLabel {
            rect,
            text: bytes,
            len: text.len(),
        });
    }

    #[cfg(feature = "probe")]
    pub(crate) fn count(&self, add: impl FnOnce(&mut Traversal)) {
        let mut traversal = self.traversal.get();
        add(&mut traversal);
        self.traversal.set(traversal);
    }

    /// Whether the watch's slot wakes the window: only while the view is
    /// on screen.
    pub(crate) fn set_watched(&mut self, on: bool) {
        if self.watched != on {
            self.watched = on;
            self.watch.slot().watch(on);
            self.watch.set_active(on);
            self.sync_label_visibility();
            if !on {
                self.breakdown.stop(&self.watch);
                self.clear_brush();
            }
        }
    }

    pub(crate) fn sync_label_visibility(&mut self) {
        // Breakdown does not consume Chart glyph chunks.
        self.labels
            .set_active(self.watched && self.mode == Mode::Chart);
    }

    #[cfg(feature = "probe")]
    pub fn labels_probe(&self) -> LabelsProbe {
        self.labels.probe()
    }

    #[cfg(feature = "probe")]
    pub fn labels_ownership(&self) -> u64 {
        self.labels.ownership()
    }

    #[cfg(feature = "probe")]
    pub fn render_time(&self) -> i64 {
        self.now
    }

    /// a weak lifetime witness for the current bounded visible-key descriptor.
    #[cfg(feature = "probe")]
    pub fn labels_set_witness(&self) -> (u64, std::sync::Weak<[Arc<str>]>) {
        self.labels.set_witness()
    }

    /// Whether the slot holds a newer layout than the one shown.
    pub fn stale(&self) -> bool {
        self.watch.slot().generation() != self.seen
            || (self.mode == Mode::Graph && self.breakdown.stale(&self.watch))
    }

    /// Whether a publish wakes the window, for lifecycle tests.
    #[cfg(feature = "probe")]
    pub fn is_watched(&self) -> bool {
        self.watch.slot().is_watched()
    }

    /// The last publication whose wake was dispatched, for tests.
    #[cfg(feature = "probe")]
    pub fn published_generation(&self) -> u64 {
        self.watch.published_generation()
    }

    /// Per-watch completion barriers for tests.
    #[cfg(feature = "probe")]
    pub fn watch_probe(&self) -> ev_live::timeline::TimelineProbe {
        self.watch.probe()
    }

    /// Graph publication and worker barriers for interaction tests.
    #[cfg(feature = "probe")]
    pub fn graph_probe(&self) -> ev_live::timeline::graph::GraphProbe {
        self.watch.graph_probe()
    }

    /// The current graph publication, for interaction tests.
    #[cfg(feature = "probe")]
    pub fn graph_slot(&self) -> &ev_live::Slot<ev_live::timeline::graph::GraphSnapshot> {
        self.watch.graph_slot()
    }

    /// The selected graph frame's owner-row target, for interaction tests.
    #[cfg(feature = "probe")]
    pub fn graph_selection_target(&self) -> Option<ev_live::RowId> {
        let frame = self.breakdown.pick?;
        self.breakdown.profile()?.frame(frame)?.target
    }

    /// Desired watch revision, for a visibility completion barrier.
    #[cfg(feature = "probe")]
    pub fn watch_revision(&self) -> u64 {
        self.watch.demand_revision()
    }

    /// Runtime publication slot, for test readiness and content barriers.
    #[cfg(feature = "probe")]
    pub fn watch_slot(&self) -> &ev_live::Slot<TimelineSnap> {
        self.watch.slot()
    }

    /// Takes the newest layout, keeping the picked span when it is still
    /// there.
    pub(crate) fn sync(&mut self, cx: &mut impl FrameRequest) {
        if self.watch.slot().generation() == self.seen {
            return;
        }
        let (snap, seen) = self.watch.slot().load_with_generation();
        self.watch.retire(std::mem::replace(&mut self.snap, snap));
        self.seen = seen;
        self.selected = self.picked.as_ref().and_then(|p| find(&self.snap, p));
        if self.selected.is_none() {
            self.picked = None;
        }
        #[cfg(target_os = "macos")]
        if self.snap.ready && self.snap.spans > 0 {
            self.arrange();
        }
        self.scroll_by(0.0);
        cx.request_frame();
    }

    /// Makes a screenshot's arrangement: a shell command picked, a slice
    /// of the first turn zoomed into.
    #[cfg(target_os = "macos")]
    fn arrange(&mut self) {
        use crate::auto::TimelinePose;
        let Some(pose) = self.posing else { return };
        let nested = || self.snap.rows.iter().any(|r| r.iter().any(|s| s.nested));
        if pose == TimelinePose::Details && !(self.snap.details && nested()) {
            return;
        }
        self.posing = None;
        let shell = if matches!(pose, TimelinePose::Dense | TimelinePose::DenseZoom) {
            self.snap
                .rows
                .get(1)
                .filter(|row| !row.is_empty())
                .map(|row| At {
                    row: 1,
                    index: u32::try_from(row.len() / 2).unwrap_or(0),
                })
        } else {
            (0..self.snap.row_count()).find_map(|r| {
                let row = self.snap.row(r)?;
                let i = row.iter().position(|s| s.kind == Kind::Shell)?;
                Some(At {
                    row: u32::try_from(r).ok()?,
                    index: u32::try_from(i).ok()?,
                })
            })
        };
        match pose {
            TimelinePose::Whole | TimelinePose::Details | TimelinePose::Dense => self.pick(shell),
            TimelinePose::DenseZoom => {
                self.pick(shell);
                if let Some(at) = shell {
                    self.zoom_span(at);
                }
            }
            TimelinePose::Zoomed => {
                let full = self.full();
                self.zoom_to(full * 0.0, full * 0.32);
                self.pick(shell);
            }
            TimelinePose::Plain => {}
        }
    }

    /// Opens subagent calls into their sessions' work, or closes them.
    pub(crate) fn set_details(&mut self, on: bool) {
        if self.details != on {
            self.details = on;
            self.watch.set_details(on);
            self.selected = None;
            self.picked = None;
        }
    }

    /// The span at `at`.
    pub fn span(&self, at: At) -> Option<&Span> {
        self.snap.row(at.row as usize)?.get(at.index as usize)
    }

    /// The picked span.
    pub fn picked(&self) -> Option<&Span> {
        self.span(self.selected?)
    }

    /// Picks the span at `at`, or none.
    pub(crate) fn pick(&mut self, at: Option<At>) {
        self.selected = at;
        self.picked = at.and_then(|at| {
            self.span(at).map(|s| Picked {
                row: at.row,
                start: s.start,
                kind: s.kind,
            })
        });
    }

    /// How long the axis is as of `now`: an open span grows it.
    pub fn full(&self) -> f64 {
        let snap = &self.snap;
        let mut hint = 0;
        snap.axis
            .at(snap.end_at(self.now), &mut hint)
            .max(MIN_WINDOW)
    }

    /// The slice of the axis on screen.
    pub fn window(&self) -> (f64, f64) {
        let Some(&(from, to)) = self.zoom.last() else {
            return (0.0, self.full());
        };
        let mut hint = 0;
        (
            self.snap.axis.at(from, &mut hint),
            self.snap.axis.at(to, &mut hint),
        )
    }

    /// Whether a slice is zoomed into.
    pub fn zoomed(&self) -> bool {
        !self.zoom.is_empty()
    }

    /// How many zooms Back can undo.
    pub fn depth(&self) -> usize {
        self.zoom.len()
    }

    /// Shows the slice `from..to` of the axis, as a new step of the
    /// history; a slice narrower than [`MIN_WINDOW`] widens about its
    /// middle, and one that covers everything is no zoom at all.
    pub(crate) fn zoom_to(&mut self, from: f64, to: f64) {
        let window = self.clamped(from.min(to), from.max(to));
        let times = self.times(window);
        if Some(times) != self.zoom.last().copied() && !self.covers_all(window) {
            self.zoom.push(times);
        }
    }

    fn times(&self, (from, to): (f64, f64)) -> (i64, i64) {
        (self.snap.axis.time_at(from), self.snap.axis.time_at(to))
    }

    /// Updates a drag against its initiating axis and viewport.
    pub(crate) fn drag(
        &mut self,
        start: f32,
        current: f32,
        left: f32,
        width: f32,
        moved: bool,
        ended: bool,
    ) {
        if self.drag_basis.is_none() {
            let (from, to) = self.window();
            self.drag_basis = Some(DragBasis {
                snap: Arc::clone(&self.snap),
                from,
                per_point: (to - from) / f64::from(width.max(1.0)),
                left,
            });
        }
        let basis = self
            .drag_basis
            .as_ref()
            .expect("the drag's initiating mapping");
        let axis_at = |x| basis.from + f64::from(x - basis.left) * basis.per_point;
        let brush = self.brush.get_or_insert(Brush {
            anchor: axis_at(start),
            current: axis_at(current),
            moved: false,
        });
        brush.current = axis_at(current);
        brush.moved |= moved;
        if ended {
            let times = (
                basis.snap.axis.time_at(brush.anchor),
                basis.snap.axis.time_at(brush.current),
            );
            let moved = brush.moved;
            self.clear_brush();
            if moved {
                let mut hint = 0;
                self.zoom_to(
                    self.snap.axis.at(times.0, &mut hint),
                    self.snap.axis.at(times.1, &mut hint),
                );
            }
        }
    }

    /// Releases the retained initiating layout through retirement.
    pub(crate) fn clear_brush(&mut self) {
        self.brush = None;
        if let Some(basis) = self.drag_basis.take() {
            self.watch.retire(basis.snap);
        }
    }

    /// A drag's endpoints on the current axis, for its preview.
    pub(crate) fn brush_window(&self) -> Option<(f64, f64)> {
        let brush = self.brush.filter(|b| b.moved)?;
        let basis = self.drag_basis.as_ref()?;
        let mut hint = 0;
        Some((
            self.snap
                .axis
                .at(basis.snap.axis.time_at(brush.anchor), &mut hint),
            self.snap
                .axis
                .at(basis.snap.axis.time_at(brush.current), &mut hint),
        ))
    }

    fn covers_all(&self, (from, to): (f64, f64)) -> bool {
        from <= 0.0 && to >= self.full()
    }

    fn clamped(&self, from: f64, to: f64) -> (f64, f64) {
        let full = self.full();
        let width = (to - from).clamp(MIN_WINDOW.min(full), full);
        let middle = f64::midpoint(from, to);
        let start = (middle - width / 2.0).clamp(0.0, (full - width).max(0.0));
        (start, start + width)
    }

    /// Zooms to the span at `at`, with a little room on each side.
    pub(crate) fn zoom_span(&mut self, at: At) {
        let Some(span) = self.span(at) else { return };
        let (start, end) = (span.start, span.end_at(self.now));
        let axis = &self.snap.axis;
        let mut hint = 0;
        let (from, to) = (axis.at(start, &mut hint), axis.at(end, &mut hint));
        let room = ((to - from) / 50.0).max(1.0);
        self.zoom_to(from - room, to + room);
    }

    /// One zoom back.
    pub(crate) fn back(&mut self) {
        self.zoom.pop();
        self.clear_brush();
    }

    /// Every zoom back: the whole axis.
    pub(crate) fn reset(&mut self) {
        self.zoom.clear();
        self.clear_brush();
    }

    /// Moves a zoomed window by `fraction` of its width, within the axis.
    pub fn pan(&mut self, fraction: f64) {
        let full = self.full();
        if !self.zoomed() {
            return;
        }
        let window = self.window();
        let width = window.1 - window.0;
        let start = (window.0 + fraction * width).clamp(0.0, (full - width).max(0.0));
        let times = self.times((start, start + width));
        if let Some(window) = self.zoom.last_mut() {
            *window = times;
        }
    }

    /// Zooms by `factor` (above 1, in) about the point `at` of the window
    /// (0 its left end, 1 its right): the time under the pointer stays.
    pub fn zoom_about(&mut self, factor: f64, at: f64) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let (from, to) = self.window();
        let full = self.full();
        let width = ((to - from) / factor).clamp(MIN_WINDOW.min(full), full);
        let anchor = from + at.clamp(0.0, 1.0) * (to - from);
        let start = (anchor - at * width).clamp(0.0, (full - width).max(0.0));
        let window = (start, start + width);
        if self.covers_all(window) {
            self.zoom.clear();
        } else {
            let times = self.times(window);
            if let Some(top) = self.zoom.last_mut() {
                *top = times;
            } else {
                self.zoom.push(times);
            }
        }
    }

    /// How many rows the chart draws: the operations, then a heading and
    /// the Processes lane's rows when it has any.
    pub fn lines(&self) -> usize {
        let snap = &self.snap;
        snap.rows.len()
            + if snap.processes.is_empty() {
                0
            } else {
                1 + snap.processes.len()
            }
    }

    /// The snapshot's row a drawn line shows: `None` for the Processes
    /// heading or past the end.
    pub fn row_of_line(&self, line: usize) -> Option<usize> {
        let ops = self.snap.rows.len();
        match line {
            l if l < ops => Some(l),
            l if l == ops => None,
            l => (l - 1 < self.snap.row_count()).then_some(l - 1),
        }
    }

    /// The line a snapshot's row is drawn on.
    pub fn line_of_row(&self, row: usize) -> usize {
        if row < self.snap.rows.len() {
            row
        } else {
            row + 1
        }
    }

    /// The span under the point `(x, y)` of the chart (`width` wide): the
    /// one covering that time in that row, else the nearest within a few
    /// points.
    pub fn hit(&self, x: f32, y: f32, width: f32) -> Option<At> {
        let line = ((y + self.scroll) / PITCH).floor();
        if line < 0.0 || (y + self.scroll) - line * PITCH > ROW {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // checked >= 0
        let row = self.row_of_line(line as usize)?;
        let spans = self.snap.endpoints.get(row)?;
        let (from, to) = self.window();
        let scale = f64::from(width.max(1.0)) / (to - from);
        let axis = &self.snap.axis;
        let slack = f64::from(DRAG) / scale;
        let at = from + f64::from(x) / scale;
        let now = self.now;
        let hit = overview::hit(spans, axis, at, slack, now);
        #[cfg(feature = "probe")]
        self.count(|counts| counts.hit_predicates = hit.predicates);
        let index = hit.index?;
        Some(At {
            row: u32::try_from(row).ok()?,
            index: u32::try_from(index).ok()?,
        })
    }

    /// The span after (`by` 1) or before (`by` -1) the picked one in its
    /// row; with none picked, the first span of the first row.
    pub fn step(&self, by: isize) -> Option<At> {
        let Some(at) = self.selected else {
            return self.first_span();
        };
        let row = self.snap.row(at.row as usize)?;
        let index = at.index.checked_add_signed(i32::try_from(by).ok()?)?;
        ((index as usize) < row.len()).then_some(At { row: at.row, index })
    }

    /// The span in the row above (`by` -1) or below (1) the picked one
    /// nearest to its middle.
    pub fn climb(&self, by: isize) -> Option<At> {
        let Some(at) = self.selected else {
            return self.first_span();
        };
        let span = self.span(at)?;
        let middle = span.start + (span.end_at(self.now) - span.start) / 2;
        let mut row = isize::try_from(at.row).ok()?;
        loop {
            row += by;
            let r = usize::try_from(row).ok()?;
            let spans = self.snap.row(r)?;
            if spans.is_empty() {
                continue;
            }
            let index = nearest(spans, middle, self.now);
            return Some(At {
                row: u32::try_from(r).ok()?,
                index: u32::try_from(index).ok()?,
            });
        }
    }

    fn first_span(&self) -> Option<At> {
        (0..self.snap.row_count())
            .find(|&r| self.snap.row(r).is_some_and(|row| !row.is_empty()))
            .map(|r| At {
                row: u32::try_from(r).unwrap_or(0),
                index: 0,
            })
    }

    /// Scrolls the rows by `dy` points, within them.
    pub(crate) fn scroll_by(&mut self, dy: f32) {
        self.scroll = (self.scroll + dy).clamp(0.0, self.max_scroll());
    }

    fn max_scroll(&self) -> f32 {
        #[allow(clippy::cast_precision_loss)] // a row count
        let content = self.lines() as f32 * PITCH;
        (content - self.chart_height).max(0.0)
    }

    /// Scrolls the least that shows the picked span's row.
    pub(crate) fn reveal(&mut self) {
        let Some(at) = self.selected else { return };
        #[allow(clippy::cast_precision_loss)] // a row count
        let top = self.line_of_row(at.row as usize) as f32 * PITCH;
        if top < self.scroll {
            self.scroll = top;
        } else if top + ROW > self.scroll + self.chart_height {
            self.scroll = (top + ROW - self.chart_height).max(0.0);
        }
    }

    pub(crate) fn sync_breakdown(&mut self, now: i64) {
        if self.watched && self.mode == Mode::Graph {
            self.breakdown
                .sync(&self.watch, self.zoom.last().copied(), now);
        } else {
            self.breakdown.stop(&self.watch);
        }
    }

    /// The detail strip's words for the picked span: its label, and its
    /// duration and start. Made again only when the pick or the snapshot
    /// changes, or every second while the span runs.
    pub fn detail(&mut self) -> Option<(&str, &str)> {
        let at = self.selected?;
        let span = self.span(at)?.clone();
        let end = span.end_at(self.now);
        let key = self.seen ^ u64::try_from(end / 1000).unwrap_or(0).rotate_left(32);
        if self.detail.0 != Some(at) || self.detail.1 != key {
            let (_, _, label, meta) = &mut self.detail;
            label.clear();
            label.push_str(&span.label);
            meta.clear();
            meta.push_str(match span.kind {
                Kind::Turn => "Turn",
                Kind::Model => "Model",
                Kind::Tool => "Tool",
                Kind::Shell => "Shell",
                Kind::Subagent => "Subagent",
                Kind::Approval => "Approval wait",
                Kind::Queued => "Queue wait",
                Kind::Compact => "Compaction",
                Kind::Process => "Process",
            });
            meta.push_str(" · ");
            write_duration(meta, end - span.start);
            meta.push_str(" · ");
            write_boundary(meta, span.start - self.snap.start);
            meta.push_str(" → ");
            if span.open {
                meta.push_str("live");
            } else {
                write_boundary(meta, end - self.snap.start);
            }
            self.detail.0 = Some(at);
            self.detail.1 = key;
        }
        Some((&self.detail.2, &self.detail.3))
    }
}

/// The nearest interval, including its endpoints; equal distances choose
/// the earlier span. Rows have ordered, non-overlapping intervals.
fn nearest(spans: &Tree<Span>, time: i64, now: i64) -> usize {
    let next = spans.partition_point(|s| s.end_at(now) < time);
    let Some(previous) = next.checked_sub(1) else {
        return 0;
    };
    let Some(after) = spans.get(next) else {
        return previous;
    };
    if after.start <= time {
        return next;
    }
    let before = spans
        .get(previous)
        .expect("the partition has a predecessor");
    if time.abs_diff(before.end_at(now)) <= after.start.abs_diff(time) {
        previous
    } else {
        next
    }
}

fn find(snap: &TimelineSnap, picked: &Picked) -> Option<At> {
    let row = snap.row(picked.row as usize)?;
    let index = row.partition_point(|s| s.start < picked.start);
    let span = row.get(index)?;
    (span.start == picked.start && span.kind == picked.kind).then_some(At {
        row: picked.row,
        index: u32::try_from(index).ok()?,
    })
}

/// `ms` as a clock from the session's start: `0:42`, `12:40`, `1:02:03`.
pub fn write_clock(out: &mut String, ms: i64) {
    use std::fmt::Write as _;
    let seconds = ms.max(0) / 1000;
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let _ = if h > 0 {
        write!(out, "{h}:{m:02}:{s:02}")
    } else {
        write!(out, "{m}:{s:02}")
    };
}

pub(crate) fn write_boundary(out: &mut String, ms: i64) {
    use std::fmt::Write as _;
    write_clock(out, ms);
    let _ = write!(out, ".{:03}", ms.max(0) % 1000);
}

/// `ms` as a duration: `340ms`, `4.2s`, `1m 12s`, `2h 5m`.
pub fn write_duration(out: &mut String, ms: i64) {
    use std::fmt::Write as _;
    let ms = ms.max(0);
    let _ = match ms {
        ..1000 => write!(out, "{ms}ms"),
        1000..10_000 => write!(out, "{}.{}s", ms / 1000, ms % 1000 / 100),
        10_000..60_000 => write!(out, "{}s", ms / 1000),
        60_000..3_600_000 => write!(out, "{}m {}s", ms / 60_000, ms % 60_000 / 1000),
        _ => write!(out, "{}h {}m", ms / 3_600_000, ms % 3_600_000 / 60_000),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(ms: i64) -> String {
        let mut out = String::new();
        write_clock(&mut out, ms);
        out
    }

    fn duration(ms: i64) -> String {
        let mut out = String::new();
        write_duration(&mut out, ms);
        out
    }

    #[test]
    fn clocks_and_durations_read_as_people_write_them() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(42_900), "0:42");
        assert_eq!(clock(760_000), "12:40");
        assert_eq!(clock(3_723_000), "1:02:03");
        assert_eq!(duration(340), "340ms");
        assert_eq!(duration(4_250), "4.2s");
        assert_eq!(duration(72_000), "1m 12s");
        assert_eq!(duration(7_500_000), "2h 5m");
    }
}
