//! Compose modes that need no footer row, even while the composer
//! identifies the session's controller.

use crate::common;

use common::Rig;
use common::plan::calm;

const GOAL: &str = r#"{"seq":18,"time":"2026-10-18T10:07:00Z","type":"goal","goal":{"id":"g1","action":"set","objective":"ship it"}}"#;

#[test]
fn another_clients_control_remains_visible_during_a_goal() {
    let (mut rig, _bus) = Rig::with_control(&format!("{}\n{GOAL}", calm()), "terminal-1");
    rig.until_shown("A terminal controls this session");
    assert!(rig.rect_of("Goal mode").is_none());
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
