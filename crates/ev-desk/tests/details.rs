//! The right panel's Details tab: what it says of a session, how its
//! sections fold, and what its edits send.

mod common;

use common::{Rig, journal_titled};
use ev_draw::geom::Rect;
use ev_live::Command;

/// The first node with this label whose left edge is at `from` or more.
fn node_from(rig: &Rig, label: &str, from: f32) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label && n.rect().x >= from)
        .map(|n| n.rect())
}

fn labelled(rig: &Rig, label: &str) -> bool {
    node_from(rig, label, 0.0).is_some()
}

fn click_at(rig: &mut Rig, rect: Rect) {
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
}

#[test]
fn the_facts_say_where_the_session_stands() {
    let rig = Rig::with_journal(&journal_titled("A named session", &[("hi", "hello")]));
    for label in [
        "Automatic",
        "Permissions: ask",
        "Memory",
        "Instructions",
        "Inspect loaded context and prompt",
    ] {
        assert!(labelled(&rig, label), "{label}");
    }
    // a finished turn says since when it rests
    let geometry = rig.script.handler().geometry();
    let has_idle = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label() == "Idle");
    assert!(has_idle, "the state's word");
    // folded by default: the sections the old inspector starts closed
    assert!(!labelled(&rig, "Skills"), "no catalog, no section");
}

#[test]
fn a_section_header_folds_and_opens_its_body() {
    let mut rig = Rig::with_journal(&journal_titled("A named session", &[("hi", "hello")]));
    let body = "This session used no memory yet.";
    assert!(labelled(&rig, body), "Memory starts open");
    let header = node_from(&rig, "Memory", 900.0).expect("the header");
    click_at(&mut rig, header);
    assert!(!labelled(&rig, body), "folded");
    let header = node_from(&rig, "Memory", 900.0).expect("the header");
    click_at(&mut rig, header);
    assert!(labelled(&rig, body), "open again");
}

#[test]
fn editing_the_title_sends_it_and_escape_cancels() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    let title = node_from(&rig, "hi", 900.0)
        .expect("the title in the panel: the first prompt names a session no one named");
    click_at(&mut rig, title);
    assert!(
        labelled(&rig, "Enter to save \u{b7} Esc to cancel"),
        "the editor is open"
    );
    rig.key(
        ev_host::Key::Escape,
        ev_host::Modifiers::NONE,
        ev_host::code::ESCAPE,
    );
    assert!(!labelled(&rig, "Enter to save \u{b7} Esc to cancel"));
    assert!(bus.sent().is_empty(), "nothing was sent");
    let title = node_from(&rig, "hi", 900.0).expect("the title");
    click_at(&mut rig, title);
    rig.cmd('a', ev_host::code::A);
    rig.type_text("Renamed");
    rig.enter(false);
    let meta = bus
        .sent()
        .into_iter()
        .find(|c| matches!(c, Command::SetMeta { .. }));
    assert!(
        matches!(
            &meta,
            Some(Command::SetMeta { title: Some(t), description: None, .. }) if t == "Renamed"
        ),
        "{meta:?}"
    );
}

#[test]
fn set_a_goal_opens_the_description_editor() {
    let mut rig = Rig::with_journal(&journal_titled("A named session", &[("hi", "hello")]));
    let set = node_from(&rig, "Set a goal", 900.0).expect("the button");
    click_at(&mut rig, set);
    assert!(labelled(&rig, "What is this session for?"));
}
