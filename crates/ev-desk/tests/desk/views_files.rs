//! The Files view: a tab of the strip with a tree of the session's folder,
//! identified by its machine and root, that costs nothing while it is not
//! on screen.

use crate::common;

use common::views::tree_node;
use common::{Bus, Rig, journal_titled};
use ev_desk::views::Body;

fn rig() -> (Rig, Bus) {
    Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]))
}

fn click(rig: &mut Rig, label: &str) {
    let at = tree_node(rig, label).unwrap_or_else(|| panic!("{label} in the tree"));
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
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
    // hidden: a turn that ends, frames that pass; no request is made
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
