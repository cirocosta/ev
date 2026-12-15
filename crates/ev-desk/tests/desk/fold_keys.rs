//! The feed's fold headings by keyboard (#1932): with the feed holding
//! the keyboard, Tab steps through the headings in view, Enter and Space
//! open and close the one it is on, and focus stays on the feed; past the
//! last heading, Tab hands the keyboard on.

use crate::common;

use common::Rig;
use common::screen::{self, rows_where};
use ev_host::{Key, Modifiers, code};
use ev_live::RowBody;

fn fixture(name: &str) -> String {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");
    std::fs::read_to_string(format!("{dir}/{name}.jsonl")).expect("fixture")
}

/// The label of the ring around the keyboard's heading, if one shows.
fn ring(rig: &Rig) -> Option<String> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .map(|n| n.label().to_owned())
        .find(|label| label.ends_with(", collapsed") || label.ends_with(", expanded"))
}

fn tab(rig: &mut Rig, back: bool) {
    let modifiers = if back {
        Modifiers::SHIFT
    } else {
        Modifiers::NONE
    };
    rig.key(Key::Tab, modifiers, code::TAB);
}

fn feed_node(rig: &mut Rig) -> Option<ev_ui::Id> {
    rig.script.handler().focused_node_id()
}

#[test]
fn tab_reaches_a_recall_and_enter_opens_it_with_focus_kept() {
    let mut rig = Rig::with_journal(&fixture("recall"));
    let fact = rows_where(&mut rig, |b| matches!(b, RowBody::MemoryFact(_)))[0].1;
    rig.desk().focus_feed();
    rig.nudge();
    let feed = feed_node(&mut rig).expect("the feed is on screen");
    assert_eq!(rig.script.handler().focused_node_id(), Some(feed));
    assert_eq!(ring(&rig), None, "no heading has the keyboard yet");

    // the turn's prompt folds its turn: the first stop
    tab(&mut rig, false);
    assert_eq!(ring(&rig).as_deref(), Some("Run the tests., expanded"));
    tab(&mut rig, false);
    assert_eq!(ring(&rig).as_deref(), Some("Recalled 1 memory, collapsed"));
    assert_eq!(rig.script.handler().focused_node_id(), Some(feed));

    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.nudge();
    assert!(
        screen::row(&mut rig, fact).is_some(),
        "Enter opened the recall"
    );
    assert_eq!(ring(&rig).as_deref(), Some("Recalled 1 memory, expanded"));
    assert_eq!(rig.script.handler().focused_node_id(), Some(feed));

    rig.key(Key::Space, Modifiers::NONE, code::SPACE);
    rig.nudge();
    assert!(screen::row(&mut rig, fact).is_none(), "Space closed it");
    assert_eq!(ring(&rig).as_deref(), Some("Recalled 1 memory, collapsed"));
    assert!(
        rig.desk().feed().unwrap().composer.field.text().is_empty(),
        "the keys did not reach the message box"
    );

    // the next stop is another heading of the feed, not the recall
    tab(&mut rig, false);
    let next = ring(&rig).expect("the group or a call is the next heading");
    assert!(!next.starts_with("Recalled"), "{next}");
    // Shift-Tab comes back, and past the first heading leaves the feed
    tab(&mut rig, true);
    assert_eq!(ring(&rig).as_deref(), Some("Recalled 1 memory, collapsed"));
    tab(&mut rig, true);
    tab(&mut rig, true);
    rig.nudge();
    assert_eq!(ring(&rig), None);
    assert_ne!(rig.script.handler().focused_node_id(), Some(feed));
}

#[test]
fn a_heading_a_closed_fold_hides_hands_the_keyboard_to_that_fold() {
    let mut rig = Rig::with_journal(&fixture("recall"));
    let group = rows_where(&mut rig, |b| matches!(b, RowBody::Group(_)))[0];
    rig.desk().focus_feed();
    rig.nudge();
    // the prompt, the recall, the group (opened), then its first call
    for _ in 0..3 {
        tab(&mut rig, false);
    }
    let head = ring(&rig).expect("the group has the keyboard");
    if head.ends_with(", collapsed") {
        rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
        rig.nudge();
    }
    tab(&mut rig, false);
    let call = ring(&rig).unwrap_or_else(|| panic!("a call after {head:?}"));
    assert!(call.starts_with("Ran pwd"), "{call}");
    rig.desk().toggle_fold(group.0).expect("close the group");
    rig.nudge();
    let now = ring(&rig).expect("the group has the keyboard");
    assert!(
        now.starts_with("Ran 2 commands") && now.ends_with(", collapsed"),
        "{now}"
    );
}

#[test]
fn a_focused_group_refreshes_its_label_without_changing_its_fold() {
    use common::events::Journal;
    use serde_json::{Value, json};

    let mut j = Journal::new(json!({}));
    j.push(0, "input", json!({"id":"i","text":"go","mode":"queue"}));
    j.push(0, "turn.start", json!({"id":"t"}));
    j.push(0, "message", json!({"role":"user","text":"go","input":"i"}));
    j.push(
        1,
        "message",
        json!({"role":"assistant","phase":"commentary","text":"Check the config.","tool_calls":[
            {"id":"a","name":"read_file","arguments":{"path":"config"}}
        ]}),
    );
    let (mut rig, bus) = Rig::with_bus(&j.text());
    rig.desk().focus_feed();
    rig.nudge();
    tab(&mut rig, false);
    tab(&mut rig, false);
    assert_eq!(ring(&rig).as_deref(), Some("Check the config., collapsed"));
    let group = rows_where(&mut rig, |b| matches!(b, RowBody::Group(_)))[0].1;

    j.call(2, "b", "read_file", json!({"path":"log"}), Value::Null);
    bus.append(j.text().lines().last().unwrap());
    rig.settle("the group gets its second call", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot().rows.iter().any(|row| {
                matches!(&*row.body,
            RowBody::Group(head) if head.calls == 2)
            })
        })
    });
    rig.nudge();
    assert_eq!(
        rows_where(&mut rig, |b| matches!(b, RowBody::Group(_)))[0].1,
        group
    );
    assert_eq!(ring(&rig).as_deref(), Some("Read 2 files, collapsed"));
}

#[test]
fn escape_takes_the_keyboard_off_the_heading_back_to_the_feed() {
    let mut rig = Rig::with_journal(&fixture("recall"));
    rig.desk().focus_feed();
    rig.nudge();
    let feed = feed_node(&mut rig).expect("the feed is on screen");
    tab(&mut rig, false);
    assert!(ring(&rig).is_some());
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.nudge();
    assert_eq!(ring(&rig), None);
    assert_eq!(rig.script.handler().focused_node_id(), Some(feed));
    assert!(!rig.desk().feed().unwrap().has_fold_focus());
}

fn press(key: Key, hardware: u16) -> ev_host::Event {
    ev_host::Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, key)
            .with_modifiers(Modifiers::NONE)
            .with_code(hardware),
    )
}

#[test]
fn keys_in_one_frame_act_in_the_order_pressed() {
    let (tab_key, enter) = ((Key::Tab, code::TAB), (Key::Enter, code::RETURN));
    let mut rig = Rig::with_journal(&fixture("recall"));
    rig.desk().focus_feed();
    rig.nudge();
    // from no heading, Tab Tab Enter in one frame opens the heading the
    // second Tab reached: the recall
    for (key, hardware) in [tab_key, tab_key, enter] {
        rig.send(press(key, hardware));
    }
    rig.pump();
    rig.nudge();
    assert_eq!(ring(&rig).as_deref(), Some("Recalled 1 memory, expanded"));
    // three Enters then Tab: three toggles of the recall, then the step
    for (key, hardware) in [enter, enter, enter, tab_key] {
        rig.send(press(key, hardware));
    }
    rig.pump();
    rig.nudge();
    let memory = rows_where(&mut rig, |b| matches!(b, RowBody::Memory(_)))[0].0;
    assert_eq!(rig.desk().feed().unwrap().fold_open(memory), Some(false));
    let next = ring(&rig).expect("the next heading");
    assert!(!next.starts_with("Recalled"), "{next}");
}

#[test]
fn a_heading_scrolled_out_of_view_lets_the_keyboard_go() {
    use ev_desk::staged_feed::{FeedWorld, journal};
    let mut rig = Rig::with_journal(&journal(FeedWorld::Recalls).text());
    let heads = rows_where(&mut rig, |b| matches!(b, RowBody::Memory(_)));
    rig.desk().focus_feed();
    rig.nudge();
    for _ in 0..4 {
        if ring(&rig).is_some_and(|r| r.starts_with("Recalled 256")) {
            break;
        }
        tab(&mut rig, false);
    }
    assert!(ring(&rig).is_some_and(|r| r.starts_with("Recalled 256")));
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.nudge();
    let open = |rig: &mut Rig| rig.desk().feed().unwrap().fold_open(heads[0].0);
    assert_eq!(open(&mut rig), Some(true));
    // its 256 facts push it out of view
    rig.desk()
        .feed()
        .unwrap()
        .view()
        .surface_mut()
        .scroll_to(ev_ui::surface::Anchor::Tail);
    rig.nudge();
    rig.nudge();
    assert_eq!(ring(&rig), None, "no ring for a heading out of view");
    rig.key(Key::Space, Modifiers::NONE, code::SPACE);
    rig.nudge();
    assert_eq!(
        open(&mut rig),
        Some(true),
        "Space did not fold an unseen row"
    );
}

#[test]
fn enter_then_a_letter_in_one_frame_toggles_then_types() {
    let tab_key = (Key::Tab, code::TAB);
    let mut rig = Rig::with_journal(&fixture("recall"));
    rig.desk().focus_feed();
    rig.nudge();
    for (key, hardware) in [tab_key, tab_key] {
        rig.send(press(key, hardware));
    }
    rig.pump();
    rig.nudge();
    assert_eq!(ring(&rig).as_deref(), Some("Recalled 1 memory, collapsed"));
    // Enter on the recall, then `x`, before one frame: the toggle happens,
    // then the box takes the keyboard and the letter
    rig.send(press(Key::Enter, code::RETURN));
    let mut x = ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::char('x')).with_code(code::X);
    x.text = Some("x".into());
    rig.send(ev_host::Event::Key(x));
    rig.pump();
    rig.nudge();
    let memory = rows_where(&mut rig, |b| matches!(b, RowBody::Memory(_)))[0].0;
    assert_eq!(rig.desk().feed().unwrap().fold_open(memory), Some(true));
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "x");
}
