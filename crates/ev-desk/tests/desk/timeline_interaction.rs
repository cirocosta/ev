//! Timeline controls through the window over fixed, finished journals.

use crate::common::Rig;
use crate::common::timeline::TimelineRig;
use crate::timeline_view::{CHILD, fixture};
use ev_desk::timeline::{At, Mode, PITCH, ROW};
use ev_draw::geom::{Point, Rect};
use ev_host::{Button, Event, Modifiers, Pointer, PointerKind};
use ev_live::RowId;
use ev_live::timeline::Kind;
use ev_ui::Role;

fn rig() -> TimelineRig {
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
    let mut rig = TimelineRig::with_children(&journal, &[(CHILD, &fixture("timed-child"))]);
    rig.wait("the conversation's rows", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.view()
                .layout()
                .is_some_and(|layout| !layout.rows_in_view.is_empty())
        })
    });
    rig.desk().feed().expect("feed").follow_latest();
    rig.nudge();
    rig.wait("the answer at the bottom", |desk| {
        desk.feed().is_some_and(|feed| {
            let rows = feed.snapshot().rows.len();
            feed.view()
                .layout()
                .is_some_and(|layout| layout.rows_in_view.end == rows)
        })
    });
    rig.desk().open_timeline_view();
    rig.nudge();
    rig.laid_out();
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

fn assert_jump(rig: &mut TimelineRig, target: RowId) {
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
    rig.wait("the selected operation in the conversation", |desk| {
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
    rig.wait("the child's operations", |desk| {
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
    rig.wait("one span for each subagent call again", |desk| {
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
fn breakdown_uses_the_chart_slice_and_returning_keeps_the_pick() {
    let mut rig = rig();
    let (at, target) = span_point(&mut rig, Kind::Shell, false);
    click(&mut rig, at, 2);
    let slice = window(&mut rig);
    assert!(rig.desk().shown_timeline_mut().expect("timeline").zoomed());
    let picked: Option<At> = rig.desk().shown_timeline_mut().expect("timeline").selected;
    rig.click_label("Breakdown");
    let mut ready = false;
    for _ in 0..200 {
        rig.nudge();
        if rig.rect_of("Session flame graph").is_some() {
            ready = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(ready, "the selected range published its breakdown");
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

#[test]
fn dense_profile_reports_hidden_frames() {
    use serde_json::json;
    let mut events = vec![
        (0, "session", json!({"id":"fixture","cwd":"/tmp"})),
        (0, "turn.start", json!({"id":"turn"})),
        (0, "message", json!({"role":"user","text":"run"})),
    ];
    for i in 0..100 {
        let id = format!("call-{i}");
        events.push((2*i+1, "message", json!({"role":"assistant","tool_calls":[{"id":id,"name":"shell","arguments":{"action":"run","command":format!("command {i}")}}]})));
        events.push((
            2 * i + 2,
            "message",
            json!({"role":"tool","tool_call_id":id,"text":"done"}),
        ));
    }
    events.push((201, "turn.end", json!({"id":"turn","status":"done"})));
    let journal = events.into_iter().enumerate().map(|(i,(second,kind,payload))| {
        let mut record = json!({"seq":i+1,"time":chrono::DateTime::from_timestamp(1_800_000_000+second,0).unwrap().to_rfc3339(),"type":kind});
        record[kind.replace('.', "_")] = payload;
        record.to_string()
    }).collect::<Vec<_>>().join("\n");
    let mut rig = TimelineRig::new(&journal);
    rig.desk().open_timeline_view();
    rig.laid_out();
    rig.click_label("Breakdown");
    for _ in 0..200 {
        rig.nudge();
        if rig.rect_of("Session flame graph").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(rig.rect_of("Inspect small frames").is_some());
}

#[test]
fn overlapping_small_frames_can_be_inspected_without_time_slicing() {
    use serde_json::json;
    let calls: Vec<_> = (0..49).map(|i| json!({"id":format!("call-{i}"),"name":"shell","arguments":{"action":"run","command":format!("command {i}")}})).collect();
    let mut records = vec![
        (0, "session", json!({"id":"fixture","cwd":"/tmp"})),
        (0, "turn.start", json!({"id":"turn"})),
        (0, "message", json!({"role":"user","text":"run"})),
        (1, "message", json!({"role":"assistant","tool_calls":calls})),
    ];
    for i in 0..49 {
        records.push((
            2,
            "message",
            json!({"role":"tool","tool_call_id":format!("call-{i}"),"text":"done","run":{"start":chrono::DateTime::from_timestamp(1_800_000_001,0).unwrap().to_rfc3339(),"duration_ms":1000}}),
        ));
    }
    records.push((3, "turn.end", json!({"id":"turn","status":"done"})));
    let journal = records.into_iter().enumerate().map(|(i,(second,kind,payload))| {
        let mut event = json!({"seq":i+1,"time":chrono::DateTime::from_timestamp(1_800_000_000+second,0).unwrap().to_rfc3339(),"type":kind});
        event[kind.replace('.', "_")] = payload;
        event.to_string()
    }).collect::<Vec<_>>().join("\n");
    let mut rig = TimelineRig::new(&journal);
    rig.desk().open_timeline_view();
    rig.laid_out();
    let view = rig.desk().shown_timeline_mut().unwrap();
    let spans: Vec<_> = view
        .snapshot()
        .rows
        .iter()
        .flatten()
        .filter(|span| span.kind == Kind::Shell)
        .collect();
    assert_eq!(spans.len(), 49);
    assert!(
        spans
            .iter()
            .all(|span| span.start == spans[0].start && span.end == spans[0].end)
    );
    rig.click_label("Breakdown");
    for _ in 0..200 {
        rig.nudge();
        if rig.rect_of("Session flame graph").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(rig.rect_of("Inspect small frames").is_some());
    rig.click_label("Inspect small frames");
    assert!(rig.rect_of("command 0").is_some());
    rig.click_label("Next section");
    assert!(rig.rect_of("command 48").is_some());
    rig.click_label("command 48");
    assert!(rig.rect_of("Show in transcript").is_some());
    rig.click_label("Zoom out");
    assert!(rig.rect_of("Inspect small frames").is_some());
}

fn growth_event(seq: usize, second: i64, kind: &str, payload: serde_json::Value) -> String {
    let mut event = serde_json::json!({"seq":seq,"time":chrono::DateTime::from_timestamp(1_800_000_000+second,0).unwrap().to_rfc3339(),"type":kind});
    event[kind.replace('.', "_")] = payload;
    event.to_string()
}

fn growth_journal() -> String {
    use serde_json::json;
    let calls: Vec<_> = (0..49).map(|i| json!({"id":format!("call-{i}"),"name":"shell","arguments":{"action":"run","command":format!("command {i}")}})).collect();
    let mut records = vec![
        (0, "session", json!({"id":"fixture","cwd":"/tmp"})),
        (1, "turn.start", json!({"id":"turn"})),
        (1, "message", json!({"role":"user","text":"run"})),
        (1, "message", json!({"role":"assistant","tool_calls":calls})),
    ];
    for i in 0..49 {
        records.push((2, "message", json!({"role":"tool","tool_call_id":format!("call-{i}"),"text":"done","run":{"start":chrono::DateTime::from_timestamp(1_800_000_001,0).unwrap().to_rfc3339(),"duration_ms":1000}})));
    }
    records.push((2, "turn.end", json!({"id":"turn","status":"done"})));
    records
        .into_iter()
        .enumerate()
        .map(|(i, (second, kind, payload))| growth_event(i + 1, second, kind, payload))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn right_section_survives_graph_growth_and_jumps_to_the_selected_call() {
    use crate::common::timeline::complete;
    use ev_live::timeline::graph::GraphPhase;
    use serde_json::json;
    let journal = growth_journal();
    let mut rig = TimelineRig::new(&journal);
    rig.desk().open_timeline_view();
    rig.laid_out();
    rig.click_label("Breakdown");
    for _ in 0..200 {
        rig.nudge();
        if rig.rect_of("Inspect small frames").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    rig.click_label("Inspect small frames");
    rig.click_label("Next section");
    assert!(rig.rect_of("command 48").is_some());
    let old = rig
        .desk()
        .shown_timeline_mut()
        .unwrap()
        .graph_slot()
        .load()
        .flame
        .as_ref()
        .unwrap()
        .root()
        .unwrap()
        .weight();
    let gate = rig
        .desk()
        .shown_timeline_mut()
        .unwrap()
        .graph_probe()
        .hold_next(GraphPhase::Result);
    let base = 55;
    let later = [
        growth_event(base,3,"turn.start",json!({"id":"next"})),
        growth_event(base+1,3,"message",json!({"role":"user","text":"grow"})),
        growth_event(base+2,3,"message",json!({"role":"assistant","tool_calls":[{"id":"growth","name":"shell","arguments":{"action":"run","command":"growth"}}]})),
        growth_event(base+3,25,"message",json!({"role":"tool","tool_call_id":"growth","text":"done","run":{"start":chrono::DateTime::from_timestamp(1_800_000_003,0).unwrap().to_rfc3339(),"duration_ms":22000}})),
        growth_event(base+4,25,"turn.end",json!({"id":"next","status":"done"})),
    ].join("\n");
    rig.append(&later);
    complete("held graph update", gate.entered());
    assert!(rig.rect_of("command 48").is_some());
    gate.release();
    rig.wait("grown graph published", |desk| {
        desk.shown_timeline_mut().is_some_and(|v| {
            v.graph_slot()
                .load()
                .flame
                .as_ref()
                .and_then(|f| f.root())
                .is_some_and(|r| r.weight() > old)
        })
    });
    rig.nudge();
    rig.click_label("Previous section");
    assert!(
        rig.rect_of("command 0").is_some(),
        "previous must show the new left half"
    );
    let target = rig
        .desk()
        .shown_timeline_mut()
        .unwrap()
        .snapshot()
        .rows
        .iter()
        .flatten()
        .find(|s| s.label.as_ref() == "shell command 0")
        .and_then(|s| s.target)
        .expect("command 0 target");
    rig.click_label("command 0");
    assert_eq!(
        rig.desk()
            .shown_timeline_mut()
            .unwrap()
            .graph_selection_target(),
        Some(target)
    );
    rig.click_label("Show in transcript");
    rig.wait("the selected command in the conversation", |desk| {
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
