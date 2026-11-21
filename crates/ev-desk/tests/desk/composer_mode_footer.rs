//! What the box's footer says of its mode (`docs/ev-view/planning.md`,
//! "While the goal runs"): the old indicator always named the mode, also
//! while the footer says who has control or what a command does, and a
//! `/plan` or `/goal` being typed already counts as the mode.

use crate::common;

use common::Rig;
use common::plan::calm;

const GOAL: &str = r#"{"seq":18,"time":"2026-10-18T10:07:00Z","type":"goal","goal":{"id":"g1","action":"set","objective":"ship it"}}"#;

#[test]
fn another_clients_control_does_not_hide_the_mode() {
    let (mut rig, _bus) = Rig::with_control(&format!("{}\n{GOAL}", calm()), "terminal-1");
    rig.until_shown("Goal mode");
    rig.until_shown("Control retained by a terminal");
}

#[test]
fn a_command_that_is_being_typed_names_its_mode_and_keeps_its_hint() {
    let (mut rig, _bus) = Rig::with_bus(&calm());
    rig.cmd('l', ev_host::code::L);
    let before = rig.composer_rect();
    rig.type_text("/plan");
    rig.until_shown("Plan mode");
    // the chip's line shows beside it
    rig.until_shown("Plan before implementing; send a prompt to draft the plan");
    assert_eq!(rig.composer_rect(), before, "plan mode and slash detail");
    rig.type_text(" off");
    rig.until_shown("Plan mode");
    // Esc clears the box while a command shows; the next command is the
    // box's mode now
    rig.key(
        ev_host::Key::Escape,
        ev_host::Modifiers::NONE,
        ev_host::code::ESCAPE,
    );
    rig.type_text("/goal ship it");
    rig.until_shown("Goal mode");
    rig.until_gone("Plan mode");
    assert_eq!(rig.composer_rect(), before, "goal mode");
}
