//! The gallery uses production widgets without submitting fixture actions.

use crate::common::{self, Bus, Rig, calm};
use common::listed::{Listed, summary};
use common::rest::assert_rests;
use ev_desk::app::Setup;
use ev_desk::chrome::gallery::Section;
use ev_live::{Firehose, SessionKey};
use ev_ui::Role;
use std::sync::Arc;

fn gallery() -> (Rig, Bus) {
    let source = Listed::new(
        vec![summary("fixture", None, 0)],
        &common::journal(&[("hi", "hello")]),
    );
    let bus = source.bus();
    let mut setup = Setup::new(Arc::new(source));
    setup.gallery = Some(Section::Composers);
    // a real selected session must remain covered by the gallery.
    setup.open = vec![SessionKey::new("alpha", "fixture")];
    let firehose = Arc::new(Firehose::new(calm()));
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.resize(1400.0, 900.0);
    (rig, bus)
}

fn assert_in_specimen(rig: &Rig, title: &str, label: &str) {
    let geometry = rig.script.handler().geometry();
    let heading = geometry
        .iter()
        .find(|node| node.label() == title)
        .expect("specimen heading");
    let card = geometry
        .node(heading.parent().unwrap())
        .unwrap()
        .parent()
        .unwrap();
    let mut node = geometry
        .iter()
        .find(|node| node.label() == label)
        .expect("specimen output");
    loop {
        if node.index() == card {
            break;
        }
        node = geometry
            .node(node.parent().expect("output belongs to the specimen"))
            .unwrap();
    }
}

#[test]
fn composers_cover_sessions_and_keep_interactions_local() {
    let (mut rig, bus) = gallery();
    assert!(!rig.desk().conversation_shown());
    for label in [
        "Idle",
        "Draft",
        "Running · steer or queue",
        "Slash commands",
        "Plan",
        "Goal · working",
        "Goal · paused",
        "Pending inputs",
        "Question · saved draft",
        "Send failure",
        "Control handover",
        "Stopping / closed",
    ] {
        let (_, y, _, height) = rig
            .rect_of(label)
            .unwrap_or_else(|| panic!("no specimen {label}"));
        assert!(
            y >= 0.0 && y + height <= 900.0,
            "{label} outside the viewport: y={y} h={height}"
        );
    }
    let geometry = rig.script.handler().geometry();
    let field = geometry
        .iter()
        .find(|node| {
            node.role() == Role::TextField && node.label() == "Send a message, or / for commands"
        })
        .expect("idle field")
        .rect();
    rig.click(field.x + field.w / 2.0, field.y + field.h / 2.0);
    rig.type_text("A local message");
    rig.enter(false);
    assert!(
        rig.rect_of("Message accepted locally; no request sent.")
            .is_some()
    );
    assert!(
        bus.sent().is_empty(),
        "gallery submitted to the selected session"
    );
    rig.click_label("Message mode");
    assert!(rig.rect_of("Question waiting · Resume answering").is_some());
    rig.click_label("Question waiting · Resume answering");
    rig.click_label("Confirm state");
    assert!(
        rig.rect_of(
            "A terminal controls this session. Press Enter again to take control and send."
        )
        .is_some()
    );
    rig.click_label("Show closed");
    assert!(rig.rect_of("This session is closed").is_some());
    rig.click_label("Light");
    assert!(!rig.desk().dark());
    assert!(
        rig.rect_of("Dark").is_some(),
        "the appearance button must offer the other theme"
    );
    rig.click_label("Reset");
    assert!(
        rig.rect_of("Message accepted locally; no request sent.")
            .is_none()
    );
    assert!(rig.rect_of("Stopping…").is_some());
    assert_rests(&mut rig, "the untouched composer gallery");
    assert_eq!(bus.sent(), []);
}

#[test]
fn sections_and_narrow_layout_remain_reachable() {
    let (mut rig, bus) = gallery();
    rig.resize(640.0, 900.0);
    assert!(rig.rect_of("Idle").is_some());
    rig.click_label("Buttons");
    assert!(rig.rect_of("Primary").is_some());
    rig.click_label("Composers");
    assert!(rig.rect_of("Idle").is_some());
    assert_rests(&mut rig, "switching gallery sections in a narrow window");
    assert_eq!(bus.sent(), []);
}

#[test]
fn specimen_widget_identity_survives_stacking_columns() {
    let (mut rig, _) = gallery();
    let field = |rig: &Rig| {
        let geometry = rig.script.handler().geometry();
        let heading = geometry
            .iter()
            .find(|node| node.label() == "Plan")
            .expect("Plan heading");
        let card = geometry
            .node(heading.parent().unwrap())
            .unwrap()
            .parent()
            .unwrap();
        geometry
            .iter()
            .find(|node| {
                if node.role() != Role::TextField {
                    return false;
                }
                let mut parent = node.parent();
                while let Some(at) = parent {
                    if at == card {
                        return true;
                    }
                    parent = geometry.node(at).and_then(|node| node.parent());
                }
                false
            })
            .expect("Plan field")
            .id()
    };
    let wide = field(&rig);
    rig.resize(640.0, 900.0);
    assert_eq!(
        field(&rig),
        wide,
        "stacking must retain the same field identity"
    );
}

#[test]
fn clicking_a_model_choice_returns_typing_to_its_composer() {
    let (mut rig, bus) = gallery();
    rig.click_label("gpt-6.1-terra");
    rig.type_text("Draft after choosing a model");
    rig.enter(false);
    assert_in_specimen(
        &rig,
        "Slash commands",
        "Message accepted locally; no request sent.",
    );
    assert_eq!(bus.sent(), []);
}

#[test]
fn message_mode_returns_typing_to_the_saved_question_draft() {
    let (mut rig, bus) = gallery();
    rig.click_label("Message mode");
    rig.type_text(" More context.");
    rig.enter(false);
    assert_in_specimen(
        &rig,
        "Question · saved draft",
        "Message accepted locally; no request sent.",
    );
    assert_eq!(bus.sent(), []);
}

#[test]
fn a_choice_routes_text_queued_before_its_release_frame_to_its_own_composer() {
    use ev_host::{Button, Event, Modifiers, Pointer, PointerKind, TextEvent, Time};
    let (mut rig, bus) = gallery();
    let geometry = rig.script.handler().geometry();
    let field = geometry
        .iter()
        .find(|node| {
            node.role() == Role::TextField && node.label() == "Send a message, or / for commands"
        })
        .expect("idle field")
        .rect();
    rig.click(field.x + field.w / 2.0, field.y + field.h / 2.0);
    rig.type_text("Previous draft");
    let point = rig
        .center_of("gpt-6.1-terra")
        .expect("choice in another composer");
    for kind in [PointerKind::Down, PointerKind::Up] {
        rig.send(Event::Pointer(Pointer {
            kind,
            position: (point.x, point.y),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: Time::default(),
        }));
    }
    rig.send(Event::Text(
        TextEvent::Commit("native draft".into()),
        Time::default(),
    ));
    rig.pump();
    rig.enter(false);
    assert_in_specimen(
        &rig,
        "Slash commands",
        "Message accepted locally; no request sent.",
    );
    assert_eq!(bus.sent(), []);
}
