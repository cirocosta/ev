//! What a terminal tab costs the window, with the world RUNNING: the
//! session under a shown terminal and the terminals that are not on
//! screen wake nobody and are not synced.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{Rig, calm};
use ev_desk::showcase;
use ev_host::{Key, Modifiers, code};
use ev_live::SyntheticTerminals;

/// A window with a terminal on screen over its session; the session
/// streams unless `quiet`.
fn covered(quiet: bool) -> (Rig, Arc<SyntheticTerminals>) {
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    let source = SyntheticTerminals::new();
    setup.terminals = Some(source.clone());
    if quiet {
        firehose.pause_live();
    }
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    rig.key(Key::char('`'), Modifiers::CTRL, code::BACKQUOTE);
    rig.settle("the shell is live and has the keyboard", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|tab| tab.snapshot().status.is_live() && tab.focused())
    });
    // let every wake of the opening be taken
    rig.pump();
    (rig, source)
}

fn feed_events(rig: &mut Rig) -> u64 {
    rig.desk()
        .tabs()
        .iter()
        .map(|t| t.data.slot().load().events)
        .sum()
}

fn wait(what: &str, mut check: impl FnMut() -> bool) {
    let started = Instant::now();
    while !check() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn the_session_under_a_shown_terminal_is_not_watched_or_synced_and_catches_up_when_shown() {
    let (mut rig, _source) = covered(false);
    // the covered feed is not watched, so its publishes wake nobody; the
    // window also keeps showing the snapshot it had when it was covered
    // (the sidebar's own traffic still wakes it, so wakes are not counted)
    assert!(
        rig.desk().tabs().iter().all(|t| !t.data.watched()),
        "a covered feed is watched"
    );
    let shown = rig.desk().feed().expect("feed").snapshot().events;
    let before = feed_events(&mut rig);
    wait("the session streamed", || {
        feed_events(&mut rig) > before + 20
    });
    rig.nudge();
    assert_eq!(
        rig.desk().feed().expect("feed").snapshot().events,
        shown,
        "a covered feed was synced"
    );
    // shown again, it is watched and has what it missed
    let key = rig.desk().active_key().cloned().expect("a session");
    rig.desk().open_session(&key);
    rig.nudge();
    let feed = rig.desk().feed().expect("feed");
    assert!(feed.watched());
    assert!(feed.snapshot().events > before + 20);
}

#[test]
fn an_idle_shown_terminal_wakes_nobody() {
    let (mut rig, _source) = covered(true);
    // frames drawn for a shown terminal told its slot "watched" again each
    // time, and that wakes: frame after frame
    for _ in 0..5 {
        // one frame by hand: `pump` would take the wake it looks for
        let window = rig.window;
        rig.send(ev_host::Event::Visibility(true));
        assert!(rig.script.frame(window), "a frame was drawn");
        assert!(
            !rig.script.wake_pending(),
            "a frame of an idle terminal woke the window"
        );
    }
}
