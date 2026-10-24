//! The timeline panel: where the session's time went, as a flame chart
//! laid out in time or a flame graph that adds it up by what ran. Both
//! hang top-down from the session, are painted on a canvas so thousands
//! of steps stay cheap, and zoom into a span on click.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Div, Entity, Hsla, IntoElement, MouseButton, ParentElement, Pixels,
    Point, Rgba, ScrollWheelEvent, SharedString, Styled, TextRun, Window, canvas, div, fill,
    outline, point, prelude::*, px, size,
};

use crate::cards::clickable;
use crate::flame::{Chart, Frame, Kind, Model, Span};
use crate::session::SessionView;
use crate::theme;

/// The height of a row, its 1px gap included.
const ROW: f32 = 17.;
/// The most rows that show before the panel scrolls.
const MAX_ROWS: f32 = 10.;
const LABEL_SIZE: f32 = 11.;
/// About how wide a character of a label is, to cut a label before
/// shaping it.
const CHAR_WIDTH: f32 = 6.;
/// The most characters of a zoom level's label.
const CRUMB_CHARS: usize = 36;
/// The narrowest zoom, in milliseconds of the axis.
const MIN_WINDOW: f64 = 50.;
/// The narrowest break that paints, in pixels.
const BREAK_MIN: f32 = 6.;

/// What the panel shows and where the reader is in it.
#[derive(Debug, Default)]
pub struct Panel {
    /// Shows the flame graph rather than the flame chart.
    pub graph: bool,
    /// The chart's zoom levels: the shown part of the axis and the span
    /// zoomed into; panning moves the last.
    zoom: Vec<(f64, f64, String)>,
    /// The graph's zoomed frame, by child index from the root.
    path: Vec<usize>,
    hover: Option<Hover>,
    /// Where the canvas was last painted, for the pointer to find spans.
    bounds: Rc<Cell<Bounds<Pixels>>>,
}

/// What the pointer is over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hover {
    Span(usize),
    Break(usize),
    Cell(usize),
}

impl Panel {
    /// The part of the axis the chart shows.
    fn window(&self, chart: &Chart) -> (f64, f64) {
        self.zoom
            .last()
            .map_or((0., chart.length), |(start, end, _)| (*start, *end))
    }

    /// Zooms the chart into a span, with a little room on each side.
    fn zoom_into(&mut self, chart: &Chart, index: usize) {
        let Some(span) = chart.spans.get(index) else {
            return;
        };
        let room = (span.end - span.start).max(MIN_WINDOW) * 0.02;
        let start = (span.start - room).max(0.);
        let end = (span.end + room).min(chart.length).max(start + MIN_WINDOW);
        if self.window(chart) != (start, end) {
            self.zoom.push((start, end, span.label.to_string()));
        }
    }

    /// Moves the zoomed chart by `pixels` of a canvas `width` wide.
    fn pan(&mut self, chart: &Chart, pixels: f32, width: f32) -> bool {
        let Some((start, end, _)) = self.zoom.last_mut() else {
            return false;
        };
        let shown = *end - *start;
        let by = f64::from(pixels / width.max(1.)) * shown;
        let moved = (*start + by).clamp(0., (chart.length - shown).max(0.));
        if (moved - *start).abs() < f64::EPSILON {
            return false;
        }
        *start = moved;
        *end = moved + shown;
        true
    }

    /// Finds what is under a point of the window.
    fn hit(&self, model: &Model, at: Point<Pixels>) -> Option<Hover> {
        let bounds = self.bounds.get();
        if !bounds.contains(&at) {
            return None;
        }
        let x = f32::from(at.x - bounds.origin.x);
        let width = f32::from(bounds.size.width).max(1.);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let row = (f32::from(at.y - bounds.origin.y) / ROW) as usize;
        if self.graph {
            let cells = cells(&model.graph, &self.path);
            let fraction = f64::from(x / width);
            return cells
                .iter()
                .position(|c| c.row == row && c.start <= fraction && fraction <= c.end)
                .map(Hover::Cell);
        }
        let chart = &model.chart;
        let (start, end) = self.window(chart);
        let per_pixel = (end - start) / f64::from(width);
        let v = start + f64::from(x) * per_pixel;
        if let Some(spans) = chart.rows.get(row) {
            // the last span that starts at or before the point, give or
            // take a pixel, so that slivers can be found.
            let after = spans.partition_point(|&i| chart.spans[i].start <= v + per_pixel);
            if let Some(&i) = after.checked_sub(1).and_then(|a| spans.get(a))
                && chart.spans[i].end >= v - per_pixel
            {
                return Some(Hover::Span(i));
            }
        }
        chart
            .breaks
            .iter()
            .position(|b| b.start <= v && v <= b.end)
            .map(Hover::Break)
    }

    /// What the line under the panel says; `span` makes the text of the
    /// span under the pointer.
    pub fn detail(&self, model: &Model, span: impl FnOnce(&Span) -> String) -> Option<String> {
        match self.hover? {
            Hover::Span(i) => model.chart.spans.get(i).map(span),
            Hover::Break(i) => model
                .chart
                .breaks
                .get(i)
                .map(|b| format!("{} between turns, folded", b.label)),
            Hover::Cell(i) => cells(&model.graph, &self.path)
                .get(i)
                .map(|c| c.detail.clone()),
        }
    }
}

/// Handles the pointer and wheel for the panel's canvas.
impl SessionView {
    fn panel_hover(&mut self, at: Point<Pixels>, cx: &mut gpui::Context<Self>) {
        let Some(model) = self.flame_model() else {
            return;
        };
        let hover = self.panel.hit(&model, at);
        if self.panel.hover != hover {
            self.panel.hover = hover;
            cx.notify();
        }
    }

    fn panel_click(&mut self, at: Point<Pixels>, cx: &mut gpui::Context<Self>) {
        let Some(model) = self.flame_model() else {
            return;
        };
        match self.panel.hit(&model, at) {
            Some(Hover::Span(i)) => {
                self.panel.zoom_into(&model.chart, i);
                if let Some(target) = model.chart.spans[i].target {
                    self.jump(target, cx);
                }
            }
            Some(Hover::Cell(i)) => {
                if let Some(cell) = cells(&model.graph, &self.panel.path).get(i) {
                    self.panel.path.clone_from(&cell.path);
                }
            }
            _ => return,
        }
        self.panel.hover = None;
        cx.notify();
    }

    fn panel_wheel(&mut self, e: &ScrollWheelEvent, cx: &mut gpui::Context<Self>) {
        let Some(model) = self.flame_model() else {
            return;
        };
        let delta = e.delta.pixel_delta(px(ROW));
        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
        if self.panel.graph || dx.abs() <= dy.abs() {
            return;
        }
        let width = f32::from(self.panel.bounds.get().size.width);
        if self.panel.pan(&model.chart, -dx, width) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    /// Zooms out to `level` zoom levels deep.
    fn panel_zoom_out(&mut self, level: usize, cx: &mut gpui::Context<Self>) {
        if self.panel.graph {
            self.panel.path.truncate(level);
        } else {
            self.panel.zoom.truncate(level);
        }
        self.panel.hover = None;
        cx.notify();
    }

    fn panel_mode(&mut self, graph: bool, cx: &mut gpui::Context<Self>) {
        self.panel.graph = graph;
        self.panel.hover = None;
        cx.notify();
    }
}

/// Draws the panel; `detail` is what the line under it says, if not
/// the hint.
pub fn render(
    panel: &Panel,
    model: &Rc<Model>,
    detail: Option<String>,
    view: &Entity<SessionView>,
) -> AnyElement {
    let rows = if panel.graph {
        cells(&model.graph, &panel.path)
            .iter()
            .map(|c| c.row + 1)
            .max()
            .unwrap_or(1)
    } else {
        model.chart.rows.len().max(1)
    };
    #[allow(clippy::cast_precision_loss)] // a few rows
    let height = rows as f32 * ROW;
    let cap = MAX_ROWS * ROW;
    let surface = {
        let (model, bounds) = (model.clone(), panel.bounds.clone());
        let state = (panel.graph, panel.window(&model.chart), panel.path.clone());
        let hover = panel.hover;
        let (move_view, click_view, wheel_view, leave_view) =
            (view.clone(), view.clone(), view.clone(), view.clone());
        div()
            .id("flame-surface")
            .w_full()
            .h(px(height))
            .cursor_pointer()
            .on_mouse_move(move |e, _, cx| {
                move_view.update(cx, |v, cx| v.panel_hover(e.position, cx));
            })
            .on_hover(move |inside, _, cx| {
                if !inside {
                    leave_view.update(cx, |v, cx| {
                        if v.panel.hover.take().is_some() {
                            cx.notify();
                        }
                    });
                }
            })
            .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                cx.stop_propagation();
                click_view.update(cx, |v, cx| v.panel_click(e.position, cx));
            })
            .on_scroll_wheel(move |e, _, cx| {
                wheel_view.update(cx, |v, cx| v.panel_wheel(e, cx));
            })
            .child(
                canvas(
                    move |b, _, _| bounds.set(b),
                    move |b, (), window, cx| {
                        let _trace = crate::perf::span(c"flame paint");
                        let (graph, shown, path) = state;
                        if graph {
                            paint_graph(b, &model.graph, &path, hover, window, cx);
                        } else {
                            paint_chart(b, &model.chart, shown, hover, window, cx);
                        }
                    },
                )
                .size_full(),
            )
    };
    let body = div()
        .id("flame-scroll")
        .w_full()
        .max_h(px(cap))
        .overflow_y_scroll()
        .child(surface);
    let hint = if panel.graph {
        "Click a frame to zoom into it"
    } else if panel.zoom.is_empty() {
        "Click a span to zoom into it"
    } else {
        "Click a span to zoom further; scroll sideways to pan"
    };
    let line = div()
        .h(px(16.))
        .text_xs()
        .text_color(theme::faint())
        .truncate()
        .child(detail.unwrap_or_else(|| hint.into()));
    let frame = div()
        .debug_selector(|| "session-timeline-column".into())
        .w_full()
        .max_w(px(theme::READING_MEASURE))
        .flex()
        .flex_col()
        .gap_1p5()
        .px_3()
        .py_2p5()
        .rounded_lg()
        .bg(theme::panel())
        .child(header(panel, model, view))
        .children(crumbs(panel, model, view))
        .child(body)
        .child(line);
    div()
        .flex()
        .px(px(theme::READING_INSET))
        .pt_2()
        .pb_1()
        .justify_center()
        .child(frame)
        .into_any_element()
}

/// The summary and the switch between the two views.
fn header(panel: &Panel, model: &Model, view: &Entity<SessionView>) -> Div {
    let option = |id: &'static str, label: &'static str, graph: bool| {
        let active = panel.graph == graph;
        let view = view.clone();
        clickable(id)
            .px_2()
            .rounded_md()
            .text_color(if active {
                theme::text()
            } else {
                theme::muted()
            })
            .when(active, |b| b.bg(theme::raised()))
            .when(!active, |b| b.hover(|b| b.text_color(theme::text())))
            .on_click(move |_, _, cx| view.update(cx, |v, cx| v.panel_mode(graph, cx)))
            .child(label)
    };
    div()
        .flex()
        .items_center()
        .gap_3()
        .text_xs()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::muted())
                .child(model.summary.clone()),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .p(px(2.))
                .rounded_md()
                .bg(theme::hover())
                .child(option("flame-chart", "Flame chart", false))
                .child(option("flame-graph", "Flame graph", true)),
        )
}

/// The zoom levels, each a link back to it, when zoomed.
fn crumbs(panel: &Panel, model: &Model, view: &Entity<SessionView>) -> Option<Div> {
    let labels: Vec<String> = if panel.graph {
        let mut frame = &model.graph;
        let mut labels = Vec::new();
        for &i in &panel.path {
            frame = frame.children.get(i)?;
            labels.push(frame.label.clone());
        }
        labels
    } else {
        panel
            .zoom
            .iter()
            .map(|(_, _, label)| label.clone())
            .collect()
    };
    let labels: Vec<String> = labels.iter().map(|l| short(l, CRUMB_CHARS)).collect();
    if labels.is_empty() {
        return None;
    }
    let link = |id: usize, label: String, level: usize, current: bool| {
        let view = view.clone();
        clickable(("flame-crumb", id))
            .text_color(if current {
                theme::text()
            } else {
                theme::muted()
            })
            .when(!current, |b| {
                b.hover(|b| b.text_color(theme::text()))
                    .on_click(move |_, _, cx| view.update(cx, |v, cx| v.panel_zoom_out(level, cx)))
            })
            .child(label)
    };
    let last = labels.len();
    let mut row =
        div()
            .flex()
            .items_center()
            .gap_1p5()
            .text_xs()
            .child(link(0, "All".into(), 0, false));
    for (i, label) in labels.into_iter().enumerate() {
        row = row
            .child(div().text_color(theme::faint()).child("/"))
            .child(link(i + 1, label, i + 1, i + 1 == last));
    }
    let shown = if panel.graph {
        String::new()
    } else {
        let (start, end) = panel.window(&model.chart);
        #[allow(clippy::cast_possible_truncation)] // milliseconds of a session
        let ms = (end - start) as i64;
        format!("{} shown", theme::duration(ms))
    };
    let reset = {
        let view = view.clone();
        clickable("flame-reset")
            .text_color(theme::link())
            .on_click(move |_, _, cx| view.update(cx, |v, cx| v.panel_zoom_out(0, cx)))
            .child("Reset")
    };
    Some(
        row.child(div().flex_1())
            .child(div().text_color(theme::faint()).child(shown))
            .child(reset),
    )
}

/// The fill of a span of `kind`: calm, and quieter for what waits.
fn color(kind: Kind) -> Rgba {
    match kind {
        Kind::Session | Kind::Turn => theme::selected(),
        Kind::Model => theme::model(),
        Kind::Tool => theme::fade(theme::tool(), 0.85),
        Kind::Subagent => theme::fade(theme::tool(), 0.45),
        Kind::Approval => theme::fade(theme::accent(), 0.45),
        Kind::Queued => theme::fade(theme::accent(), 0.2),
        Kind::Compact => theme::fade(theme::model(), 0.55),
    }
}

/// Paints one span from `x0` to `x1` on `row`, with its label where it
/// fits; the 1px gaps fall at its right and bottom.
#[allow(clippy::too_many_arguments)] // one span's geometry and look
fn paint_span(
    b: Bounds<Pixels>,
    row: usize,
    (x0, x1): (f32, f32),
    kind: Kind,
    label: &str,
    hovered: bool,
    window: &mut Window,
    cx: &mut App,
) {
    #[allow(clippy::cast_precision_loss)]
    let y = row as f32 * ROW;
    let width = (x1 - x0 - 1.).max(1.);
    let rect = Bounds::new(
        b.origin + point(px(x0), px(y)),
        size(px(width), px(ROW - 1.)),
    );
    let mut quad = fill(rect, color(kind));
    if width > 4. {
        quad.corner_radii = px(3.).into();
    }
    window.paint_quad(quad);
    if hovered {
        let mut edge = outline(rect, Hsla::from(theme::muted()), gpui::BorderStyle::Solid);
        edge.corner_radii = px(3.).into();
        window.paint_quad(edge);
    }
    let text = if matches!(kind, Kind::Turn | Kind::Session) {
        theme::muted()
    } else {
        theme::text()
    };
    paint_label(rect, label, text, window, cx);
}

/// `text` cut to at most `chars` characters, marked where it was cut.
fn short(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_string();
    }
    let cut: String = text.chars().take(chars.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

/// Paints `label` inside `rect` when at least a few characters fit.
fn paint_label(rect: Bounds<Pixels>, label: &str, color: Rgba, window: &mut Window, cx: &mut App) {
    let room = f32::from(rect.size.width) - 10.;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let chars = (room / CHAR_WIDTH) as usize;
    if chars < label.chars().count().min(4) || label.is_empty() {
        return;
    }
    let text = short(label, chars);
    let run = TextRun {
        len: text.len(),
        font: gpui::font(theme::SANS),
        color: color.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line =
        window
            .text_system()
            .shape_line(SharedString::from(text), px(LABEL_SIZE), &[run], None);
    if f32::from(line.width) > room + 4. {
        return;
    }
    let _ = line.paint(
        rect.origin + point(px(5.), px(0.)),
        rect.size.height,
        window,
        cx,
    );
}

fn paint_chart(
    b: Bounds<Pixels>,
    chart: &Chart,
    (start, end): (f64, f64),
    hover: Option<Hover>,
    window: &mut Window,
    cx: &mut App,
) {
    let width = f32::from(b.size.width);
    let scale = f64::from(width) / (end - start).max(1.);
    #[allow(clippy::cast_possible_truncation)] // pixels on a canvas
    let x = |v: f64| ((v - start) * scale) as f32;
    for brk in &chart.breaks {
        if brk.end < start || brk.start > end {
            continue;
        }
        let (x0, x1) = (x(brk.start), x(brk.end));
        // a break too narrow for its two hairlines shows nothing.
        if x1 - x0 < BREAK_MIN {
            continue;
        }
        paint_break(b, (x0, x1), &brk.label, window, cx);
    }
    for (row, spans) in chart.rows.iter().enumerate() {
        let first = spans.partition_point(|&i| chart.spans[i].end < start);
        let mut run = Run::default();
        for &i in &spans[first..] {
            let span = &chart.spans[i];
            if span.start > end {
                break;
            }
            let (x0, x1) = (x(span.start).max(-2.), x(span.end).min(width + 2.));
            let hovered = hover == Some(Hover::Span(i));
            // narrow spans that touch paint as runs of a few pixels, each
            // in the color of the kind that takes most of it, so a
            // zoomed-out chart paints a bounded number of quads a row
            // rather than one per span.
            if x1 - x0 < NARROW && !hovered {
                if !run.extend(x0, x1, span.kind) {
                    run.paint(b, row, window, cx);
                    run = Run::new(x0, x1, span.kind);
                }
                continue;
            }
            run.paint(b, row, window, cx);
            run = Run::default();
            paint_span(
                b,
                row,
                (x0, x1),
                span.kind,
                &span.label,
                hovered,
                window,
                cx,
            );
            if let Some(call) = &span.call {
                #[allow(clippy::cast_precision_loss)] // milliseconds of a call
                let first = x(span.start + call.first_output_ms as f64);
                if call.first_output_ms > 0 {
                    paint_streaming(b, row, (first.max(x0), x1), window);
                }
                paint_cached(b, row, (x0, x1), &call.usage, window);
            }
        }
        run.paint(b, row, window, cx);
    }
}

/// Spans narrower than this, in pixels, merge with the narrow spans they
/// touch, into runs at most [`RUN`] wide.
const NARROW: f32 = 3.;
const RUN: f32 = 4.;

/// Narrow spans that touch, painted as one.
#[derive(Default)]
struct Run {
    x0: f32,
    x1: f32,
    /// Pixels of the run by kind; empty while there is no run.
    kinds: Vec<(Kind, f32)>,
}

impl Run {
    fn new(x0: f32, x1: f32, kind: Kind) -> Self {
        Self {
            x0,
            x1,
            kinds: vec![(kind, x1 - x0)],
        }
    }

    /// Adds a span that touches the run and keeps it narrow; false when
    /// it does not.
    fn extend(&mut self, x0: f32, x1: f32, kind: Kind) -> bool {
        if self.kinds.is_empty() || x0 > self.x1 + 1. || x1 - self.x0 > RUN {
            return false;
        }
        self.x1 = self.x1.max(x1);
        match self.kinds.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, px)) => *px += x1 - x0,
            None => self.kinds.push((kind, x1 - x0)),
        }
        true
    }

    fn paint(&self, b: Bounds<Pixels>, row: usize, window: &mut Window, cx: &mut App) {
        let Some(&(kind, _)) = self.kinds.iter().max_by(|a, c| a.1.total_cmp(&c.1)) else {
            return;
        };
        paint_span(b, row, (self.x0, self.x1), kind, "", false, window, cx);
    }
}

/// Lightens the end of a model call, after its first output arrived: the
/// time spent streaming rather than waiting.
fn paint_streaming(b: Bounds<Pixels>, row: usize, (x0, x1): (f32, f32), window: &mut Window) {
    if x1 - x0 < 2. {
        return;
    }
    #[allow(clippy::cast_precision_loss)]
    let y = row as f32 * ROW;
    let mut quad = fill(
        Bounds::new(
            b.origin + point(px(x0), px(y)),
            size(px(x1 - x0 - 1.), px(ROW - 1.)),
        ),
        theme::fade(theme::raised(), 0.35),
    );
    quad.corner_radii = gpui::Corners {
        top_right: px(3.),
        bottom_right: px(3.),
        ..gpui::Corners::default()
    };
    window.paint_quad(quad);
}

/// Underlines a model call by the share of its input the provider had
/// cached, from the left: a full line is a fully cached prompt.
fn paint_cached(
    b: Bounds<Pixels>,
    row: usize,
    (x0, x1): (f32, f32),
    usage: &ev_protocol::Usage,
    window: &mut Window,
) {
    if usage.cached_input_tokens <= 0 || usage.input_tokens <= 0 || x1 - x0 < 6. {
        return;
    }
    #[allow(clippy::cast_precision_loss)] // a share of a few pixels
    let share = usage.cached_input_tokens as f32 / usage.input_tokens as f32;
    #[allow(clippy::cast_precision_loss)]
    let y = row as f32 * ROW + ROW - 3.;
    let width = (x1 - x0 - 5.) * share.min(1.);
    window.paint_quad(fill(
        Bounds::new(
            b.origin + point(px(x0 + 2.), px(y)),
            size(px(width), px(1.5)),
        ),
        theme::fade(theme::text(), 0.3),
    ));
}

/// Marks folded idle time: two hairlines and how long it was.
fn paint_break(
    b: Bounds<Pixels>,
    (x0, x1): (f32, f32),
    label: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let height = b.size.height;
    for at in [x0 + 2., x1 - 3.] {
        window.paint_quad(fill(
            Bounds::new(b.origin + point(px(at), px(0.)), size(px(1.), height)),
            theme::border(),
        ));
    }
    let rect = Bounds::new(
        b.origin + point(px(x0 + 2.), px(0.)),
        size(px((x1 - x0 - 4.).max(0.)), px(ROW - 1.)),
    );
    // "6m idle" where it fits, else "6m".
    #[allow(clippy::cast_precision_loss)]
    let fits = label.chars().count() as f32 * CHAR_WIDTH + 10. <= f32::from(rect.size.width);
    let label = if fits {
        label
    } else {
        label.split(' ').next().unwrap_or(label)
    };
    paint_label(rect, label, theme::faint(), window, cx);
}

/// A frame of the flame graph laid out: its row and its share of the
/// width, from 0 to 1.
#[derive(Debug, Clone, PartialEq)]
struct Tile {
    pub row: usize,
    pub start: f64,
    pub end: f64,
    pub kind: Kind,
    pub label: String,
    pub detail: String,
    /// The frame, by child index from the root.
    path: Vec<usize>,
}

/// Lays the graph out from the frame at `path`: the frames above it full
/// width, then everything under it by its share of its time.
fn cells(root: &Frame, path: &[usize]) -> Vec<Tile> {
    let mut out = Vec::new();
    let mut frame = root;
    let total = root.ms.max(1);
    for depth in 0..=path.len() {
        out.push(cell(frame, depth, (0., 1.), total, &path[..depth]));
        if let Some(next) = path.get(depth).and_then(|&i| frame.children.get(i)) {
            frame = next;
        } else {
            break;
        }
    }
    let depth = out.len() - 1;
    let mut trail = path[..depth].to_vec();
    lay(frame, depth, (0., 1.), total, &mut trail, &mut out);
    out
}

fn cell(frame: &Frame, row: usize, (start, end): (f64, f64), total: i64, path: &[usize]) -> Tile {
    #[allow(clippy::cast_precision_loss)]
    let share = frame.ms as f64 * 100. / total as f64;
    Tile {
        row,
        start,
        end,
        kind: frame.kind,
        label: frame.label.clone(),
        detail: format!(
            "{} · {} · {share:.0}% of the session",
            frame.label,
            theme::duration(frame.ms)
        ),
        path: path.to_vec(),
    }
}

fn lay(
    frame: &Frame,
    row: usize,
    (start, end): (f64, f64),
    total: i64,
    path: &mut Vec<usize>,
    out: &mut Vec<Tile>,
) {
    let mut at = start;
    #[allow(clippy::cast_precision_loss)]
    let per_ms = (end - start) / frame.ms.max(1) as f64;
    for (i, child) in frame.children.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let to = at + child.ms as f64 * per_ms;
        path.push(i);
        out.push(cell(child, row + 1, (at, to), total, path));
        if to - at > 1e-4 {
            lay(child, row + 1, (at, to), total, path, out);
        }
        path.pop();
        at = to;
    }
}

fn paint_graph(
    b: Bounds<Pixels>,
    root: &Frame,
    path: &[usize],
    hover: Option<Hover>,
    window: &mut Window,
    cx: &mut App,
) {
    let width = f64::from(f32::from(b.size.width));
    for (index, c) in cells(root, path).iter().enumerate() {
        #[allow(clippy::cast_possible_truncation)]
        let (x0, x1) = ((c.start * width) as f32, (c.end * width) as f32);
        if x1 - x0 < 0.5 {
            continue;
        }
        let hovered = hover == Some(Hover::Cell(index));
        paint_span(b, c.row, (x0, x1), c.kind, &c.label, hovered, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(label: &str, ms: i64, children: Vec<Frame>) -> Frame {
        Frame {
            label: label.into(),
            kind: Kind::Tool,
            ms,
            children,
        }
    }

    #[test]
    fn a_zoomed_frame_fills_the_width_under_its_parents() {
        let root = frame(
            "session",
            10,
            vec![
                frame("a", 6, vec![frame("x", 3, vec![]), frame("y", 3, vec![])]),
                frame("b", 4, vec![]),
            ],
        );
        let all = cells(&root, &[]);
        let b = all.iter().find(|c| c.label == "b").unwrap();
        assert_eq!((b.row, b.path.as_slice()), (1, &[1][..]));
        assert!((b.start - 0.6).abs() < 1e-9 && (b.end - 1.).abs() < 1e-9);

        let zoomed = cells(&root, &[0]);
        let labels: Vec<_> = zoomed
            .iter()
            .map(|c| (c.label.as_str(), c.row, c.start, c.end))
            .collect();
        assert_eq!(
            labels,
            [
                ("session", 0, 0., 1.),
                ("a", 1, 0., 1.),
                ("x", 2, 0., 0.5),
                ("y", 2, 0.5, 1.)
            ]
        );
        assert!(zoomed[1].detail.contains("60% of the session"));
    }

    #[test]
    fn panning_stays_on_the_axis() {
        let mut chart = Chart::default();
        chart.length = 1000.;
        let mut panel = Panel::default();
        assert!(!panel.pan(&chart, 10., 100.), "nothing pans unzoomed");
        panel.zoom.push((100., 200., "x".into()));
        assert!(panel.pan(&chart, 50., 100.));
        assert_eq!(panel.window(&chart), (150., 250.));
        panel.pan(&chart, -10_000., 100.);
        assert_eq!(panel.window(&chart), (0., 100.));
    }
}
