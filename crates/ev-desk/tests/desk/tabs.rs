//! Tabs (`docs/ev-view/workspace.md`, "Tabs"): what the window remembers
//! of the tabs the reader closed.

use crate::common;

use common::{Rig, calm, key_of};
use ev_host::{Key, Modifiers, code};
use ev_live::SessionKey;

#[test]
fn reopening_remembers_the_last_twelve_closed_tabs_and_no_more() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let keys: Vec<SessionKey> = (0..14).map(|n| key_of(&rig, n)).collect();
    // twelve tabs, all closed, then one more opened and closed: thirteen
    // closed, of which the window keeps the newest twelve
    for key in &keys[..12] {
        rig.desk().open_session(key);
    }
    while !rig.desk().tabs().is_empty() {
        rig.cmd('w', code::W);
    }
    rig.desk().open_session(&keys[12]);
    rig.cmd('w', code::W);
    assert!(rig.desk().tabs().is_empty());
    let reopen = Modifiers::META | Modifiers::SHIFT;
    for _ in 0..12 {
        rig.key(Key::char('t'), reopen, code::T);
    }
    assert_eq!(rig.desk().tabs().len(), 12);
    assert!(
        rig.desk().tabs().find(&keys[12]).is_some(),
        "the newest closed comes back first"
    );
    // Cmd-W closes the active tab, the last opened: the first closed was
    // keys[11], and it is the one forgotten
    assert!(
        rig.desk().tabs().find(&keys[11]).is_none(),
        "the oldest of thirteen was forgotten"
    );
    assert!(rig.desk().tabs().find(&keys[0]).is_some());
    // nothing is left to reopen
    rig.key(Key::char('t'), reopen, code::T);
    assert_eq!(rig.desk().tabs().len(), 12);
}

#[test]
fn split_panes_keep_independent_drafts_and_the_first_click_places_the_caret() {
    let mut rig = Rig::new_paused(calm(), 0);
    rig.ready();
    let (a, b) = (key_of(&rig, 0), key_of(&rig, 1));
    rig.desk().open_session(&a);
    rig.nudge();
    rig.ready();
    rig.type_text("alpha");
    rig.desk().open_session(&b);
    rig.nudge();
    rig.ready();
    rig.type_text("bravo");
    rig.key(
        Key::Right,
        Modifiers::META | Modifiers::ALT,
        code::ARROW_RIGHT,
    );
    assert_eq!(
        rig.desk().panes().panes().len(),
        2,
        "Move Beside creates the second pane"
    );
    let field = |rig: &mut Rig, key: &SessionKey| {
        let desk = rig.desk();
        let at = desk.tabs().find(key).unwrap();
        desk.tabs().get(at).unwrap().data.composer.field_id.unwrap()
    };
    let (a_field, b_field) = (field(&mut rig, &a), field(&mut rig, &b));
    let geometry = rig.script.handler().geometry();
    let left = geometry.rect(a_field).expect("left composer is visible");
    let right = geometry.rect(b_field).expect("right composer is visible");
    assert!(left.x + left.w <= right.x);
    // scrolling the other pane does not move the keyboard or command target.
    rig.send(ev_host::Event::Scroll(
        ev_host::Scroll::new((0.0, -120.0), ev_host::ScrollUnit::Pixels)
            .with_position((left.x + 20.0, left.y - 100.0)),
    ));
    rig.pump();
    rig.type_text("Z");
    assert_eq!(rig.desk().active_key(), Some(&b));
    rig.send(ev_host::Event::Text(
        ev_host::TextEvent::Compose {
            text: " marked".to_owned(),
            selection: (7, 7),
            replacement: None,
        },
        ev_host::Time::default(),
    ));
    rig.pump();
    rig.click(left.x + 20.0, left.y + left.h / 2.0);
    assert_eq!(rig.desk().active_key(), Some(&a));
    let selection = rig.desk().feed().unwrap().composer.field.selection();
    assert_eq!(selection.0, selection.1);
    assert!(
        selection.1 < 5,
        "the first click places a caret inside the draft"
    );
    rig.type_text("X");
    let mut expected = "alpha".to_owned();
    expected.insert(selection.1, 'X');
    let desk = rig.desk();
    assert_eq!(
        desk.tabs()
            .get(desk.tabs().find(&a).unwrap())
            .unwrap()
            .data
            .composer
            .field
            .text(),
        expected
    );
    assert_eq!(
        desk.tabs()
            .get(desk.tabs().find(&b).unwrap())
            .unwrap()
            .data
            .composer
            .field
            .text(),
        "bravoZ marked"
    );
    // moving the focused owner changes its real parent, not its text identity.
    let serial = desk
        .tabs()
        .get(desk.tabs().find(&a).unwrap())
        .unwrap()
        .serial;
    rig.key(
        Key::Right,
        Modifiers::META | Modifiers::ALT,
        code::ARROW_RIGHT,
    );
    rig.type_text("Y");
    expected.insert(selection.1 + 1, 'Y');
    let desk = rig.desk();
    let tab = desk.tabs().get(desk.tabs().find(&a).unwrap()).unwrap();
    assert_eq!(tab.serial, serial);
    assert_eq!(tab.data.composer.field_id, Some(a_field));
    assert_eq!(tab.data.composer.field.text(), expected);
    assert_eq!(desk.panes().panes().len(), 1, "the empty source is removed");
}

#[test]
fn pane_repairs_tab_crossing_changes_the_command_owner_before_search() {
    let mut rig = Rig::new_paused(calm(), 0);
    rig.ready();
    let (a, b) = (key_of(&rig, 0), key_of(&rig, 1));
    rig.desk().open_session(&a);
    let origin = rig.desk().panes().command();
    rig.desk().open_session_beside(origin, &b);
    rig.nudge();
    rig.ready();
    rig.desk().open_session(&a);
    rig.nudge();
    let (a_field, b_field) = {
        let desk = rig.desk();
        let field = |key| {
            desk.tabs()
                .get(desk.tabs().find(key).unwrap())
                .unwrap()
                .data
                .composer
                .field_id
                .unwrap()
        };
        (field(&a), field(&b))
    };
    let rect = rig.script.handler().geometry().rect(a_field).unwrap();
    let target = rig.script.handler().geometry().rect(b_field).unwrap();
    rig.click(rect.x + 20.0, rect.y + rect.h / 2.0);
    let mut reached = false;
    for _ in 0..100 {
        rig.key(Key::Tab, Modifiers::NONE, code::TAB);
        reached = rig
            .script
            .window(rig.window)
            .unwrap()
            .text_input()
            .is_some_and(|input| {
                input.rect.x >= target.x
                    && input.rect.x < target.x + target.w
                    && input.rect.y >= target.y
                    && input.rect.y < target.y + target.h
            });
        if reached {
            break;
        }
    }
    assert!(reached, "Tab reaches the other visible composer");
    assert_eq!(rig.desk().active_key(), Some(&b));
    rig.type_text("only B");
    rig.cmd('f', code::F);
    rig.type_text("find in B");
    let desk = rig.desk();
    assert_eq!(
        desk.feed().unwrap().search().unwrap().field.text(),
        "find in B"
    );
    assert!(
        !desk
            .tabs()
            .get(desk.tabs().find(&a).unwrap())
            .unwrap()
            .data
            .searching()
    );
    assert_eq!(
        desk.tabs()
            .get(desk.tabs().find(&b).unwrap())
            .unwrap()
            .data
            .composer
            .field
            .text(),
        "only B"
    );
}
