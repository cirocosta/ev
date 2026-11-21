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

#[test]
fn selecting_and_dismissing_slash_details_keeps_the_input_anchored() {
    use ev_host::{Key, Modifiers};

    let (mut rig, _bus) = Rig::with_bus(&journal_titled("A session", &[("hi", "hello")]));
    for width in [640.0, 1200.0] {
        rig.resize(width, 800.0);
        rig.cmd('l', code::L);
        let before = rig.composer_rect();
        let bottom = before.y + before.h;
        rig.type_text("/");
        for _ in 0..2 {
            let composer = &rig.desk().feed().expect("session").composer;
            let detail = composer.slash_items().expect("slash commands")[composer.slash_at()]
                .detail
                .clone();
            rig.until_shown(&detail);
            let (_, y, _, height) = rig.rect_of(&detail).expect("command description");
            let field = rig.composer_rect();
            assert_eq!(field.y + field.h, bottom, "selected {detail:?} at {width}");
            assert!(y + height <= field.y, "description lies above the input");
            rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
        }
        rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
        assert_eq!(rig.composer_rect(), before, "dismissed at {width}");
    }
}

#[test]
fn sending_and_wrapped_provider_errors_keep_the_draft_anchored() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A session", &[("hi", "hello")]));
    rig.resize(640.0, 800.0);
    rig.cmd('l', code::L);
    rig.type_text("keep this draft");
    let before = rig.composer_rect();
    let reason = format!(
        "The provider could not route this request. {}Open provider settings and reconnect",
        "The configured endpoint refused this account. ".repeat(6)
    );
    bus.hold(true);
    bus.refuse(&reason);
    rig.enter(false);
    rig.until_shown("Sending…");
    assert_eq!(rig.composer_rect(), before, "while the send is pending");
    bus.hold(false);
    let message = format!("Could not send: {reason}. Your message is back in the box.");
    rig.until_shown(&message);
    let (_, y, _, height) = rig
        .rect_of(&message)
        .expect("full error and recovery action");
    assert!(height > 30.0 && y + height <= before.y, "wrapped error");
    assert_eq!(rig.composer_rect(), before, "after refusal");
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "keep this draft"
    );
}

#[test]
fn app_notices_and_diagnostics_leave_both_split_inputs_anchored() {
    use crate::common::{calm, key_of};
    use ev_host::{Key, Modifiers};
    use std::time::Duration;

    let mut reference = None;
    for trace in [false, true] {
        let (mut setup, firehose) = ev_desk::showcase::setup(calm(), 0);
        firehose.pause_live();
        setup.trace = trace;
        let mut rig = Rig::with_setup(setup, firehose);
        rig.ready();
        let keys = [key_of(&rig, 0), key_of(&rig, 1)];
        for key in &keys {
            rig.desk().open_session(key);
            rig.nudge();
            rig.ready();
        }
        rig.key(
            Key::Right,
            Modifiers::META | Modifiers::ALT,
            code::ARROW_RIGHT,
        );
        let fields = keys.map(|key| {
            let tabs = rig.desk().tabs();
            tabs.get(tabs.find(&key).expect("open session"))
                .unwrap()
                .data
                .composer
                .field_id
                .expect("declared input")
        });
        let rectangles = |rig: &Rig| {
            fields.map(|id| {
                rig.script
                    .handler()
                    .geometry()
                    .rect(id)
                    .expect("visible input")
            })
        };
        let before = rectangles(&rig);
        if let Some(expected) = reference {
            assert_eq!(before, expected, "trace must not shrink either pane");
        }
        reference = Some(before);
        let message = "Cannot open this file. Choose another file from Files.";
        rig.desk().notify(message.into());
        rig.nudge();
        rig.until_shown(message);
        let (x, y, width, height) = rig.rect_of(message).unwrap();
        assert_eq!(rectangles(&rig), before, "shown");
        assert!(
            x >= before[0].x + before[0].w
                && x + width * 0.5 <= before[1].x + before[1].w
                && y + height <= before[1].y,
            "notice above its invoking input in the right pane"
        );
        rig.script.advance(Duration::from_secs(7));
        rig.until_gone(message);
        assert_eq!(rectangles(&rig), before, "expired");
    }
}
