//! The Timeline view's page: a header (the range on screen, Back and
//! Reset, "Subagent details", Chart and Graph), the time axis, the chart
//! across the view's whole content width, and a detail strip for the
//! picked operation. The chart, the axis row and the range text are
//! reserved nodes the view paints (`timeline::paint`); the rest is chrome.
//!
//! In the chart: a click picks a span, a double-click zooms to it, a drag
//! focuses a slice. The wheel scrolls the rows; a horizontal scroll or
//! Shift with the wheel pans a zoomed slice; Cmd with the wheel or a pinch
//! zooms about the pointer. Keys, where the chart has the keyboard: the
//! arrows move the pick (left and right in its row, up and down to the
//! nearest span of the next row), Return zooms to it, Esc goes back one
//! zoom, then to the conversation.

use ev_draw::color::Paint;
use ev_host::{Event, Key, KeyState, Modifiers, PointerKind, ScrollUnit};
use ev_live::RowId;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Truncate, Ui};

use super::controls::{Button, Kind, button};
use super::page_shell::typed;
use crate::icons::Mark;
use crate::theme::{Styles, Type, height, radius, role, space};
use crate::timeline::{DRAG, EDGE, Mode, TimelineView};

/// A content width below this puts the header's controls on a row of
/// their own, under the range.
pub const NARROW: f32 = 720.0;
/// One notch of a wheel zooms by this much.
const NOTCH: f64 = 1.25;

/// What the reader did in the page this frame.
#[derive(Default)]
pub struct Out {
    /// Show this row of the owner's feed ("Show in transcript").
    pub jump: Option<RowId>,
    /// Go back to the conversation (Esc with no zoom).
    pub leave: bool,
    /// The first mark the page declared and the node that clips them.
    pub marks: Option<(usize, Id)>,
}

/// Declares the page of `view`, `width` wide; `grab` gives the chart the
/// keyboard.
pub fn show(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    view: &mut TimelineView,
    width: f32,
    grab: bool,
    now: i64,
) -> Out {
    let mut out = Out {
        marks: Some((marks.len(), ui.scoped(Id::new("timeline-page")))),
        ..Out::default()
    };
    let page = Style::column().size(Sizing::GROW, Sizing::GROW);
    ui.container(Id::new("timeline-page"), &page, |ui| {
        ui.spacer(Sizing::GROW, Sizing::Fixed(space::S16));
        header(ui, styles, marks, view, width < NARROW);
        ui.spacer(Sizing::GROW, Sizing::Fixed(space::S8));
        let snap = view.snapshot().clone();
        view.sync_breakdown(now);
        if view.mode == Mode::Graph {
            breakdown(ui, styles, view, &mut out);
        } else if snap.ready && snap.spans == 0 {
            calm(ui, styles, "No operations yet");
        } else {
            let lane = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(height::INLINE))
                .padding(Edges::xy(EDGE, 0.0));
            ui.container(Id::new("timeline-axis-row"), &lane, |ui| {
                view.axis_row = Some(ui.scoped(Id::new("timeline-axis")));
                ui.reserve(
                    Id::new("timeline-axis"),
                    Role::None,
                    Sizing::GROW,
                    Sizing::GROW,
                );
            });
            let body = Style::row()
                .size(Sizing::GROW, Sizing::GROW)
                .padding(Edges::xy(EDGE, 0.0));
            ui.container(Id::new("timeline-body"), &body, |ui| {
                chart(ui, view, grab, &mut out);
            });
        }
        if view.mode == Mode::Chart {
            strip(ui, styles, marks, view, &mut out);
        }
    });
    out
}

/// One quiet line where the chart would be.
fn calm(ui: &mut Ui, styles: &Styles, words: &str) {
    let column = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .align(Align::Center, Align::Center);
    ui.container(Id::new("timeline-calm"), &column, |ui| {
        ui.label(
            Id::new("timeline-calm-words"),
            words,
            &typed(styles, Type::UI, role::TEXT_3),
            false,
        );
    });
}

/// The range on screen, then Back, Reset, "Subagent details" and the two
/// modes; a narrow page puts the controls on a row of their own.
fn header(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    view: &mut TimelineView,
    narrow: bool,
) {
    let row = |left: f32| {
        Style::row()
            .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
            .padding(Edges {
                left,
                right: EDGE,
                top: 0.0,
                bottom: 0.0,
            })
            .gap(space::S8)
            .align(Align::Start, Align::Center)
    };
    let range = |ui: &mut Ui, view: &mut TimelineView| {
        if view.mode == Mode::Graph {
            ui.label(
                Id::new("scope"),
                if view.zoomed() {
                    "Chart selection"
                } else {
                    "Whole session"
                },
                &typed(styles, Type::UI, role::TEXT_2),
                false,
            );
        }
        view.range_text = Some(ui.scoped(Id::new("timeline-range")));
        ui.reserve(
            Id::new("timeline-range"),
            Role::None,
            Sizing::grow_between(0.0, f32::INFINITY),
            Sizing::Fixed(height::CONTROL),
        );
    };
    if narrow {
        // the range and the modes, then the rest on a row of their own,
        // the first control's words on the text edge
        ui.container(Id::new("timeline-head"), &row(EDGE), |ui| {
            range(ui, view);
            segments(ui, styles, view);
        });
        ui.spacer(Sizing::GROW, Sizing::Fixed(space::S4));
        ui.container(
            Id::new("timeline-controls"),
            &row(EDGE - space::S12),
            |ui| controls(ui, styles, marks, view),
        );
    } else {
        ui.container(Id::new("timeline-head"), &row(EDGE), |ui| {
            range(ui, view);
            controls(ui, styles, marks, view);
            segments(ui, styles, view);
        });
    }
}

fn controls(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, view: &mut TimelineView) {
    let zoomed = view.zoomed();
    if button(
        ui,
        styles,
        Some(&mut *marks),
        Id::new("back"),
        Button::new(Kind::Ghost, "Back").enabled(zoomed),
    ) {
        view.back();
    }
    if button(
        ui,
        styles,
        Some(&mut *marks),
        Id::new("reset"),
        Button::new(Kind::Ghost, "Reset").enabled(zoomed),
    ) {
        view.reset();
    }
    if view.mode == Mode::Graph {
        return;
    }
    let details = view.details;
    let words = if details {
        "Subagent details: on"
    } else {
        "Subagent details: off"
    };
    if button(
        ui,
        styles,
        Some(&mut *marks),
        Id::new("subagent-details"),
        Button::new(Kind::Ghost, words).on(details),
    ) {
        view.set_details(!details);
    }
}

/// Chart and Graph as a two-segment control.
fn segments(ui: &mut Ui, styles: &Styles, view: &mut TimelineView) {
    let group = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::CONTROL))
        .gap(space::S2)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("chart-graph"), &group, |ui| {
        for (mode, label) in [(Mode::Chart, "Chart"), (Mode::Graph, "Breakdown")] {
            let on = view.mode == mode;
            let node = ui.scoped(Id::new(label));
            let hovered = ui.hovered() == Some(node);
            let mut look = Style::row()
                .size(Sizing::FIT, Sizing::Fixed(height::CONTROL))
                .padding(Edges::xy(space::S12, 0.0))
                .radius(radius::CONTROL)
                .align(Align::Center, Align::Center);
            if on {
                look = look.fill(Paint::indexed(role::FILL_2));
            } else if hovered {
                look = look.fill(Paint::indexed(role::FILL_1));
            }
            let text = typed(styles, Type::UI, if on { role::TEXT } else { role::TEXT_2 });
            let clicked = ui
                .control(Id::new(label), Role::Button, label, &look, |ui, _| {
                    ui.label(Id::new("l"), label, &text, false);
                })
                .clicked();
            if clicked {
                view.mode = mode;
                view.clear_brush();
            }
        }
    });
}

/// The chart's node and what the pointer, the wheel and the keys did to
/// it.
fn chart(ui: &mut Ui, view: &mut TimelineView, grab: bool, out: &mut Out) {
    let id = Id::new("timeline-chart");
    if grab {
        ui.focus(id);
    }
    let node = ui.scoped(id);
    view.chart = Some(node);
    let response = ui.reserve(id, Role::List, Sizing::GROW, Sizing::GROW);
    let Some(rect) = response.rect() else {
        return;
    };
    let keys = events(ui, view, node, rect);
    if keys.step != 0
        && let Some(at) = view.step(keys.step.signum())
    {
        view.pick(Some(at));
        view.reveal();
    }
    if keys.climb != 0
        && let Some(at) = view.climb(keys.climb.signum())
    {
        view.pick(Some(at));
        view.reveal();
    }
    if keys.zoom
        && let Some(at) = view.selected
    {
        view.zoom_span(at);
    }
    if keys.escape {
        if view.zoomed() {
            view.back();
        } else {
            out.leave = true;
        }
    }
    // Return on the focused chart is a click with no pointer: it zooms
    // to the picked span
    if response.clicked && !keys.released {
        if let Some(at) = view.selected {
            view.zoom_span(at);
        }
        return;
    }
    pointer(ui, view, &response, rect);
}

/// The keys the chart took this frame.
#[derive(Default)]
struct Keys {
    step: isize,
    climb: isize,
    zoom: bool,
    escape: bool,
    /// A button went up on the chart: a click this frame is the
    /// pointer's, not Return's.
    released: bool,
}

/// Applies the wheel and the pinch on the chart, and collects its keys.
fn events(ui: &mut Ui, view: &mut TimelineView, node: Id, rect: ev_draw::geom::Rect) -> Keys {
    let fraction = |x: f32| f64::from((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
    let width = f64::from(rect.w.max(1.0));
    let mut keys = Keys::default();
    for e in ui.events().filter(|e| e.target == Some(node)) {
        // the toolkit marks the primary release consumed: it is the click
        if e.consumed() && !matches!(&e.event, Event::Pointer(_)) {
            continue;
        }
        match &e.event {
            Event::Scroll(s) => {
                let unit = if s.unit == ScrollUnit::Lines {
                    crate::timeline::PITCH
                } else {
                    1.0
                };
                let (dx, dy) = (s.delta.0 * unit, s.delta.1 * unit);
                if s.modifiers.contains(Modifiers::META) {
                    // a notch of a wheel is a line; a trackpad's 40 points
                    let notches = if s.unit == ScrollUnit::Lines {
                        s.delta.1
                    } else {
                        s.delta.1 / 40.0
                    };
                    view.zoom_about(NOTCH.powf(f64::from(notches)), fraction(s.position.0));
                } else if s.modifiers.contains(Modifiers::SHIFT) && dx == 0.0 {
                    view.pan(-f64::from(dy) / width);
                } else if dx.abs() > dy.abs() {
                    view.pan(-f64::from(dx) / width);
                } else {
                    view.scroll_by(-dy);
                }
                e.consume();
            }
            Event::Magnify(m) => {
                view.zoom_about(f64::from(1.0 + m.amount), fraction(m.position.0));
                e.consume();
            }
            Event::Pointer(p) if p.kind == PointerKind::Up => keys.released = true,
            Event::Key(k) if k.state == KeyState::Down && k.modifiers == Modifiers::NONE => {
                match k.key {
                    Key::Left => keys.step -= 1,
                    Key::Right => keys.step += 1,
                    Key::Up => keys.climb -= 1,
                    Key::Down => keys.climb += 1,
                    Key::Enter => keys.zoom = true,
                    Key::Escape => keys.escape = true,
                    _ => continue,
                }
                e.consume();
            }
            _ => {}
        }
    }
    keys
}

/// A drag focuses a slice; a press that did not move is a click, which
/// picks the span under it, and a double-click zooms to it.
fn pointer(
    ui: &mut Ui,
    view: &mut TimelineView,
    response: &ev_ui::Response,
    rect: ev_draw::geom::Rect,
) {
    if let Some(drag) = response.drag {
        view.drag(
            drag.start.x,
            drag.current.x,
            rect.x,
            rect.w,
            (drag.current.x - drag.start.x).abs() >= DRAG,
            drag.ended,
        );
    }
    if (response.clicked || response.double_clicked) && view.brush.is_none_or(|b| !b.moved) {
        view.clear_brush();
        if let Some(p) = ui.input().pointer {
            let at = view.hit(p.x - rect.x, p.y - rect.y, rect.w);
            view.pick(at);
            if response.double_clicked
                && let Some(at) = at
            {
                view.zoom_span(at);
            }
        }
    }
}

const PAGE: usize = 8;

fn breakdown(ui: &mut Ui, styles: &Styles, view: &mut TimelineView, out: &mut Out) {
    use crate::timeline::write_duration;
    let controls = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    let body = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .padding(Edges::xy(EDGE, space::S8))
        .gap(space::S8);
    let mut enter = None;
    let mut page = None;
    let scope = view.breakdown_scope();
    let nav = &mut view.breakdown;
    let mut up = false;
    let mut refresh = false;
    ui.container(Id::new("breakdown"), &body, |ui| {
        ui.container(Id::new("breakdown-actions"), &controls, |ui| {
            up = button(
                ui,
                styles,
                None,
                Id::new("up"),
                Button::new(Kind::Ghost, "Up one level").enabled(!nav.at_root()),
            );
            refresh = button(
                ui,
                styles,
                None,
                Id::new("refresh"),
                Button::new(Kind::Ghost, "Refresh time"),
            );
            if let Some(target) = nav
                .answer()
                .and_then(|root| nav.level(root))
                .and_then(|row| row.turn.as_ref()?.target)
                && button(
                    ui,
                    styles,
                    None,
                    Id::new("jump-turn"),
                    Button::new(Kind::Ghost, "Show in transcript"),
                )
            {
                out.jump = Some(target);
            }
        });
        let Some(level) = nav.answer().and_then(|root| nav.level(root)) else {
            calm(ui, styles, "Preparing timing breakdown…");
            return;
        };
        let words = typed(styles, Type::UI, role::TEXT_2);
        if let Some((start, end)) = scope {
            let mut scope = String::from("Selected range · ");
            crate::timeline::write_boundary(&mut scope, start);
            scope.push_str(" → ");
            crate::timeline::write_boundary(&mut scope, end);
            ui.label(Id::new("breakdown-bounds"), &scope, &words, false);
        }
        ui.label_truncating(
            Id::new("breakdown-title"),
            if nav.at_root() {
                "Turns ranked by activity time"
            } else {
                &level.key.label
            },
            &typed(styles, Type::UI.weight(600), role::TEXT),
            Truncate::End,
        );
        let mut summary = String::with_capacity(100);
        if let Some(turn) = &level.turn {
            let window = turn.end.saturating_sub(turn.start);
            write_duration(&mut summary, window);
            summary.push_str(" turn window · ");
            write_duration(&mut summary, turn.covered_ms);
            summary.push_str(" covered · ");
            write_duration(&mut summary, window.saturating_sub(turn.covered_ms));
            summary.push_str(" unattributed");
        } else if !nav.at_root() {
            write_duration(&mut summary, level.inclusive_ms);
            summary.push_str(" summed elapsed");
        } else {
            summary.push_str("Overlap adds to activity time. Coverage counts each moment once.");
        }
        ui.label(Id::new("breakdown-summary"), &summary, &words, true);
        let count = level.children.len();
        if count == 0 {
            calm(
                ui,
                styles,
                if nav.at_root() {
                    "No turns in this range"
                } else {
                    "No finer timing recorded"
                },
            );
            return;
        }
        let current = nav.page.min((count - 1) / PAGE);
        let from = current * PAGE;
        let end = (from + PAGE).min(count);
        let duration = |frame: &ev_live::timeline::graph::GraphFrame| {
            frame
                .turn
                .as_ref()
                .map_or(frame.inclusive_ms, |turn| turn.activity_ms)
        };
        let max = duration(&level.children[0]).max(1);
        let scroll = Style::column()
            .size(Sizing::GROW, Sizing::GROW)
            .gap(space::S4);
        ui.scroll(nav.list_id().with(from as u64), &scroll, |ui| {
            for (offset, row) in level.children[from..end].iter().enumerate() {
                let index = from + offset;
                let id = crate::timeline::breakdown::row_id(
                    &row.key,
                    row.turn.as_ref().map(|t| t.entry),
                );
                let fill = if ui.hovered() == Some(ui.scoped(id)) {
                    role::FILL_2
                } else {
                    role::FILL_1
                };
                let style = Style::row()
                    .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
                    .align(Align::Start, Align::Center)
                    .gap(space::S8)
                    .padding(Edges::xy(space::S8, 0.0))
                    .radius(radius::CONTROL)
                    .fill(Paint::indexed(fill));
                let mut time = String::new();
                write_duration(&mut time, duration(row));
                let label = row.key.label.as_ref();
                let content = |ui: &mut Ui| {
                    let left =
                        Style::column().size(Sizing::grow_between(0.0, f32::INFINITY), Sizing::FIT);
                    ui.container(Id::new("name"), &left, |ui| {
                        ui.label_truncating(
                            Id::new("text"),
                            label,
                            &typed(styles, Type::UI, role::TEXT),
                            Truncate::End,
                        );
                    });
                    #[allow(clippy::cast_precision_loss)] // ratio for a 72-point visual scale
                    let width = 72.0 * (duration(row) as f64 / max as f64) as f32;
                    ui.container(
                        Id::new("meter"),
                        &Style::row()
                            .size(Sizing::Fixed(72.0), Sizing::Fixed(4.0))
                            .fill(Paint::indexed(role::FILL_2)),
                        |ui| {
                            let ink = row
                                .key
                                .kind
                                .map_or(Paint::indexed(role::TEXT_2), crate::timeline::paint::fill);
                            ui.container(
                                Id::new("amount"),
                                &Style::row()
                                    .size(Sizing::Fixed(width), Sizing::GROW)
                                    .fill(ink),
                                |_| {},
                            );
                        },
                    );
                    ui.label(Id::new("time"), &time, &words, false);
                    ui.label(
                        Id::new("more"),
                        if row.turn.is_some() || !row.children.is_empty() {
                            "›"
                        } else {
                            " "
                        },
                        &words,
                        false,
                    );
                };
                if row.turn.is_some() || !row.children.is_empty() {
                    if ui
                        .control(id, Role::Button, label, &style, |ui, _| content(ui))
                        .clicked()
                    {
                        enter = Some(index);
                    }
                } else {
                    ui.container(id, &style, content);
                }
            }
        });
        ui.container(Id::new("breakdown-pages"), &controls, |ui| {
            if button(
                ui,
                styles,
                None,
                Id::new("previous"),
                Button::new(Kind::Ghost, "Previous").enabled(current > 0),
            ) {
                page = Some(current.saturating_sub(1));
            }
            ui.label(
                Id::new("page"),
                &format!("{}–{} of {count}", from + 1, end),
                &words,
                false,
            );
            if button(
                ui,
                styles,
                None,
                Id::new("next"),
                Button::new(Kind::Ghost, "Next").enabled(end < count),
            ) {
                page = Some(current + 1);
            }
        });
    });
    if up {
        nav.up();
    }
    if refresh {
        nav.refresh();
    }
    if let Some(page) = page {
        nav.page = page;
    }
    if let Some(index) = enter {
        nav.enter(index);
    }
    if up || refresh || page.is_some() || enter.is_some() {
        ui.request_frame();
    }
}

/// The picked operation: its label, duration and start, Zoom and "Show in
/// transcript"; an empty strip of the same height when none is picked.
fn strip(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    view: &mut TimelineView,
    out: &mut Out,
) {
    let line = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(1.0))
        .fill(Paint::indexed(role::LINE));
    ui.container(Id::new("timeline-strip-line"), &line, |_| {});
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::SESSION_ROW))
        .padding(Edges::xy(EDGE, 0.0))
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    let target = view.picked().and_then(|s| s.target);
    let picked = view.selected;
    ui.container(Id::new("timeline-strip"), &row, |ui| {
        let Some((label, meta)) = view.detail() else {
            return;
        };
        // the label over its duration and start: both keep their room in
        // a narrow window
        let words = Style::column()
            .size(Sizing::grow_between(0.0, f32::INFINITY), Sizing::FIT)
            .align(Align::Center, Align::Start);
        ui.container(Id::new("timeline-picked"), &words, |ui| {
            ui.label_truncating(
                Id::new("label"),
                label,
                &typed(styles, Type::UI, role::TEXT),
                Truncate::End,
            );
            ui.label_truncating(
                Id::new("meta"),
                meta,
                &typed(styles, Type::LABEL, role::TEXT_2),
                Truncate::End,
            );
        });
        if button(
            ui,
            styles,
            Some(&mut *marks),
            Id::new("zoom"),
            Button::new(Kind::Ghost, "Zoom"),
        ) && let Some(at) = picked
        {
            view.zoom_span(at);
        }
        if button(
            ui,
            styles,
            Some(&mut *marks),
            Id::new("show-in-transcript"),
            Button::new(Kind::Ghost, "Show in transcript").enabled(target.is_some()),
        ) {
            out.jump = target;
        }
    });
}
