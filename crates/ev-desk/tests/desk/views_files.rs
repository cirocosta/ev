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

fn slash(rig: &mut Rig) {
    rig.key(
        Key::Char {
            base: '/',
            typed: '/',
        },
        Modifiers::NONE,
        0,
    );
}

fn find_count(rig: &Rig, text: &str) {
    assert!(
        rig.script
            .handler()
            .geometry()
            .iter()
            .any(|node| node.label() == text),
        "count {text}"
    );
}

#[test]
fn find_accepts_text_queued_with_plain_slash() {
    let (mut rig, bus) = listed(&["a.txt", "b.txt"]);
    rig.send(Event::Key(ev_host::KeyEvent::new(
        ev_host::KeyState::Down,
        Key::Char {
            base: '/',
            typed: '/',
        },
    )));
    rig.send(Event::Text(
        ev_host::TextEvent::Commit("b".into()),
        ev_host::Time::default(),
    ));
    rig.pump();
    find_count(&rig, "1 of 1");
    assert_eq!(bus.file_calls().len(), 0);
    assert_eq!(bus.dir_calls().len(), 1);
}

#[test]
fn find_accepts_same_frame_composition_and_field_editing() {
    let (mut rig, bus) = listed(&["a.txt", "b.txt"]);
    rig.send(Event::Key(ev_host::KeyEvent::new(
        ev_host::KeyState::Down,
        Key::Char {
            base: '/',
            typed: '/',
        },
    )));
    rig.send(Event::Text(
        ev_host::TextEvent::Compose {
            text: "a".into(),
            selection: (1, 1),
            replacement: None,
        },
        ev_host::Time::default(),
    ));
    rig.pump();
    rig.type_text("b");
    find_count(&rig, "1 of 1");
    rig.cmd('a', code::A);
    rig.cmd('c', code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("b"));
    rig.enter(false);
    rig.enter(false);
    rig.settle("IME commit selects b", |_| !bus.file_calls().is_empty());
    assert_eq!(bus.file_calls()[0].0, "b.txt");
}

#[test]
fn find_same_frame_tab_stops_forwarding_and_focus_request() {
    let (mut rig, _) = listed(&["a.txt", "b.txt"]);
    rig.send(Event::Key(ev_host::KeyEvent::new(
        ev_host::KeyState::Down,
        Key::Char {
            base: '/',
            typed: '/',
        },
    )));
    rig.send(Event::Key(ev_host::KeyEvent::new(
        ev_host::KeyState::Down,
        Key::Tab,
    )));
    rig.send(Event::Text(
        ev_host::TextEvent::Commit("b".into()),
        ev_host::Time::default(),
    ));
    rig.pump();
    assert!(tree_node(&rig, "Find in files").is_some());
    rig.type_text("b");
    assert!(
        tree_node(&rig, "1 of 1").is_none(),
        "text after Tab is not forwarded"
    );
}

#[test]
fn find_same_frame_pointer_handoff_keeps_text_in_composer() {
    let (mut rig, _) = listed(&["a.txt", "b.txt"]);
    rig.cmd('e', code::E);
    rig.cmd('l', code::L);
    let composer = rig.center_of("Send a message, or / for commands").unwrap();
    rig.cmd('e', code::E);
    rig.send(Event::Key(ev_host::KeyEvent::new(
        ev_host::KeyState::Down,
        Key::Char {
            base: '/',
            typed: '/',
        },
    )));
    for kind in [PointerKind::Down, PointerKind::Up] {
        rig.send(Event::Pointer(
            Pointer::new(kind, (composer.x, composer.y)).with_button(Button::Left),
        ));
    }
    rig.send(Event::Text(
        ev_host::TextEvent::Commit("b".into()),
        ev_host::Time::default(),
    ));
    rig.pump();
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "b");
    rig.type_text("a");
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "ba",
        "find does not reclaim focus"
    );
    assert!(tree_node(&rig, "1 of 1").is_none());
}

#[test]
fn find_previews_wraps_and_return_selects_without_opening() {
    let (mut rig, bus) = listed(&["a.txt", "b.txt", "folder/"]);
    slash(&mut rig);
    rig.type_text(".txt");
    find_count(&rig, "1 of 2");
    click(&mut rig, "Next match");
    rig.pump();
    find_count(&rig, "2 of 2");
    click(&mut rig, "Next match");
    rig.pump();
    find_count(&rig, "1 of 2");
    rig.enter(true);
    find_count(&rig, "2 of 2");
    rig.enter(false);
    rig.pump();
    assert!(tree_node(&rig, "Find in files").is_none());
    assert_eq!(
        rig.desk().file_tabs().len(),
        0,
        "commit is selection, not activation"
    );
    assert_eq!(bus.dir_calls().len(), 1);
    assert_eq!(bus.file_calls().len(), 0);
    rig.enter(false);
    rig.settle("committed row opened by a later Return", |_| {
        !bus.file_calls().is_empty()
    });
    assert_eq!(bus.file_calls()[0].0, "b.txt");
}

struct FocusTree(Option<ev_ui::Id>);

impl ev_desk::meter::Script for FocusTree {
    fn frame(
        &mut self,
        _: &mut ev_desk::app::Desk,
        ui: &mut ev_ui::Ui,
        _: Option<&ev_desk::meter::FrameSample>,
    ) {
        if let Some(id) = self.0.take() {
            assert!(ui.focus_node(id));
        }
    }
}

#[test]
fn find_tree_steps_keep_focus_and_query_across_repeated_n_and_shift_n() {
    let (mut rig, bus) = listed(&["a.txt", "b.txt", "c.txt"]);
    slash(&mut rig);
    rig.type_text(".txt");
    let geometry = rig.script.handler().geometry();
    let row = geometry
        .iter()
        .find(|n| n.label() == "a.txt" && n.role() == ev_ui::Role::Button)
        .unwrap();
    let column = geometry.node(row.parent().unwrap()).unwrap();
    let viewport = geometry.node(column.parent().unwrap()).unwrap().id();
    rig.desk().set_script(Box::new(FocusTree(Some(viewport))));
    rig.nudge();
    for (typed, modifiers, count) in [
        ('n', Modifiers::NONE, "2 of 3"),
        ('n', Modifiers::NONE, "3 of 3"),
        ('N', Modifiers::SHIFT, "2 of 3"),
        ('N', Modifiers::SHIFT, "1 of 3"),
    ] {
        rig.key(Key::Char { base: 'n', typed }, modifiers, code::N);
        rig.type_text(&typed.to_string());
        find_count(&rig, count);
    }
    rig.enter(false);
    assert!(tree_node(&rig, "Find in files").is_none());
    assert_eq!(bus.file_calls().len(), 0);
    rig.enter(false);
    rig.settle("selected file opened", |_| !bus.file_calls().is_empty());
    assert_eq!(bus.file_calls()[0].0, "a.txt");
}

#[test]
fn a_failed_root_is_initially_selected_for_return_to_retry() {
    let (mut rig, bus) = rig();
    rig.desk().show_files(&[]);
    rig.settle("root requested", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Err("denied"));
    rig.settle("failure shown", |desk| desk.listings_consumed() == 1);
    rig.pump();
    rig.enter(false);
    rig.settle("Return retries root", |_| bus.dir_calls().len() == 2);
    bus.answer_dir(1, Ok(&["replacement.txt"]));
    rig.settle("retry listing shown", |desk| desk.listings_consumed() == 2);
    rig.enter(false);
    assert_eq!(
        bus.file_calls().len(),
        0,
        "stale retry cannot open replacement"
    );
    rig.key(Key::Home, Modifiers::NONE, code::HOME);
    rig.enter(false);
    rig.settle("explicitly selected replacement opened", |_| {
        !bus.file_calls().is_empty()
    });
    assert_eq!(bus.file_calls()[0].0, "replacement.txt");
}

#[test]
fn find_current_row_uses_neutral_selection_and_substring_highlight() {
    let (mut rig, _) = listed(&["prefix-needle-suffix.txt"]);
    slash(&mut rig);
    rig.type_text("needle");
    let row = rig
        .script
        .handler()
        .geometry()
        .iter()
        .find(|n| n.label() == "prefix-needle-suffix.txt" && n.role() == ev_ui::Role::Button)
        .unwrap()
        .rect();
    let paints: Vec<_> = rig
        .script
        .handler()
        .presenter()
        .0
        .resolved()
        .map(|(instance, _)| instance)
        .filter(|i| i.glyph_slot().is_none())
        .filter(|i| {
            let at = i.rect();
            (at.w - row.w).abs() < 0.5 && (at.h - row.h).abs() < 0.5
        })
        .map(|i| i.fill_paint())
        .collect();
    assert!(
        paints.contains(&ev_draw::color::Paint::indexed(
            ev_desk::theme::slots::SELECTED
        )),
        "current row uses neutral selection: {paints:?}"
    );
    assert!(
        !paints.contains(&ev_draw::color::Paint::indexed(
            ev_desk::theme::slots::MATCH_CURRENT
        )),
        "amber is confined to the substring"
    );
    assert!(
        rig.script.handler().presenter().0.resolved().any(|(i, _)| {
            i.glyph_slot().is_none()
                && i.rect().w < row.w
                && i.fill_paint()
                    == ev_draw::color::Paint::indexed(ev_desk::theme::slots::MATCH_CURRENT)
        }),
        "current substring remains highlighted"
    );
}

#[test]
fn find_reveals_offscreen_and_cancel_restores_scroll_and_cursor() {
    let names: Vec<_> = (0..200).map(|n| format!("file-{n:03}.txt")).collect();
    let borrowed: Vec<_> = names.iter().map(String::as_str).collect();
    let (mut rig, bus) = listed(&borrowed);
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    let row = tree_node(&rig, &names[1]).unwrap();
    rig.send(Event::Scroll(
        Scroll::new((0.0, 500.0), ScrollUnit::Pixels)
            .with_position((row.x + row.w / 2.0, row.y + row.h / 2.0)),
    ));
    rig.pump();
    let before = tree_node(&rig, &names[1]).unwrap();
    rig.cmd('f', code::F);
    rig.type_text("199");
    rig.pump();
    find_count(&rig, "1 of 1");
    let geometry = rig.script.handler().geometry();
    let row = geometry
        .iter()
        .find(|n| n.label() == names[199] && n.role() == ev_ui::Role::Button)
        .unwrap();
    let column = geometry.node(row.parent().unwrap()).unwrap();
    let viewport = geometry.node(column.parent().unwrap()).unwrap().rect();
    let row = row.rect();
    assert!(
        row.y >= viewport.y && row.y + row.h <= viewport.y + viewport.h,
        "{row:?} outside {viewport:?}"
    );
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.pump();
    assert_eq!(tree_node(&rig, &names[1]).unwrap().y, before.y);
    assert_eq!(rig.desk().file_tabs().len(), 0);
    assert_eq!(bus.dir_calls().len(), 1);
    rig.enter(false);
    rig.settle("entry cursor still selected", |_| {
        !bus.file_calls().is_empty()
    });
    assert_eq!(bus.file_calls()[0].0, names[1]);
}

#[test]
fn find_is_scoped_to_tree_not_composer_or_query_text() {
    let (mut rig, bus) = listed(&["a.txt"]);
    rig.key(
        Key::Char {
            base: '/',
            typed: '/',
        },
        Modifiers::CTRL,
        0,
    );
    assert!(tree_node(&rig, "Find in files").is_none());
    slash(&mut rig);
    rig.type_text("/");
    find_count(&rig, "no match");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.desk().activate_tab(0);
    rig.pump();
    rig.cmd('l', code::L);
    rig.type_text("/");
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "/");
    assert!(!rig.desk().feed().unwrap().searching());
    assert!(tree_node(&rig, "Find in files").is_none());
    assert_eq!(bus.file_calls().len(), 0);
}

#[test]
fn find_only_searches_open_rows_and_never_loads_a_folder() {
    let (mut rig, bus) = listed(&["folder/", "Loading.txt"]);
    rig.cmd('f', code::F);
    rig.type_text("folder");
    find_count(&rig, "1 of 1");
    rig.enter(false);
    assert_eq!(bus.dir_calls().len(), 1);
    rig.enter(false);
    rig.settle("folder explicitly opened", |_| bus.dir_calls().len() == 2);
    slash(&mut rig);
    rig.type_text("Loading");
    find_count(&rig, "1 of 1");
    assert_eq!(bus.dir_calls().len(), 2, "loading placeholder is excluded");
    bus.answer_dir(1, Ok(&["child.txt"]));
    rig.settle("child shown", |desk| desk.listings_consumed() == 2);
    rig.pump();
    rig.cmd('f', code::F);
    rig.type_text("child");
    find_count(&rig, "1 of 1");
    assert_eq!(bus.file_calls().len(), 0);
}

#[test]
fn find_keeps_stable_selection_when_a_listing_changes() {
    for names in [&["a.txt", "b.txt"][..], &["other.txt"], &["b.txt/"]] {
        let (mut rig, bus) = listed(&["b.txt"]);
        let serial = rig.desk().views().iter().next().unwrap().serial;
        rig.desk().activate_tab(0);
        rig.pump();
        rig.desk().show_view(serial);
        rig.nudge();
        rig.settle("refresh requested", |_| bus.dir_calls().len() == 2);
        rig.cmd('f', code::F);
        rig.type_text("b");
        find_count(&rig, "1 of 1");
        bus.answer_dir(1, Ok(names));
        rig.settle("new listing shown", |desk| desk.listings_consumed() == 2);
        rig.pump();
        rig.enter(false);
        assert_eq!(rig.desk().file_tabs().len(), 0);
        rig.enter(false);
        rig.pump();
        if names == ["a.txt", "b.txt"] {
            rig.settle("same selected file activated", |_| {
                !bus.file_calls().is_empty()
            });
            assert_eq!(bus.file_calls()[0].0, "b.txt");
        } else {
            assert!(
                bus.file_calls().is_empty(),
                "vanished cursor cannot target replacement"
            );
            assert_eq!(
                bus.dir_calls().len(),
                2,
                "replacement folder is not activated"
            );
        }
    }
}

#[test]
fn find_field_is_clipped_to_its_pane_and_does_not_take_other_pane_input() {
    let (mut rig, bus) = listed(&["a.txt", "b.txt"]);
    rig.cmd('f', code::F);
    rig.type_text("b");
    rig.pump();
    find_count(&rig, "1 of 1");
    let geometry = rig.script.handler().geometry();
    let field = geometry
        .iter()
        .find(|n| n.label() == "Find in files")
        .unwrap()
        .rect();
    let pane = tree_node(&rig, "b.txt").unwrap();
    assert!(field.w > 0.0 && field.x >= pane.x - 40.0 && field.x + field.w <= 1200.0);
    rig.cmd('e', code::E);
    rig.cmd('l', code::L);
    rig.type_text("unrelated /");
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "unrelated /"
    );
    find_count(&rig, "1 of 1");
    assert!(!rig.desk().feed().unwrap().searching());
    rig.cmd('e', code::E);
    rig.cmd('f', code::F);
    rig.type_text("a");
    find_count(&rig, "1 of 1");
    rig.enter(false);
    rig.pump();
    assert!(tree_node(&rig, "Find in files").is_none(), "find committed");
    rig.enter(false);
    rig.settle("find stayed in Files", |_| !bus.file_calls().is_empty());
    assert_eq!(bus.file_calls()[0].0, "a.txt");
}

#[test]
fn find_bar_keeps_early_matches_below_it_at_narrow_width() {
    let (mut rig, bus) = listed(&["a.txt"]);
    rig.resize(640.0, 420.0);
    rig.cmd('f', code::F);
    rig.type_text("a");
    rig.pump();
    find_count(&rig, "1 of 1");
    let field = tree_node(&rig, "Find in files").unwrap();
    let row = tree_node(&rig, "a.txt").unwrap();
    assert!(field.w > 0.0 && field.x >= 0.0 && field.x + field.w <= 640.0);
    assert!(
        row.y >= field.y + field.h,
        "early match is not under the bar"
    );
    rig.enter(false);
    assert_eq!(bus.file_calls().len(), 0);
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
    use ev_desk::keys::{Action, PaneAction};

    let (mut rig, bus) = rig();
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["a.txt"]));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    // switch tabs in the same pane so Files is no longer visible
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

#[test]
fn a_fresh_folder_opens_while_repeated_refreshes_coalesce() {
    for superseded in [
        Ok(&["obsolete.txt"][..]),
        Err("superseded transport timeout"),
    ] {
        let (mut rig, bus) = listed(&["fresh/", "good.txt"]);
        let first = rig.desk().listings_consumed();
        let serial = rig.desk().views().iter().next().unwrap().serial;
        let show_again = |rig: &mut Rig| {
            rig.desk().activate_tab(0);
            rig.pump();
            rig.desk().show_view(serial);
            rig.nudge();
        };
        show_again(&mut rig);
        rig.settle("background root reaches the transport", |_| {
            bus.dir_polled.lock().unwrap().len() == 2
        });
        for _ in 0..6 {
            show_again(&mut rig);
        }
        assert_eq!(bus.dir_calls(), ["", ""], "one outstanding root request");

        click(&mut rig, "fresh");
        rig.settle(
            "fresh directory reaches the transport while root is held",
            |_| {
                bus.dir_polled
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|(_, path)| path == "fresh")
            },
        );
        assert_eq!(bus.dir_calls(), ["", "", "fresh"]);
        bus.answer_dir(2, Ok(&["current.txt"]));
        rig.settle("fresh child rendered before releasing the root", |desk| {
            desk.listings_consumed() == first + 1
        });
        assert!(tree_node(&rig, "current.txt").is_some());

        bus.answer_dir(1, superseded);
        rig.settle("only one replacement root reaches the transport", |_| {
            bus.dir_polled.lock().unwrap().len() == 4
        });
        assert_eq!(bus.dir_calls(), ["", "", "fresh", ""]);
        assert!(tree_node(&rig, "good.txt").is_some());
        assert!(tree_node(&rig, "obsolete.txt").is_none());
        assert!(tree_node(&rig, "superseded transport timeout").is_none());
        bus.answer_dir(3, Ok(&["fresh/", "latest.txt"]));
        rig.settle("latest root rendered", |desk| {
            desk.listings_consumed() == first + 3
        });
        assert!(tree_node(&rig, "latest.txt").is_some());
        assert!(tree_node(&rig, "current.txt").is_some());
        assert_eq!(bus.dir_calls().len(), 4);
    }
}

#[test]
fn refresh_skips_collapsed_descendants_and_revalidates_on_reveal() {
    use ev_desk::keys::{Action, PaneAction};

    for count in [2, 80] {
        let (mut rig, bus) = listed(&["sibling/", "vendor/"]);
        rig.resize(900.0, 5200.0);
        let children: Vec<_> = (0..count).map(|i| format!("child{i:02}/")).collect();
        let names: Vec<_> = children.iter().map(String::as_str).collect();
        let mut load = |label: &str, entries: &[&str]| {
            let index = bus.dir_calls().len();
            let consumed = rig.desk().listings_consumed();
            click(&mut rig, label);
            rig.settle(&format!("{label} requested"), |_| {
                bus.dir_calls().len() > index
            });
            bus.answer_dir(index, Ok(entries));
            rig.settle("folder displayed", |desk| {
                desk.listings_consumed() > consumed
            });
        };
        load("sibling", &["old-sibling.txt"]);
        load("vendor", &names);
        for name in &names {
            load(name.trim_end_matches('/'), &["cached.txt"]);
        }
        click(&mut rig, "vendor");
        rig.pump();
        assert!(tree_node(&rig, "cached.txt").is_none());
        rig.desk().run(Action::Pane(PaneAction::Merge));
        rig.nudge();
        let serial = rig.desk().views().shown.unwrap();
        for from_turn in [true, false] {
            let selected = bus.dir_calls().len();
            let started = bus.dir_polled.lock().unwrap().len();
            let consumed = rig.desk().listings_consumed();
            if from_turn {
                bus.append(r#"{"seq":7,"time":"2026-10-18T11:00:00Z","type":"turn.start","turn_start":{"id":"refresh"}}"#);
                rig.settle("turn seen", |desk| {
                    desk.tabs().get(0).unwrap().data.facts().running
                });
                bus.append(r#"{"seq":8,"time":"2026-10-18T11:00:01Z","type":"turn.end","turn_end":{"id":"refresh","status":"done"}}"#);
            } else {
                rig.desk().activate_tab(0);
                rig.pump();
                rig.desk().show_view(serial);
                rig.nudge();
            }
            rig.settle("both visible reads started", |_| {
                bus.dir_polled.lock().unwrap().len() >= started + 2
            });
            assert_eq!(bus.dir_calls()[selected..], ["", "sibling"]);
            bus.answer_dir(selected + 1, Ok(&["updated-sibling.txt"]));
            rig.settle("sibling adopted before root is released", |desk| {
                desk.listings_consumed() == consumed + 1
            });
            assert!(tree_node(&rig, "updated-sibling.txt").is_some());
            assert_eq!(bus.dir_polled.lock().unwrap().len(), started + 2);
            bus.answer_dir(selected, Ok(&["sibling/", "vendor/"]));
            rig.settle("root adopted", |desk| {
                desk.listings_consumed() == consumed + 2
            });
        }

        let selected = bus.dir_calls().len();
        let started = bus.dir_polled.lock().unwrap().len();
        click(&mut rig, "vendor");
        rig.pump();
        assert!(tree_node(&rig, "cached.txt").is_some());
        let mut child = None;
        rig.settle("a child request reached transport", |_| {
            child = bus.dir_polled.lock().unwrap()[started..]
                .iter()
                .find_map(|(_, path)| path.starts_with("vendor/child").then(|| path.clone()));
            child.is_some()
        });
        let child = child.unwrap();
        let index = bus
            .dir_calls()
            .iter()
            .enumerate()
            .skip(selected)
            .find_map(|(index, path)| (*path == child).then_some(index))
            .unwrap();
        bus.answer_dir(index, Ok(&["updated-child.txt"]));
        rig.until_shown("updated-child.txt");
    }
}

#[test]
fn a_collapsed_folder_defers_a_joined_refresh_until_reveal() {
    for (cached, picker) in [(true, false), (false, false), (false, true)] {
        let (mut rig, bus) = listed(&["child/"]);

        let starts = |path: &str| {
            bus.dir_polled
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, at)| at == path)
                .count()
        };
        let serial = rig.desk().views().shown.unwrap();
        click(&mut rig, "child");
        rig.settle("first child GET starts", |_| starts("child") == 1);
        if cached {
            bus.answer_dir(1, Ok(&["cached.txt"]));
            rig.until_shown("cached.txt");
            rig.desk().show_view(serial);
            rig.settle("child refresh GET starts", |_| starts("child") == 2);
        }
        rig.desk().show_view(serial);
        rig.settle("root refresh GET starts", |_| starts("") == 2);
        click(&mut rig, "child");
        rig.pump();
        let before = starts("child");
        let index = bus
            .dir_calls()
            .iter()
            .rposition(|path| path == "child")
            .unwrap();
        let consumed = rig.desk().listings_consumed();
        bus.answer_dir(index, Ok(&["superseded.txt"]));
        rig.settle("hidden child reply consumed", |desk| {
            desk.listings_consumed() == consumed + 1
        });
        // The fixture records submission separately from polling the transport.
        // If broken code submitted a GET, wait for it to actually start.
        if bus
            .dir_calls()
            .iter()
            .filter(|path| *path == "child")
            .count()
            > before
        {
            rig.settle("unexpected hidden GET starts", |_| starts("child") > before);
        }
        assert_eq!(
            starts("child"),
            before,
            "hidden child GETs (cached={cached})"
        );

        if picker {
            rig.cmd('p', code::P);
        } else {
            click(&mut rig, "child");
        }
        rig.pump();
        assert_eq!(tree_node(&rig, "cached.txt").is_some(), cached);
        assert!(tree_node(&rig, "superseded.txt").is_none());
        rig.settle("visible tree or picker starts one child GET", |_| {
            starts("child") == before + 1
        });
        let index = bus
            .dir_calls()
            .iter()
            .rposition(|path| path == "child")
            .unwrap();
        bus.answer_dir(index, Ok(&["current.txt"]));
        if picker {
            rig.settle("picker discovers the child file", |desk| {
                desk.palette().is_some_and(|palette| palette.len() == 1)
            });
        } else {
            rig.until_shown("current.txt");
        }
        assert_eq!(starts("child"), before + 1);
    }
}

#[test]
fn a_refresh_before_the_replacement_starts_uses_its_first_listing() {
    refresh_across_retarget(false, true);
}

#[test]
fn a_refresh_after_the_replacement_starts_reads_it_once_more() {
    refresh_across_retarget(true, true);
}

#[test]
fn a_failed_replacement_does_not_consume_a_pending_refresh() {
    refresh_across_retarget(false, false);
}

fn refresh_across_retarget(refresh_after_start: bool, replacement_succeeds: bool) {
    use std::sync::Arc;

    use crate::fake_server::{FakeServer, machine};
    use ev_desk::{app::Setup, staged_feed::ID};
    use ev_live::{ClientConfig, ClientSource, Firehose, SessionKey, Source};

    let (local, local_addr) = FakeServer::start_loopback("alpha");
    let (old, old_addr) = FakeServer::start_loopback("beta");
    let (new, new_addr) = FakeServer::start_loopback("beta");
    let advertise = |address: std::net::SocketAddr| {
        let mut remote = machine("beta", false, None);
        remote["url"] = serde_json::json!(format!("http://{address}"));
        local.set_machines(vec![machine("alpha", true, None), remote]);
    };
    let dir = |name| {
        serde_json::json!({
            "path": "", "entries": [{"name": name, "directory": false}], "truncated": false
        })
    };
    old.set_dir(ID, "", dir("shown.txt"));
    if replacement_succeeds {
        new.set_dir(ID, "", dir("replacement.txt"));
    }
    advertise(old_addr);
    let mut config = ClientConfig::new("ev-desk-folder-route-test");
    config.local = ev_client::Endpoint::Tcp(local_addr.to_string());
    config.discover_interval = Duration::from_secs(60);
    let source = Arc::new(ClientSource::new(config));
    local
        .block_on(source.refresh_machine("beta".into()))
        .unwrap();
    let key = SessionKey::new("beta", ID);
    let mut setup = Setup::new(source.clone());
    setup.open = vec![key.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(common::calm())));
    rig.desk().open_files_view();
    rig.nudge();
    rig.settle("initial listing", |desk| desk.listings_consumed() == 1);
    assert!(tree_node(&rig, "shown.txt").is_some());
    let serial = rig.desk().views().shown.unwrap();
    let refresh = |rig: &mut Rig| {
        rig.desk().show_view(serial);
        rig.nudge();
    };

    old.set_dir(ID, "", dir("obsolete.txt"));
    let mut a = old.hold_next_dir(ID, "");
    refresh(&mut rig);
    rig.settle("A has started", |_| a.entered.try_recv().is_ok());
    refresh(&mut rig);
    let mut b = new.hold_next_dir(ID, "");
    advertise(new_addr);
    local
        .block_on(source.refresh_machine("beta".into()))
        .unwrap();
    rig.settle("B has started without releasing A", |_| {
        b.entered.try_recv().is_ok()
    });
    if refresh_after_start {
        refresh(&mut rig);
    }
    let expects_follow_up = refresh_after_start || !replacement_succeeds;
    let follow_up = expects_follow_up.then(|| {
        new.set_dir(ID, "", dir("follow-up.txt"));
        new.hold_next_dir(ID, "")
    });
    b.release.send(()).unwrap();
    rig.settle("first B reply consumed", |desk| {
        desk.listings_consumed() >= 2
    });
    if let Some(mut follow_up) = follow_up {
        rig.settle("one follow-up has started", |_| {
            follow_up.entered.try_recv().is_ok()
        });
        assert!(tree_node(&rig, "shown.txt").is_some());
        assert!(tree_node(&rig, "replacement.txt").is_none());
        follow_up.release.send(()).unwrap();
        rig.settle("follow-up reply consumed", |desk| {
            desk.listings_consumed() == 3
        });
        assert!(tree_node(&rig, "follow-up.txt").is_some());
    } else {
        assert!(
            tree_node(&rig, "replacement.txt").is_some(),
            "the first B reply should satisfy the refresh"
        );
        assert!(tree_node(&rig, "shown.txt").is_none());
    }
    assert!(tree_node(&rig, "obsolete.txt").is_none());
    let url = format!("/v1/sessions/{ID}/files");
    assert_eq!(old.seen_where("GET", &url).len(), 2);
    assert_eq!(
        new.seen_where("GET", &url).len(),
        1 + usize::from(expects_follow_up)
    );
    a.release.send(()).unwrap();
}

#[test]
fn revealing_a_child_joins_the_pickers_held_read_across_a_retarget() {
    use std::sync::Arc;

    use crate::fake_server::{FakeServer, machine};
    use ev_desk::{app::Setup, staged_feed::ID};
    use ev_live::{ClientConfig, ClientSource, Firehose, SessionKey, Source};

    let (local, local_addr) = FakeServer::start_loopback("alpha");
    let (a, a_addr) = FakeServer::start_loopback("beta");
    let (b, b_addr) = FakeServer::start_loopback("beta");
    let (c, c_addr) = FakeServer::start_loopback("beta");
    let mut config = ClientConfig::new("ev-desk-picker-route-test");
    config.local = ev_client::Endpoint::Tcp(local_addr.to_string());
    config.discover_interval = Duration::from_secs(60);
    let source = Arc::new(ClientSource::new(config));
    let retarget = |address: std::net::SocketAddr| {
        let mut remote = machine("beta", false, None);
        remote["url"] = serde_json::json!(format!("http://{address}"));
        local.set_machines(vec![machine("alpha", true, None), remote]);
        local
            .block_on(source.refresh_machine("beta".into()))
            .unwrap();
    };
    let listing = |path, name, directory| {
        serde_json::json!({
            "path": path, "entries": [{"name": name, "directory": directory}], "truncated": false
        })
    };
    a.set_dir(ID, "", listing("", "child", true));
    a.set_dir(ID, "child", listing("child", "obsolete-a.txt", false));
    b.set_dir(ID, "child", listing("child", "obsolete-b.txt", false));
    c.set_dir(ID, "child", listing("child", "current.txt", false));
    retarget(a_addr);
    let mut setup = Setup::new(source.clone());
    setup.open = vec![SessionKey::new("beta", ID)];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(common::calm())));
    rig.desk().open_files_view();
    rig.nudge();
    rig.until_shown("child");

    let mut held_a = a.hold_next_dir(ID, "child");
    click(&mut rig, "child");
    rig.settle("Files starts A's child GET", |_| {
        held_a.entered.try_recv().is_ok()
    });
    let serial = rig.desk().views().shown.unwrap();
    rig.desk().show_view(serial);
    click(&mut rig, "child");
    rig.pump();
    held_a.release.send(()).unwrap();
    rig.settle("collapsed child's superseded reply is consumed", |desk| {
        desk.listings_consumed() == 3
    });

    let mut held_picker = a.hold_next_dir(ID, "child");
    rig.desk().toggle_palette(ev_desk::palette::Scope::Files);
    assert!(rig.desk().palette().is_some());
    rig.nudge();
    rig.settle("picker starts a child GET", |_| {
        held_picker.entered.try_recv().is_ok()
    });
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.pump();
    assert!(rig.desk().palette().is_none());
    click(&mut rig, "child");
    rig.until_shown("Loading...");
    rig.nudge();

    // The transport carries the same ticket across one route change.
    // Lose that replacement too, so Files must take over the retry.
    let mut held_b = b.hold_next_dir(ID, "child");
    retarget(b_addr);
    rig.settle("transport replays the held picker GET on B", |_| {
        held_b.entered.try_recv().is_ok()
    });
    let mut held_c = c.hold_next_dir(ID, "child");
    retarget(c_addr);
    rig.settle("Files replaces the obsolete picker GET", |_| {
        held_c.entered.try_recv().is_ok()
    });
    held_c.release.send(()).unwrap();
    rig.until_shown("current.txt");
    held_picker.release.send(()).unwrap();
    held_b.release.send(()).unwrap();
    rig.pump();
    assert!(tree_node(&rig, "obsolete-a.txt").is_none());
    assert!(tree_node(&rig, "obsolete-b.txt").is_none());
}

#[test]
fn a_second_retarget_keeps_the_shown_rows_until_the_current_read_finishes() {
    second_retarget(false);
}

#[test]
fn a_second_retarget_does_not_restart_a_hidden_files_view() {
    second_retarget(true);
}

fn second_retarget(hidden: bool) {
    use std::sync::Arc;

    use crate::fake_server::{FakeServer, machine};
    use ev_desk::{app::Setup, staged_feed::ID};
    use ev_live::{ClientConfig, ClientSource, Firehose, SessionKey, Source};

    let (local, local_addr) = FakeServer::start_loopback("alpha");
    let (a, a_addr) = FakeServer::start_loopback("beta");
    let (b, b_addr) = FakeServer::start_loopback("beta");
    let (c, c_addr) = FakeServer::start_loopback("beta");
    let mut config = ClientConfig::new("ev-desk-folder-route-test");
    config.local = ev_client::Endpoint::Tcp(local_addr.to_string());
    config.discover_interval = Duration::from_secs(60);
    let source = Arc::new(ClientSource::new(config));
    let retarget = |address: std::net::SocketAddr| {
        let mut remote = machine("beta", false, None);
        remote["url"] = serde_json::json!(format!("http://{address}"));
        local.set_machines(vec![machine("alpha", true, None), remote]);
        local
            .block_on(source.refresh_machine("beta".into()))
            .unwrap();
    };
    let dir = |name| {
        serde_json::json!({
            "path": "", "entries": [{"name": name, "directory": false}], "truncated": false
        })
    };
    a.set_dir(ID, "", dir("shown.txt"));
    b.set_dir(ID, "", dir("obsolete-b.txt"));
    c.set_dir(ID, "", dir("current.txt"));
    retarget(a_addr);
    let mut setup = Setup::new(source.clone());
    setup.open = vec![SessionKey::new("beta", ID)];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(common::calm())));
    rig.desk().open_files_view();
    rig.nudge();
    rig.settle("initial listing", |desk| desk.listings_consumed() == 1);
    assert!(tree_node(&rig, "shown.txt").is_some());

    a.set_dir(ID, "", dir("obsolete-a.txt"));
    let mut held_a = a.hold_next_dir(ID, "");
    let serial = rig.desk().views().shown.unwrap();
    rig.desk().show_view(serial);
    rig.nudge();
    rig.settle("A has started", |_| held_a.entered.try_recv().is_ok());
    let mut held_b = b.hold_next_dir(ID, "");
    retarget(b_addr);
    rig.settle("B has started", |_| held_b.entered.try_recv().is_ok());
    if hidden {
        use ev_desk::keys::{Action, PaneAction};

        rig.desk().run(Action::Pane(PaneAction::Merge));
        rig.desk().activate_tab(0);
        rig.nudge();
        assert!(tree_node(&rig, "shown.txt").is_none());
    }
    let mut held_c = c.hold_next_dir(ID, "");
    retarget(c_addr);
    rig.settle("B's route loss consumed", |desk| {
        desk.listings_consumed() == 2
    });
    let url = format!("/v1/sessions/{ID}/files");
    if hidden {
        // C records actual HTTP starts on its own runtime.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(c.seen_where("GET", &url).len(), 0, "GET while hidden");
        rig.desk().show_view(serial);
        rig.nudge();
    }
    assert!(tree_node(&rig, "shown.txt").is_some());
    rig.settle("C starts before A and B are released", |_| {
        held_c.entered.try_recv().is_ok()
    });
    held_c.release.send(()).unwrap();
    rig.settle("C adopted", |desk| desk.listings_consumed() == 3);
    assert!(tree_node(&rig, "current.txt").is_some());
    held_a.release.send(()).unwrap();
    held_b.release.send(()).unwrap();
    rig.pump();
    assert!(tree_node(&rig, "obsolete-a.txt").is_none());
    assert!(tree_node(&rig, "obsolete-b.txt").is_none());
    assert_eq!(c.seen_where("GET", &url).len(), 1);
}

#[test]
fn opening_files_through_b_uses_b_even_with_a_listing_out() {
    let (mut rig, bus) = listed(&["notes.txt"]);
    let a = rig.desk().active_key().unwrap().clone();
    let tree_a = rig.desk().views().shown.unwrap();
    rig.desk().show_view(tree_a);
    rig.settle("A's refresh is held", |_| {
        bus.dir_polled.lock().unwrap().len() == 2
    });
    let b = ev_live::SessionKey::new(&a.machine, "second");
    rig.desk().open_session(&b);
    rig.settle("B's workspace is known", |desk| {
        desk.tabs()
            .iter()
            .any(|tab| tab.key == b && &*tab.data.facts().facts.cwd == "/w")
    });
    rig.desk().open_files_view();
    rig.settle("B's listing is requested", |_| {
        bus.dir_polled.lock().unwrap().len() == 3
    });
    assert_eq!(bus.dir_polled.lock().unwrap().last().unwrap().0, b);
    bus.answer_dir(2, Ok(&["new.txt"]));
    bus.answer_dir(1, Ok(&["old.txt"]));
    rig.settle("both listings settle", |desk| desk.listings_consumed() == 3);
    rig.pump();
    assert!(tree_node(&rig, "new.txt").is_some());
    assert!(tree_node(&rig, "old.txt").is_none());
}

#[test]
fn the_same_folder_path_on_another_machine_does_not_join_a_held_refresh() {
    let (mut rig, bus) = listed(&["alpha.txt"]);
    let alpha = rig.desk().active_key().unwrap().clone();
    let alpha_tree = rig.desk().views().shown.unwrap();
    rig.desk().activate_tab(0);
    rig.pump();
    rig.desk().show_view(alpha_tree);
    rig.nudge();
    rig.settle("alpha has a held root refresh", |_| {
        bus.dir_polled.lock().unwrap().len() == 2
    });
    // Keep the same session ID, root path and relative request; only the machine differs.
    let beta = ev_live::SessionKey::new("beta", &alpha.id);
    rig.desk().open_session(&beta);
    rig.nudge();
    assert_eq!(rig.desk().active_key(), Some(&beta));
    rig.desk().open_files_view();
    rig.nudge();
    rig.settle("beta independently reaches its transport", |_| {
        bus.dir_polled
            .lock()
            .unwrap()
            .iter()
            .any(|(session, path)| session == &beta && path.is_empty())
    });
    assert_eq!(bus.dir_calls(), ["", "", ""]);
    assert_ne!(rig.desk().views().shown, Some(alpha_tree));
    bus.answer_dir(2, Ok(&["beta.txt"]));
    rig.settle("beta accepted while alpha remains held", |desk| {
        desk.listings_consumed() == 2
    });
    assert!(tree_node(&rig, "beta.txt").is_some());
    assert!(tree_node(&rig, "alpha.txt").is_none());
}

#[test]
fn a_long_tree_declares_only_the_rows_near_the_screen() {
    let names: Vec<_> = (0..2000).map(|n| format!("file-{n:04}.txt")).collect();
    let borrowed: Vec<_> = names.iter().map(String::as_str).collect();
    let (mut rig, _bus) = listed(&borrowed);
    let declared = |rig: &Rig| {
        let geometry = rig.script.handler().geometry();
        let rows = geometry
            .iter()
            .filter(|n| n.role() == ev_ui::Role::Button && n.label().starts_with("file-"));
        rows.count()
    };
    assert!(declared(&rig) < 100, "{} rows declared", declared(&rig));
    // the first frame of a higher window has the rows to fill it
    let filled = |rig: &Rig| {
        let geometry = rig.script.handler().geometry();
        let rows = geometry
            .iter()
            .filter(|n| n.role() == ev_ui::Role::Button && n.label().starts_with("file-"));
        rows.map(|n| n.rect().y + n.rect().h).fold(0.0, f32::max)
    };
    rig.send(Event::Resized {
        size: (common::WIDTH, 1600.0),
        scale: 2.0,
    });
    rig.pump();
    assert!(filled(&rig) >= 1600.0, "rows end at {}", filled(&rig));
    // the list is still as long as all of its rows
    rig.key(Key::End, Modifiers::NONE, code::END);
    assert!(tree_node(&rig, &names[1999]).is_some());
    assert!(declared(&rig) < 100, "{} rows declared", declared(&rig));
}
