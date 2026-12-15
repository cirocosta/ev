//! Terminal tab titles, closed sessions, and the absence of a routine footer.

use crate::common;

use std::sync::Arc;

use common::{Bus, Rig, journal_titled};
use ev_host::{Key, Modifiers, code};
use ev_live::{SyntheticTerminals, terminal::Status};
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

fn space_below_grid(rig: &mut Rig) -> f32 {
    let rect = rig
        .desk()
        .terms()
        .shown_tab()
        .expect("shown terminal")
        .view()
        .rect()
        .expect("painted grid");
    let geometry = rig.script.handler().geometry();
    let grid = geometry
        .iter()
        .find(|node| node.role() == Role::TextField && node.rect() == rect)
        .expect("grid input node");
    let viewport = geometry
        .node(grid.parent().expect("grid parent"))
        .expect("viewport");
    let page = geometry
        .node(viewport.parent().expect("viewport parent"))
        .expect("page")
        .rect();
    (page.y + page.h) - (rect.y + rect.h)
}

#[test]
fn the_terminal_has_no_routine_footer() {
    let (mut rig, _bus, source) = window();
    source.hold_starts(true);
    open_terminal(&mut rig);
    assert!(space_below_grid(&mut rig).abs() < f32::EPSILON);
    assert!(!has(&rig, None, "alpha · connecting"));
    source.hold_starts(false);
    live(&mut rig);
    assert!(space_below_grid(&mut rig).abs() < f32::EPSILON);
    assert!(!has(&rig, None, "alpha · /synthetic/project"));
}

#[test]
fn an_error_reserves_space_until_reconnect_even_in_a_narrow_pane() {
    let (mut rig, _bus, source) = window();
    rig.resize(640.0, 613.0);
    open_terminal(&mut rig);
    live(&mut rig);
    let id = rig.desk().terms().shown_tab().expect("shown").id().clone();
    let reason = "connection reset; ".repeat(40);
    source.drop_connection(&id, &reason);
    rig.settle("the connection is lost", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|tab| matches!(tab.snapshot().status, Status::Lost(_)))
    });
    assert!((space_below_grid(&mut rig) - 25.0).abs() < f32::EPSILON);
    let attaches = source.stats().attaches;
    rig.click_label("Reconnect");
    live(&mut rig);
    assert!(space_below_grid(&mut rig).abs() < f32::EPSILON);
    assert!(!has(&rig, None, "Reconnect"));
    assert_eq!(source.stats().starts, 1);
    assert_eq!(source.stats().attaches, attaches + 1);
    assert_eq!(rig.desk().terms().shown_tab().expect("shown").id(), &id);
}
