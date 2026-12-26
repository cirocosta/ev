//! The message action stop is reachable without hovering any message.
use crate::common::{Rig, journal};
use ev_host::{Key, Modifiers, code};

#[test]
fn tab_opens_message_actions_and_escape_returns_to_the_trigger() {
    let mut rig = Rig::with_journal(&journal(&[("the prompt", "an answer")]));
    let trigger = focus_trigger(&mut rig, "Message actions");
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert!(rig.center_of("Copy Message").is_some());
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.center_of("Copy Message").is_none());
    assert_eq!(rig.script.handler().focused_node_id(), Some(trigger));
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("the prompt"));
}

pub(super) fn focus_trigger(rig: &mut Rig, label: &str) -> ev_ui::Id {
    super::transcript::await_label(rig, label);
    let geometry = rig.script.handler().geometry();
    let trigger = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label)
        .unwrap()
        .id();
    for _ in 0..100 {
        if rig.script.handler().focused_node_id() == Some(trigger) {
            break;
        }
        rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    }
    assert_eq!(rig.script.handler().focused_node_id(), Some(trigger));
    trigger
}

#[test]
fn resetting_a_journal_invalidates_its_open_message_menu() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("old prompt", "answer")]));
    super::transcript::await_label(&mut rig, "Message actions");
    let id = rig
        .desk()
        .feed()
        .unwrap()
        .snapshot()
        .latest_user_row
        .unwrap()
        .0;
    rig.message_menu(id);
    assert!(rig.center_of("Show in Transcript").is_some());
    bus.later.lock().unwrap().push(ev_live::Signal::Reset);
    bus.append(&journal(&[("new prompt", "replacement")]));
    rig.settle("new replay", |d| {
        d.feed().is_some_and(|f| f.snapshot().rows_epoch > 0)
    });
    rig.nudge();
    assert!(rig.center_of("Copy Message").is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn control_clicking_an_answer_link_opens_actions_without_following_it() {
    let mut rig = Rig::with_journal(&journal(&[("go", "[here](https://example.com)")]));
    super::transcript::await_label(&mut rig, "Answer actions");
    let feed = rig.desk().feed().unwrap();
    let id = feed
        .snapshot()
        .rows
        .iter()
        .find(|r| matches!(&*r.body, ev_live::RowBody::Text(b) if b.text.as_ref()=="here"))
        .unwrap()
        .id
        .0;
    let row = feed
        .view()
        .surface()
        .shown_rows()
        .find(|r| r.id == id)
        .unwrap();
    let pt = crate::common::text_point(&row, 1);
    for kind in [ev_host::PointerKind::Down, ev_host::PointerKind::Up] {
        let mut p = ev_host::Pointer::new(kind, (pt.x, pt.y));
        p.button = Some(ev_host::Button::Left);
        p.modifiers = Modifiers::CTRL;
        rig.send(ev_host::Event::Pointer(p));
        rig.pump();
    }
    assert!(rig.center_of("Copy Link Address").is_some());
    assert!(rig.center_of("Copy Answer").is_some());
    assert_eq!(rig.opened(), [] as [String; 0]);
}

#[test]
fn a_retired_route_keeps_local_copy_and_drops_journal_actions() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("the prompt", "an answer")]));
    super::transcript::await_label(&mut rig, "Message actions");
    let id = rig
        .desk()
        .feed()
        .unwrap()
        .snapshot()
        .latest_user_row
        .unwrap()
        .0;
    rig.message_menu(id);
    assert!(rig.center_of("Show in Transcript").is_some());
    bus.retire_follow();
    rig.nudge();
    // the open menu keeps what reads only the presented rows
    assert!(rig.center_of("Show in Transcript").is_none());
    assert!(rig.center_of("Fork from This Turn").is_none());
    rig.click_label("Copy Message");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("the prompt"));
    // and the keyboard can still open one for the presented rows
    rig.script.host_mut().clipboard = None;
    focus_trigger(&mut rig, "Message actions");
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert!(rig.center_of("Show Turn Context").is_none());
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("the prompt"));
}
