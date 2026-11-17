//! The input-only composer keeps its draft and footprint at narrow widths.

use crate::common::{Rig, journal_titled};
use ev_host::code;
use ev_ui::Role;

#[test]
fn normal_composing_has_one_input_and_no_footer_at_narrow_widths() {
    let (mut rig, _bus) = Rig::with_bus(&journal_titled("A session", &[("hi", "hello")]));
    rig.cmd('l', code::L);
    rig.type_text("keep this draft");
    for width in [640.0, 1200.0, 640.0] {
        rig.resize(width, 800.0);
        rig.nudge();
        let geometry = rig.script.handler().geometry();
        let field = geometry
            .iter()
            .find(|node| {
                node.role() == Role::TextField && node.label().starts_with("Send a message")
            })
            .expect("composer")
            .rect();
        assert!(field.x >= 0.0 && field.x + field.w <= width + 0.01);
        assert!(field.y + field.h <= 800.01);
        for label in ["Send", "Stop", "Draw a canvas", "Default effort"] {
            assert!(
                !geometry.iter().any(|node| node.label() == label),
                "obsolete control {label}"
            );
        }
        assert_eq!(
            rig.desk().feed().unwrap().composer.field.text(),
            "keep this draft"
        );
    }
}
