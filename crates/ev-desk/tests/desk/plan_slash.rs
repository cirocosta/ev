//! `/plan` and `/goal` turn the message box into their mode, as on iOS
//! (`docs/ev-view/planning.md`, "Draft and review"): the command leaves
//! the text, the words after it stay with the caret, and the box says
//! nothing more than its color and its placeholder.

use crate::common;

use common::Rig;
use common::plan::{calm, planning};
use ev_desk::chrome::composer::{Aim, Composer};
use ev_live::{Command, GoalCommand, RequestError};

fn composer(rig: &mut Rig) -> &mut Composer {
    &mut rig.desk().feed().expect("feed").composer
}

fn backspace(rig: &mut Rig) {
    rig.key(
        ev_host::Key::Backspace,
        ev_host::Modifiers::NONE,
        ev_host::code::BACKSPACE,
    );
}

#[test]
fn typing_plan_turns_the_box_into_plan_mode_and_keeps_the_words_after_it() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/plan propose a change");
    assert_eq!(composer(&mut rig).field.text(), "propose a change");
    assert_eq!(composer(&mut rig).field.selection(), (16, 16), "the caret");
    assert_eq!(composer(&mut rig).aim(), Some(Aim::Plan));
    assert!(composer(&mut rig).slash_items().is_none(), "no chips");
    rig.settle("asked", |_| !bus.sent().is_empty());
    assert_eq!(bus.sent(), [Command::Planning { enabled: true }]);
    rig.answers_consumed();
    // the words after the command are the next message, not the command's
    assert_eq!(composer(&mut rig).field.text(), "propose a change");
    assert_eq!(composer(&mut rig).notice(), None);
    assert_eq!(composer(&mut rig).error(), None);
    // no hint, no echo of the text, no "Plan mode" words
    rig.until_gone("Plan mode");
    rig.until_gone("Use /plan, /plan on, /plan off, or /plan implement");
}

#[test]
fn key_by_key_the_command_waits_for_its_separator_and_nothing_is_dropped() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    rig.cmd('l', ev_host::code::L);
    for c in ["/", "p", "l", "a", "n"] {
        rig.type_text(c);
    }
    assert_eq!(composer(&mut rig).field.text(), "/plan");
    assert_eq!(
        composer(&mut rig).aim(),
        None,
        "no mode before the separator"
    );
    for c in [" ", "f", "i", "x", " ", "i", "t"] {
        rig.type_text(c);
    }
    assert_eq!(composer(&mut rig).field.text(), "fix it");
    assert_eq!(composer(&mut rig).aim(), Some(Aim::Plan));
    rig.settle("asked", |_| !bus.sent().is_empty());
    assert_eq!(bus.sent(), [Command::Planning { enabled: true }]);
}

#[test]
fn a_word_that_starts_like_the_command_typed_key_by_key_stays_text() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    rig.cmd('l', ev_host::code::L);
    for word in ["/planner notes", "/plan/notes", "/goals"] {
        composer(&mut rig).set_box("");
        rig.pump();
        for c in word.chars() {
            rig.type_text(&c.to_string());
        }
        assert_eq!(composer(&mut rig).field.text(), word);
        assert_eq!(composer(&mut rig).aim(), None, "{word}");
    }
    assert_eq!(bus.sent(), [], "nothing asked of the server");
}

#[test]
fn the_plan_chip_does_what_the_separator_does() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/plan");
    rig.key(
        ev_host::Key::Tab,
        ev_host::Modifiers::NONE,
        ev_host::code::TAB,
    );
    assert_eq!(composer(&mut rig).field.text(), "");
    assert_eq!(composer(&mut rig).aim(), Some(Aim::Plan));
    rig.settle("asked", |_| !bus.sent().is_empty());
    assert_eq!(bus.sent(), [Command::Planning { enabled: true }]);
}

#[test]
fn a_running_turn_refuses_plan_mode_in_the_servers_words_and_sends_nothing() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ev-protocol/tests/fixtures/idle.jsonl"
    ))
    .expect("fixture");
    let running: String = text.lines().take(4).collect::<Vec<_>>().join("\n");
    let (mut rig, bus) = Rig::with_bus(&running);
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/plan draft it");
    assert_eq!(
        composer(&mut rig).notice(),
        Some("Plan mode requires an idle, open session; stop or finish pending work first")
    );
    assert_eq!(
        composer(&mut rig).field.text(),
        "draft it",
        "the words stay"
    );
    assert_eq!(composer(&mut rig).aim(), None, "no mode color");
    assert_eq!(bus.sent(), []);
}

#[test]
fn a_refused_plan_mode_drops_the_color_and_keeps_the_words() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    bus.refuse("Pause or clear the goal before changing Plan mode");
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/plan draft it");
    rig.settle("the refusal", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    assert_eq!(
        composer(&mut rig).error(),
        Some("Could not change Plan mode: Pause or clear the goal before changing Plan mode")
    );
    assert_eq!(composer(&mut rig).field.text(), "draft it");
    assert_eq!(composer(&mut rig).aim(), None);
}

#[test]
fn an_uncertain_plan_mode_is_not_told_as_a_refusal() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    bus.fail(RequestError::Uncertain("connection reset".into()));
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/plan ");
    rig.settle("the failure", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    let error = composer(&mut rig).error().unwrap().to_owned();
    assert!(
        error.starts_with("Could not confirm the request to change Plan mode"),
        "{error}"
    );
}

#[test]
fn backspace_in_the_empty_box_leaves_plan_mode_but_a_held_one_does_not() {
    let (mut rig, bus) = Rig::with_bus(&planning(None));
    rig.cmd('l', ev_host::code::L);
    rig.type_text("x");
    let mut held = ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::Backspace)
        .with_code(ev_host::code::BACKSPACE);
    held.repeat = true;
    rig.send(ev_host::Event::Key(held.clone()));
    rig.pump();
    rig.send(ev_host::Event::Key(held));
    rig.pump();
    assert_eq!(composer(&mut rig).field.text(), "");
    assert_eq!(bus.sent(), [], "a held key does not leave the mode");
    backspace(&mut rig);
    rig.settle("left", |_| !bus.sent().is_empty());
    assert_eq!(bus.sent(), [Command::Planning { enabled: false }]);
}

#[test]
fn goal_mode_sets_the_text_as_the_objective_and_backspace_leaves_it() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/goal ");
    assert_eq!(composer(&mut rig).aim(), Some(Aim::Goal));
    backspace(&mut rig);
    assert_eq!(composer(&mut rig).aim(), None);
    rig.type_text("/goal ship it");
    assert_eq!(composer(&mut rig).field.text(), "ship it");
    rig.enter(false);
    rig.settle("set", |_| !bus.sent().is_empty());
    let Command::Goal(GoalCommand::Set { objective, .. }) = bus.sent()[0].clone() else {
        panic!("a goal, not a message: {:?}", bus.sent());
    };
    assert_eq!(objective, "ship it");
    rig.settle("accepted", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.field.is_empty() && f.composer.aim().is_none())
    });
}
