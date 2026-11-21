//! A session tab, a file tab and a terminal tab in one window: one of
//! them covers the page, the keys reach only it, the strip keeps it in
//! view, a restart brings all three back, and a dirty file stops a quit.

use crate::common;

use std::sync::Arc;

use common::{Bus, Rig, calm, journal_titled};
use ev_desk::file_tabs::Staged;
use ev_desk::showcase;
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, code};
use ev_live::SyntheticTerminals;
use ev_ui::Role;

fn journal() -> String {
    journal_titled("A named session", &[("hi", "hello")])
}

fn press(rig: &mut Rig, c: char) {
    let event = KeyEvent::new(KeyState::Down, Key::char(c)).with_text(&c.to_string());
    rig.send(Event::Key(event));
    rig.pump();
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

/// Which kind of tab covers the session page; panics when two do.
fn shown(rig: &mut Rig) -> &'static str {
    let desk = rig.desk();
    match (
        desk.file_tabs().shown.is_some(),
        desk.terms().shown.is_some(),
    ) {
        (false, false) => "session",
        (true, false) => "file",
        (false, true) => "terminal",
        (true, true) => panic!("a file and a terminal both cover the session"),
    }
}

fn answered(rig: &mut Rig, answer: impl FnOnce()) {
    let before = rig.desk().documents_consumed();
    answer();
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
}

/// Opens `notes.txt` (`abc`) of the session in a file tab.
fn open_notes(rig: &mut Rig, bus: &Bus) {
    let asked = bus.file_calls().len();
    rig.desk().open_file("notes.txt", 0);
    rig.settle("the file is asked for", |_| {
        bus.file_calls().len() == asked + 1
    });
    answered(rig, || bus.answer_read(asked, Ok(("abc\n", "v1"))));
}

/// The rectangle of the strip's tab with this title.
fn tab_rect(rig: &Rig, label: &str) -> Option<(f32, f32, f32, f32)> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.role() == Role::Tab && n.label() == label)
        .map(|n| {
            let r = n.rect();
            (r.x, r.y, r.w, r.h)
        })
}

fn composer_text(rig: &mut Rig) -> String {
    rig.desk()
        .feed()
        .expect("a feed")
        .composer
        .field
        .text()
        .to_owned()
}

fn editor_text(rig: &mut Rig) -> String {
    let tab = rig.desk().file_tabs().shown_tab().expect("a file");
    tab.host.editor().text().clone()
}

fn screen(rig: &mut Rig) -> String {
    rig.desk()
        .terms()
        .shown_tab()
        .expect("a terminal")
        .snapshot()
        .lines()
        .map(|l| l.text.trim_end().to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

fn three() -> (Rig, Bus, Arc<SyntheticTerminals>) {
    let source = SyntheticTerminals::new();
    let (mut rig, bus) = Rig::with_bus_and_terminals(&journal(), source.clone());
    open_notes(&mut rig, &bus);
    open_terminal(&mut rig);
    (rig, bus, source)
}

#[test]
fn showing_each_tab_in_turn_shows_only_that_one_and_the_keys_reach_only_it() {
    let (mut rig, bus, _source) = three();
    let file = rig.desk().file_tabs().iter().next().expect("file").serial;
    let term = rig.desk().terms().shown.expect("terminal");
    // opening the terminal replaced the file on screen
    assert_eq!(shown(&mut rig), "terminal");
    assert_eq!(
        rig.desk().file_tabs().len(),
        1,
        "the file tab is still open"
    );

    rig.desk().activate_tab(0);
    rig.pump();
    assert_eq!(shown(&mut rig), "session");
    rig.cmd('l', code::L);
    rig.type_text("ses");
    assert_eq!(composer_text(&mut rig), "ses");

    rig.desk().show_file(file);
    rig.pump();
    assert_eq!(shown(&mut rig), "file");
    press(&mut rig, 'i');
    rig.type_text("fil");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(editor_text(&mut rig).contains("fil"));

    rig.desk().show_terminal(term);
    rig.nudge();
    live(&mut rig);
    assert_eq!(shown(&mut rig), "terminal");
    rig.type_text("echo trm");
    rig.enter(false);
    rig.settle("the echo", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.snapshot().lines().any(|l| l.text.starts_with("trm")))
    });

    rig.desk().activate_tab(0);
    rig.pump();
    assert_eq!(shown(&mut rig), "session");
    rig.cmd('l', code::L);
    rig.type_text("!");
    // nothing typed for another tab reached the composer, and the file
    // and the shell kept what was typed for them only
    assert_eq!(composer_text(&mut rig), "ses!");
    rig.desk().show_file(file);
    rig.pump();
    let text = editor_text(&mut rig);
    assert!(text.contains("fil") && !text.contains("ses") && !text.contains("trm"));
    assert!(!text.contains('!'));
    rig.desk().show_terminal(term);
    rig.nudge();
    live(&mut rig);
    let screen = screen(&mut rig);
    assert!(!screen.contains("ses") && !screen.contains("fil") && !screen.contains('!'));
    assert_eq!(bus.file_calls().len(), 1, "the file was read once");
}

/// Three sessions, a terminal on the last of them.
fn sessions_and_a_terminal() -> (Rig, Arc<SyntheticTerminals>) {
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.restored.sidebar_open = true;
    let source = SyntheticTerminals::new();
    setup.terminals = Some(source.clone());
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    for n in 0..3 {
        let key = common::key_of(&rig, n);
        rig.desk().open_session(&key);
    }
    rig.nudge();
    (rig, source)
}

#[test]
fn closing_the_shown_terminal_shows_the_session_it_sat_under() {
    // a decided difference from the old viewer, which showed the column's
    // first tab: every view that closes while shown gives the screen back
    // to its owner
    let (mut rig, _source) = sessions_and_a_terminal();
    let owner = rig.desk().active_key().cloned().expect("a session");
    let owner_at = rig.desk().tabs().active();
    assert_ne!(Some(&owner), rig.desk().tabs().get(0).map(|t| &t.key));
    open_terminal(&mut rig);
    assert_eq!(shown(&mut rig), "terminal");
    let serial = rig.desk().terms().shown.expect("shown");
    rig.desk().close_terminal(serial);
    rig.pump();
    assert_eq!(shown(&mut rig), "session");
    assert_eq!(rig.desk().tabs().active(), owner_at, "its owner");
    assert!(rig.desk().terms().is_empty());

    // a terminal that was not on screen leaves the page alone
    rig.desk().activate_tab(2);
    open_terminal(&mut rig);
    let hidden = rig.desk().terms().shown.expect("shown");
    rig.desk().activate_tab(1);
    rig.pump();
    rig.desk().close_terminal(hidden);
    rig.pump();
    assert_eq!(rig.desk().tabs().active(), Some(1));
}

#[test]
fn cmd_w_closes_the_shown_terminal_and_not_the_conversation_under_it() {
    let (mut rig, _source) = sessions_and_a_terminal();
    let tabs = rig.desk().tabs().len();
    let owner = rig.desk().active_key().cloned().expect("a session");
    open_terminal(&mut rig);
    assert_eq!(shown(&mut rig), "terminal");
    rig.cmd('w', ev_host::code::W);
    rig.pump();
    assert_eq!(rig.desk().tabs().len(), tabs, "no conversation closed");
    assert_eq!(rig.desk().active_key(), Some(&owner), "its owner shows");
    assert_eq!(shown(&mut rig), "session");
}

#[test]
fn the_strip_keeps_the_shown_tab_of_each_kind_inside_its_column() {
    let (mut rig, _source) = sessions_and_a_terminal();
    for n in 3..6 {
        let key = common::key_of(&rig, n);
        rig.desk().open_session(&key);
    }
    rig.desk()
        .stage_file("crates/app/main.rs", "fn main() {}\n", Staged::Normal);
    rig.nudge();
    let file = rig.desk().file_tabs().shown.expect("the staged file");
    let file_label = rig
        .desk()
        .file_tabs()
        .shown_tab()
        .expect("tab")
        .label
        .clone();
    open_terminal(&mut rig);
    let term = rig.desk().terms().shown.expect("terminal");
    let term_label = rig
        .desk()
        .terms()
        .shown_tab()
        .expect("tab")
        .label()
        .to_owned();
    let last = rig.desk().tabs().len() - 1;
    let first_label = rig
        .desk()
        .tabs()
        .get(0)
        .expect("tab")
        .data
        .label()
        .to_owned();
    // the strip ends at the window's edge: there is no panel beside it
    let panel = 1200.0;
    let left = rig.desk().sidebar_width();
    let inside = |rig: &Rig, label: &str, what: &str| {
        let r = tab_rect(rig, label).unwrap_or_else(|| panic!("{what}: no tab {label}"));
        assert!(
            r.0 >= left && r.0 + r.2 <= panel,
            "{what}: the tab {label} at {r:?} is outside the column {left}..{panel}"
        );
    };
    for round in 0..2 {
        rig.desk().show_file(file);
        rig.nudge();
        inside(&rig, &file_label, &format!("file, round {round}"));
        rig.desk().show_terminal(term);
        rig.nudge();
        inside(&rig, &term_label, &format!("terminal, round {round}"));
        rig.desk().activate_tab(0);
        rig.nudge();
        inside(&rig, &first_label, &format!("first session, round {round}"));
        rig.desk().activate_tab(last);
        rig.nudge();
        let label = rig
            .desk()
            .tabs()
            .get(last)
            .expect("tab")
            .data
            .label()
            .to_owned();
        inside(&rig, &label, &format!("last session, round {round}"));
    }
}

/// A window over `dir` with the session, a file and a terminal, and
/// `show` on screen: it was left with a shutdown.
fn first_window(dir: &std::path::Path, source: &Arc<SyntheticTerminals>) -> String {
    let (mut rig, bus) = Rig::with_records_and_terminals(&journal(), dir, source.clone());
    rig.pump();
    open_notes(&mut rig, &bus);
    open_terminal(&mut rig);
    let id = rig
        .desk()
        .terms()
        .shown_tab()
        .expect("terminal")
        .id()
        .to_string();
    rig.desk().shutdown();
    id
}

#[test]
fn a_restart_restores_all_three_and_the_one_that_was_shown() {
    let dir = tempfile::tempdir().expect("dir");
    let source = SyntheticTerminals::new();
    let id = first_window(dir.path(), &source);
    // each round restarts, checks what comes back and what is shown, then
    // shows another kind before it quits
    let mut next = ["terminal", "file", "session", "terminal"].into_iter();
    let mut expected = next.next().expect("first");
    for round in 0..3 {
        let (mut rig, bus) =
            Rig::with_records_and_terminals(&journal(), dir.path(), source.clone());
        rig.pump();
        if expected == "file" {
            rig.settle("the file is asked for", |_| !bus.file_calls().is_empty());
        }
        rig.pump();
        assert_eq!(rig.desk().tabs().len(), 1, "round {round}: the session tab");
        assert_eq!(
            rig.desk().file_tabs().len(),
            1,
            "round {round}: the file tab"
        );
        assert_eq!(
            rig.desk().terms().len(),
            1,
            "round {round}: the terminal tab"
        );
        assert_eq!(
            rig.desk()
                .terms()
                .iter()
                .next()
                .expect("tab")
                .id()
                .to_string(),
            id,
            "round {round}: the same shell"
        );
        assert_eq!(shown(&mut rig), expected, "round {round}");
        // now show the next kind and quit
        expected = next.next().expect("next");
        match expected {
            "file" => {
                let file = rig.desk().file_tabs().iter().next().expect("file").serial;
                rig.desk().show_file(file);
            }
            "terminal" => {
                let term = rig.desk().terms().iter().next().expect("terminal").serial;
                rig.desk().show_terminal(term);
            }
            _ => rig.desk().activate_tab(0),
        }
        rig.pump();
        rig.desk().shutdown();
    }
}

#[test]
fn quit_is_refused_over_a_dirty_file_while_a_terminal_is_shown() {
    let (mut rig, bus, _source) = three();
    let file = rig.desk().file_tabs().iter().next().expect("file").serial;
    rig.desk().show_file(file);
    rig.pump();
    press(&mut rig, 'i');
    rig.type_text("X");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.desk().file_tabs().shown_tab().expect("file").dirty());
    let term = rig.desk().terms().iter().next().expect("terminal").serial;
    rig.desk().show_terminal(term);
    rig.nudge();
    live(&mut rig);
    assert_eq!(shown(&mut rig), "terminal");
    rig.desk().run(ev_desk::keys::Action::Quit);
    rig.pump();
    assert!(!rig.desk().quit_requested(), "nothing may be lost");
    assert_eq!(rig.desk().notice(), Some(ev_desk::ops::QUIT_BLOCKED));
    assert_eq!(shown(&mut rig), "file", "the dirty file is shown");
    assert_eq!(rig.desk().terms().len(), 1, "the terminal tab stays");
    assert_eq!(bus.file_calls().len(), 1);
}
