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
use ev_draw::text::TextStyle;
use ev_host::{Event, Key, KeyState, Modifiers, PointerKind, ScrollUnit};
use ev_live::RowId;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Truncate, Ui};

use super::controls::{Button, Kind, button};
use crate::icons::Mark;
use crate::theme::{Styles, Type, height, radius, role, space};
use crate::timeline::{Brush, DRAG, EDGE, Mode, TimelineView};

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

fn style(kind: Type, slot: u8, styles: &Styles) -> TextStyle {
    TextStyle {
        font: styles.fonts.regular,
        size: kind.size,
        line_height: kind.line,
        paint: Paint::indexed(slot),
        ..styles.row_title
    }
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
        if view.mode == Mode::Graph {
            calm(ui, styles, "The graph is not built yet");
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
        strip(ui, styles, marks, view, &mut out);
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
            &style(Type::UI, role::TEXT_3, styles),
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
        for (mode, label) in [(Mode::Chart, "Chart"), (Mode::Graph, "Graph")] {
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
            let text = style(Type::UI, if on { role::TEXT } else { role::TEXT_2 }, styles);
            let clicked = ui
                .control(Id::new(label), Role::Button, label, &look, |ui, _| {
                    ui.label(Id::new("l"), label, &text, false);
                })
                .clicked();
            if clicked {
                view.mode = mode;
                view.brush = None;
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
    let (from, to) = view.window();
    let per_point = (to - from) / f64::from(rect.w.max(1.0));
    let axis_at = |x: f32| from + f64::from(x - rect.x) * per_point;
    match response.drag {
        Some(drag) if !drag.ended => {
            let moved = (drag.current.x - drag.start.x).abs() >= DRAG;
            let brush = view.brush.get_or_insert(Brush {
                anchor: axis_at(drag.start.x),
                current: axis_at(drag.current.x),
                moved: false,
            });
            brush.current = axis_at(drag.current.x);
            brush.moved |= moved;
        }
        Some(drag) => {
            if let Some(b) = view.brush.take().filter(|b| b.moved) {
                view.zoom_to(b.anchor, axis_at(drag.current.x));
            }
        }
        None => {}
    }
    if (response.clicked || response.double_clicked) && view.brush.is_none_or(|b| !b.moved) {
        view.brush = None;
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
                &style(Type::UI, role::TEXT, styles),
                Truncate::End,
            );
            ui.label_truncating(
                Id::new("meta"),
                meta,
                &style(Type::LABEL, role::TEXT_2, styles),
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
