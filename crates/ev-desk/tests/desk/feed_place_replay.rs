//! A session that opens while its history still arrives ends at the
//! reader's latest message, whatever the frames saw of the replay on the
//! way (`docs/desk.md`, "Reading position and live output").

use crate::common;

use common::{Rig, calm, journal};
use ev_live::{Params, RowBody, Signal};
use ev_ui::surface::Anchor;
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

#[test]
fn closing_what_is_read_while_the_history_comes_again_shows_its_heading() {
    // a long last turn, so the heading can be anywhere in the view
    let mut turns = common::events::two_groups(30);
    let long: Vec<_> = (0..60).map(|n| format!("part {n}")).collect();
    turns.push(30, "turn.start", json!({"id": "t3"}));
    turns.push(30, "message", json!({"role": "user", "text": "And more."}));
    turns.push(
        31,
        "message",
        json!({"role": "assistant", "text": long.join("\n\n")}),
    );
    turns.push(32, "turn.end", json!({"id": "t3", "status": "done"}));
    let text = turns.text();
    let (mut rig, bus) = Rig::with_bus(&text);
    rig.settle("the turns are in", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().rows.len() > 4)
    });
    rig.desk().set_compact(false);
    rig.nudge();
    let feed = rig.desk().feed().expect("feed");
    feed.reader_scrolled();
    let rows = &feed.snapshot().rows;
    let find = |wanted: fn(&RowBody) -> bool| {
        let mut found = rows.iter().enumerate();
        let (at, row) = found.find(|(_, r)| wanted(&r.body)).expect("a row");
        (at, row.id.0)
    };
    let (at, group) = find(|body| matches!(body, RowBody::Group(_)));
    let (_, answer) = find(|body| matches!(body, RowBody::Text(t) if &*t.text == "Read, says t1."));
    // the first row in view is a call of the open group
    let surface = feed.view().surface_mut();
    surface.scroll_to(Anchor::Row {
        id: answer,
        offset: 300.0,
    });
    surface.scroll_by(1.0);
    rig.nudge();
    let mut later = vec![Signal::Reset];
    later.extend(
        text.lines()
            .map(|line| Signal::Event(Box::new(serde_json::from_str(line).expect("an event")))),
    );
    bus.later.lock().expect("later").extend(later);
    rig.settle("the rows came again", |desk| {
        desk.feed().is_some_and(|f| {
            f.snapshot().rows_epoch == 1 && f.view().surface().row_top(answer).is_some()
        })
    });
    let top = |rig: &mut Rig| {
        let surface = rig.desk().feed().expect("feed").view().surface();
        surface.row_top(group).expect("laid out")
    };
    rig.desk().toggle_fold(at);
    rig.nudge();
    let closed = top(&mut rig);
    let live = json!({
        "seq": 0, "time": "2026-10-18T12:00:00+02:00", "type": "live",
        "live": {"status": {"activity": ""}, "controller": "", "text": ""}
    });
    let live = Signal::Event(Box::new(serde_json::from_value(live).expect("live")));
    bus.later.lock().expect("later").push(live);
    rig.settle("the session is live", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().status == ev_live::Status::Live)
    });
    rig.nudge();
    assert!(
        (top(&mut rig) - closed).abs() < 1.0,
        "{closed} moved to {}",
        top(&mut rig)
    );
}

#[test]
fn a_search_with_no_match_yet_follows_a_session_read_again() {
    let answers: Vec<String> = (0..30)
        .map(|n| {
            let parts: Vec<_> = (0..6).map(|p| format!("turn {n} part {p}")).collect();
            parts.join("\n\n")
        })
        .collect();
    let turns: Vec<_> = answers.iter().map(|a| ("q", a.as_str())).collect();
    let text = journal(&turns);
    let (mut rig, bus) = Rig::with_bus(&text);
    rig.settle("the turns are in", |desk| {
        desk.feed().is_some_and(|f| !f.snapshot().rows.is_empty())
    });
    let feed = rig.desk().feed().expect("feed");
    let read = feed
        .snapshot()
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Text(t) if &*t.text == "turn 25 part 1"));
    let id = read.expect("the row").id.0;
    let rows = feed.snapshot().rows.len();
    feed.reader_scrolled();
    let anchor = Anchor::Row { id, offset: 100.0 };
    feed.view().surface_mut().scroll_to(anchor);
    rig.nudge();
    let events: Vec<_> = text
        .lines()
        .map(|line| Signal::Event(Box::new(serde_json::from_str(line).expect("an event"))))
        .collect();
    let mut events = events.into_iter();
    // the row that is read has not come again: its place is held
    let mut first = vec![Signal::Reset];
    first.extend(events.by_ref().take(20));
    bus.later.lock().expect("later").extend(first);
    rig.settle("the first part is in", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().rows.len() < rows)
    });
    rig.cmd('f', ev_host::code::F);
    rig.type_text("turn 15 part");
    rig.settle("nothing matches yet", |desk| {
        desk.feed()
            .is_some_and(|f| f.found().is_some_and(|(_, n)| n == 0))
    });
    // the rest comes, and the session is not live yet
    bus.later.lock().expect("later").extend(events);
    rig.settle("the matches came", |desk| {
        desk.feed()
            .is_some_and(|f| f.found().is_some_and(|(_, n)| n == 6))
    });
    let status = rig.desk().feed().expect("feed").snapshot().status.clone();
    assert_eq!(status, ev_live::Status::Replaying);
}

#[test]
fn a_held_find_match_is_rescanned_when_a_shorter_replay_becomes_live() {
    let filler = vec![("question", "ordinary answer"); 30];
    let mut turns = filler.clone();
    turns.push(("last question", "only the final answer contains needle"));
    let (mut rig, bus) = Rig::with_bus(&journal(&turns));
    rig.cmd('f', ev_host::code::F);
    rig.type_text("needle");
    rig.settle("selected the match", |desk| {
        desk.feed()
            .is_some_and(|f| f.search().is_some_and(|s| s.count() == "1 of 1"))
    });
    let original = rig.desk().feed().expect("feed").snapshot().rows.len();
    let epoch = rig.desk().feed().expect("feed").search_epoch();
    let scanned = rig.desk().feed().unwrap().search().unwrap().scanned();
    bus.later.lock().expect("later").push(Signal::Reset);
    rig.settle("the session starts over", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().reset_epoch == 1)
    });
    bus.append(&journal(&filler));
    rig.settle("the shortened history arrived", |desk| {
        desk.feed().is_some_and(|f| {
            f.snapshot().rows_epoch == 1
                && f.snapshot().rows.len() == original - 4
                && f.snapshot().status == ev_live::Status::Replaying
        })
    });
    rig.nudge();
    let feed = rig.desk().feed().expect("feed");
    assert_eq!(feed.search_epoch(), epoch, "held match not rescanned yet");
    let search = feed.search().expect("search");
    assert_eq!(search.count(), "1 of 1");
    assert!(
        !search.scanning(),
        "no worker starts while the match is held"
    );
    let rows = feed.snapshot().rows.clone();
    let live = json!({
        "seq": 0, "time": "2026-10-18T12:00:00+02:00", "type": "live",
        "live": {"status": {"activity": ""}, "controller": "", "text": ""}
    });
    bus.append(&live.to_string());
    rig.settle("missing match retired on Live", |desk| {
        desk.feed().is_some_and(|f| {
            f.snapshot().status == ev_live::Status::Live && f.found() == Some(("needle", 0))
        })
    });
    let feed = rig.desk().feed().expect("feed");
    assert!(
        rows.ptr_eq(&feed.snapshot().rows),
        "Live changed only owner facts"
    );
    assert_ne!(feed.search_epoch(), epoch);
    assert_eq!(
        feed.search().unwrap().scanned() - scanned,
        rows.len() as u64,
        "a new row epoch invalidates the whole previous scan"
    );
}
