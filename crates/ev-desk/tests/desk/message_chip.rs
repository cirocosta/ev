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

#[test]
fn continuation_mid_answer_keeps_one_keyboard_stop_and_copies_the_whole_answer() {
    for width in [640.0, 1200.0] {
        check_mid_answer(width);
    }
}

fn check_mid_answer(width: f32) {
    let answer = (0..80)
        .map(|n| format!("Paragraph {n}."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut rig = Rig::with_journal(&journal(&[("go", &answer)]));
    rig.resize(width, 700.0);
    let rows = crate::common::screen::rows_where(
        &mut rig,
        |body| matches!(body, ev_live::RowBody::Text(b) if b.role == ev_live::row::model::Role::Answer),
    );
    let scroll = |rig: &mut Rig, id| {
        rig.desk()
            .feed()
            .unwrap()
            .view()
            .surface_mut()
            .scroll_to(ev_ui::surface::Anchor::Row { id, offset: 0.0 });
        rig.nudge();
        rig.nudge();
    };
    scroll(&mut rig, rows[40].1);
    let surface = rig.desk().feed().unwrap().view().surface();
    assert!(
        surface
            .shown_rows()
            .any(|r| r.id == rows[40].1 && r.chunk.is_some())
    );
    assert!(!surface.shown_rows().any(|r| r.id == rows[0].1));
    let row = surface.shown_rows().find(|r| r.id == rows[40].1).unwrap();
    let point = crate::common::text_point(&row, 1);
    rig.click(point.x, point.y);
    let feed = rig.script.handler().focused_node_id();
    assert!(feed.is_some(), "click focuses the feed");
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    assert!(
        rig.center_of("Answer actions").is_some(),
        "visible continuation has no keyboard action stop"
    );
    let geometry = rig.script.handler().geometry();
    let triggers: Vec<_> = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|n| n.label() == "Answer actions")
        .map(|n| n.id())
        .collect();
    let [trigger] = triggers[..] else {
        panic!("one action stop per message: {triggers:?}")
    };
    assert_eq!(
        rig.script.handler().focused_node_id(),
        Some(trigger),
        "first Tab after a pointer click"
    );
    let previous = rig.script.handler().geometry().focus_step(trigger, false);
    rig.key(Key::Tab, Modifiers::SHIFT, code::TAB);
    assert_eq!(rig.script.handler().focused_node_id(), previous);
    rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    scroll(&mut rig, rows[50].1);
    assert_eq!(rig.script.handler().focused_node_id(), Some(trigger));
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert!(rig.center_of("Show in Transcript").is_some());
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some(answer.as_str())
    );
    let turn =
        crate::common::screen::rows_where(&mut rig, |b| matches!(b, ev_live::RowBody::Turn(_)))[0]
            .0;
    rig.desk()
        .toggle_fold(turn)
        .expect("hide the focused answer");
    rig.nudge();
    assert!(rig.center_of("Answer actions").is_none());
    assert_eq!(rig.script.handler().focused_node_id(), feed);
}

pub(super) fn focus_trigger(rig: &mut Rig, label: &str) -> ev_ui::Id {
    if rig.center_of(label).is_none() {
        rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    }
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
