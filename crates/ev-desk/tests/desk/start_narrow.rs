//! Home's control row in a narrow window (pose `204-home-controls-narrow`):
//! the row wraps before anything is cut or pushed past the box's edge.
//! With room for the pickers and Start, the line goes under them; with
//! less, the line and Start share the row under the pickers; at the
//! narrowest each takes a row of its own, each picker too, and Start
//! sits at the right.

use crate::common;

use common::Rig;
use ev_draw::geom::Rect;
use ev_ui::Role;

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.51
}

fn rect(rig: &Rig, label: &str) -> Rect {
    let geometry = rig.script.handler().geometry();
    geometry
        .iter()
        .find(|n| n.label() == label)
        .map_or_else(|| panic!("no {label:?}"), |n| n.rect())
}

/// Home's box: the widest text field right of the sidebar.
fn message_box(rig: &Rig) -> Rect {
    let geometry = rig.script.handler().geometry();
    geometry
        .iter()
        .filter(|n| n.role() == Role::TextField && n.rect().x > 300.0)
        .map(|n| n.rect())
        .max_by(|a, b| a.w.total_cmp(&b.w))
        .expect("Home's box")
}

fn home(width: f32) -> Rig {
    let mut rig = Rig::new(common::calm(), 1);
    rig.ready();
    rig.resize(width, Rig::window_size().1);
    rig.cmd('n', ev_host::code::N);
    // the server defaults can arrive after Home opens. measure the row
    // once the frame has the picker labels whose widths it uses.
    rig.settle_frame("Home's default pickers", |rig| {
        PICKERS.iter().all(|label| rig.rect_of(label).is_some())
    });
    rig.nudge();
    rig.nudge();
    rig
}

const PICKERS: [&str; 3] = ["synthetic", "medium", "Permissions: ask"];

/// The right edge of the card's inside: the box pads its field by 4.
fn edge(rig: &Rig) -> f32 {
    let b = message_box(rig);
    b.x + b.w + 4.0
}

/// In the card the line is above the field, and the pickers and Start
/// under it, all within the card's edges.
fn nothing_past_the_edge(rig: &Rig, width: f32) {
    let edge = edge(rig);
    let field = message_box(rig);
    for label in PICKERS.iter().chain(&["Start"]) {
        let r = rect(rig, label);
        assert!(
            r.y >= field.y + field.h,
            "{label} above the field at {width}"
        );
        assert!(
            r.x + r.w <= edge + 0.5,
            "{label} ends at {} past {edge} at {width}",
            r.x + r.w
        );
    }
    let line = rect(rig, "Change machine");
    assert!(
        line.y + line.h <= field.y,
        "the line above the field at {width}"
    );
    assert!(
        near(rect(rig, "Start").x + rect(rig, "Start").w, edge),
        "Start at the right"
    );
}

#[test]
fn with_less_room_the_hint_gives_way_and_the_controls_keep_a_row() {
    let rig = home(820.0);
    nothing_past_the_edge(&rig, 820.0);
    let (picker, start, line) = (
        rect(&rig, "synthetic"),
        rect(&rig, "Start"),
        rect(&rig, "Change machine"),
    );
    for label in PICKERS {
        assert!(
            near(rect(&rig, label).y, picker.y),
            "{label} on the pickers' row"
        );
    }
    // with less room the hint goes first; the controls keep one row
    let middle = |r: Rect| r.y + r.h / 2.0;
    assert!(
        near(middle(start), middle(picker)),
        "Start beside the pickers"
    );
    assert!(
        rig.rect_of("@ adds a repository, pull request or ticket")
            .is_none(),
        "the hint gave way"
    );
    // the chips are the card's top row, over the box
    assert!(
        line.y + line.h <= message_box(&rig).y,
        "the line over the box"
    );
}

#[test]
fn at_the_narrowest_each_control_takes_a_row_and_start_sits_at_the_right() {
    // the pickers still fit side by side, Start under them
    let rig = home(760.0);
    nothing_past_the_edge(&rig, 760.0);
    let (picker, line, start) = (
        rect(&rig, "synthetic"),
        rect(&rig, "Change machine"),
        rect(&rig, "Start"),
    );
    for label in PICKERS {
        assert!(
            near(rect(&rig, label).y, picker.y),
            "{label} on the pickers' row"
        );
    }
    assert!(
        line.y + line.h <= message_box(&rig).y,
        "the line over the box"
    );
    assert!(start.y >= picker.y + picker.h, "Start under the pickers");
    // they do not: each picker on a row of its own
    let rig = home(640.0);
    nothing_past_the_edge(&rig, 640.0);
    let mut below = 0.0;
    for label in PICKERS {
        let r = rect(&rig, label);
        assert!(r.y >= below, "{label} at {} is under the one before", r.y);
        below = r.y + r.h;
    }
    let start = rect(&rig, "Start");
    let machine = rect(&rig, "Change machine");
    assert!(
        machine.y + machine.h <= message_box(&rig).y,
        "the line over the box"
    );
    assert!(start.y >= below, "Start last");
}
