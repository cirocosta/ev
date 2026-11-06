//! Time navigation and painting over the transcript's derived execution model.

use std::cell::Cell;
use std::rc::Rc;

use ev_gui::{
    AnyElement, App, Bounds, Div, Entity, Hsla, IntoElement, MouseButton, ParentElement, Pixels,
    Point, Rgba, ScrollWheelEvent, SharedString, Styled, TextRun, Window, anchored, canvas,
    deferred, div, fill, outline, point, prelude::*, px, relative, size,
};

use crate::cards::clickable;
use crate::flame::{Chart, Frame, Identity, Kind, Model, Range, Span};
use crate::session::SessionView;
use crate::theme;

mod navigation;
pub(crate) use navigation::interactions;

#[derive(Clone)]
pub struct Resizing(pub ev_gui::WeakEntity<SessionView>);
impl ev_gui::Render for Resizing {
    fn render(&mut self, _: &mut Window, _: &mut ev_gui::Context<Self>) -> impl IntoElement {
        ev_gui::Empty
    }
}

pub(super) const ROW: f32 = 18.;
const LABEL_SIZE: f32 = 11.;
const CHAR_WIDTH: f32 = 6.;
const CRUMB_CHARS: usize = 28;
const MIN_WINDOW: f64 = 50.;
const BREAK_MIN: f32 = 6.;

#[derive(Debug, Default)]
pub struct Panel {
    pub graph: bool,
    pub subagent_details: bool,
    zoom: Vec<(Range, String)>,
    /// Labels, not child indexes: aggregate sorting can change after an update.
    path: Vec<(Kind, String)>,
    hover: Option<Hover>,
    selected: Option<Identity>,
    height: Option<f32>,
    gesture: Option<navigation::Brush>,
    resizing: Option<(f32, f32)>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    frame: Rc<Cell<Bounds<Pixels>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hover {
    Span(Identity),
    Marker(Identity),
    Break(usize),
    Cell(usize),
}

impl Panel {
    pub fn cancel_gesture(&mut self) {
        self.gesture = None;
        self.resizing = None;
    }

    pub fn range(&self) -> Option<Range> {
        self.zoom.last().map(|(range, _)| *range)
    }

    fn graph_path(&self, root: &Frame) -> Vec<usize> {
        let mut frame = root;
        let mut indices = Vec::new();
        for (kind, label) in &self.path {
            let Some(i) = frame
                .children
                .iter()
                .position(|c| c.kind == *kind && c.label == *label)
            else {
                break;
            };
            indices.push(i);
            frame = &frame.children[i];
        }
        indices
    }

    fn window(&self, chart: &Chart) -> (f64, f64) {
        self.range().map_or((0., chart.length), |(start, end)| {
            let start = chart.at_time(start);
            (start, chart.at_time(end).max(start + 0.001))
        })
    }

    fn zoom_into(&mut self, chart: &Chart, index: usize) {
        let Some(span) = chart.spans.get(index) else {
            return;
        };
        let (from, to) = chart.interval(index);
        let room = ((to - from).max(50) / 50).max(1);
        let extent = chart.range();
        let range = (
            (from - room).max(extent.0),
            (to + room).min(extent.1).max(from + 1),
        );
        if self.range() != Some(range) {
            self.zoom.push((range, span.label.to_string()));
            self.path.clear();
        }
    }

    fn pan(&mut self, chart: &Chart, pixels: f32, width: f32) -> bool {
        if self.zoom.is_empty() {
            return false;
        }
        let (start, end) = self.window(chart);
        let shown = end - start;
        let by = f64::from(pixels / width.max(1.)) * shown;
        let moved = (start + by).clamp(0., (chart.length - shown).max(0.));
        if (moved - start).abs() < f64::EPSILON {
            return false;
        }
        self.zoom.last_mut().expect("zoomed").0 =
            (chart.time_at(moved), chart.time_at(moved + shown));
        self.path.clear();
        true
    }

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
            return cells(&model.graph, &self.graph_path(&model.graph))
                .iter()
                .position(|c| {
                    c.row == row && c.start <= f64::from(x / width) && f64::from(x / width) <= c.end
                })
                .map(Hover::Cell);
        }
        let chart = &model.chart;
        let (start, end) = self.window(chart);
        let per_pixel = (end - start) / f64::from(width);
        let v = start + f64::from(x) * per_pixel;
        if let Some(marker) = chart
            .markers
            .iter()
            .filter(|m| m.row == row)
            .min_by(|a, b| (a.at - v).abs().total_cmp(&(b.at - v).abs()))
            .filter(|m| (m.at - v).abs() <= per_pixel * 5.)
        {
            return Some(Hover::Marker(marker.id));
        }
        if chart.process_heading == Some(row) {
            return None;
        }
        if let Some(spans) = chart.rows.get(row) {
            let after = spans.partition_point(|&i| chart.spans[i].start <= v + per_pixel);
            if let Some(&i) = after.checked_sub(1).and_then(|a| spans.get(a))
                && chart.spans[i].end >= v - per_pixel
            {
                return Some(Hover::Span(chart.spans[i].id));
            }
        }
        chart
            .breaks
            .iter()
            .position(|b| b.start <= v && v <= b.end)
            .map(Hover::Break)
    }

    pub fn detail(&self, model: &Model, span: impl FnOnce(&Span) -> String) -> Option<String> {
        let hovered = self.selected.map(Hover::Span).or(self.hover)?;
        match hovered {
            Hover::Span(id) | Hover::Marker(id) => {
                if let Some(marker) = model.chart.markers.iter().find(|m| m.id == id) {
                    Some(marker.detail.clone())
                } else {
                    model.chart.spans.iter().find(|s| s.id == id).map(span)
                }
            }
            Hover::Break(i) => model.chart.breaks.get(i).map(|b| {
                format!(
                    "{} between recorded activity, folded; range selection uses real timestamps",
                    b.label
                )
            }),
            Hover::Cell(i) => cells(&model.graph, &self.graph_path(&model.graph))
                .get(i)
                .map(|c| c.detail(&model.graph)),
        }
    }
}

impl SessionView {
    fn panel_hover(&mut self, at: Point<Pixels>, cx: &mut ev_gui::Context<Self>) {
        if self.panel.gesture.is_some() {
            return;
        }
        let Some(model) = self.flame_model() else {
            return;
        };
        let hover = self.panel.hit(&model, at);
        if self.panel.hover != hover {
            self.panel.hover = hover;
            cx.notify();
        }
    }

    fn panel_click(
        &mut self,
        model: &Model,
        at: Point<Pixels>,
        twice: bool,
        cx: &mut ev_gui::Context<Self>,
    ) {
        match self.panel.hit(model, at) {
            Some(Hover::Span(id) | Hover::Marker(id)) => {
                self.panel.selected = Some(id);
                if twice {
                    self.panel_zoom_in(&model.chart, cx);
                }
            }
            Some(Hover::Cell(i)) => {
                let tiles = cells(&model.graph, &self.panel.graph_path(&model.graph));
                if i < tiles.len() {
                    self.panel.path = trail(&tiles, i)
                        .into_iter()
                        .map(|frame| (frame.kind, frame.label.clone()))
                        .collect();
                    self.panel.selected = None;
                }
            }
            _ => return,
        }
        self.panel.hover = None;
        cx.notify();
    }

    fn panel_wheel(&mut self, e: &ScrollWheelEvent, cx: &mut ev_gui::Context<Self>) {
        if self.panel.gesture.is_some() {
            return;
        }
        let Some(model) = self.flame_model() else {
            return;
        };
        let delta = e.delta.pixel_delta(px(ROW));
        let (dx, dy) = (f32::from(delta.x), f32::from(delta.y));
        if self.panel.graph || dx.abs() <= dy.abs() {
            return;
        }
        if self.panel.pan(
            &model.chart,
            -dx,
            f32::from(self.panel.bounds.get().size.width),
        ) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn panel_back(&mut self, all: bool, cx: &mut ev_gui::Context<Self>) {
        self.panel.gesture = None;
        if all {
            self.panel.zoom.clear();
            self.panel.path.clear();
        } else if self.panel.graph && !self.panel.path.is_empty() {
            self.panel.path.pop();
        } else {
            self.panel.zoom.pop();
            self.panel.path.clear();
        }
        self.panel.hover = None;
        self.panel.selected = None;
        cx.notify();
    }

    fn panel_mode(&mut self, graph: bool, cx: &mut ev_gui::Context<Self>) {
        self.panel.gesture = None;
        self.panel.graph = graph;
        self.panel.hover = None;
        self.panel.selected = None;
        cx.notify();
    }

    fn panel_zoom_selected(&mut self, cx: &mut ev_gui::Context<Self>) {
        if let Some(model) = self.flame_model() {
            self.panel_zoom_in(&model.chart, cx);
        }
    }

    fn panel_zoom_in(&mut self, chart: &Chart, cx: &mut ev_gui::Context<Self>) {
        if let Some(i) = chart
            .spans
            .iter()
            .position(|s| Some(s.id) == self.panel.selected)
        {
            self.panel.zoom_into(chart, i);
            cx.notify();
        } else if let Some(id) = self
            .panel
            .selected
            .filter(|id| chart.markers.iter().any(|m| m.id == *id))
        {
            let (start, end) = chart.range();
            self.panel.zoom.push((
                ((id.start - 1000).max(start), (id.start + 1000).min(end)),
                "Process evidence".into(),
            ));
            self.panel.path.clear();
            cx.notify();
        }
    }

    fn panel_source(&mut self, cx: &mut ev_gui::Context<Self>) {
        let Some(id) = self.panel.selected else {
            return;
        };
        let Some(model) = self.flame_model() else {
            return;
        };
        let target = model
            .chart
            .markers
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| m.target)
            .or_else(|| {
                model
                    .chart
                    .spans
                    .iter()
                    .find(|s| s.id == id)
                    .and_then(|s| s.target)
            });
        if let Some(target) = target {
            self.jump(target, cx);
        } else if let Some(owner) = id.owner {
            self.jump(owner, cx);
        }
    }
}

pub fn render(
    panel: &Panel,
    model: &Rc<Model>,
    detail: Option<String>,
    view: &Entity<SessionView>,
    window: &Window,
) -> AnyElement {
    let painted = panel.gesture.as_ref().map_or(model, |brush| &brush.model);
    let body = surface(panel, painted, view);
    let details = detail
        .filter(|_| panel.gesture.is_none())
        .map(|text| details(panel, model, text, view, window));
    let frame_bounds = panel.frame.clone();
    let (resize, reset) = (view.clone(), view.clone());
    div()
        .relative()
        .flex()
        .flex_col()
        .min_w_0()
        .w_full()
        .when_some(panel.height, |d, height| d.h(px(height)))
        .max_h(relative(0.72))
        .flex_none()
        .min_h_0()
        .debug_selector(|| "flame-panel".into())
        .px_3()
        .pt_2()
        .pb_1()
        .child(
            canvas(move |b, _, _| frame_bounds.set(b), |_, (), _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
        )
        .child(
            div()
                .w_full()
                .flex_auto()
                .min_h_0()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1p5()
                .px_3()
                .pt_2()
                .rounded_lg()
                .bg(theme::panel())
                .child(header(panel, model, view))
                .child(body)
                .child(
                    div()
                        .id("flame-resize")
                        .debug_selector(|| "flame-resize".into())
                        .h(px(10.))
                        .flex_none()
                        .w_full()
                        .cursor_row_resize()
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(theme::hover()))
                        .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                            cx.stop_propagation();
                            if e.click_count == 2 {
                                reset.update(cx, |v, cx| {
                                    v.panel.height = None;
                                    v.panel.resizing = None;
                                    cx.notify();
                                });
                            } else {
                                resize.update(cx, |v, _| {
                                    v.panel.resizing = Some((
                                        f32::from(e.position.y),
                                        f32::from(v.panel.frame.get().size.height),
                                    ));
                                });
                            }
                        })
                        .on_drag(Resizing(view.downgrade()), |drag, _, _, cx| {
                            cx.new(|_| drag.clone())
                        })
                        .child(div().w(px(44.)).h(px(3.)).rounded_full().bg(theme::faint())),
                ),
        )
        .children(details)
        .into_any_element()
}

fn surface(panel: &Panel, model: &Rc<Model>, view: &Entity<SessionView>) -> AnyElement {
    let path = panel.graph_path(&model.graph);
    let height = content_height(panel, model);
    let surface = {
        let (model, bounds) = (model.clone(), panel.bounds.clone());
        let (graph, shown, hover, selected) = (
            panel.graph,
            panel
                .gesture
                .as_ref()
                .map_or_else(|| panel.window(&model.chart), |brush| brush.shown),
            panel.hover,
            panel.selected,
        );
        let preview = panel.gesture.as_ref().and_then(|b| b.preview);
        let (mv, click, wheel, leave) = (view.clone(), view.clone(), view.clone(), view.clone());
        div()
            .id("flame-surface")
            .debug_selector(|| "flame-surface".into())
            .w_full()
            .h(px(height))
            .when(panel.graph, Styled::cursor_pointer)
            .when(!panel.graph, Styled::cursor_crosshair)
            .on_mouse_move(move |e, _, cx| mv.update(cx, |v, cx| v.panel_hover(e.position, cx)))
            .on_hover(move |inside, _, cx| {
                if !inside {
                    leave.update(cx, |v, cx| {
                        if v.panel.hover.take().is_some() {
                            cx.notify();
                        }
                    });
                }
            })
            .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                cx.stop_propagation();
                click.update(cx, |v, cx| {
                    v.panel_brush(e.position, e.click_count == 2, cx);
                });
            })
            .on_scroll_wheel(move |e, _, cx| wheel.update(cx, |v, cx| v.panel_wheel(e, cx)))
            .child(
                canvas(
                    move |b, _, _| bounds.set(b),
                    move |b, (), window, cx| {
                        let _trace = crate::perf::span(c"flame paint");
                        if graph {
                            paint_graph(b, &model.graph, &path, hover, window, cx);
                        } else {
                            paint_chart(
                                b,
                                &model.chart,
                                shown,
                                selected.map(Hover::Span).or(hover),
                                window,
                                cx,
                            );
                            if let Some(range) = preview {
                                navigation::preview(b, shown, range, &model.chart, window, cx);
                            }
                        }
                    },
                )
                .size_full(),
            )
    };
    div()
        .id("flame-scroll")
        .debug_selector(|| "flame-scroll".into())
        .w_full()
        .h(px(height))
        .flex_auto()
        .min_h_0()
        .overflow_y_scroll()
        .child(surface)
        .into_any_element()
}

fn content_height(panel: &Panel, model: &Model) -> f32 {
    let rows = if panel.graph {
        cells(&model.graph, &panel.graph_path(&model.graph))
            .iter()
            .map(|c| c.row + 1)
            .max()
            .unwrap_or(1)
    } else {
        model.chart.rows.len().max(1)
    };
    #[allow(clippy::cast_precision_loss)]
    {
        (rows as f32 * ROW).max(ROW * 2.)
    }
}

fn details(
    panel: &Panel,
    model: &Model,
    detail: String,
    view: &Entity<SessionView>,
    window: &Window,
) -> AnyElement {
    let clear = view.clone();
    let zoom = view.clone();
    let source = view.clone();
    let selected = panel.selected;
    let can_source = selected.is_some_and(|id| {
        id.owner.is_some()
            || model
                .chart
                .spans
                .iter()
                .any(|s| s.id == id && s.target.is_some())
            || model
                .chart
                .markers
                .iter()
                .any(|m| m.id == id && m.target.is_some())
    });
    let popup = div()
        .debug_selector(|| "flame-popover".into())
        .w((window.viewport_size().width - px(24.))
            .max(px(0.))
            .min(px(480.)))
        .max_h((window.viewport_size().height - px(24.)).max(px(0.)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .occlude()
        .p_3()
        .rounded_lg()
        .bg(theme::raised())
        .border_1()
        .border_color(theme::border())
        .shadow_lg()
        .flex()
        .flex_col()
        .gap_2()
        .text_xs()
        .when(selected.is_some(), |d| {
            d.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .text_color(theme::muted())
                    .child("Selected operation")
                    .child(div().flex_1())
                    .child(
                        clickable("flame-zoom-selected")
                            .debug_selector(|| "flame-zoom-selected".into())
                            .text_color(theme::link())
                            .on_click(move |_, _, cx| {
                                zoom.update(cx, SessionView::panel_zoom_selected);
                            })
                            .child("Zoom"),
                    )
                    .when(can_source, |d| {
                        d.child(
                            clickable("flame-source")
                                .debug_selector(|| "flame-source".into())
                                .text_color(theme::link())
                                .on_click(move |_, _, cx| {
                                    source.update(cx, SessionView::panel_source);
                                })
                                .child(if selected.is_some_and(|id| id.owner.is_some()) {
                                    "Show parent call"
                                } else {
                                    "Show in transcript"
                                }),
                        )
                    })
                    .child(
                        clickable("flame-clear")
                            .on_click(move |_, _, cx| {
                                clear.update(cx, |v, cx| {
                                    v.panel.selected = None;
                                    v.panel.hover = None;
                                    cx.notify();
                                });
                            })
                            .child("Close"),
                    ),
            )
        })
        .child(
            div()
                .id("flame-detail")
                .debug_selector(|| "flame-detail".into())
                .max_h(px(160.))
                .overflow_y_scroll()
                .text_color(theme::text())
                .child(detail),
        );
    let bounds = panel.frame.get();
    deferred(
        anchored()
            .position(point(bounds.left() + px(24.), bounds.bottom() - px(4.)))
            .snap_to_window_with_margin(px(12.))
            .child(popup),
    )
    .into_any_element()
}

fn mode_option(
    panel: &Panel,
    view: &Entity<SessionView>,
    id: &'static str,
    label: &'static str,
    graph: bool,
) -> impl IntoElement {
    let active = panel.graph == graph;
    let view = view.clone();
    clickable(id)
        .debug_selector(move || id.into())
        .px_2()
        .rounded_md()
        .text_color(if active {
            theme::text()
        } else {
            theme::muted()
        })
        .when(active, |d| d.bg(theme::raised()))
        .on_click(move |_, _, cx| view.update(cx, |v, cx| v.panel_mode(graph, cx)))
        .tooltip(move |_, cx| {
            cx.new(|_| {
                crate::cards::Tip(if graph {
                    "Aggregate call time; parallel work adds. Select a time slice in Chart."
                } else {
                    "Drag to focus a time slice; double-click a span to zoom."
                })
            })
            .into()
        })
        .child(label)
}

fn navigation_controls(view: &Entity<SessionView>) -> Div {
    let back = view.clone();
    let all = view.clone();
    div()
        .flex()
        .flex_none()
        .gap_2()
        .child(
            clickable("flame-back")
                .debug_selector(|| "flame-back".into())
                .text_color(theme::link())
                .on_click(move |_, _, cx| {
                    back.update(cx, |v, cx| v.panel_back(false, cx));
                })
                .child("Back"),
        )
        .child(
            clickable("flame-all")
                .debug_selector(|| "flame-all".into())
                .text_color(theme::link())
                .on_click(move |_, _, cx| {
                    all.update(cx, |v, cx| v.panel_back(true, cx));
                })
                .child("Reset"),
        )
}

fn header(panel: &Panel, model: &Model, view: &Entity<SessionView>) -> Div {
    let details = view.clone();
    div()
        .flex_none()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .text_xs()
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme::muted())
                        .child(if model.pending > 0 {
                            format!("{} · loading history…", model.summary)
                        } else {
                            model.summary.clone()
                        }),
                )
                .when(panel.range().is_some() || !panel.path.is_empty(), |d| {
                    d.child(
                        div()
                            .min_w_0()
                            .max_w(relative(0.38))
                            .truncate()
                            .text_color(theme::muted())
                            .child(panel.range().map_or_else(
                                || {
                                    format!(
                                        "/ {}",
                                        short(&panel.path.last().expect("path").1, CRUMB_CHARS)
                                    )
                                },
                                |range| {
                                    let label = navigation::range_label(range);
                                    if panel.graph {
                                        format!("Filter: {label}")
                                    } else {
                                        label
                                    }
                                },
                            )),
                    )
                }),
        )
        .when(panel.range().is_some() || !panel.path.is_empty(), |d| {
            d.child(navigation_controls(view))
        })
        .child(
            clickable("flame-subagent-details")
                .flex_none()
                .debug_selector(|| "flame-subagent-details".into())
                .text_color(if panel.subagent_details {
                    theme::link()
                } else {
                    theme::muted()
                })
                .on_click(move |_, _, cx| {
                    details.update(cx, |v, cx| {
                        v.panel.subagent_details = !v.panel.subagent_details;
                        v.panel.hover = None;
                        cx.notify();
                    });
                })
                .child(if panel.subagent_details {
                    "Subagent details: on"
                } else {
                    "Subagent details: off"
                }),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .p(px(2.))
                .rounded_md()
                .bg(theme::hover())
                .child(mode_option(panel, view, "flame-chart", "Chart", false))
                .child(mode_option(panel, view, "flame-graph", "Graph", true)),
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
        Kind::Phase => theme::fade(theme::model(), 0.5),
        Kind::Process
        | Kind::Observation
        | Kind::ProcessStart
        | Kind::ProcessExit
        | Kind::ProcessStop
        | Kind::ProcessLost => theme::fade(theme::tool(), 0.2),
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
        let mut edge = outline(rect, Hsla::from(theme::muted()), ev_gui::BorderStyle::Solid);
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
        font: ev_gui::font(theme::SANS),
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
    if let Some(row) = chart.process_heading {
        #[allow(clippy::cast_precision_loss)]
        let rect = Bounds::new(
            b.origin + point(px(0.), px(row as f32 * ROW)),
            size(b.size.width, px(ROW)),
        );
        paint_label(rect, "Processes", theme::muted(), window, cx);
    }
    let selected_id = match hover {
        Some(Hover::Span(id) | Hover::Marker(id)) => Some(id),
        _ => None,
    };
    let related_ids = selected_id.map_or(&[][..], |id| chart.related_to(id));
    for (row, spans) in chart.rows.iter().enumerate() {
        let first = spans.partition_point(|&i| chart.spans[i].end < start);
        let mut run = Run::default();
        for &i in &spans[first..] {
            let span = &chart.spans[i];
            if span.start > end {
                break;
            }
            let (x0, x1) = (x(span.start).max(-2.), x(span.end).min(width + 2.));
            let hovered = hover == Some(Hover::Span(span.id));
            let related = selected_id != Some(span.id) && related_ids.contains(&span.id);
            // narrow spans that touch paint as runs of a few pixels, each
            // in the color of the kind that takes most of it, so a
            // zoomed-out chart paints a bounded number of quads a row
            // rather than one per span.
            if x1 - x0 < NARROW && !hovered && !related {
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
            if related || hovered {
                #[allow(clippy::cast_precision_loss)]
                let rect = Bounds::new(
                    b.origin + point(px(x0), px(row as f32 * ROW)),
                    size(px((x1 - x0 - 1.).max(1.)), px(ROW - 1.)),
                );
                window.paint_quad(outline(
                    rect,
                    Hsla::from(if hovered {
                        theme::accent()
                    } else {
                        theme::fade(theme::muted(), 0.5)
                    }),
                    ev_gui::BorderStyle::Solid,
                ));
            }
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
    paint_markers(b, chart, (start, end), hover, window);
}

fn paint_markers(
    b: Bounds<Pixels>,
    chart: &Chart,
    (start, end): (f64, f64),
    hover: Option<Hover>,
    window: &mut Window,
) {
    let scale = f64::from(b.size.width) / (end - start).max(1.);
    #[allow(clippy::cast_possible_truncation)] // pixels on a canvas
    let x = |v: f64| ((v - start) * scale) as f32;
    let selected_id = match hover {
        Some(Hover::Span(id) | Hover::Marker(id)) => Some(id),
        _ => None,
    };
    let related_ids = selected_id.map_or(&[][..], |id| chart.related_to(id));
    for marker in &chart.markers {
        if marker.at < start || marker.at > end {
            continue;
        }
        #[allow(clippy::cast_precision_loss)]
        let y = marker.row as f32 * ROW;
        let hovered = matches!(hover, Some(Hover::Marker(id) | Hover::Span(id)) if id == marker.id);
        let rect = Bounds::new(
            b.origin
                + point(
                    px(x(marker.at) - 2.),
                    px(y + if marker.id.kind == Kind::Observation {
                        5.
                    } else {
                        1.
                    }),
                ),
            size(
                px(if hovered { 6. } else { 4. }),
                px(if marker.id.kind == Kind::Observation {
                    ROW - 10.
                } else {
                    ROW - 3.
                }),
            ),
        );
        window.paint_quad(fill(
            rect,
            if marker.failed {
                theme::danger()
            } else {
                theme::muted()
            },
        ));
        if related_ids.contains(&marker.id) || hovered {
            window.paint_quad(outline(
                rect,
                Hsla::from(if hovered {
                    theme::accent()
                } else {
                    theme::fade(theme::muted(), 0.5)
                }),
                ev_gui::BorderStyle::Solid,
            ));
        }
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
    quad.corner_radii = ev_gui::Corners {
        top_right: px(3.),
        bottom_right: px(3.),
        ..ev_gui::Corners::default()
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
    // folded between-turn gaps show only their duration; details explain the gap.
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
struct Tile<'a> {
    row: usize,
    start: f64,
    end: f64,
    frame: &'a Frame,
}

impl Tile<'_> {
    /// The line under the graph while the pointer is over the tile.
    fn detail(&self, root: &Frame) -> String {
        #[allow(clippy::cast_precision_loss)]
        let share = self.frame.ms as f64 * 100. / root.ms.max(1) as f64;
        format!(
            "{} · {} aggregate calls · {} inclusive · {share:.0}% of shown work",
            self.frame.label,
            theme::duration(self.frame.ms),
            theme::duration(self.frame.inclusive_ms)
        )
    }
}

/// Lays the graph out from the frame at `path`: the frames above it full
/// width, then everything under it by its share of its time.
fn cells<'a>(root: &'a Frame, path: &[usize]) -> Vec<Tile<'a>> {
    let mut out = Vec::new();
    let mut frame = root;
    for depth in 0..=path.len() {
        out.push(cell(frame, depth, (0., 1.)));
        if let Some(next) = path.get(depth).and_then(|&i| frame.children.get(i)) {
            frame = next;
        } else {
            break;
        }
    }
    lay(frame, out.len() - 1, (0., 1.), &mut out);
    out
}

fn cell(frame: &Frame, row: usize, (start, end): (f64, f64)) -> Tile<'_> {
    Tile {
        row,
        start,
        end,
        frame,
    }
}

fn lay<'a>(frame: &'a Frame, row: usize, (start, end): (f64, f64), out: &mut Vec<Tile<'a>>) {
    let mut at = start;
    #[allow(clippy::cast_precision_loss)]
    let per_ms = (end - start) / frame.ms.max(1) as f64;
    for child in &frame.children {
        #[allow(clippy::cast_precision_loss)]
        let to = at + child.ms as f64 * per_ms;
        out.push(cell(child, row + 1, (at, to)));
        if to - at > 1e-4 {
            lay(child, row + 1, (at, to), out);
        }
        at = to;
    }
}

/// The frames from under the root down to the tile at `index`. Tiles lie
/// in walk order: a tile's parent is the nearest one before it a row up.
fn trail<'a>(tiles: &[Tile<'a>], index: usize) -> Vec<&'a Frame> {
    let mut row = tiles[index].row;
    let mut frames = Vec::with_capacity(row);
    for tile in tiles[..=index].iter().rev() {
        if row > 0 && tile.row == row {
            frames.push(tile.frame);
            row -= 1;
        }
    }
    frames.reverse();
    frames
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
        let Frame { kind, label, .. } = c.frame;
        paint_span(b, c.row, (x0, x1), *kind, label, hovered, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[ev_gui::test]
    fn resizing_active_brush_cancels_preview_without_committing_history(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let (tx, rx) = async_channel::unbounded();
        for line in include_str!("../../ev-protocol/tests/fixtures/timeline-study.jsonl").lines() {
            tx.try_send(crate::feed::Followed::Signal(ev_client::Signal::Event(
                Box::new(serde_json::from_str(line).unwrap()),
            )))
            .unwrap();
        }
        let (view, cx) = cx.add_window_view(|_, cx| {
            cx.set_global(crate::layout::Panes::default());
            SessionView::with_feed(
                "synthetic".into(),
                "timeline".into(),
                crate::bench_client(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        cx.run_until_parked();
        cx.simulate_resize(size(px(1120.), px(620.)));
        view.update(cx, SessionView::show_timeline);
        cx.redraw();
        let b = cx.debug_bounds("flame-surface").unwrap();
        let from = b.origin + point(b.size.width * 0.1, px(9.));
        let to = b.origin + point(b.size.width * 0.4, px(9.));
        cx.simulate_mouse_down(from, MouseButton::Left, ev_gui::Modifiers::default());
        cx.simulate_mouse_move(to, MouseButton::Left, ev_gui::Modifiers::default());
        cx.simulate_mouse_up(to, MouseButton::Left, ev_gui::Modifiers::default());
        cx.redraw();
        let history = view.read_with(cx, |v, _| v.panel.zoom.clone());
        assert_eq!(history.len(), 1);
        let b = cx.debug_bounds("flame-surface").unwrap();
        let from = b.origin + point(b.size.width * 0.2, px(9.));
        let to = b.origin + point(b.size.width * 0.8, px(9.));
        cx.simulate_mouse_down(from, MouseButton::Left, ev_gui::Modifiers::default());
        cx.simulate_mouse_move(to, MouseButton::Left, ev_gui::Modifiers::default());
        cx.redraw();
        view.read_with(cx, |v, _| {
            assert!(v.panel.gesture.as_ref().unwrap().preview.is_some());
        });
        cx.simulate_resize(size(px(580.), px(620.)));
        cx.redraw();
        let at = cx.debug_bounds("flame-scroll").unwrap().center();
        cx.simulate_mouse_move(at, MouseButton::Left, ev_gui::Modifiers::default());
        cx.simulate_mouse_up(at, MouseButton::Left, ev_gui::Modifiers::default());
        cx.redraw();
        view.read_with(cx, |v, _| {
            assert!(v.panel.gesture.is_none());
            assert_eq!(v.panel.zoom, history);
        });
    }

    fn frame(label: &str, ms: i64, children: Vec<Frame>) -> Frame {
        Frame {
            label: label.into(),
            kind: Kind::Tool,
            ms,
            inclusive_ms: ms,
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
        let b = all.iter().find(|c| c.frame.label == "b").unwrap();
        assert_eq!(b.row, 1);
        assert!((b.start - 0.6).abs() < 1e-9 && (b.end - 1.).abs() < 1e-9);

        let zoomed = cells(&root, &[0]);
        let labels: Vec<_> = zoomed
            .iter()
            .map(|c| (c.frame.label.as_str(), c.row, c.start, c.end))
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
        assert!(zoomed[1].detail(&root).contains("60% of shown work"));
        let labels = |index| -> Vec<_> {
            let frames = trail(&zoomed, index);
            frames.iter().map(|f| f.label.clone()).collect()
        };
        assert_eq!(labels(0), Vec::<String>::new());
        assert_eq!(labels(3), ["a", "y"]);
    }

    #[test]
    fn panning_stays_on_the_axis() {
        let events: Vec<ev_protocol::Event> =
            include_str!("../../ev-protocol/tests/fixtures/timeline-study.jsonl")
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
        let t = ev_protocol::Transcript::from_events(&events);
        let chart = crate::flame::build(
            &t,
            &crate::flame::Children::new(),
            events.last().unwrap().time,
        )
        .chart;
        let mut panel = Panel::default();
        assert!(!panel.pan(&chart, 10., 100.), "nothing pans unzoomed");
        let base = chart.range().0;
        panel.zoom.push(((base + 100, base + 200), "x".into()));
        assert!(panel.pan(&chart, 50., 100.));
        assert_eq!(panel.window(&chart), (150., 250.));
        panel.pan(&chart, -10_000., 100.);
        assert_eq!(panel.window(&chart), (0., 100.));
    }
}
