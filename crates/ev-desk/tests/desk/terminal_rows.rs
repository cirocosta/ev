//! Three rows of the terminal page that the first round left without a
//! test: the tab's title, a closed session taking no new terminal, and
//! the status line (`docs/ev-view/terminal.md`, "Open and close" and
//! "Where the shell runs").

use crate::common;

use std::sync::Arc;

use common::{Bus, Rig, journal_titled};
use ev_host::{Key, Modifiers, code};
use ev_live::SyntheticTerminals;
use ev_ui::Role;

fn journal() -> String {
    journal_titled("A named session", &[("hi", "hello")])
}

/// The session's journal followed by its close.
fn closed_journal() -> String {
    let close = r#"{"seq":7,"time":"2026-10-18T10:07:00Z","type":"close"}"#;
    format!("{}\n{close}", journal())
}

fn open_terminal(rig: &mut Rig) {
    rig.key(Key::char('`'), Modifiers::CTRL, code::BACKQUOTE);
}

fn live(rig: &mut Rig) {
    rig.settle("the shell is live and has the keyboard", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|tab| tab.snapshot().status.is_live() && tab.focused())
    });
}

fn window() -> (Rig, Bus, Arc<SyntheticTerminals>) {
    let source = SyntheticTerminals::new();
    let (rig, bus) = Rig::with_bus_and_terminals(&journal(), source.clone());
    (rig, bus, source)
}

/// Whether a node of the frame on screen has this role and label.
fn has(rig: &Rig, role: Option<Role>, label: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label() == label && role.is_none_or(|r| n.role() == r))
}

#[test]
fn the_strip_titles_a_terminal_by_its_program_and_falls_back_to_the_directory() {
    let (mut rig, _bus, _source) = window();
    open_terminal(&mut rig);
    live(&mut rig);
    // the program has set no title: the start directory's name (the
    // session's directory is `/synthetic/project`)
    assert!(
        has(&rig, Some(Role::Tab), "terminal \u{2014} project"),
        "the directory names the tab"
    );
    // the program sets a title: the strip shows it
    rig.type_text("title builder");
    rig.enter(false);
    rig.settle("the strip shows the program's title", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.label() == "builder")
    });
    rig.pump();
    assert!(has(&rig, Some(Role::Tab), "builder"));
    assert!(!has(&rig, Some(Role::Tab), "terminal \u{2014} project"));
    // and clears it: the directory's name is back
    rig.type_text("title");
    rig.enter(false);
    rig.settle("the directory names the tab again", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|t| t.label() == "terminal \u{2014} project")
    });
    rig.pump();
    assert!(has(&rig, Some(Role::Tab), "terminal \u{2014} project"));
}

#[test]
fn a_closed_session_takes_no_new_terminal_and_says_why() {
    let source = SyntheticTerminals::new();
    let (mut rig, _bus) = Rig::with_bus_and_terminals(&closed_journal(), source.clone());
    assert!(rig.desk().feed().expect("feed").snapshot().closed);
    for (what, key) in [("Open Terminal", false), ("New Terminal", true)] {
        open_terminal_by(&mut rig, key);
        rig.pump();
        assert_eq!(
            rig.desk().notice(),
            Some("A closed session takes no new terminal"),
            "{what}"
        );
        assert!(rig.desk().terms().is_empty(), "{what}");
    }
    assert_eq!(source.stats().starts, 0, "no shell was asked for");
}

/// Open Terminal (Ctrl and backquote), or New Terminal (Cmd-T).
fn open_terminal_by(rig: &mut Rig, new: bool) {
    if new {
        rig.cmd('t', code::T);
    } else {
        open_terminal(rig);
    }
}

#[test]
fn the_status_line_says_connecting_until_the_server_answers_then_where_the_shell_runs() {
    let (mut rig, _bus, _source) = window();
    // before the first frame has read what the data plane published
    rig.desk().open_terminal();
    let first = rig
        .desk()
        .terms()
        .shown_tab()
        .expect("the tab")
        .snapshot()
        .detail
        .to_string();
    assert_eq!(first, "alpha · connecting");
    live(&mut rig);
    let detail = rig
        .desk()
        .terms()
        .shown_tab()
        .expect("the tab")
        .snapshot()
        .detail
        .to_string();
    // the machine's name and the session's directory
    assert_eq!(detail, "alpha · /synthetic/project");
    rig.pump();
    assert!(has(&rig, None, &detail), "the status line is on screen");
}
