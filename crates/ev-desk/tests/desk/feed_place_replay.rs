//! A session that opens while its history still arrives ends at the
//! reader's latest message, whatever the frames saw of the replay on the
//! way (`docs/desk.md`, "Reading position and live output").

use crate::common;

use common::{Rig, calm, journal};
use ev_live::{Params, RowBody, Signal};
use serde_json::json;

#[test]
fn a_replay_in_many_snapshots_ends_at_the_latest_message() {
    let mut rig = Rig::new_paused(
        Params {
            replay_events: 30_000,
            ..calm()
        },
        1,
    );
    rig.ready();
    // placing follows the replay to its end: the view shows the newest
    // message of the reader, not the end of the rows a frame once saw
    rig.settle("the latest message is in view", |desk| {
        let Some(feed) = desk.feed() else {
            return false;
        };
        let Some(latest) = feed.snapshot().latest_user_row else {
            return false;
        };
        let Some(index) = feed.snapshot().rows.iter().position(|r| r.id == latest) else {
            return false;
        };
        feed.view()
            .layout()
            .is_some_and(|l| !l.needs_frame && l.rows_in_view.contains(&index))
    });
}

#[test]
fn a_session_read_again_keeps_the_place_and_the_find_match() {
    let answers: Vec<String> = (0..30)
        .map(|n| {
            let parts: Vec<_> = (0..6).map(|p| format!("turn {n} part {p}")).collect();
            parts.join("\n\n")
        })
        .collect();
    let turns: Vec<_> = answers.iter().map(|a| ("q", a.as_str())).collect();
    let text = journal(&turns);
    let (mut rig, bus) = Rig::with_bus(&text);
    let found = |desk: &mut ev_desk::app::Desk| {
        let feed = desk.feed();
        feed.is_some_and(|feed| feed.found().is_some_and(|(_, n)| n == 6))
    };
    rig.cmd('f', ev_host::code::F);
    rig.type_text("turn 15 part");
    rig.settle("the matches are in", found);
    rig.enter(false);
    rig.pump();
    let reading = |rig: &mut Rig| {
        let feed = rig.desk().feed().expect("feed");
        let count = feed.search().expect("find").count().to_owned();
        let row = feed
            .snapshot()
            .rows
            .iter()
            .find(|r| matches!(&*r.body, RowBody::Text(t) if &*t.text == "turn 15 part 1"));
        let id = row.expect("the row").id.0;
        (count, feed.view().surface().row_top(id))
    };
    let rows = rig.desk().feed().expect("feed").snapshot().rows.len();

    // the server lost the cursor: everything comes again, in two parts
    let send =
        |lines: &[&str]| {
            let mut later = bus.later.lock().expect("later");
            later.extend(lines.iter().map(|line| {
                Signal::Event(Box::new(serde_json::from_str(line).expect("an event")))
            }));
        };
    let lines: Vec<_> = text.lines().collect();
    let (first, rest) = lines.split_at(20);
    bus.later.lock().expect("later").push(Signal::Reset);
    rig.settle("the session starts over", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().reset_epoch == 1)
    });
    // its rows still show, and the reader moves on in them
    rig.enter(false);
    rig.pump();
    let before = reading(&mut rig);
    send(first);
    rig.settle("the first part is in", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().rows.len() < rows)
    });
    send(rest);
    let live = json!({
        "seq": 0, "time": "2026-10-18T12:00:00+02:00", "type": "live",
        "live": {"status": {"activity": ""}, "controller": "", "text": ""}
    });
    send(&[&live.to_string()]);
    rig.settle("the session is whole again", |desk| {
        found(desk) && desk.feed().is_some_and(|f| f.snapshot().rows.len() == rows)
    });
    rig.nudge();
    rig.pump();
    assert_eq!(reading(&mut rig), before);
}
