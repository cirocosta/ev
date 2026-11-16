//! Row removal and viewport growth keep the chart inside its content.

use crate::common::Rig;
use crate::timeline_view::{CHILD, fixture, laid_out};
use ev_desk::timeline::PITCH;
use ev_draw::geom::Rect;
use ev_host::{Event, Pointer, PointerKind, Scroll, ScrollUnit};
use ev_ui::Role;

fn overlapping_children() -> String {
    let fixture = fixture("timed-child");
    let events: Vec<serde_json::Value> = fixture
        .lines()
        .map(|line| serde_json::from_str(line).expect("event"))
        .collect();
    let mut journal = events[0].to_string();
    // finished turns overlap in real time, so their child rows occupy
    // separate lanes without relying on a running clock
    for n in 0..40 {
        for (i, event) in events[1..].iter().enumerate() {
            let mut event = event.clone();
            event["seq"] = (n * 7 + i + 2).into();
            let line = event
                .to_string()
                .replace("bc75963caa8c1a52bb65183432dfa9b0", &format!("input-{n}"))
                .replace("ea6426dbce9e578890c383842bed604c", &format!("turn-{n}"))
                .replace(
                    "call_618dfacabeaf4f5babe2fdafd8479f8f",
                    &format!("call-{n}"),
                );
            journal.push('\n');
            journal.push_str(&line);
        }
    }
    journal
}

fn chart(rig: &Rig) -> Rect {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|node| node.role() == Role::List && node.rect().x > 100.0)
        .expect("chart")
        .rect()
}

fn rig() -> Rig {
    let (mut rig, _) =
        Rig::with_children(&fixture("timed"), "", &[(CHILD, &overlapping_children())]);
    rig.firehose.pause_live();
    rig.resize(1100.0, 400.0);
    rig.desk().open_timeline_view();
    rig.nudge();
    laid_out(&mut rig);
    rig.click_label("Subagent details: off");
    rig.settle("all overlapping child turns were laid out", |desk| {
        desk.shown_timeline_mut()
            .is_some_and(|view| view.snapshot().details && view.lines() > 40)
    });
    let rect = chart(&rig);
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0),
    )));
    rig.pump();
    rig.send(Event::Scroll(
        Scroll::new((0.0, -100_000.0), ScrollUnit::Pixels)
            .with_position((rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)),
    ));
    rig.pump();
    assert!(rig.desk().shown_timeline_mut().expect("timeline").scroll > 500.0);
    rig
}

fn assert_clamped(rig: &mut Rig) {
    let rect = chart(rig);
    let view = rig.desk().shown_timeline_mut().expect("timeline");
    #[allow(clippy::cast_precision_loss)] // a small fixture's row count
    let maximum = (view.lines() as f32 * PITCH - rect.h).max(0.0);
    assert_eq!(view.scroll, maximum, "the bottom stays inside the content");
}

#[test]
fn hiding_subagent_rows_clamps_a_deep_scroll_when_the_layout_arrives() {
    let mut rig = rig();
    rig.click_label("Subagent details: on");
    rig.settle("the child rows were removed", |desk| {
        desk.shown_timeline_mut()
            .is_some_and(|view| !view.snapshot().details && view.lines() < 10)
    });
    assert_clamped(&mut rig);
}

#[test]
fn a_taller_chart_clamps_the_old_bottom_without_a_wheel_event() {
    let mut rig = rig();
    let old = rig.desk().shown_timeline_mut().expect("timeline").scroll;
    rig.resize(1100.0, 1000.0);
    assert_clamped(&mut rig);
    assert!(rig.desk().shown_timeline_mut().expect("timeline").scroll < old);
}
