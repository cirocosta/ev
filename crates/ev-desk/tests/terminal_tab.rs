//! The terminal tab in the window (`docs/ev-view/terminal.md`): opened
//! from the keyboard and the palette, a shell on the session's server
//! (here the synthetic source, which sends the frames the real server
//! does), the grid, input and size, and what the tab says when the shell
//! or the connection ends.

mod common;

use std::sync::Arc;

use common::{Rig, calm};
use ev_desk::showcase;
use ev_host::{Key, Modifiers, code};
use ev_live::terminal::Status;
use ev_live::{SyntheticTerminals, TerminalError};

fn rig() -> (Rig, Arc<SyntheticTerminals>) {
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    let source = SyntheticTerminals::new();
    setup.terminals = Some(source.clone());
    // the session's own stream would wake the window too
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    (rig, source)
}

fn open_terminal(rig: &mut Rig) {
    rig.key(Key::char('`'), Modifiers::CTRL, code::BACKQUOTE);
}

fn new_terminal(rig: &mut Rig) {
    rig.cmd('t', code::T);
}

/// The screen of the terminal on screen as text.
fn screen(rig: &mut Rig) -> String {
    rig.desk()
        .terms()
        .shown_tab()
        .map(|tab| {
            tab.snapshot()
                .lines()
                .map(|l| l.text.trim_end().to_owned())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

fn live(rig: &mut Rig) {
    rig.settle("the shell is live and has the keyboard", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|tab| tab.snapshot().status.is_live() && tab.focused())
    });
}

#[test]
fn ctrl_backquote_opens_a_shell_in_the_session_and_what_is_typed_reaches_it() {
    let (mut rig, source) = rig();
    assert!(rig.desk().terms().is_empty());
    open_terminal(&mut rig);
    live(&mut rig);
    assert_eq!(rig.desk().terms().len(), 1);
    assert_eq!(source.stats().starts, 1);
    // the session is the tab under the terminal
    let owner = rig
        .desk()
        .terms()
        .shown_tab()
        .expect("shown")
        .session
        .clone();
    assert_eq!(Some(&owner), rig.desk().active_key());
    rig.type_text("echo hello tab");
    rig.enter(false);
    rig.settle("the echo", |desk| {
        desk.terms().shown_tab().is_some_and(|t| {
            t.snapshot()
                .lines()
                .any(|l| l.text.starts_with("hello tab"))
        })
    });
    // Ctrl-` again shows the live terminal and starts no second one
    open_terminal(&mut rig);
    assert_eq!((rig.desk().terms().len(), source.stats().starts), (1, 1));
}

#[test]
fn new_terminal_starts_another_shell_and_each_keeps_its_own_screen() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    rig.type_text("echo first");
    rig.enter(false);
    new_terminal(&mut rig);
    live(&mut rig);
    assert_eq!((rig.desk().terms().len(), source.stats().starts), (2, 2));
    rig.type_text("echo second");
    rig.enter(false);
    rig.settle("the second echo", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.snapshot().lines().any(|l| l.text.starts_with("second")))
    });
    assert!(
        !screen(&mut rig).contains("first\n"),
        "{}",
        screen(&mut rig)
    );
    // the strip lists both after the session
    let serials: Vec<u64> = rig.desk().terms().iter().map(|t| t.serial).collect();
    rig.desk().show_terminal(serials[0]);
    rig.pump();
    assert!(screen(&mut rig).lines().any(|l| l == "first"));
}

#[test]
fn the_grids_size_reaches_the_shell() {
    let (mut rig, _source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    rig.settle("the shell has the size of the grid", |desk| {
        let Some(tab) = desk.terms().shown_tab() else {
            return false;
        };
        let (cols, rows) = tab.view().size_cells();
        let size = tab.snapshot().size;
        cols > 80 && (size.cols, size.rows) == (cols, rows)
    });
}

#[test]
fn a_shell_that_exits_with_a_status_closes_the_tab_and_a_signal_keeps_it() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    rig.type_text("exit");
    rig.enter(false);
    rig.settle("the tab is gone", |desk| desk.terms().is_empty());
    assert!(rig.desk().terms().shown.is_none());
    rig.settle("the release was answered", |desk| {
        desk.terms().closing() == 0
    });
    assert_eq!(source.stats().closes, 1);
    // a session tab is on screen again, with the composer
    assert!(rig.desk().feed().is_some());

    open_terminal(&mut rig);
    live(&mut rig);
    rig.type_text("kill");
    rig.enter(false);
    rig.settle("the signal", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.snapshot().status == Status::Exited)
    });
    // the last screen stays, and the status line says why
    assert_eq!(rig.desk().terms().len(), 1);
    assert!(screen(&mut rig).contains("kill"));
    assert!(rig.center_of("exited on a signal").is_some());
    assert_eq!(source.stats().closes, 1, "nothing was released");
}

#[test]
fn a_lost_connection_is_said_in_the_tab_and_reconnect_attaches_the_same_terminal() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    let id = rig.desk().terms().shown_tab().expect("shown").id().clone();
    source.drop_connection(&id, "connection reset by the test");
    rig.settle("lost", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| matches!(t.snapshot().status, Status::Lost(_)))
    });
    assert!(rig.center_of("connection reset by the test").is_some());
    let attaches = source.stats().attaches;
    rig.click_label("Reconnect");
    live(&mut rig);
    assert_eq!(source.stats().attaches, attaches + 1);
    assert_eq!(source.stats().starts, 1, "never a replacement");
    assert_eq!(rig.desk().terms().shown_tab().expect("shown").id(), &id);
}

#[test]
fn closing_the_tab_ends_the_shell_and_an_uncertain_close_restores_it_unshown() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    source.hold_closes(true);
    // Cmd-W closes the terminal on screen, not the session under it
    rig.cmd('w', code::W);
    assert!(rig.desk().terms().is_empty());
    assert!(rig.desk().feed().is_some(), "the session is still open");
    assert_eq!(rig.desk().terms().closing(), 1, "the answer is awaited");
    source.hold_closes(false);
    rig.settle("the answer", |desk| desk.terms().closing() == 0);
    assert_eq!(source.stats().closes, 1);

    // two failures: uncertain
    open_terminal(&mut rig);
    live(&mut rig);
    let id = rig.desk().terms().shown_tab().expect("shown").id().clone();
    source.fail_closes([
        TerminalError::transient("connection reset"),
        TerminalError::transient("bad gateway"),
    ]);
    rig.cmd('w', code::W);
    rig.settle("restored", |desk| desk.terms().len() == 1);
    let notice = rig.desk().notice().expect("a notice").to_owned();
    assert!(notice.starts_with("Terminal close uncertain"), "{notice}");
    assert!(
        notice.contains("bad gateway") && notice.contains(&*id),
        "{notice}"
    );
    assert!(
        rig.desk().terms().shown.is_none(),
        "restored in the background, focus stays"
    );
    // closing it again retries the same terminal
    let serial = rig.desk().terms().iter().next().expect("tab").serial;
    rig.desk().show_terminal(serial);
    rig.cmd('w', code::W);
    rig.settle("closed", |desk| {
        desk.terms().is_empty() && desk.terms().closing() == 0
    });
    assert_eq!(source.stats().closes, 4);
}

#[test]
fn a_terminal_needs_a_session() {
    let (mut rig, source) = rig();
    // close the one open session: nothing to own a terminal
    rig.cmd('w', code::W);
    assert!(rig.desk().tabs().is_empty());
    open_terminal(&mut rig);
    let notice = rig.desk().notice().expect("a notice").to_owned();
    assert!(notice.starts_with("No session open"), "{notice}");
    assert_eq!(source.stats().starts, 0);
}

#[test]
fn the_palette_lists_the_terminal_commands_with_their_keys_and_runs_them() {
    let (mut rig, source) = rig();
    rig.cmd('k', code::K);
    rig.type_text("terminal");
    let rows: Vec<(String, String)> = {
        let palette = rig.desk().palette().expect("the palette is open");
        (0..palette.len())
            .filter_map(|at| palette.row(at))
            .map(|item| (item.label.clone(), item.detail.clone()))
            .collect()
    };
    assert!(
        rows.contains(&("Open Terminal".to_owned(), "Ctrl-`".to_owned())),
        "{rows:?}"
    );
    assert!(
        rows.contains(&("New Terminal".to_owned(), "Cmd-T".to_owned())),
        "{rows:?}"
    );
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    live(&mut rig);
    assert_eq!(source.stats().starts, 1);
}

#[test]
fn only_the_terminal_on_screen_is_watched() {
    let (mut rig, source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    let first = rig.desk().terms().shown.expect("shown");
    new_terminal(&mut rig);
    live(&mut rig);
    let second = rig.desk().terms().shown.expect("shown");
    let watched = |rig: &mut Rig| -> Vec<bool> {
        rig.desk()
            .terms()
            .iter()
            .map(ev_desk::term_tabs::TermTab::watched)
            .collect()
    };
    assert_eq!(watched(&mut rig), [false, true]);
    // a hidden shell that prints is published and wakes nobody; the
    // window takes its snapshot when it is shown
    let hidden = rig.desk().terms().get(first).expect("tab").id().clone();
    source.type_text(&hidden, "echo quiet\n");
    rig.desk().show_terminal(first);
    rig.pump();
    assert_eq!(watched(&mut rig), [true, false]);
    rig.settle("the shown shell has its output", |desk| {
        desk.terms()
            .get(first)
            .is_some_and(|t| t.snapshot().lines().any(|l| l.text.starts_with("quiet")))
    });
    // closing the second ends its watch with the tab
    rig.desk().close_terminal(second);
    rig.settle("the close", |desk| desk.terms().closing() == 0);
    assert_eq!(watched(&mut rig), [true]);
}

#[test]
fn the_tab_is_named_by_the_program_or_the_start_directory() {
    let (mut rig, _source) = rig();
    open_terminal(&mut rig);
    live(&mut rig);
    let label = |rig: &mut Rig| {
        rig.desk()
            .terms()
            .shown_tab()
            .expect("shown")
            .label()
            .to_owned()
    };
    assert_eq!(label(&mut rig), "project", "the directory's name");
    rig.type_text("title build");
    rig.enter(false);
    rig.settle("the program's title", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.label() == "build")
    });
}

#[test]
fn a_terminal_the_server_does_not_have_is_not_called_connecting() {
    let (mut rig, source) = rig();
    rig.desk()
        .attach_terminal("0123456789abcdef0123456789abcdef");
    rig.settle("lost", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| matches!(t.snapshot().status, Status::Lost(_)))
    });
    assert_eq!(source.stats().starts, 0);
    let tab = rig.desk().terms().shown_tab().expect("shown");
    assert!(
        !tab.snapshot().detail.contains("connecting"),
        "{}",
        tab.snapshot().detail
    );
    assert!(tab.label().contains("no replacement was created"));
}

#[test]
fn a_strip_with_more_tabs_than_fit_keeps_the_shown_tab_inside_its_column() {
    let (mut rig, _source) = rig();
    // six sessions of 200 points each do not fit beside the sidebar and
    // the right panel
    for n in 0..6 {
        let key = common::key_of(&rig, n);
        rig.desk().open_session(&key);
    }
    rig.nudge();
    open_terminal(&mut rig);
    live(&mut rig);
    rig.pump();
    let panel = rig.rect_of("Details").expect("the right panel's tab").0;
    let tab = rig.rect_of("project").expect("the terminal's tab");
    assert!(
        tab.0 >= 0.0 && tab.0 + tab.2 <= panel,
        "the tab at {tab:?} spills under the panel at {panel}"
    );
    // and a session tab shown again is in view too
    rig.desk().activate_tab(0);
    rig.nudge();
    let first = rig
        .desk()
        .tabs()
        .get(0)
        .expect("tab")
        .data
        .label()
        .to_owned();
    let tab = rig.rect_of(&first).expect("the first tab");
    assert!(tab.0 + tab.2 <= panel, "the tab at {tab:?} is clipped");
}
