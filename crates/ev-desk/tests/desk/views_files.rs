//! The Files view: a tab of the strip with a tree of the session's folder,
//! identified by its machine and root, that costs nothing while it is not
//! on screen.

use crate::common;

use common::views::tree_node;
use common::{Bus, Rig, journal_titled};
use ev_desk::views::Body;
use ev_host::{Button, Event, Key, Modifiers, Pointer, PointerKind, Scroll, ScrollUnit, code};
use std::time::{Duration, Instant};

fn rig() -> (Rig, Bus) {
    Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]))
}

fn click(rig: &mut Rig, label: &str) {
    let at = tree_node(rig, label).unwrap_or_else(|| panic!("{label} in the tree"));
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
}

fn listed(names: &[&str]) -> (Rig, Bus) {
    let (mut rig, bus) = rig();
    rig.desk().show_files(&[]);
    rig.settle("root requested", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(names));
    rig.settle("root shown", |desk| desk.listings_consumed() == 1);
    rig.pump();
    (rig, bus)
}

#[test]
fn a_refresh_cannot_retarget_a_pressed_file() {
    for names in [&["b.txt"][..], &["a.txt", "b.txt"], &["a.txt"], &["b.txt/"]] {
        let (mut rig, bus) = listed(&["b.txt"]);
        let serial = rig.desk().views().iter().next().unwrap().serial;
        rig.desk().activate_tab(0);
        rig.pump();
        rig.desk().show_view(serial);
        rig.nudge();
        rig.settle("refresh requested", |_| bus.dir_calls().len() == 2);
        let row = tree_node(&rig, "b.txt").unwrap();
        let position = (row.x + row.w / 2.0, row.y + row.h / 2.0);
        let pointer = |kind| {
            Event::Pointer(Pointer {
                kind,
                position,
                button: Some(Button::Left),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: ev_host::Time::default(),
            })
        };
        rig.send(pointer(PointerKind::Moved));
        rig.pump();
        rig.send(pointer(PointerKind::Down));
        rig.pump();
        bus.answer_dir(1, Ok(names));
        let started = Instant::now();
        // deliver the answer and release in the same frame
        while !rig.desk().inbox().waiting() {
            assert!(started.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
        rig.send(pointer(PointerKind::Up));
        rig.pump();
        assert_eq!(rig.desk().listings_consumed(), 2);
        assert!(
            rig.desk()
                .file_tabs()
                .iter()
                .all(|tab| tab.identity.path == "b.txt")
        );
        assert!(
            tree_node(&rig, "Loading...").is_none(),
            "no replacement folder opens"
        );
        if names == ["b.txt"] {
            assert_eq!(
                rig.desk().file_tabs().len(),
                1,
                "the valid click opens a tab"
            );
            rig.settle("clicked file requested", |_| !bus.file_calls().is_empty());
            assert_eq!(bus.file_calls().len(), 1);
            assert_eq!(bus.file_calls()[0].0, "b.txt");
        }
    }
}

#[test]
fn home_and_end_reveal_the_selected_file() {
    for count in [26, 200] {
        let names: Vec<_> = (0..count).map(|n| format!("file-{n:03}.txt")).collect();
        let borrowed: Vec<_> = names.iter().map(String::as_str).collect();
        let (mut rig, bus) = listed(&borrowed);
        for (key, code, name) in [
            (Key::End, code::END, names.last().unwrap()),
            (Key::Home, code::HOME, &names[0]),
            (Key::End, code::END, names.last().unwrap()),
        ] {
            for repeat in [false, true] {
                rig.key(key, Modifiers::NONE, code);
                let geometry = rig.script.handler().geometry();
                let row = geometry
                    .iter()
                    .find(|n| n.label() == name && n.role() == ev_ui::Role::Button)
                    .expect("selected file row");
                let column = geometry.node(row.parent().unwrap()).unwrap();
                let viewport = geometry.node(column.parent().unwrap()).unwrap().rect();
                let row = row.rect();
                assert!(
                    row.y >= viewport.y && row.y + row.h <= viewport.y + viewport.h,
                    "{name}, repeated={repeat}: {row:?} outside {viewport:?}"
                );
                if !repeat {
                    let dy = if key == Key::End { 10_000.0 } else { -10_000.0 };
                    rig.send(Event::Scroll(
                        Scroll::new((0.0, dy), ScrollUnit::Pixels).with_position((
                            viewport.x + viewport.w / 2.0,
                            viewport.y + viewport.h / 2.0,
                        )),
                    ));
                    rig.pump();
                }
            }
        }
        rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
        rig.settle("selected file requested", |_| !bus.file_calls().is_empty());
        assert_eq!(&bus.file_calls()[0].0, names.last().unwrap());
    }
}

#[test]
fn clicking_a_folder_keeps_arrow_navigation_in_the_tree() {
    let (mut rig, bus) = listed(&["folder/"]);
    click(&mut rig, "folder");
    rig.settle("folder requested", |_| bus.dir_calls().len() == 2);
    bus.answer_dir(1, Ok(&["child.txt"]));
    rig.settle("folder shown", |desk| desk.listings_consumed() == 2);
    rig.pump();
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert_eq!(rig.desk().file_tabs().len(), 1, "Return opens the child");
    rig.settle("child requested", |_| !bus.file_calls().is_empty());
    assert_eq!(bus.file_calls()[0].0, "folder/child.txt");
}

#[test]
fn opening_files_twice_for_one_folder_shows_the_one_view() {
    let (mut rig, bus) = rig();
    rig.desk().open_files_view();
    rig.nudge();
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    let shown = rig.desk().views().shown.expect("Files is on screen");
    rig.desk().activate_tab(0);
    rig.desk().open_files_view();
    rig.nudge();
    rig.pump();
    assert_eq!(rig.desk().views().shown, Some(shown));
    assert_eq!(rig.desk().views().len(), 1, "one view for one folder");
    let views = rig.desk().views();
    assert!(matches!(
        views.get(shown).map(|v| &v.body),
        Some(Body::Files(_))
    ));
}

#[test]
fn a_hidden_files_view_asks_nothing_and_a_shown_one_lists_again() {
    let (mut rig, bus) = rig();
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["a.txt"]));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    // switch tabs in the same pane so Files is no longer visible
    use ev_desk::keys::{Action, PaneAction};
    rig.desk().run(Action::Pane(PaneAction::Merge));
    rig.desk().activate_tab(0);
    rig.pump();
    rig.pump();
    assert_eq!(bus.dir_calls().len(), 1, "hidden: no listing asked for");
    // shown again: the tree lists its root once more
    let serial = rig.desk().views().iter().next().expect("the view").serial;
    rig.desk().show_view(serial);
    rig.nudge();
    rig.settle("it lists again", |_| bus.dir_calls().len() == 2);
}

#[test]
fn a_click_on_a_file_of_the_view_opens_a_file_tab_that_outlives_the_conversation() {
    let (mut rig, bus) = rig();
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["a.txt"]));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    rig.pump();
    click(&mut rig, "a.txt");
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    assert_eq!(rig.desk().file_tabs().len(), 1);
    // closing the conversation closes neither Files nor the file
    rig.desk().close_tab(0);
    rig.pump();
    assert_eq!(rig.desk().file_tabs().len(), 1);
    assert!(
        rig.desk()
            .views()
            .iter()
            .any(|v| matches!(v.body, Body::Files(_)))
    );
}

#[test]
fn the_keyboard_is_in_the_tree_with_a_cursor_row_that_return_opens() {
    let (mut rig, bus) = rig();
    // the strip's menu opens Files, and the keyboard goes into the view
    rig.click_label("Open view");
    rig.pump();
    rig.key(
        ev_host::Key::Enter,
        ev_host::Modifiers::NONE,
        ev_host::code::RETURN,
    );
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["a.txt", "b.txt"]));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    rig.pump();
    // Down to the second row, Return opens it
    rig.key(
        ev_host::Key::Down,
        ev_host::Modifiers::NONE,
        ev_host::code::ARROW_DOWN,
    );
    rig.key(
        ev_host::Key::Enter,
        ev_host::Modifiers::NONE,
        ev_host::code::RETURN,
    );
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    assert_eq!(bus.file_calls()[0].0, "b.txt");
}
