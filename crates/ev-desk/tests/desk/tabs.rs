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
#[allow(clippy::too_many_lines)] // one caret owner survives move and catalog reorder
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
    rig.key(
        Key::Left,
        Modifiers::META | Modifiers::ALT | Modifiers::SHIFT,
        code::ARROW_LEFT,
    );
    let desk = rig.desk();
    assert_eq!(
        desk.panes().panes()[0].tabs()[0],
        ev_desk::panes::Resource::Session(serial)
    );
    rig.type_text("reorder");
    assert_eq!(rig.desk().feed().unwrap().composer.field_id, Some(a_field));
    assert!(
        rig.desk()
            .feed()
            .unwrap()
            .composer
            .field
            .text()
            .contains("reorder")
    );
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

#[test]
fn dragging_within_a_strip_reorders_only_on_release() {
    use ev_host::{Button, Event, Pointer, PointerKind, Time};
    use ev_ui::Role;

    let mut rig = Rig::new_paused(calm(), 0);
    rig.ready();
    let keys: Vec<_> = (0..3).map(|at| key_of(&rig, at)).collect();
    for key in &keys {
        rig.desk().open_session(key);
    }
    rig.nudge();
    rig.ready();
    let pane = rig.desk().panes().command();
    let order = rig.desk().panes().pane(pane).unwrap().tabs().to_vec();
    let rects: Vec<_> = rig
        .script
        .handler()
        .geometry()
        .iter()
        .filter(|node| node.role() == Role::Tab)
        .map(|node| node.rect())
        .collect();
    let pointer = |kind, x| {
        Event::Pointer(Pointer {
            kind,
            position: (x, rects[0].y + rects[0].h / 2.0),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: Time::default(),
        })
    };
    let first = rects[0].x + 24.0;
    let after = rects[2].max().x - 24.0;
    rig.send(pointer(PointerKind::Down, first));
    rig.send(pointer(PointerKind::Moved, after));
    rig.pump();
    assert_eq!(rig.desk().panes().pane(pane).unwrap().tabs(), order);
    rig.send(pointer(PointerKind::Up, after));
    rig.send(pointer(PointerKind::Moved, first));
    rig.pump();
    assert_eq!(
        rig.desk().panes().pane(pane).unwrap().tabs(),
        [order[1], order[2], order[0]]
    );
    assert_eq!(rig.desk().active_key(), Some(&keys[0]));
}

#[test]
#[allow(clippy::too_many_lines)] // one gesture scenario across paint, release and input
fn dragging_an_inactive_tab_splits_and_rejoins_without_reopening() {
    use ev_desk::panes::Resource;
    use ev_desk::theme::role;
    use ev_draw::{color::Paint, geom::Rect};
    use ev_host::{Button, Event, Pointer, PointerKind, Time};
    use ev_ui::{Id, Role};
    let mut rig = Rig::new_paused(calm(), 0);
    rig.ready();
    let a = key_of(&rig, 0);
    rig.desk().open_session(&a);
    rig.nudge();
    rig.ready();
    rig.type_text("alpha");
    let (serial, field, caption) = {
        let tab = rig.desk().tabs().active_tab().unwrap();
        (
            tab.serial,
            tab.data.composer.field_id.unwrap(),
            tab.data.label().to_owned(),
        )
    };
    for at in [1, 2] {
        let key = key_of(&rig, at);
        rig.desk().open_session(&key);
    }
    rig.nudge();
    rig.ready();
    let tab_rect = |rig: &Rig| {
        rig.script
            .handler()
            .geometry()
            .iter()
            .find(|node| node.role() == Role::Tab && node.label() == caption)
            .unwrap()
            .rect()
    };
    let pointer = |kind, point: (f32, f32)| {
        Event::Pointer(Pointer {
            kind,
            position: point,
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: Time::default(),
        })
    };
    let sidebar = rig.desk().sidebar_width();
    rig.resize(sidebar + 600.0, 720.0);
    let source = tab_rect(&rig);
    let pane = rig.desk().panes().command();
    let pane_id = Id::within(Id::new("pane").with(pane.serial()), Id::new("pane-root"));
    let body = rig.script.handler().geometry().rect(pane_id).unwrap();
    let drop = (body.x + body.w - 12.0, 200.0);
    rig.send(pointer(
        PointerKind::Down,
        (source.x + 24.0, source.y + source.h / 2.0),
    ));
    rig.send(pointer(PointerKind::Moved, drop));
    rig.pump();
    let expected = Rect::new(body.x + 400.0, body.y, 400.0, body.h - 12.0);
    assert!(
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .any(|(instance, _)| instance.rect() == expected
                && instance.fill_paint() == Paint::indexed(role::FILL_2)
                && instance.border_paint() == Paint::indexed(role::LINE_STRONG)),
        "the cue uses the minimum width, full pane and scrollbar inset"
    );
    assert!(
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .any(
                |(instance, slot)| instance.fill_paint() == Paint::indexed(role::BG_RAISED)
                    && instance.rect[3].to_bits() == 28.0_f32.to_bits()
                    && slot.offset[0] > body.x
            ),
        "the source caption badge is painted"
    );
    rig.send(pointer(PointerKind::Up, drop));
    rig.send(pointer(PointerKind::Moved, (body.x + 10.0, 200.0)));
    assert!(rig.script.frame(rig.window));
    assert_eq!(
        rig.desk().panes().panes().len(),
        2,
        "release changes placement in the very next frame"
    );
    let panes = rig.desk().panes();
    assert_eq!(
        panes.panes()[1].selected(),
        Some(Resource::Session(serial)),
        "later movement cannot retarget the released right split"
    );
    rig.pump();
    rig.type_text("!");
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "alpha!");
    assert_eq!(rig.desk().feed().unwrap().composer.field_id, Some(field));
    // release-only motion crosses Core's threshold and inserts before a tab.
    rig.resize(sidebar + 1000.0, 720.0);
    let mut expected = rig.desk().panes().pane(pane).unwrap().tabs().to_vec();
    expected.insert(1, Resource::Session(serial));
    let source = tab_rect(&rig);
    let mut surviving: Vec<_> = rig
        .script
        .handler()
        .geometry()
        .iter()
        .filter(|node| node.role() == Role::Tab && node.rect().x < source.x)
        .map(|node| node.rect())
        .collect();
    surviving.sort_by(|a, b| a.x.total_cmp(&b.x));
    assert_eq!(surviving.len(), 2);
    let second = surviving[1];
    rig.send(pointer(
        PointerKind::Down,
        (source.x + 24.0, source.y + source.h / 2.0),
    ));
    rig.send(pointer(
        PointerKind::Up,
        (second.x + 4.0, second.y + second.h / 2.0),
    ));
    assert!(rig.script.frame(rig.window));
    assert_eq!(
        rig.desk().panes().panes().len(),
        1,
        "insertion removes the empty source pane"
    );
    assert_eq!(rig.desk().panes().pane(pane).unwrap().tabs(), expected);
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "alpha!");
    assert_eq!(
        rig.desk().panes().placement(Resource::Session(serial)),
        Some(pane)
    );
    rig.pump();
    rig.type_text(" rejoined");
    assert_eq!(rig.desk().feed().unwrap().composer.field_id, Some(field));
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "alpha! rejoined"
    );
    let source = tab_rect(&rig);
    rig.send(pointer(
        PointerKind::Down,
        (source.x + 24.0, source.y + source.h / 2.0),
    ));
    rig.send(pointer(PointerKind::Moved, drop));
    rig.pump();
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.send(pointer(PointerKind::Up, drop));
    rig.pump();
    assert_eq!(
        rig.desk().panes().panes().len(),
        1,
        "Escape cancels a later drop"
    );
    assert_eq!(rig.desk().feed().unwrap().composer.field_id, Some(field));
    rig.type_text("cancel");
    assert!(
        rig.desk()
            .feed()
            .unwrap()
            .composer
            .field
            .text()
            .contains("cancel")
    );
}

#[test]
#[allow(clippy::too_many_lines)] // one viewport and capture scenario keeps real native ownership
fn overflow_and_dividers_keep_the_hidden_composer_and_reveal_keyboard_input() {
    use ev_desk::panes::{PaneId, Resource};
    use ev_host::{
        Button, Cursor, Event, Pointer, PointerKind, Scroll, ScrollUnit, TextEvent, Time,
    };
    use ev_ui::Id;
    let mut rig = Rig::new_paused(calm(), 0);
    rig.ready();
    let a = key_of(&rig, 0);
    rig.desk().open_session(&a);
    for at in [1, 2] {
        let key = key_of(&rig, at);
        let origin = rig.desk().panes().command();
        rig.desk().open_session_beside(origin, &key);
    }
    rig.nudge();
    rig.ready();
    rig.desk().open_session(&a);
    rig.nudge();
    rig.ready();
    rig.type_text("alpha");
    rig.send(Event::Text(
        TextEvent::Compose {
            text: " marked".into(),
            selection: (7, 7),
            replacement: None,
        },
        Time::default(),
    ));
    rig.pump();
    let (serial, field) = {
        let tab = rig.desk().tabs().active_tab().unwrap();
        (tab.serial, tab.data.composer.field_id.unwrap())
    };
    let pane_rect = |rig: &Rig, pane: PaneId| {
        rig.script
            .handler()
            .geometry()
            .rect(Id::within(
                Id::new("pane").with(pane.serial()),
                Id::new("pane-root"),
            ))
            .unwrap()
    };
    let panes: Vec<_> = rig
        .desk()
        .panes()
        .panes()
        .iter()
        .map(ev_desk::panes::Pane::id)
        .collect();
    rig.resize(1000.0, 700.0);
    let ends = rig.script.window(rig.window).unwrap().composition_ends();
    let bar = Id::within(Id::new("workbench"), Id::new("scrollbar"));
    let gutter = rig
        .script
        .handler()
        .geometry()
        .rect(bar)
        .expect("overflow reserves a scrollbar");
    assert_eq!(gutter.h, 12.0);
    assert_eq!(gutter.y + gutter.h, 700.0);
    for pane in &panes[..2] {
        assert_eq!(pane_rect(&rig, *pane).w, 400.0);
    }
    assert!(
        rig.script
            .handler()
            .geometry()
            .rect(Id::within(
                Id::new("pane").with(panes[2].serial()),
                Id::new("pane-root")
            ))
            .is_none(),
        "offscreen panes do not declare unused headers or bodies"
    );
    let shown = rig.desk().feed().unwrap().view().surface().shown_viewport();
    rig.send(Event::Scroll(
        Scroll::new((-1000.0, 0.0), ScrollUnit::Pixels).with_position((850.0, 200.0)),
    ));
    rig.pump();
    let hidden = pane_rect(&rig, panes[0]);
    assert!(
        hidden.x + hidden.w <= rig.desk().sidebar_width(),
        "A is entirely outside the viewport: {hidden:?}, sidebar {}",
        rig.desk().sidebar_width()
    );
    assert_eq!(
        rig.script.window(rig.window).unwrap().composition_ends(),
        ends
    );
    assert!(
        rig.script
            .window(rig.window)
            .unwrap()
            .text_input()
            .unwrap()
            .text
            .contains("marked")
    );
    let desk = rig.desk();
    let tab = desk.tabs().get(desk.tabs().find(&a).unwrap()).unwrap();
    assert!(
        !tab.data.watched(),
        "native ownership grants no hidden feed watch"
    );
    assert_eq!(
        rig.desk().feed().unwrap().view().surface().shown_viewport(),
        shown,
        "the hidden feed does not adopt a new viewport"
    );
    rig.type_text("!");
    assert_eq!(rig.desk().active_key(), Some(&a));
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "alpha!");
    assert_eq!(rig.desk().feed().unwrap().composer.field_id, Some(field));
    assert!(
        pane_rect(&rig, panes[0]).x >= rig.desk().sidebar_width(),
        "typing reveals its original owner"
    );
    // activating a partially visible composer must not move it under capture.
    let second = pane_rect(&rig, panes[1]);
    let resource = rig
        .desk()
        .panes()
        .pane(panes[1])
        .unwrap()
        .selected()
        .unwrap();
    let Resource::Session(other) = resource else {
        panic!("session")
    };
    let desk = rig.desk();
    let other_field = desk
        .tabs()
        .get(desk.tabs().find_serial(other).unwrap())
        .unwrap()
        .data
        .composer
        .field_id
        .unwrap();
    let rect = rig.script.handler().geometry().rect(other_field).unwrap();
    let point = (rect.x + 12.0, rect.y + rect.h / 2.0);
    let press = |kind, point| {
        Event::Pointer(Pointer {
            kind,
            position: point,
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: Time::default(),
        })
    };
    let blank = (988.0, 18.0);
    assert_eq!(
        rig.script
            .handler()
            .geometry()
            .hit(ev_draw::geom::Point::new(blank.0, blank.1))
            .unwrap()
            .id(),
        Id::within(
            Id::new("pane").with(panes[1].serial()),
            Id::new("pane-root")
        )
    );
    rig.send(press(PointerKind::Down, blank));
    rig.send(press(PointerKind::Up, blank));
    rig.pump();
    assert_eq!(
        rig.desk().active_key(),
        Some(&a),
        "window dragging does not change keyboard command ownership"
    );
    let blank = (995.0, 18.0);
    assert_eq!(
        rig.script
            .handler()
            .geometry()
            .hit(ev_draw::geom::Point::new(blank.0, blank.1))
            .unwrap()
            .id(),
        Id::within(
            Id::new("pane").with(panes[1].serial()),
            Id::new("pane-root")
        )
    );
    rig.click(blank.0, blank.1);
    assert_eq!(
        rig.desk().active_key(),
        Some(&a),
        "window dragging on another strip retains keyboard ownership"
    );
    rig.send(press(PointerKind::Down, point));
    rig.pump();
    assert_eq!(
        pane_rect(&rig, panes[1]),
        second,
        "a pointer places the caret without scrolling its pane"
    );
    rig.send(press(PointerKind::Moved, (point.0 + 1.0, point.1)));
    rig.send(press(PointerKind::Up, (point.0 + 1.0, point.1)));
    rig.pump();
    rig.type_text("B");
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "B");
    rig.desk().open_session(&a);
    rig.nudge();
    rig.ready();
    // resize begins on the first pixel and keeps the actual keyboard owner.
    rig.resize(1800.0, 700.0);
    let left = pane_rect(&rig, panes[0]);
    let third = pane_rect(&rig, panes[2]);
    let grip = Id::within(
        Id::within(
            Id::new("workbench"),
            Id::new("divider").with(panes[0].serial()),
        ),
        Id::new("resize"),
    );
    let handle = rig.script.handler().geometry().rect(grip).unwrap();
    let pointer = |kind, point| {
        Event::Pointer(Pointer {
            kind,
            position: point,
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: Time::default(),
        })
    };
    let down = (handle.x + handle.w / 2.0, 650.0);
    rig.send(pointer(PointerKind::Down, down));
    rig.send(pointer(PointerKind::Moved, (down.0 + 1.0, down.1)));
    assert!(rig.script.frame(rig.window));
    assert!(
        (pane_rect(&rig, panes[0]).w - left.w - 1.0).abs() < 0.01,
        "one pixel resizes without waiting for a drag threshold"
    );
    assert_eq!(
        pane_rect(&rig, panes[2]).w,
        third.w,
        "other columns keep rendered widths"
    );
    let b = rig
        .desk()
        .panes()
        .pane(panes[1])
        .unwrap()
        .selected()
        .unwrap();
    let Resource::Session(b) = b else {
        panic!("session")
    };
    let desk = rig.desk();
    let bfield = desk
        .tabs()
        .get(desk.tabs().find_serial(b).unwrap())
        .unwrap()
        .data
        .composer
        .field_id
        .unwrap();
    let rect = rig.script.handler().geometry().rect(bfield).unwrap();
    let across = (rect.x + 4.0, rect.y + 4.0);
    rig.send(pointer(PointerKind::Moved, across));
    assert_eq!(
        rig.script.window(rig.window).unwrap().cursor(),
        Cursor::ResizeHorizontal,
        "capture owns the cursor before the next frame"
    );
    rig.pump();
    assert_eq!(
        rig.script.window(rig.window).unwrap().cursor(),
        Cursor::ResizeHorizontal,
        "a neighbor field cannot override resize capture"
    );
    rig.send(pointer(PointerKind::Up, across));
    rig.pump();
    assert_eq!(
        rig.desk().panes().placement(Resource::Session(serial)),
        Some(panes[0])
    );
    rig.type_text("resize");
    assert!(
        rig.desk()
            .feed()
            .unwrap()
            .composer
            .field
            .text()
            .contains("resize")
    );
    // The leading controls remain fixed when the first strip scrolls away.
    rig.cmd('b', code::B);
    rig.resize(700.0, 700.0);
    rig.send(Event::Scroll(
        Scroll::new((-1000.0, 0.0), ScrollUnit::Pixels).with_position((500.0, 200.0)),
    ));
    rig.pump();
    let geometry = rig.script.handler().geometry();
    let toggle = geometry
        .iter()
        .find(|node| node.label() == "Toggle Sidebar")
        .unwrap();
    assert_eq!(toggle.rect().x, 80.0);
    let island = geometry.hit(ev_draw::geom::Point::new(20.0, 18.0)).unwrap();
    assert!(island.in_float());
    assert_eq!(island.rect().w, 116.0);
}

#[test]
#[allow(clippy::float_cmp, clippy::too_many_lines)] // one gesture through resize, focus and relaunch
fn stacked_drag_preserves_draft_and_reveals_through_both_scrollbars() {
    use ev_desk::{
        panes::{PaneId, Resource},
        persist::Persist,
        record::Records,
        showcase,
    };
    use ev_host::{Button, Event, Pointer, PointerKind, Time};
    use ev_ui::{Id, Role};
    for above in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let records = Records::new(dir.path());
        let (mut setup, firehose) = showcase::setup(calm(), 0);
        let (persist, mut restored) = Persist::open(records.clone()).unwrap();
        restored.sidebar_open = true;
        setup.persist = Some(persist);
        setup.restored = restored;
        firehose.pause_live();
        let mut rig = Rig::with_setup(setup, firehose);
        rig.ready();
        let a = key_of(&rig, 0);
        let b = key_of(&rig, 1);
        let c = key_of(&rig, 2);
        rig.desk().open_session(&a);
        rig.nudge();
        rig.ready();
        rig.type_text("draft");
        let field = rig.desk().feed().unwrap().composer.field_id;
        let caption = rig.desk().feed().unwrap().label().to_owned();
        let serial = rig.desk().tabs().active_tab().unwrap().serial;
        let left = rig.desk().panes().command();
        rig.desk().open_session(&b);
        rig.desk().open_session_beside(left, &c);
        rig.nudge();
        rig.ready();
        let right = rig.desk().panes().command();
        let pane_node =
            |pane: PaneId| Id::within(Id::new("pane").with(pane.serial()), Id::new("pane-root"));
        let geometry = rig.script.handler().geometry();
        let tab = geometry
            .iter()
            .find(|n| n.role() == Role::Tab && n.label() == caption)
            .unwrap()
            .rect();
        let origin = geometry.rect(pane_node(left)).unwrap();
        let right_before = geometry.rect(pane_node(right)).unwrap();
        let drop = (
            origin.x + origin.w * 0.5,
            if above {
                origin.y + 65.0
            } else {
                origin.y + origin.h - 30.0
            },
        );
        let pointer = |kind, position| {
            Event::Pointer(Pointer {
                kind,
                position,
                button: Some(Button::Left),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: Time::default(),
            })
        };
        rig.send(pointer(
            PointerKind::Down,
            (tab.x + 20.0, tab.y + tab.h * 0.5),
        ));
        rig.send(pointer(PointerKind::Moved, drop));
        rig.pump();
        let cue = rig
            .script
            .handler()
            .presenter()
            .0
            .resolved()
            .find_map(|(instance, _)| {
                use ev_desk::theme::role;
                use ev_draw::color::Paint;
                (instance.fill_paint() == Paint::indexed(role::FILL_2)
                    && instance.border_paint() == Paint::indexed(role::LINE_STRONG))
                .then(|| instance.rect())
            })
            .expect("the stacked split cue");
        rig.send(pointer(PointerKind::Up, drop));
        // motion after release must not change its edge
        rig.send(pointer(
            PointerKind::Moved,
            (drop.0, origin.y + origin.h * 0.5),
        ));
        rig.pump();
        let new = rig
            .desk()
            .panes()
            .placement(Resource::Session(serial))
            .unwrap();
        assert_ne!(left, new);
        assert_eq!(rig.desk().panes().panes().len(), 3);
        let geometry = rig.script.handler().geometry();
        let new_rect = geometry.rect(pane_node(new)).unwrap();
        assert_eq!(
            cue, new_rect,
            "the vertical preview matches the full settled pane"
        );
        let left_rect = geometry.rect(pane_node(left)).unwrap();
        assert_eq!(geometry.rect(pane_node(right)), Some(right_before));
        assert_eq!((new_rect.x, new_rect.w), (left_rect.x, left_rect.w));
        assert_eq!(new_rect.y < left_rect.y, above);
        let edge = new_rect.y.max(left_rect.y);
        let handle = (new_rect.x + new_rect.w * 0.5, edge);
        rig.send(pointer(PointerKind::Down, handle));
        rig.send(pointer(PointerKind::Moved, (handle.0, handle.1 + 35.0)));
        rig.pump();
        rig.send(pointer(PointerKind::Up, (handle.0, handle.1 + 35.0)));
        rig.pump();
        let geometry = rig.script.handler().geometry();
        assert_eq!(geometry.rect(pane_node(right)), Some(right_before));
        let top = if above { new } else { left };
        assert_eq!(geometry.rect(pane_node(top)).unwrap().h, edge + 35.0);
        // The unstacked conversation is as tall as both stack members.
        // Its composer is visible only at the bottom of the workbench.
        rig.desk().open_session(&c);
        rig.resize(1200.0, 300.0);
        rig.ready();
        let bar = rig
            .script
            .handler()
            .geometry()
            .rect(Id::within(
                Id::new("workbench"),
                Id::new("vertical-scrollbar"),
            ))
            .unwrap();
        rig.click(bar.x + bar.w / 2.0, bar.y + bar.h - 10.0);
        let tall_field = rig.desk().feed().unwrap().composer.field_id.unwrap();
        let geometry = rig.script.handler().geometry();
        let node = geometry.get(tall_field).unwrap();
        let visible = node.rect().intersect(node.clip());
        assert!(!visible.is_empty());
        rig.click(visible.x + 8.0, visible.y + visible.h * 0.5);
        let before = rig.script.handler().geometry().rect(tall_field).unwrap();
        rig.type_text("visible");
        assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "visible");
        assert_eq!(
            rig.script.handler().geometry().rect(tall_field),
            Some(before)
        );

        rig.resize(900.0, 300.0);
        let geometry = rig.script.handler().geometry();
        let bench = Id::new("workbench");
        assert!(
            geometry
                .rect(Id::within(bench, Id::new("scrollbar")))
                .is_some()
        );
        assert!(
            geometry
                .rect(Id::within(bench, Id::new("vertical-scrollbar")))
                .is_some()
        );
        // Activate the other stack member, then retarget the original draft.
        rig.desk().open_session(&b);
        rig.nudge();
        rig.ready();
        let geometry = rig.script.handler().geometry();
        let rect = geometry.rect(pane_node(left)).unwrap();
        let node = geometry.get(pane_node(left)).unwrap();
        assert_eq!(rect.intersect(node.clip()), rect);
        rig.desk().open_session(&a);
        rig.nudge();
        rig.ready();
        rig.type_text("!");
        assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "draft!");
        assert_eq!(rig.desk().feed().unwrap().composer.field_id, field);
        rig.desk().shutdown();
        std::mem::drop(rig);
        let (mut setup, firehose) = showcase::setup(calm(), 0);
        // A formerly opaque-only fallback column now contains a resolvable view.
        let mut file: serde_json::Value =
            serde_json::from_slice(&std::fs::read(records.workbench()).unwrap()).unwrap();
        let bench = &mut file["content"]["state"]["workbench"];
        let view =
            serde_json::json!({"view": {"kind": "details", "session": [&*c.machine, &*c.id]}});
        bench["columns"].as_array_mut().unwrap().insert(
            1,
            serde_json::json!({"id": 99, "tabs": [view], "width": 420}),
        );
        bench["pane_topology"]["basis"]
            .as_array_mut()
            .unwrap()
            .insert(1, serde_json::json!([99, 420]));
        std::fs::write(records.workbench(), file.to_string()).unwrap();
        let (persist, restored) = Persist::open(records).unwrap();
        setup.persist = Some(persist);
        setup.restored = restored;
        firehose.pause_live();
        let mut rig = Rig::with_setup(setup, firehose);
        rig.ready();
        assert_eq!(rig.desk().active_key(), Some(&a));
        assert_eq!(rig.desk().panes().command(), new);
        let geometry = rig.script.handler().geometry();
        let top_rect = geometry.rect(pane_node(top)).unwrap();
        let stack_neighbor = if above { left } else { new };
        let bottom_rect = geometry.rect(pane_node(stack_neighbor)).unwrap();
        assert_eq!((top_rect.x, top_rect.w), (bottom_rect.x, bottom_rect.w));
        assert_eq!(bottom_rect.y, top_rect.y + top_rect.h);
        assert!(
            top_rect.h > bottom_rect.h,
            "the resized stack survives restore"
        );
        let panes = rig.desk().panes().panes();
        assert_eq!(panes.len(), 4);
        assert_eq!(panes[2].id(), right);
        assert_eq!(panes[3].id().serial(), 99);
        assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "draft!");
    }
}

#[test]
fn widen_transfers_forty_rendered_points_between_flex_grown_panes() {
    let mut rig = Rig::new_paused(calm(), 2);
    rig.ready();
    rig.key(
        Key::Right,
        Modifiers::META | Modifiers::ALT,
        code::ARROW_RIGHT,
    );
    rig.resize(2400.0, 800.0);
    rig.nudge();
    let nodes: Vec<_> = rig
        .desk()
        .panes()
        .panes()
        .iter()
        .map(|pane| {
            ev_ui::Id::within(
                ev_ui::Id::new("pane").with(pane.id().serial()),
                ev_ui::Id::new("pane-root"),
            )
        })
        .collect();
    let widths = |rig: &Rig| -> Vec<f32> {
        nodes
            .iter()
            .map(|id| rig.script.handler().geometry().rect(*id).unwrap().w)
            .collect()
    };
    let before = widths(&rig);
    assert_eq!(before.len(), 2);
    rig.key(
        Key::char('='),
        Modifiers::META | Modifiers::ALT,
        code::EQUAL,
    );
    let after = widths(&rig);
    assert!(
        (after[0] - before[0] + 40.0).abs() < 0.51,
        "{before:?} -> {after:?}"
    );
    assert!(
        (after[1] - before[1] - 40.0).abs() < 0.51,
        "{before:?} -> {after:?}"
    );
}
