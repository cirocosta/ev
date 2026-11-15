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

#[allow(dead_code)]
fn feed_events(rig: &mut Rig) -> u64 {
    rig.desk()
        .tabs()
        .iter()
        .map(|t| t.data.slot().load().events)
        .sum()
}

#[allow(dead_code)]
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
