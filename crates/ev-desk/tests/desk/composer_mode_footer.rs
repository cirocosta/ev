//! What the box's footer says of its mode (`docs/ev-view/planning.md`,
//! "While the goal runs"): the old indicator always named the mode, also
//! while the footer says who has control or what a command does. A
//! `/plan` or `/goal` typed into the box turns it into the mode with no
//! words at all: its color and placeholder say it.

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
fn a_typed_mode_adds_no_line_above_the_box() {
    let (mut rig, _bus) = Rig::with_bus(&calm());
    rig.cmd('l', ev_host::code::L);
    let before = rig.composer_rect();
    rig.type_text("/plan ");
    assert!(rig.rect_of("Plan mode").is_none());
    assert_eq!(rig.composer_rect(), before, "plan mode");
    rig.type_text("/goal ");
    assert!(rig.rect_of("Goal mode").is_none());
    assert_eq!(rig.composer_rect(), before, "goal mode");
}
