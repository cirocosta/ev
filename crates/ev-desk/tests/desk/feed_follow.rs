//! Sending a message takes the feed to the latest, wherever the reader
//! was reading, and the feed then keeps the end on screen while rows
//! above it change height, until the reader scrolls away.

use crate::common;

use common::{Rig, journal};
use ev_host::{Event, Pointer, PointerKind, code};
use ev_ui::surface::Anchor;

fn drawn(rig: &mut Rig) {
    rig.settle("the feed is drawn", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .layout()
                .is_some_and(|l| !l.rows_in_view.is_empty() && !l.needs_frame)
        })
    });
}

fn long_session() -> String {
    let answer = "a long answer that fills lines of the feed. ".repeat(40);
    let turns: Vec<(&str, &str)> = (0..12).map(|_| ("question", answer.as_str())).collect();
    journal(&turns)
}

#[test]
fn sending_from_a_scrolled_up_feed_shows_the_end() {
    let (mut rig, bus) = Rig::with_bus(&long_session());
    drawn(&mut rig);
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .scroll_by(-3000.0);
    rig.nudge();
    assert!(
        rig.desk().feed().expect("feed").end_below(),
        "the reader is above the end"
    );
    rig.cmd('l', code::L);
    rig.type_text("hello there");
    rig.enter(false);
    rig.settle("the message went out", |_| !bus.sent().is_empty());
    rig.pump();
    let feed = rig.desk().feed().expect("feed");
    assert!(!feed.end_below(), "the end is in view after a send");
    assert!(matches!(
        feed.view().surface().anchor(),
        Anchor::Tail | Anchor::Row { .. }
    ));
}

/// The long session and a running turn that waits for an approval.
fn asking() -> String {
    use serde_json::json;
    let line = |seq: u32, kind: &str, body: serde_json::Value| {
        let mut line = json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind});
        line[kind.replace('.', "_")] = body;
        line.to_string()
    };
    let shell = json!({"action":"run","command":"touch a"});
    format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        long_session(),
        line(100, "input", json!({"id":"i9","text":"go","mode":"queue"})),
        line(101, "turn.start", json!({"id":"t9"})),
        line(
            102,
            "message",
            json!({"role":"user","text":"go","input":"i9"})
        ),
        line(
            103,
            "message",
            json!({"role":"assistant","tool_calls":[
            {"id":"c1","name":"shell","arguments":shell}]})
        ),
        line(
            104,
            "approval",
            json!({"id":"a0","call_id":"c1","tool":"shell","effect":"run touch a in /w"})
        ),
    )
}

#[test]
fn a_following_reader_stays_at_the_end_when_an_approval_card_collapses() {
    use serde_json::json;
    let (mut rig, bus) = Rig::with_bus(&asking());
    drawn(&mut rig);
    // the reader sends a message: that is the intent to follow
    rig.cmd('l', code::L);
    rig.type_text("and be quick");
    rig.enter(false);
    rig.settle("the message went out", |_| !bus.sent().is_empty());
    rig.pump();
    // the reader approves: the card collapses to a line, then the answer
    // streams in
    let line = |seq: u32, kind: &str, body: serde_json::Value| {
        let mut line = json!({"seq": seq, "time": "2026-10-18T10:01:00Z", "type": kind});
        line[kind.replace('.', "_")] = body;
        line.to_string()
    };
    let answer = "the answer, which is long enough to wrap over several lines. ".repeat(30);
    bus.append(&[
        line(105, "decision", json!({"approval":"a0","approved":true})),
        line(106, "message", json!({"role":"tool","text":"{\"id\":\"sh0\",\"running\":false,\"exit_code\":0,\"output\":\"\"}","tool_call_id":"c1"})),
        line(107, "message", json!({"role":"assistant","text":answer})),
        line(108, "turn.end", json!({"id":"t9","status":"done","usage":{"input_tokens":10,"output_tokens":5}})),
    ].join("\n"));
    rig.settle("the answer arrived", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().rows.len() > 24 && !f.snapshot().running)
    });
    rig.pump();
    let feed = rig.desk().feed().expect("feed");
    assert!(!feed.end_below(), "the answer's end is in view");
}

#[test]
fn a_reader_who_scrolled_up_is_no_longer_followed() {
    let (mut rig, bus) = Rig::with_bus(&long_session());
    drawn(&mut rig);
    rig.cmd('l', code::L);
    rig.type_text("hi");
    rig.enter(false);
    rig.settle("the message went out", |_| !bus.sent().is_empty());
    rig.pump();
    assert!(rig.desk().feed().expect("feed").following());
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .scroll_by(-3000.0);
    rig.nudge();
    let feed = rig.desk().feed().expect("feed");
    assert!(!feed.following());
    assert!(feed.end_below());
}

#[test]
fn jump_to_latest_starts_following_while_rows_arrive() {
    use common::more_turns;
    let (mut rig, bus) = Rig::with_bus(&long_session());
    drawn(&mut rig);
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .scroll_by(-3000.0);
    rig.nudge();
    assert!(rig.desk().feed().expect("feed").end_below());
    rig.click_label("Jump to latest");
    rig.pump();
    // the end moves: a turn arrives below
    let before = rig.desk().feed().expect("feed").snapshot().rows.len();
    let answer = "the answer streams on and on. ".repeat(60);
    bus.append(&more_turns(12, &[("next", answer.as_str())]));
    rig.settle("the turn arrived", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().rows.len() > before)
    });
    rig.pump();
    let feed = rig.desk().feed().expect("feed");
    assert!(!feed.end_below(), "the new end is in view");
}

#[test]
fn a_drag_keeps_the_presented_tail_when_output_arrives_in_its_first_frame() {
    let (mut rig, bus) = Rig::with_bus(&long_session());
    drawn(&mut rig);
    rig.desk()
        .feed()
        .unwrap()
        .view()
        .surface_mut()
        .scroll_by(-3000.0);
    rig.nudge();
    rig.click_label("Jump to latest");
    let (slot, scroll, start) = {
        let feed = rig.desk().feed().unwrap();
        assert!(feed.following());
        let slot = feed.slot().clone();
        let view = feed.view();
        let scroll = view.layout().unwrap().scroll;
        let row = view
            .surface()
            .shown_rows()
            .filter(|row| {
                row.chunk.is_some_and(|chunk| {
                    chunk
                        .texts()
                        .iter()
                        .any(|text| text.selection_start == Some(0))
                })
            })
            .nth(1)
            .unwrap();
        (slot, scroll, common::text_point(&row, 1))
    };
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Down,
        (start.x, start.y),
    )));
    rig.pump();

    let seen = slot.load().seq;
    bus.append(&common::more_turns(12, &[("next", "This is new output.")]));
    common::slots::wait(&slot, |snap| snap.seq > seen);
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (start.x + 40.0, start.y),
    )));
    rig.pump();

    let feed = rig.desk().feed().unwrap();
    assert!(
        feed.snapshot().seq > seen,
        "the drag frame adopted the new output"
    );
    assert!(!feed.following());
    assert!(feed.end_below());
    assert!((feed.view().layout().unwrap().scroll - scroll).abs() < 1.0);
}

/// A reader with the end of the feed in view, who follows nothing, keeps
/// it in view when the window gets narrower or lower.
fn keeps_its_end(journal: &str, narrower: (f32, f32)) {
    let (mut rig, _bus) = Rig::with_bus(journal);
    rig.resize(1400.0, 900.0);
    drawn(&mut rig);
    let surface = |rig: &mut Rig, by| {
        let feed = rig.desk().feed().expect("feed");
        feed.view().surface_mut().scroll_by(by);
        rig.nudge();
        drawn(rig);
    };
    surface(&mut rig, 1.0e6);
    let feed = rig.desk().feed().expect("feed");
    assert!(!feed.end_below() && !feed.following());
    rig.resize(narrower.0, narrower.1);
    drawn(&mut rig);
    let feed = rig.desk().feed().expect("feed");
    assert!(!feed.end_below(), "the end went out of view");
    assert!(!feed.following(), "a resize is no wish to follow");
    assert_ne!(feed.view().surface().anchor(), Anchor::Tail);
    // the reader can still leave the end
    surface(&mut rig, -300.0);
    assert!(rig.desk().feed().expect("feed").end_below());
}

#[test]
fn a_feed_at_its_end_stays_there_in_a_narrower_or_lower_window() {
    let fits = "an answer that fits its window until that gets smaller. ".repeat(50);
    for journal in [long_session(), common::journal(&[("question", &fits)])] {
        keeps_its_end(&journal, (620.0, 900.0));
        keeps_its_end(&journal, (1400.0, 420.0));
    }
}
