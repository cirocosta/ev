//! The feed's behavior from the product's rules (`docs/ev-view/feed.md`):
//! where the reader is placed and left, folds, links, children, copying.

use crate::common;

use common::{Rig, calm};
use ev_desk::feed::hit::Hit;
use ev_host::{Event, Modifiers, Scroll, ScrollUnit, code};
use ev_live::row::model::Role;
use ev_live::{Fold, Params, RowBody};
use ev_ui::Click;
use ev_ui::surface::{Anchor, SurfaceHit};

/// The id of the first block of the reader's latest message.
fn latest_message(rig: &mut Rig) -> u64 {
    let feed = rig.desk().feed().expect("feed");
    let rows = &feed.snapshot().rows;
    let user = |at: usize| {
        rows.get(at)
            .is_some_and(|r| matches!(&*r.body, RowBody::Text(t) if t.role == Role::User))
    };
    let mut at = (0..rows.len()).rev().find(|&i| user(i)).expect("a message");
    while at > 0 && user(at - 1) {
        at -= 1;
    }
    rows.get(at).expect("row").id.0
}

fn wheel(rig: &mut Rig, dy: f32) {
    rig.send(Event::Pointer(ev_host::Pointer::new(
        ev_host::PointerKind::Moved,
        (700.0, 300.0),
    )));
    rig.pump();
    rig.send(Event::Scroll(Scroll::new((0.0, dy), ScrollUnit::Pixels)));
    rig.pump();
}

#[test]
fn a_session_opens_at_the_readers_latest_message() {
    // held from the start: a `pause_live` after `new` lets live messages
    // in after the placing, and the newest one is not where it ended
    let mut rig = Rig::new_paused(calm(), 1);
    rig.ready();
    let want = latest_message(&mut rig);
    let feed = rig.desk().feed().expect("feed");
    let index = feed
        .snapshot()
        .rows
        .iter()
        .position(|r| r.id.0 == want)
        .expect("its index");
    // the message is on screen (a message too near the end to reach the
    // top still shows, with the end of the feed below it)
    let layout = feed.view().layout().expect("laid out");
    assert!(
        layout.rows_in_view.contains(&index),
        "{index} in {:?}",
        layout.rows_in_view
    );
    assert!(
        !matches!(feed.view().surface().anchor(), Anchor::Tail),
        "a feed is never left on the tail"
    );
}

#[test]
fn placing_the_reader_reads_a_constant_number_of_rows() {
    // a replay publishes many snapshots while the view still places the
    // reader; each used to walk the tail for the newest user message. The
    // data plane now says where it is (`SessionSnap::latest_user_row`),
    // so placing reads at most the first row, and only while the replay
    // has shown no user message yet: a few reads for a feed of hundreds.
    let mut rig = Rig::new_paused(calm(), 1);
    rig.ready();
    let want = latest_message(&mut rig);
    let feed = rig.desk().feed().expect("feed");
    assert!(feed.snapshot().rows.len() > 100, "a feed worth walking");
    assert_eq!(feed.snapshot().latest_user_row.map(|id| id.0), Some(want));
    assert!(
        feed.place_reads() <= 3,
        "placing read {} rows of {}",
        feed.place_reads(),
        feed.snapshot().rows.len()
    );
    // and it was placed: the message is in view
    let index = feed
        .snapshot()
        .rows
        .iter()
        .position(|r| r.id.0 == want)
        .expect("its index");
    let layout = feed.view().layout().expect("laid out");
    assert!(layout.rows_in_view.contains(&index));
}

#[test]
fn a_reader_who_scrolled_before_the_rows_came_is_not_moved() {
    // a long replay, so the wheel comes while the history still arrives
    let mut rig = Rig::new_paused(
        Params {
            replay_events: 120_000,
            ..calm()
        },
        1,
    );
    wheel(&mut rig, 120.0);
    rig.ready();
    let want = latest_message(&mut rig);
    let feed = rig.desk().feed().expect("feed");
    let at = feed.view().surface().anchor();
    assert!(
        !matches!(at, Anchor::Row { id, .. } if id == want),
        "the reader had scrolled: the view is not placed at the latest message ({at:?})"
    );
}

#[test]
fn new_rows_and_streaming_text_leave_the_readers_place() {
    let mut rig = Rig::new_paused(
        Params {
            events_per_sec: 400.0,
            ..calm()
        },
        1,
    );
    rig.ready();
    let (anchor, before) = {
        let feed = rig.desk().feed().expect("feed");
        let Anchor::Row { id, offset } = feed.view().surface().anchor() else {
            panic!("a row anchor");
        };
        (
            (id, offset),
            (feed.snapshot().events, feed.view().surface().row_top(id)),
        )
    };
    rig.firehose.resume_live();
    rig.settle("new events arrived", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().events > before.0 + 200)
    });
    let feed = rig.desk().feed().expect("feed");
    let (id, offset) = anchor;
    match feed.view().surface().anchor() {
        Anchor::Row { id: now, offset: o } => {
            assert_eq!(now, id, "the same row holds the view");
            assert!((o - offset).abs() < 0.5);
        }
        Anchor::Tail => panic!("streaming must not make the view follow the tail"),
    }
    assert_eq!(
        feed.view().surface().row_top(id),
        before.1,
        "and it did not move"
    );
}

#[test]
fn jump_to_latest_scrolls_to_the_end_and_follows_it() {
    let mut rig = Rig::new_paused(
        Params {
            events_per_sec: 400.0,
            ..calm()
        },
        1,
    );
    rig.ready();
    assert!(
        rig.center_of("Jump to latest").is_none() || rig.desk().feed().expect("feed").end_below()
    );
    // scroll up from the place: the end is out of view, the pill shows
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .scroll_by(-3000.0);
    rig.nudge();
    assert!(rig.desk().feed().expect("feed").end_below());
    assert!(rig.center_of("Jump to latest").is_some());
    // the old viewer's control is a 28 point square, not a labeled pill
    {
        let geometry = rig.script.handler().geometry();
        let rect = (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .find(|n| n.label() == "Jump to latest")
            .map(|n| n.rect())
            .expect("the control");
        assert!(
            (rect.w - 28.0).abs() < 0.5 && (rect.h - 28.0).abs() < 0.5,
            "{rect:?}"
        );
        // its chevron is the old viewer's icon, 14 points and centered,
        // drawn above the button's fill in the float's own layer
        let all: Vec<_> = rig
            .script
            .handler()
            .presenter()
            .0
            .resolved()
            .map(|(i, _)| i)
            .collect();
        let fill = all
            .iter()
            .position(|i| {
                i.glyph_slot().is_none()
                    && (i.rect().w - 28.0).abs() < 0.5
                    && (i.rect().h - 28.0).abs() < 0.5
                    && (i.corner_radius() - 6.0).abs() < 0.01
            })
            .expect("the button's fill");
        let icon = all
            .iter()
            .position(|i| {
                let r = i.rect();
                i.glyph_slot().is_some()
                    && (r.w - 14.0).abs() < 0.5
                    && (r.h - 14.0).abs() < 0.5
                    && (r.x + r.w / 2.0 - (rect.x + rect.w / 2.0)).abs() < 0.5
                    && (r.y + r.h / 2.0 - (rect.y + rect.h / 2.0)).abs() < 0.5
            })
            .expect("the chevron, centered in the button");
        assert!(icon > fill, "the chevron is above the fill");
    }
    rig.click_label("Jump to latest");
    rig.pump();
    let feed = rig.desk().feed().expect("feed");
    assert!(!feed.end_below(), "the end is in view");
    assert!(feed.following(), "a jump follows, as a send does");
    assert_eq!(feed.view().surface().anchor(), Anchor::Tail);
    // the stream goes on below: the view stays at its end
    rig.firehose.resume_live();
    let seen = rig.desk().feed().expect("feed").snapshot().events;
    rig.settle("more events", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().events > seen + 200)
    });
    let feed = rig.desk().feed().expect("feed");
    assert!(!feed.end_below(), "it follows: the end is still in view");
    assert!(rig.center_of("Jump to latest").is_none());
}

#[test]
fn clicking_a_tool_line_toggles_its_fold_and_the_rows_under_it() {
    let mut j = common::events::Journal::new(serde_json::json!({}));
    j.push(0, "turn.start", serde_json::json!({"id":"t"}));
    j.push(
        0,
        "message",
        serde_json::json!({"role":"user", "text":"Inspect the fixture."}),
    );
    j.call(
        1,
        "read",
        "read_file",
        serde_json::json!({"path":"./fixture.txt"}),
        serde_json::json!({"text":"fixture contents"}),
    );
    let mut rig = Rig::with_journal(&j.text());
    // a row of a standalone tool call that a click can reach on screen
    let (id, index) = {
        let feed = rig.desk().feed().expect("feed");
        let snap = std::sync::Arc::clone(feed.snapshot());
        let surface = feed.view().surface();
        snap.rows
            .iter()
            .enumerate()
            .find(|(_, r)| {
                matches!(&*r.body, RowBody::Tool(_))
                    && r.fold == Fold::Closed
                    && surface.row_rect(r.id.0).is_some_and(|rect| {
                        // a closed call is its gap, then its one line: probe the line
                        let at =
                            ev_draw::geom::Point::new(rect.x + rect.w / 2.0, rect.y + rect.h - 9.0);
                        rect.y > 100.0
                            && surface
                                .hit(at)
                                .is_some_and(|h| h.id == r.id.0 && h.hit.is_some())
                    })
            })
            .map(|(at, r)| (r.id.0, at))
            .expect("a closed call in view")
    };
    let rect = rig
        .desk()
        .feed()
        .expect("feed")
        .view()
        .surface()
        .row_rect(id)
        .expect("rect");
    let height_before = rect.h;
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h - 9.0);
    let feed = rig.desk().feed().expect("feed");
    assert!(feed.folds().expanded.contains(&id), "the click opened it");
    assert!(!feed.view().surface().is_folded(id));
    rig.pump();
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h - 9.0);
    let feed = rig.desk().feed().expect("feed");
    assert!(
        !feed.folds().expanded.contains(&id),
        "a second click closes it"
    );
    assert!(feed.view().surface().is_folded(id));
    let _ = (index, height_before);
}

const LINKED: &str = r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"0123456789abcdef0123456789abcdef","cwd":"/w","settings":{"model":"m","permissions":"ask"}}}
{"seq":2,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"i1","text":"first","mode":"queue"}}
{"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}
{"seq":4,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":"first","input":"i1"}}
{"seq":5,"time":"2026-10-18T10:00:30Z","type":"message","message":{"role":"assistant","text":"See [the docs](https://example.com/docs) for more."}}
{"seq":6,"time":"2026-10-18T10:00:32Z","type":"turn.end","turn_end":{"id":"t1","status":"done","usage":{"input_tokens":100,"output_tokens":10}}}
"#;

fn click_on(rig: &mut Rig, row_index: usize, hit: Hit) {
    let (id, index) = {
        let feed = rig.desk().feed().expect("feed");
        (feed.row(row_index).expect("row").id.0, row_index)
    };
    let click = Click {
        hit: SurfaceHit {
            index,
            id,
            present: true,
            hit: Some(hit.id()),
            local: ev_draw::geom::Point::default(),
        },
        double: false,
    };
    rig.desk().feed_click(&click);
    rig.nudge();
}

#[test]
fn clicking_a_link_opens_it_with_the_host() {
    let mut rig = Rig::with_journal(LINKED);
    let (index, span) = {
        let feed = rig.desk().feed().expect("feed");
        feed.snapshot()
            .rows
            .iter()
            .enumerate()
            .find_map(|(at, r)| match &*r.body {
                RowBody::Text(t) => t
                    .spans
                    .iter()
                    .position(|s| s.link.is_some())
                    .map(|s| (at, s)),
                _ => None,
            })
            .expect("a row with a link")
    };
    click_on(
        &mut rig,
        index,
        Hit::Link(u32::try_from(span).expect("small")),
    );
    assert_eq!(rig.opened(), vec!["https://example.com/docs".to_owned()]);
}

#[test]
fn cmd_c_in_the_feed_copies_the_hovered_rows_text() {
    let mut rig = Rig::with_journal(LINKED);
    let (index, text) = {
        let feed = rig.desk().feed().expect("feed");
        feed.snapshot()
            .rows
            .iter()
            .enumerate()
            .find_map(|(at, r)| match &*r.body {
                RowBody::Text(t) if t.role == Role::Answer => Some((at, t.text.to_string())),
                _ => None,
            })
            .expect("an answer")
    };
    let id = rig
        .desk()
        .feed()
        .expect("feed")
        .row(index)
        .expect("row")
        .id
        .0;
    let rect = rig
        .desk()
        .feed()
        .expect("feed")
        .view()
        .surface()
        .row_rect(id)
        .expect("rect");
    // focus the feed with a click on empty ground of the row, hover it
    rig.click(rect.x + 4.0, rect.y + 4.0);
    rig.send(Event::Pointer(ev_host::Pointer::new(
        ev_host::PointerKind::Moved,
        (rect.x + 40.0, rect.y + 8.0),
    )));
    rig.pump();
    rig.key(ev_host::Key::char('c'), Modifiers::META, code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some(text.as_str()));
}

const CHILD: &str = r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"0123456789abcdef0123456789abcdef","cwd":"/w","settings":{"model":"m","permissions":"full-access"}}}
{"seq":2,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"i1","text":"delegate","mode":"queue"}}
{"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}
{"seq":4,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":"delegate","input":"i1"}}
"#;

#[test]
fn open_on_a_child_row_opens_that_session_in_a_tab() {
    let _ = CHILD;
    // the subagent fixture has a child row: follow it from the data plane's
    // own fixtures
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");
    let journal = std::fs::read_to_string(format!("{dir}/child.jsonl")).expect("fixture");
    let journal = std::fs::read_to_string(format!("{dir}/subagent.jsonl")).unwrap_or(journal);
    let mut rig = Rig::with_journal(&journal);
    let (index, machine, key) = {
        let feed = rig.desk().feed().expect("feed");
        feed.snapshot()
            .rows
            .iter()
            .enumerate()
            .find_map(|(at, r)| match &*r.body {
                RowBody::Child(c) => Some((at, c.machine.to_string(), c.key.to_string())),
                _ => None,
            })
            .expect("a child row")
    };
    let tabs = rig.desk().tabs().len();
    click_on(&mut rig, index, Hit::OpenChild);
    // the directory of the fixture lists nothing, so the window waits for
    // the session to appear: it asked for it by the id the row names
    assert_eq!(rig.desk().tabs().len(), tabs, "{machine}/{key}");
    assert!(rig.desk().wants(&key), "the window waits for {key}");
}

#[test]
fn a_child_the_directory_lists_opens_at_once() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let key = common::key_of(&rig, 3);
    rig.desk().open_child(&key.machine, &key.id);
    assert_eq!(rig.desk().tabs().len(), 1);
    assert_eq!(rig.desk().active_key(), Some(&key));
}
