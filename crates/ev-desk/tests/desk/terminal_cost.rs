//! What a terminal tab costs the window, with the world RUNNING: the
//! session under a shown terminal and the terminals that are not on
//! screen wake nobody and are not synced.

use crate::common;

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
    use ev_desk::keys::{Action, PaneAction};

    let (mut rig, _source) = covered(false);
    rig.desk().run(Action::Pane(PaneAction::Merge));
    rig.nudge();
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
    // the shell answers the grid's size once, and that answer wakes the
    // window: it is the opening's, not a frame's. Right after the opening
    // it is still on its way, so take it in before counting wakes.
    rig.settle("the shell has the grid's size", |desk| {
        desk.terms().shown_tab().is_some_and(|t| {
            let (cols, rows) = t.view().size_cells();
            let size = t.snapshot().size;
            (size.cols, size.rows) == (cols, rows)
        })
    });
    rig.pump();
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

#[test]
fn a_hidden_terminal_that_prints_does_not_call_the_waker() {
    let (mut rig, source) = covered(true);
    let first = rig.desk().terms().shown.expect("shown");
    rig.key(Key::char('t'), Modifiers::META, code::T);
    rig.settle("the second shell is live", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.snapshot().status.is_live() && t.focused())
    });
    // the shown shell has the grid's size: nothing of its own is left to
    // arrive and wake the window
    rig.settle("the second shell has the grid's size", |desk| {
        desk.terms().shown_tab().is_some_and(|t| {
            let (cols, rows) = t.view().size_cells();
            let size = t.snapshot().size;
            (size.cols, size.rows) == (cols, rows)
        })
    });
    // the first is hidden now
    let hidden = rig.desk().terms().get(first).expect("tab").id().clone();
    rig.pump();
    let published = |rig: &mut Rig| {
        rig.desk()
            .terms()
            .get(first)
            .map(ev_desk::term_tabs::TermTab::published)
    };
    let before = published(&mut rig);
    source.type_text(&hidden, "echo quiet\n");
    wait("the hidden shell printed", || published(&mut rig) != before);
    assert!(
        !rig.script.wake_pending(),
        "a publish of an unwatched slot called the waker"
    );
}
