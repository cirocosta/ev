//! A goal change, a stop and a mode switch send once and are never
//! repeated, so a failure that can only arise after the server acted (a
//! cut connection) is told as "may have been applied", never as a
//! refusal: from the Stop button, the slash chips and Details' goal
//! controls.

use crate::common;

use common::Rig;
use ev_desk::chrome::composer::Composer;
use ev_draw::geom::Rect;
use ev_live::{Command, RequestError};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

fn head(n: usize) -> String {
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    text.lines().take(n).collect::<Vec<_>>().join("\n")
}

fn composer(rig: &mut Rig) -> &mut Composer {
    &mut rig.desk().feed().expect("feed").composer
}

fn cut() -> RequestError {
    RequestError::Uncertain("connection reset; it may have been accepted".into())
}

fn error_shown(rig: &mut Rig) -> String {
    rig.settle("the failure shows", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    composer(rig).error().expect("an error").to_owned()
}

#[test]
fn a_stop_cut_off_is_not_told_as_a_refusal() {
    let (mut rig, bus) = Rig::with_bus(&head(4));
    bus.fail(cut());
    rig.cmd('l', ev_host::code::L);
    rig.key(
        ev_host::Key::Escape,
        ev_host::Modifiers::NONE,
        ev_host::code::ESCAPE,
    );
    let error = error_shown(&mut rig);
    assert!(error.contains("may have been applied"), "{error}");
    assert!(!error.contains("Could not stop"), "{error}");
    assert!(matches!(bus.sent()[0], Command::Interrupt { .. }));
}

#[test]
fn a_goal_cut_off_keeps_its_text_and_says_it_may_have_been_applied() {
    let (mut rig, bus) = Rig::with_bus(&common::with_incarnation(&head(10)));
    bus.fail(cut());
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/goal ship it");
    rig.enter(false);
    let error = error_shown(&mut rig);
    assert!(error.starts_with("Could not confirm the request to change the goal"));
    assert!(error.contains("may have been applied"), "{error}");
    assert_eq!(composer(&mut rig).field.text(), "ship it");
}

fn node_from(rig: &Rig, label: &str, from: f32) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label && n.rect().x >= from)
        .map(|n| n.rect())
}

fn says(rig: &Rig, text: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label().contains(text))
}

#[test]
fn a_details_goal_control_cut_off_says_the_change_may_have_been_applied() {
    let journal = format!(
        "{}\n{}",
        common::journal_titled("A named session", &[("hi", "hello")]),
        r#"{"seq":7,"time":"2026-10-18T10:00:05Z","type":"goal","goal":{"id":"g1","action":"set","objective":"Ship the viewer"}}"#
    );
    let (mut rig, bus) = Rig::with_bus(&journal);
    rig.desk().show_details();
    rig.nudge();
    bus.fail(cut());
    let pause = node_from(&rig, "Pause", 272.0).expect("the Pause button");
    rig.click(pause.x + pause.w / 2.0, pause.y + pause.h / 2.0);
    rig.settle_frame("the goal section says what happened", |rig| {
        says(rig, "may have been applied")
    });
    assert!(!says(&rig, "Could not change the goal"));
}
