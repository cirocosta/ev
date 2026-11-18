//! What the tab does when the data plane refuses or loses a command: a
//! full command queue, a close that must settle, a size that must arrive.

use crate::common;

use std::sync::Arc;

use common::{Rig, calm};
use ev_desk::showcase;
use ev_host::{Key, Modifiers, code};
use ev_live::SyntheticTerminals;
use ev_live::terminal::InputRefused;

fn rig() -> (Rig, Arc<SyntheticTerminals>) {
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    let source = SyntheticTerminals::new();
    setup.terminals = Some(source.clone());
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    (rig, source)
}

fn open_terminal(rig: &mut Rig) {
    rig.key(Key::char('`'), Modifiers::CTRL, code::BACKQUOTE);
    live(rig);
}

fn live(rig: &mut Rig) {
    rig.settle("the shell is live and has the keyboard", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|tab| tab.snapshot().status.is_live() && tab.focused())
    });
}

/// Fills the command queue of the terminal on screen until a command is
/// refused, then closes it at once. Whether the task drained a slot in
/// between is up to the race: true when the close was refused.
fn flood_then_close(rig: &mut Rig) -> bool {
    let serial = rig.desk().terms().shown.expect("shown");
    let mut full = false;
    for _ in 0..200_000 {
        let sent = rig.desk().terms().shown_tab().map(|t| t.send_text("x"));
        if matches!(sent, Some(Err(InputRefused::Full))) {
            full = true;
            break;
        }
    }
    assert!(full, "the queue never filled");
    rig.desk().close_terminal(serial);
    rig.desk().terms().get(serial).is_some()
}

#[test]
fn a_close_refused_by_a_full_queue_keeps_the_tab_and_can_be_retried() {
    let (mut rig, source) = rig();
    // the task may drain a slot between the refused text and the close
    // (then the close is accepted and the tab goes): try again
    let mut refused = false;
    for _ in 0..200 {
        open_terminal(&mut rig);
        if flood_then_close(&mut rig) {
            refused = true;
            break;
        }
        rig.settle("the close is answered", |desk| desk.terms().closing() == 0);
    }
    assert!(refused, "a close was never refused in 200 tries");
    // nothing was sent, the shell is still there, and the tab says why
    let tab = rig.desk().terms().shown_tab().expect("the tab stays shown");
    assert!(
        tab.note().is_some_and(|n| n.contains("could not close")),
        "{:?}",
        tab.note()
    );
    assert_eq!(rig.desk().terms().closing(), 0);
    // once the queue has drained, closing again ends it
    let closes = source.stats().closes;
    let serial = rig.desk().terms().shown.expect("shown");
    let started = std::time::Instant::now();
    while rig.desk().terms().get(serial).is_some() {
        assert!(started.elapsed().as_secs() < 20, "the retry never closed");
        rig.desk().close_terminal(serial);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    rig.settle("the close is answered", |desk| desk.terms().closing() == 0);
    assert!(source.stats().closes > closes);
}

#[test]
fn a_shell_that_exits_with_a_status_is_not_asked_to_close_again() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    // the server answers slowly: the close the data plane starts for the
    // exited shell is in flight while the window sees the exit
    source.hold_closes(true);
    rig.type_text("exit");
    rig.enter(false);
    rig.settle("the tab left the strip", |desk| desk.terms().is_empty());
    assert_eq!(rig.desk().terms().closing(), 1);
    assert_eq!(
        rig.desk().terms().closes_asked(),
        0,
        "a second close could land after the task's last poll and wait forever"
    );
    source.hold_closes(false);
    rig.settle("the release was answered", |desk| {
        desk.terms().closing() == 0
    });
}

#[test]
fn a_resize_the_queue_refused_is_sent_again_when_there_is_room() {
    let (mut rig, _source) = rig();
    open_terminal(&mut rig);
    rig.settle("the shell has the grid's size", |desk| {
        desk.terms().shown_tab().is_some_and(|t| {
            let (cols, rows) = t.view().size_cells();
            let size = t.snapshot().size;
            size.cell_height > 0 && (size.cols, size.rows) == (cols, rows)
        })
    });
    let before = rig
        .desk()
        .terms()
        .shown_tab()
        .expect("shown")
        .view()
        .size_cells();
    // The whole path, end to end. Whether the queue is still full when
    // the frame offers the new size is a race with the runtime, so this
    // test alone cannot prove the refusal: `Told` in term_tabs.rs has the
    // deterministic state test (a refused size is offered again).
    //
    // fill the queue with work that takes the shell a while (pastes of
    // 16 KiB), so that it is still full when the next frame wants to
    // tell the size
    let big = "x".repeat(16 * 1024);
    let mut full = false;
    for _ in 0..100_000 {
        let sent = rig.desk().terms().shown_tab().map(|t| t.send_text(&big));
        if matches!(sent, Some(Err(InputRefused::Full))) {
            full = true;
            break;
        }
    }
    assert!(full, "the queue never filled");
    // the window is made narrower: the grid has a new size to tell, and
    // the queue refuses it
    let window = rig.window;
    rig.script.resize(window, (700.0, 500.0), 2.0);
    rig.pump();
    let (cols, rows) = rig
        .desk()
        .terms()
        .shown_tab()
        .expect("shown")
        .view()
        .size_cells();
    assert_ne!((cols, rows), before, "the window changed the grid's size");
    // once the shell has taken the queue, the size arrives without any
    // further resize of the window
    rig.settle("the shell has the new size", |desk| {
        desk.terms().shown_tab().is_some_and(|t| {
            let size = t.snapshot().size;
            (size.cols, size.rows) == (cols, rows)
        })
    });
}
