//! Timeline controls through the window over fixed, finished journals.

use std::sync::Arc;

use crate::common::{Fixture, Rig, calm};
use crate::timeline_view::{CHILD, fixture, laid_out};
use ev_desk::app::Setup;
use ev_desk::timeline::{At, Mode, PITCH, ROW};
use ev_draw::geom::{Point, Rect};
use ev_host::{Button, Event, Modifiers, Pointer, PointerKind};
use ev_live::timeline::Kind;
use ev_live::{Firehose, RowId, SessionKey};
use ev_ui::Role;

fn rig() -> Rig {
    let mut events: Vec<serde_json::Value> = fixture("timed")
        .lines()
        .map(|line| serde_json::from_str(line).expect("event"))
        .collect();
    let answer = events
        .iter_mut()
        .rev()
        .find(|event| event["message"]["role"] == "assistant")
        .expect("the final answer");
    // keep the calls far above the reader to prove transcript navigation
    answer["message"]["text"] = "Recorded result.\n\n".repeat(80).into();
    let journal = events
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let mut source = Fixture::parse(&journal);
    source.children.insert(
        CHILD.to_owned(),
        Fixture::parse(&fixture("timed-child")).events,
    );
    let mut setup = Setup::new(Arc::new(source));
    setup.open = vec![SessionKey::new("alpha", "fixture")];
    setup.clock = Arc::new(|| 1_800_000_000_000);
    let firehose = Arc::new(Firehose::new(calm()));
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the conversation's rows", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.view()
                .layout()
                .is_some_and(|layout| !layout.rows_in_view.is_empty())
        })
    });
    rig.desk().feed().expect("feed").follow_latest();
    rig.nudge();
    rig.settle("the answer at the bottom", |desk| {
        desk.feed().is_some_and(|feed| {
            let rows = feed.snapshot().rows.len();
            feed.view()
                .layout()
                .is_some_and(|layout| layout.rows_in_view.end == rows)
        })
    });
    rig.desk().open_timeline_view();
    rig.nudge();
    laid_out(&mut rig);
    rig
}

fn chart(rig: &Rig) -> Rect {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.role() == Role::List && n.rect().x > 100.0)
        .expect("the chart on screen")
        .rect()
}

fn pointer(rig: &mut Rig, kind: PointerKind, at: Point, clicks: u8) {
    rig.send(Event::Pointer(Pointer {
        kind,
        position: (at.x, at.y),
        button: Some(Button::Left),
        clicks,
        modifiers: Modifiers::NONE,
        time: ev_host::Time::default(),
    }));
    rig.pump();
}

fn click(rig: &mut Rig, at: Point, clicks: u8) {
    if clicks == 2 {
        click(rig, at, 1);
    }
    pointer(rig, PointerKind::Moved, at, clicks);
    pointer(rig, PointerKind::Down, at, clicks);
    pointer(rig, PointerKind::Up, at, clicks);
}

fn span_point(rig: &mut Rig, kind: Kind, nested: bool) -> (Point, RowId) {
    let rect = chart(rig);
    let view = rig.desk().shown_timeline_mut().expect("timeline");
    let snap = view.snapshot();
    let (row, span) = snap
        .rows
        .iter()
        .enumerate()
        .find_map(|(row, spans)| {
            spans
                .iter()
                .find(|s| s.kind == kind && s.nested == nested)
                .map(|span| (row, span))
        })
        .expect("the requested operation");
    let mut hint = 0;
    let middle = snap
        .axis
        .at(span.start + (span.end - span.start) / 2, &mut hint);
    let (from, to) = view.window();
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    let at = Point::new(
        rect.x + ((middle - from) / (to - from)) as f32 * rect.w,
        rect.y + row as f32 * PITCH + ROW / 2.0 - view.scroll,
    );
    (at, span.target.expect("the operation's transcript row"))
}

fn window(rig: &mut Rig) -> (f64, f64) {
    rig.desk().shown_timeline_mut().expect("timeline").window()
}

fn assert_jump(rig: &mut Rig, target: RowId) {
    let feed = rig.desk().feed().expect("feed");
    let index = feed
        .snapshot()
        .rows
        .iter()
        .position(|row| row.id == target)
        .expect("the target row");
    assert!(
        !feed
            .view()
            .layout()
            .expect("laid out")
            .rows_in_view
            .contains(&index),
        "the operation starts outside the reader's view"
    );
    rig.click_label("Show in transcript");
    rig.settle("the selected operation in the conversation", |desk| {
        desk.conversation_shown()
            && desk.feed().is_some_and(|feed| {
                feed.snapshot()
                    .rows
                    .iter()
                    .position(|row| row.id == target)
                    .is_some_and(|index| {
                        feed.view()
                            .layout()
                            .is_some_and(|layout| layout.rows_in_view.contains(&index))
                    })
            })
    });
}

#[test]
fn dragging_focuses_a_slice_and_back_and_reset_restore_the_history() {
    let mut rig = rig();
    let full = window(&mut rig);
    let rect = chart(&rig);
    let start = Point::new(rect.x + rect.w * 0.2, rect.y + rect.h / 2.0);
    let end = Point::new(rect.x + rect.w * 0.7, start.y);
    pointer(&mut rig, PointerKind::Moved, start, 1);
    pointer(&mut rig, PointerKind::Down, start, 1);
    pointer(&mut rig, PointerKind::Moved, end, 1);
    assert_eq!(window(&mut rig), full, "a preview commits only on release");
    pointer(&mut rig, PointerKind::Up, end, 1);
    let slice = window(&mut rig);
    assert!((slice.0 - full.1 * 0.2).abs() < 1.0, "{slice:?}");
    assert!((slice.1 - full.1 * 0.7).abs() < 1.0, "{slice:?}");
    rig.click_label("Back");
    assert_eq!(window(&mut rig), full);
    let (at, _) = span_point(&mut rig, Kind::Shell, false);
    click(&mut rig, at, 2);
    assert_ne!(window(&mut rig), full);
    let operation = window(&mut rig);
    pointer(&mut rig, PointerKind::Moved, start, 1);
    pointer(&mut rig, PointerKind::Down, start, 1);
    pointer(&mut rig, PointerKind::Moved, end, 1);
    pointer(&mut rig, PointerKind::Up, end, 1);
    assert_ne!(window(&mut rig), operation);
    rig.click_label("Back");
    assert_eq!(
        window(&mut rig),
        operation,
        "Back undoes just the last zoom"
    );
    rig.click_label("Reset");
    assert_eq!(window(&mut rig), full);
}

#[test]
fn picking_an_operation_offers_zoom_and_shows_its_transcript_row() {
    let mut rig = rig();
    let full = window(&mut rig);
    let (at, target) = span_point(&mut rig, Kind::Shell, false);
    click(&mut rig, at, 1);
    let view = rig.desk().shown_timeline_mut().expect("timeline");
    assert_eq!(view.picked().expect("picked shell").target, Some(target));
    assert_eq!(window(&mut rig), full, "a single click selects");
    rig.click_label("Zoom");
    assert_ne!(window(&mut rig), full);
    assert_jump(&mut rig, target);
}

#[test]
fn subagent_details_toggle_and_a_nested_operation_jumps_to_the_parent_call() {
    let mut rig = rig();
    let (_, parent) = span_point(&mut rig, Kind::Subagent, false);
    rig.click_label("Subagent details: off");
    rig.settle("the child's operations", |desk| {
        desk.shown_timeline_mut().is_some_and(|view| {
            view.snapshot().details
                && view.snapshot().rows.iter().any(|row| {
                    row.iter()
                        .any(|span| span.nested && span.kind == Kind::Model)
                })
        })
    });
    let (at, target) = span_point(&mut rig, Kind::Model, true);
    assert_eq!(target, parent);
    click(&mut rig, at, 1);
    assert_jump(&mut rig, parent);
    rig.desk().open_timeline_view();
    rig.nudge();
    rig.click_label("Subagent details: on");
    rig.settle("one span for each subagent call again", |desk| {
        desk.shown_timeline_mut().is_some_and(|view| {
            !view.snapshot().details
                && view
                    .snapshot()
                    .rows
                    .iter()
                    .all(|row| row.iter().all(|span| !span.nested))
        })
    });
}

#[test]
fn returning_from_the_unbuilt_graph_keeps_the_charts_slice_and_pick() {
    let mut rig = rig();
    let (at, target) = span_point(&mut rig, Kind::Shell, false);
    click(&mut rig, at, 2);
    let slice = window(&mut rig);
    assert!(rig.desk().shown_timeline_mut().expect("timeline").zoomed());
    let picked: Option<At> = rig.desk().shown_timeline_mut().expect("timeline").selected;
    rig.click_label("Graph");
    assert!(rig.rect_of("The graph is not built yet").is_some());
    assert_eq!(
        rig.desk().shown_timeline_mut().expect("timeline").mode,
        Mode::Graph
    );
    rig.click_label("Chart");
    assert_eq!(window(&mut rig), slice);
    let view = rig.desk().shown_timeline_mut().expect("timeline");
    assert_eq!(view.selected, picked);
    assert_eq!(view.picked().expect("picked shell").target, Some(target));
}
