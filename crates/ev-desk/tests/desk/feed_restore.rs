//! A feed comes back as the reader left it, after Close Tab and Reopen
//! Closed Tab and after a relaunch: a follow keeps following, a reader
//! who scrolled to the end by hand is not pulled along by the next
//! append, and a reader partway up keeps their row and offset.

use crate::common;

use common::{Bus, Rig, journal, more_turns};
use ev_desk::keys::Action;
use ev_ui::surface::Anchor;

fn drawn(rig: &mut Rig) {
    rig.settle("the feed is drawn", |desk| {
        desk.feed().is_some_and(|f| {
            f.view()
                .layout()
                .is_some_and(|l| !l.rows_in_view.is_empty() && !l.needs_frame)
        })
    });
    rig.pump();
}

fn long_session() -> String {
    let answer = "a long answer that fills lines of the feed. ".repeat(40);
    let turns: Vec<(&str, &str)> = (0..12).map(|_| ("question", answer.as_str())).collect();
    journal(&turns)
}

/// Where the reader leaves the feed before it closes.
#[derive(Clone, Copy, Debug)]
enum Left {
    /// Following the end, as after Jump to Latest.
    Following,
    /// At the end by a scroll of their own, not following.
    AtEndByHand,
    /// Partway up.
    Partway,
}

fn scroll(rig: &mut Rig, by: f32) {
    rig.desk()
        .feed()
        .expect("feed")
        .view()
        .surface_mut()
        .scroll_by(by);
    rig.nudge();
}

fn leave(rig: &mut Rig, left: Left) {
    scroll(rig, -3000.0);
    match left {
        Left::Following => rig.desk().feed().expect("feed").follow_latest(),
        Left::AtEndByHand => scroll(rig, 1.0e6),
        Left::Partway => {}
    }
    rig.nudge();
    let feed = rig.desk().feed().expect("feed");
    assert_eq!(
        feed.following(),
        matches!(left, Left::Following),
        "{left:?}"
    );
    if let Left::AtEndByHand = left {
        assert!(!feed.end_below(), "the reader is at the end");
    }
}

/// Appends a long turn, waits for it, and checks the reader is where
/// `left` says they should be.
fn append_and_check(rig: &mut Rig, bus: &Bus, left: Left, anchor: Anchor) {
    let feed = rig.desk().feed().expect("feed");
    assert_eq!(
        feed.following(),
        matches!(left, Left::Following),
        "{left:?} came back"
    );
    if let Left::Partway = left {
        assert_eq!(
            feed.view().surface().anchor(),
            anchor,
            "the same row and offset"
        );
    }
    let before = feed.snapshot().rows.len();
    let answer = "the answer streams on and on. ".repeat(60);
    bus.append(&more_turns(12, &[("next", answer.as_str())]));
    rig.settle("the turn arrived", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().rows.len() > before)
    });
    rig.pump();
    rig.pump();
    let feed = rig.desk().feed().expect("feed");
    match left {
        Left::Following => assert!(!feed.end_below(), "the follow kept the end in view"),
        Left::AtEndByHand => assert!(feed.end_below(), "the append did not pull the reader"),
        Left::Partway => {
            assert!(feed.end_below());
            assert_eq!(feed.view().surface().anchor(), anchor, "still on the row");
        }
    }
}

fn reopened(left: Left) {
    let (mut rig, bus) = Rig::with_bus(&long_session());
    drawn(&mut rig);
    leave(&mut rig, left);
    let anchor = rig.desk().feed().expect("feed").view().surface().anchor();
    rig.desk().run(Action::CloseTab);
    rig.pump();
    assert!(rig.desk().feed().is_none(), "the tab closed");
    rig.desk().run(Action::ReopenTab);
    drawn(&mut rig);
    append_and_check(&mut rig, &bus, left, anchor);
}

fn relaunched(left: Left) {
    let dir = tempfile::tempdir().expect("dir");
    let anchor;
    {
        let (mut rig, _bus) = Rig::with_records(&long_session(), dir.path());
        drawn(&mut rig);
        leave(&mut rig, left);
        anchor = rig.desk().feed().expect("feed").view().surface().anchor();
        rig.desk().shutdown();
    }
    let (mut rig, bus) = Rig::with_records(&long_session(), dir.path());
    drawn(&mut rig);
    append_and_check(&mut rig, &bus, left, anchor);
}

#[test]
fn a_reopened_tab_keeps_a_follow() {
    reopened(Left::Following);
}

#[test]
fn a_reopened_tab_at_the_end_by_hand_is_not_pulled_along() {
    reopened(Left::AtEndByHand);
}

#[test]
fn a_reopened_tab_partway_up_keeps_its_row() {
    reopened(Left::Partway);
}

#[test]
fn a_relaunch_keeps_a_follow() {
    relaunched(Left::Following);
}

#[test]
fn a_relaunch_at_the_end_by_hand_is_not_pulled_along() {
    relaunched(Left::AtEndByHand);
}

#[test]
fn a_relaunch_partway_up_keeps_its_row() {
    relaunched(Left::Partway);
}

#[test]
fn a_tab_behind_follows_after_two_relaunches() {
    let dir = tempfile::tempdir().expect("dir");
    let records = || ev_desk::record::Records::new(dir.path());
    let launch = |fresh: bool| {
        let (mut setup, firehose) = ev_desk::showcase::setup(common::calm(), 2);
        let keys = setup.open.clone();
        let (persist, restored) = ev_desk::persist::Persist::open(records()).expect("open");
        setup.persist = Some(persist);
        setup.restored = restored;
        if !fresh {
            setup.open = Vec::new();
        }
        firehose.pause_live();
        (Rig::with_setup(setup, firehose), keys)
    };
    let saved_follow = |key: &ev_live::SessionKey| {
        let (_persist, restored) = ev_desk::persist::Persist::open(records()).expect("open");
        restored.session(key).follow
    };
    let keys = {
        let (mut rig, keys) = launch(true);
        for key in &keys {
            rig.desk().open_session(key);
            drawn(&mut rig);
            rig.desk().feed().expect("feed").follow_latest();
            rig.nudge();
        }
        rig.desk().shutdown();
        keys
    };
    assert!(saved_follow(&keys[0]), "tab A was saved following");
    {
        let (mut rig, _) = launch(false);
        drawn(&mut rig);
        // the reader only types in tab B, which is on screen
        rig.desk().focus_composer();
        rig.nudge();
        rig.type_text("hello");
        rig.desk().shutdown();
    }
    assert!(saved_follow(&keys[0]), "tab A, never shown, still follows");
}
