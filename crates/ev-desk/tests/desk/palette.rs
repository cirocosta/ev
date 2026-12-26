//! The command palette through the window (`docs/desk.md`,
//! "Palette"): how it opens, what it lists, what Enter does for each
//! kind, and where the keyboard goes back to.

use crate::common;

use common::{Rig, calm};
use ev_desk::palette::{Palette, Scope, Target};
use ev_desk::{chrome::popup::Popup, theme::role};
use ev_draw::{color::Paint, geom::Rect};
use ev_host::{Appearance, Button, Event, Key, Modifiers, Pointer, PointerKind, code};

fn open(rig: &mut Rig) {
    rig.cmd('k', code::K);
    assert!(rig.desk().palette().is_some(), "Cmd-K opens the palette");
}

fn palette(rig: &mut Rig) -> &Palette {
    rig.desk().palette().expect("the palette is open")
}

fn labels(rig: &mut Rig) -> Vec<String> {
    let p = palette(rig);
    (0..p.len())
        .filter_map(|at| p.row(at))
        .map(|item| item.label.clone())
        .collect()
}

fn press(rig: &mut Rig, key: Key) {
    rig.key(key, Modifiers::NONE, 0);
}

#[test]
fn cmd_k_opens_in_all_and_the_same_key_or_escape_closes_it_with_the_keyboard_back_in_the_box() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    rig.cmd('l', code::L);
    rig.type_text("draft ");
    open(&mut rig);
    assert_eq!(palette(&mut rig).scope(), Scope::All);
    // the query takes the typing, not the box below
    rig.type_text("close");
    assert_eq!(palette(&mut rig).query.text(), "close");
    assert_eq!(rig.composer_text(), "draft ");
    rig.cmd('k', code::K);
    assert!(rig.desk().palette().is_none(), "the same key closes it");
    rig.type_text("more");
    assert_eq!(rig.composer_text(), "draft more", "focus came back");
    open(&mut rig);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.desk().palette().is_none(), "Escape closes it");
    rig.type_text("!");
    assert_eq!(rig.composer_text(), "draft more!");
}

#[test]
fn a_regular_session_is_not_offered_assistant_details() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    rig.type_text("assistant details");
    rig.nudge();
    assert!(!labels(&mut rig).iter().any(|l| l == "Assistant details"));
}

#[test]
fn escape_from_the_palette_returns_focus_to_its_chrome_invoker() {
    struct FocusHome(Option<ev_ui::Id>);

    impl ev_desk::meter::Script for FocusHome {
        fn frame(
            &mut self,
            _: &mut ev_desk::app::Desk,
            ui: &mut ev_ui::Ui,
            _: Option<&ev_desk::meter::FrameSample>,
        ) {
            if let Some(home) = self.0.take() {
                assert!(ui.focus_node(home));
            }
        }
    }

    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    let home = rig
        .script
        .handler()
        .geometry()
        .iter()
        .find(|node| node.label() == "New session" && node.role() == ev_ui::Role::Button)
        .expect("New session")
        .id();
    rig.desk().set_script(Box::new(FocusHome(Some(home))));
    rig.nudge();

    open(&mut rig);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.desk().palette().is_none());
    assert_eq!(rig.desk().start_page(), None);
    rig.enter(false);
    assert_eq!(rig.desk().start_page(), Some("home"));
}

#[test]
fn palette_falls_back_when_its_invoker_loses_focusability_on_close() {
    struct Invoker(bool);

    impl ev_desk::meter::Script for Invoker {
        fn frame(
            &mut self,
            desk: &mut ev_desk::app::Desk,
            ui: &mut ev_ui::Ui,
            _: Option<&ev_desk::meter::FrameSample>,
        ) {
            let id = ev_ui::Id::new("test-palette-invoker");
            let style =
                ev_ui::Style::row().size(ev_ui::Sizing::Fixed(40.0), ev_ui::Sizing::Fixed(24.0));
            if self.0 && desk.palette().is_none() {
                ui.container(id, &style, |_| {});
            } else {
                ui.clickable(id, ev_ui::Role::Button, "Invoker", &style, |_, _| {});
                if desk.palette().is_some() {
                    self.0 = true;
                } else {
                    ui.focus(id);
                }
            }
        }
    }

    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    rig.desk().set_script(Box::new(Invoker(false)));
    rig.nudge();
    open(&mut rig);
    press(&mut rig, Key::Escape);
    assert!(rig.desk().palette().is_none());
    rig.type_text("fallback");
    assert_eq!(rig.composer_text(), "fallback");
}

#[test]
fn the_palette_is_modal_and_a_click_outside_closes_it() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    // the scrim covers the sidebar too: a click on "New session" closes
    // the palette and does not run it
    let before = rig.desk().start_page();
    rig.click_label("New session");
    assert_eq!(rig.desk().start_page(), before, "input below is blocked");
    assert!(rig.desk().palette().is_none(), "the click closed it");
    // and a click on the window outside the panel closes it
    open(&mut rig);
    rig.click(600.0, 700.0);
    assert!(rig.desk().palette().is_none());
}

#[test]
#[allow(clippy::float_cmp)] // match the exact palette shadow, not a nearby blur
fn hovering_and_pressing_palette_chrome_do_not_paint_wrapper_overlays() {
    let mut tinted = Vec::new();
    for appearance in [Appearance::Light, Appearance::Dark] {
        for (key, code, scope) in [('p', code::P, Scope::Files), ('k', code::K, Scope::All)] {
            let mut rig = Rig::new_paused(calm(), 1);
            rig.script.set_appearance(appearance);
            rig.ready();
            assert_eq!(rig.desk().dark(), appearance == Appearance::Dark);
            rig.cmd(key, code);
            assert_eq!(palette(&mut rig).scope(), scope);

            let (x, y, w, h) = rig.rect_of("Palette").expect("palette panel bounds");
            let panel = Rect::new(x, y, w, h);
            let (sx, sy, sw, sh) = rig.rect_of("Close palette").expect("scrim bounds");
            let scrim = Rect::new(sx, sy, sw, sh);
            let shadow = Popup::PALETTE.shadow;
            let shadow_rect = Rect::new(x, y + shadow.y, w, h);
            let theme = rig.desk().theme();

            // the narrow padding at the left edge is panel chrome, not a child control
            for (name, at) in [("panel", (x + 0.5, y + h / 2.0)), ("scrim", (600.0, 700.0))] {
                for kind in [PointerKind::Moved, PointerKind::Down, PointerKind::Up] {
                    let mut event = Pointer::new(kind, at);
                    if kind != PointerKind::Moved {
                        event = event.with_button(Button::Left).with_clicks(1);
                    }
                    rig.send(Event::Pointer(event));
                    rig.pump();
                    if kind == PointerKind::Up {
                        assert_eq!(
                            rig.desk().palette().is_some(),
                            name == "panel",
                            "{name} click"
                        );
                        continue;
                    }

                    let renderer = &rig.script.handler().presenter().0;
                    assert!(
                        renderer.resolved().any(|(i, _)| {
                            i.rect() == panel && i.fill_paint() == Paint::indexed(role::BG_RAISED)
                        }),
                        "panel fill"
                    );
                    assert!(
                        renderer.resolved().any(|(i, _)| {
                            i.rect() == shadow_rect
                                && i.blur() == shadow.blur
                                && i.fill_paint() == shadow.paint
                        }),
                        "panel shadow"
                    );
                    if renderer.resolved().any(|(i, _)| {
                        (i.rect() == panel || i.rect() == scrim)
                            && (i.fill_paint() == theme.hover || i.fill_paint() == theme.press)
                    }) {
                        tinted.push((appearance, scope, name, kind));
                    }
                }
            }
        }
    }
    assert!(tinted.is_empty(), "palette wrapper overlays: {tinted:?}");
}

#[test]
fn the_scrim_covers_the_whole_window() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    let (w, h) = Rig::window_size();
    assert_eq!(rig.rect_of("Close palette"), Some((0.0, 0.0, w, h)));
}

#[test]
fn an_empty_query_suggests_and_typing_filters_and_ranks_an_exact_name_first() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    let suggestions = labels(&mut rig);
    assert!(suggestions.len() > 3, "suggestions show: {suggestions:?}");
    // the open session is not suggested, and appears once you type
    let open_title = rig
        .desk()
        .tabs()
        .active_tab()
        .map(|tab| tab.data.label().to_owned())
        .expect("a tab");
    assert!(!suggestions.contains(&open_title));
    rig.type_text("open changes");
    assert_eq!(labels(&mut rig)[0], "Open Changes");
    // an action's second column is its key now
    let shown = if cfg!(target_os = "macos") {
        "⇧⌘C"
    } else {
        "Cmd-Shift-C"
    };
    assert_eq!(palette(&mut rig).row(0).expect("a row").detail, shown);
    // the words still find the key, whatever it looks like
    rig.cmd('a', code::A);
    rig.type_text("cmd-shift-c");
    assert_eq!(labels(&mut rig)[0], "Open Changes");
    // an exact name beats a name that merely contains it
    rig.cmd('a', code::A);
    rig.type_text("quit");
    assert_eq!(labels(&mut rig)[0], "Quit");
}

#[test]
fn scopes_change_by_prefix_by_ctrl_digit_and_by_click() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    rig.type_text("action: tab");
    assert_eq!(palette(&mut rig).scope(), Scope::Actions);
    let found = labels(&mut rig);
    assert!(found.contains(&"Close Tab".to_owned()), "{found:?}");
    assert!(!found.contains(&"Quit".to_owned()), "{found:?}");
    assert!(
        !found.contains(&"Open Palette".to_owned()),
        "Open Palette is not an action of the list"
    );
    rig.cmd('a', code::A);
    rig.type_text("x");
    for (digit, scope) in [
        (2, Scope::Sessions),
        (3, Scope::Commands),
        (4, Scope::Actions),
        (5, Scope::Machines),
        (6, Scope::Files),
        (1, Scope::All),
    ] {
        let (c, hw) = common::digit(digit);
        rig.key(Key::char(c), Modifiers::CTRL, hw);
        assert_eq!(palette(&mut rig).scope(), scope, "Ctrl-{digit}");
        assert_eq!(palette(&mut rig).query.text(), "x", "the query stays");
    }
    rig.click_label("Machines");
    assert_eq!(palette(&mut rig).scope(), Scope::Machines);
    rig.click_label("Actions");
    assert_eq!(palette(&mut rig).scope(), Scope::Actions);
}

#[test]
fn up_and_down_wrap_and_enter_or_tab_runs_an_action() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    rig.type_text("action: ");
    let count = palette(&mut rig).len();
    assert_eq!(palette(&mut rig).selected(), Some(0));
    press(&mut rig, Key::Up);
    assert_eq!(palette(&mut rig).selected(), Some(count - 1), "Up wraps");
    press(&mut rig, Key::Down);
    assert_eq!(palette(&mut rig).selected(), Some(0), "Down wraps");
    // Enter runs the action: Toggle Sidebar
    rig.cmd('a', code::A);
    rig.type_text("action: toggle sidebar");
    assert!(rig.desk().sidebar_open());
    press(&mut rig, Key::Enter);
    assert!(rig.desk().palette().is_none());
    assert!(!rig.desk().sidebar_open(), "the action ran");
    // Tab runs the selected row too
    open(&mut rig);
    rig.type_text("action: toggle sidebar");
    press(&mut rig, Key::Tab);
    assert!(rig.desk().sidebar_open());
    assert!(rig.desk().palette().is_none());
}

#[test]
fn enter_on_a_session_opens_it_and_on_a_command_writes_it_into_the_box() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    let other = common::key_of(&rig, 7);
    open(&mut rig);
    rig.type_text(&other.id[..12]);
    // a pasted ID prefix finds the session
    let first = palette(&mut rig).row(0).expect("a row").target.clone();
    assert_eq!(first, Target::Session(other.clone()));
    press(&mut rig, Key::Enter);
    assert_eq!(rig.desk().active_key(), Some(&other));
    // Commands: the command goes into the box and does not run
    open(&mut rig);
    rig.type_text("command: model");
    assert_eq!(labels(&mut rig)[0], "/model");
    press(&mut rig, Key::Enter);
    assert_eq!(rig.composer_text(), "/model ");
    assert!(rig.desk().palette().is_none());
}

#[test]
fn a_machine_row_opens_the_named_page_and_preserves_the_workbench() {
    for follows in [0, 1] {
        let mut rig = Rig::new(calm(), follows);
        rig.ready();
        let original = rig.desk().active_key().cloned();
        let machine = if original.as_ref().is_some_and(|key| &*key.machine == "beta") {
            "alpha"
        } else {
            "beta"
        };
        rig.resize(640.0, 600.0);
        rig.desk().set_sidebar_open(false);
        rig.nudge();

        open(&mut rig);
        rig.type_text(&format!("machine: {machine}"));
        rig.settle("the named machine is ranked", |desk| {
            desk.palette()
                .and_then(|palette| palette.row(0))
                .is_some_and(|item| item.label == machine)
        });
        press(&mut rig, Key::Enter);
        assert!(rig.desk().palette().is_none());
        assert_eq!(rig.desk().machine_page(), Some(machine));
        assert!(!rig.desk().sidebar_open());
        rig.click_label("Back to app");
        assert_eq!(rig.desk().machine_page(), None);
        assert_eq!(rig.desk().active_key(), original.as_ref());
    }
}

#[test]
fn quit_runs_from_the_palette() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    rig.type_text("action: quit");
    press(&mut rig, Key::Enter);
    assert!(rig.desk().quit_requested());
}

#[test]
fn cmd_p_lists_the_workspace_files_asked_for_folder_by_folder_and_opens_one() {
    let (mut rig, bus) = Rig::with_bus(&common::journal(&[("hi", "hello")]));
    rig.cmd('p', code::P);
    assert_eq!(palette(&mut rig).scope(), Scope::Files);
    rig.settle("the root is asked for", |_| bus.dir_calls() == [""]);
    bus.answer_dir(0, Ok(&["src/", "README.md"]));
    // the folder found in the listing is asked for too
    rig.settle("src is asked for", |_| bus.dir_calls() == ["", "src"]);
    bus.answer_dir(1, Ok(&["main.rs", "lib.rs"]));
    rig.settle("the files are listed", |desk| {
        desk.palette().is_some_and(|p| p.len() == 3)
    });
    rig.type_text("main");
    assert_eq!(labels(&mut rig), ["main.rs"]);
    press(&mut rig, Key::Enter);
    // the palette's file row opens the file in a tab, as the tree does
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    assert_eq!(bus.file_calls()[0].0, "src/main.rs");
    assert_eq!(rig.desk().file_tabs().len(), 1);
    assert!(rig.desk().file_tabs().shown.is_some());
    assert_eq!(rig.desk().notice(), None);
}

#[test]
fn cmd_p_bounds_held_requests_and_finds_all_300_folders() {
    let (mut rig, bus) = Rig::with_bus(&common::journal(&[("hi", "hello")]));
    rig.cmd('p', code::P);
    rig.settle("root requested", |_| bus.dir_calls() == [""]);
    let dirs: Vec<_> = (0..300).map(|i| format!("dir-{i:03}/")).collect();
    let names: Vec<_> = dirs.iter().map(String::as_str).collect();
    bus.answer_dir(0, Ok(&names));
    rig.settle("first child admitted", |_| {
        bus.dir_polled.lock().unwrap().len() >= 2
    });
    assert!(
        bus.dir_calls().len() <= 5,
        "the rest must stay out of the Hub"
    );
    for i in 1..=dirs.len() {
        rig.settle("next child admitted", |_| {
            bus.dir_polled.lock().unwrap().len() > i
        });
        let path = &bus.dir_calls()[i];
        bus.answer_dir(i, Ok(&[&format!("{path}.rs")]));
    }
    rig.settle("all 300 names searchable", |desk| {
        desk.palette_mut().is_some_and(|p| {
            p.settle();
            p.len() == 300
        })
    });
}

#[test]
fn cmd_p_marks_a_capped_crawl_partial_and_can_continue_on_reopen() {
    let (mut rig, bus) = Rig::with_bus(&common::journal(&[("hi", "hello")]));
    rig.cmd('p', code::P);
    rig.settle("root requested", |_| bus.dir_calls() == [""]);
    let dirs: Vec<_> = (0..401).map(|i| format!("dir-{i:03}/")).collect();
    bus.answer_dir(0, Ok(&dirs.iter().map(String::as_str).collect::<Vec<_>>()));
    for i in 1..400 {
        rig.settle("next directory requested", |_| bus.dir_calls().len() > i);
        bus.answer_dir(i, Ok(&[]));
    }
    rig.settle("last budgeted listing consumed", |desk| {
        desk.listings_consumed() == 400
    });
    assert_eq!(bus.dir_calls().len(), 400);
    assert!(palette(&mut rig).note().to_lowercase().contains("partial"));
    press(&mut rig, Key::Escape);
    rig.cmd('p', code::P);
    rig.settle("remaining directories requested on reopen", |_| {
        bus.dir_calls().len() == 402
    });
    assert_eq!(&bus.dir_calls()[400..], ["dir-399", "dir-400"]);
}

#[test]
fn cmd_p_recovers_from_a_full_background_queue() {
    use ev_live::hub::{FILE_REQUESTS, FILE_WAITING};

    let (mut rig, bus) = Rig::with_bus(&common::journal(&[("hi", "hello")]));
    rig.desk().open_files_view();
    rig.settle("root held", |_| bus.dir_calls() == [""]);
    let names: Vec<_> = (0..10_000).map(|i| format!("file-{i:05}.rs")).collect();
    let mut entries: Vec<_> = names.iter().map(String::as_str).collect();
    entries.extend(["src/", "README"]);
    bus.answer_dir(0, Ok(&entries));
    rig.settle("root cached", |desk| desk.listings_consumed() == 1);
    let key = rig.desk().active_key().unwrap().clone();
    for i in 0..FILE_REQUESTS + FILE_WAITING {
        rig.desk()
            .hub()
            .list_dir(&key, &format!("held-{i}"), |_| {});
    }
    rig.cmd('p', code::P);
    rig.settle("child refused by the Hub", |desk| {
        desk.listings_consumed() == 2
    });
    assert!(
        bus.dir_polled
            .lock()
            .unwrap()
            .iter()
            .all(|(_, p)| p != "src")
    );
    // A file open can still use the interactive reserve.
    let (opened, reply) = std::sync::mpsc::channel();
    rig.desk().hub().read_file(&key, "README", move |result| {
        opened.send(result).unwrap();
    });
    rig.settle("foreground open reached the source", |_| {
        bus.file_calls().len() == 1
    });
    bus.answer_read(0, Ok(("read me", "v1")));
    assert!(
        reply
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap()
            .is_ok()
    );

    // Free one background credit; no Desk listing reply will signal the retry.
    let polled = bus.dir_polled.lock().unwrap()[1].1.clone();
    let held = bus.dir_calls().iter().position(|p| p == &polled).unwrap();
    bus.answer_dir(held, Ok(&[]));
    rig.settle("a queued background read takes the freed slot", |_| {
        bus.dir_polled.lock().unwrap().len() >= FILE_REQUESTS
    });
    let projections = rig.desk().picker_projection_count();
    rig.script.advance(std::time::Duration::from_secs(1));
    rig.settle("the refused directory was reissued", |_| {
        bus.dir_calls()
            .iter()
            .filter(|p| p.as_str() == "src")
            .count()
            == 2
    });
    assert_eq!(rig.desk().picker_projection_count(), projections);
    // Complete held reads until that retry gets its turn.
    let retry = bus.dir_calls().len() - 1;
    for i in 1..retry {
        if i != held && bus.dir_calls()[i] != "src" {
            bus.answer_dir(i, Ok(&[]));
        }
    }
    rig.settle("retry actually admitted", |_| {
        bus.dir_polled
            .lock()
            .unwrap()
            .iter()
            .any(|(_, p)| p == "src")
    });
    bus.answer_dir(retry, Ok(&["main.rs"]));
    rig.settle("retried name is searchable", |desk| {
        desk.palette_mut().is_some_and(|p| {
            p.settle();
            (0..p.len()).any(|i| p.row(i).is_some_and(|item| item.label == "main.rs"))
        })
    });
}

#[test]
fn cmd_p_recovers_from_a_files_owned_queue_refusal() {
    let (mut rig, bus) = Rig::with_bus(&common::journal(&[("hi", "hello")]));
    rig.desk().open_files_view();
    rig.settle("Files root held", |_| bus.dir_calls() == [""]);
    bus.answer_dir(0, Err("too many file requests"));
    rig.settle("Files root refused", |desk| desk.listings_consumed() == 1);
    rig.cmd('p', code::P);
    rig.settle("picker re-asks the refused root", |_| {
        bus.dir_calls() == ["", ""]
    });
    bus.answer_dir(1, Ok(&["main.rs"]));
    rig.settle("retried root accepted", |desk| {
        desk.listings_consumed() == 2
    });
    assert_eq!(labels(&mut rig), ["main.rs"]);
}

#[test]
fn cmd_p_stops_issuing_requests_after_close() {
    let (mut rig, bus) = Rig::with_bus(&common::journal(&[("hi", "hello")]));
    rig.cmd('p', code::P);
    rig.settle("root requested", |_| bus.dir_calls() == [""]);
    bus.answer_dir(0, Ok(&["src/"]));
    rig.settle("src held", |_| bus.dir_calls() == ["", "src"]);
    bus.answer_dir(1, Ok(&["deeper/"]));
    rig.send(Event::Key(ev_host::KeyEvent::new(
        ev_host::KeyState::Down,
        Key::Escape,
    )));
    // Unlike settle(), let the runtime publish the reply without drawing.
    std::thread::sleep(std::time::Duration::from_millis(50));
    rig.settle("held reply consumed", |desk| desk.listings_consumed() == 2);
    assert_eq!(bus.dir_calls(), ["", "src"]);
    rig.cmd('p', code::P);
    rig.settle("new palette continues from cache", |_| {
        bus.dir_calls() == ["", "src", "src/deeper"]
    });
}

#[test]
fn cmd_p_defers_badges_until_files_exposes_the_cached_listing() {
    let (mut rig, bus) = Rig::with_bus(&common::journal(&[("hi", "hello")]));
    rig.cmd('p', code::P);
    rig.settle("root requested", |_| bus.dir_calls() == [""]);
    bus.answer_listing(0, Ok(&["README"]), false, true);
    rig.settle("name indexed", |desk| desk.listings_consumed() == 1);
    assert!(bus.status_paths.lock().unwrap().is_empty());
    press(&mut rig, Key::Escape);
    rig.desk().open_files_view();
    rig.settle("Files receives badges for the cached listing", |desk| {
        desk.statuses_consumed() == 1
    });
    assert_eq!(bus.dir_calls(), [""]);
    refresh_files_root(&mut rig);
    rig.settle("explicit refresh requested", |_| {
        bus.dir_calls() == ["", ""]
    });
    bus.answer_listing(1, Ok(&["README"]), false, true);
    rig.settle("refresh asks for fresh badges", |desk| {
        desk.statuses_consumed() == 2
    });
    assert_eq!(*bus.status_paths.lock().unwrap(), ["", ""]);
}

#[test]
fn cmd_p_replaces_a_file_renamed_during_refresh() {
    let (mut rig, bus) = Rig::with_bus(&common::journal(&[("hi", "hello")]));
    rig.desk().show_files(&[]);
    rig.settle("root requested", |_| bus.dir_calls() == [""]);
    bus.answer_dir(0, Ok(&["old.rs"]));
    rig.settle("root accepted", |desk| desk.listings_consumed() == 1);
    refresh_files_root(&mut rig);
    rig.settle("refresh held", |_| bus.dir_calls() == ["", ""]);
    rig.cmd('p', code::P);
    assert_eq!(labels(&mut rig), ["old.rs"]);
    bus.answer_dir(1, Ok(&["new.rs"]));
    rig.settle("rename accepted", |desk| desk.listings_consumed() == 2);
    rig.type_text("old.rs");
    assert_eq!(labels(&mut rig), Vec::<String>::new());
    rig.cmd('a', code::A);
    rig.type_text("new.rs");
    assert_eq!(labels(&mut rig), ["new.rs"]);
    press(&mut rig, Key::Enter);
    rig.settle("renamed file requested", |_| bus.file_calls().len() == 1);
    assert_eq!(bus.file_calls()[0].0, "new.rs");
}

#[test]
fn cmd_p_does_not_open_a_stale_file_when_switching_back_to_files() {
    let (mut rig, bus) = Rig::with_bus(&common::journal(&[("hi", "hello")]));
    rig.desk().show_files(&[]);
    rig.settle("root requested", |_| bus.dir_calls() == [""]);
    bus.answer_dir(0, Ok(&["old.rs"]));
    rig.settle("root accepted", |desk| desk.listings_consumed() == 1);
    refresh_files_root(&mut rig);
    rig.settle("refresh held", |_| bus.dir_calls() == ["", ""]);
    rig.cmd('p', code::P);
    assert_eq!(labels(&mut rig), ["old.rs"]);
    let (c, hw) = common::digit(4);
    rig.key(Key::char(c), Modifiers::CTRL, hw);
    assert_eq!(palette(&mut rig).scope(), Scope::Actions);
    bus.answer_dir(1, Ok(&["new.rs"]));
    rig.settle("rename accepted", |desk| desk.listings_consumed() == 2);

    let (c, hw) = common::digit(6);
    rig.send(Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::char(c))
            .with_modifiers(Modifiers::CTRL)
            .with_code(hw),
    ));
    rig.send(Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::Enter).with_code(code::RETURN),
    ));
    assert!(rig.script.frame(rig.window));
    assert_eq!(rig.desk().file_tabs().len(), 0, "opened a stale file");
    rig.settle("fresh catalogue", |desk| {
        desk.palette()
            .and_then(|p| p.row(0))
            .is_some_and(|item| item.label == "new.rs")
    });
    // A removed selection stays disarmed until the reader chooses again.
    press(&mut rig, Key::Down);
    press(&mut rig, Key::Enter);
    rig.settle("fresh file requested", |_| bus.file_calls().len() == 1);
    assert_eq!(bus.file_calls()[0].0, "new.rs");
}

#[test]
fn cmd_p_ignores_a_late_listing_for_a_removed_subtree() {
    let (mut rig, bus) = Rig::with_bus(&common::journal(&[("hi", "hello")]));
    rig.desk().show_files(&[]);
    rig.settle("root requested", |_| bus.dir_calls() == [""]);
    bus.answer_dir(0, Ok(&["old/", "keep.rs"]));
    rig.settle("root accepted", |desk| desk.listings_consumed() == 1);
    rig.cmd('p', code::P);
    rig.settle("old folder held", |_| bus.dir_calls() == ["", "old"]);
    press(&mut rig, Key::Escape);
    refresh_files_root(&mut rig);
    rig.settle("root refresh held", |_| bus.dir_calls() == ["", "old", ""]);
    bus.answer_dir(2, Ok(&["keep.rs"]));
    rig.settle("removal accepted", |desk| desk.listings_consumed() == 2);
    rig.cmd('p', code::P);
    bus.answer_dir(1, Ok(&["gone.rs", "deeper/"]));
    rig.settle("late reply consumed", |desk| desk.listings_consumed() == 3);
    assert_eq!(labels(&mut rig), ["keep.rs"]);
    assert_eq!(bus.dir_calls(), ["", "old", ""]);

    press(&mut rig, Key::Escape);
    refresh_files_root(&mut rig);
    rig.settle("next root refresh held", |_| bus.dir_calls().len() == 4);
    bus.answer_dir(3, Ok(&["old/", "keep.rs"]));
    rig.settle("folder reappeared", |desk| desk.listings_consumed() == 4);
    rig.cmd('p', code::P);
    rig.settle("old folder gets a fresh ticket", |_| {
        bus.dir_calls().len() == 5
    });
    assert_eq!(bus.dir_calls()[4], "old");
    assert_eq!(labels(&mut rig), ["keep.rs"]);
}

#[test]
fn cmd_p_shows_partial_results_for_a_truncated_child_listing() {
    let (mut rig, bus) = Rig::with_bus(&common::journal(&[("hi", "hello")]));
    rig.cmd('p', code::P);
    rig.settle("root requested", |_| bus.dir_calls() == [""]);
    bus.answer_dir(0, Ok(&["src/"]));
    rig.settle("child requested", |_| bus.dir_calls() == ["", "src"]);
    bus.answer_dir_cut(1, Ok(&["main.rs"]), true);
    rig.settle("partial listing accepted", |desk| {
        desk.listings_consumed() == 2
    });
    assert_eq!(labels(&mut rig), ["main.rs"]);
    rig.type_text("missing");
    assert_eq!(labels(&mut rig), Vec::<String>::new());
    assert!(
        palette(&mut rig).note().contains("partial"),
        "{}",
        palette(&mut rig).note()
    );
}

fn refresh_files_root(rig: &mut Rig) {
    let serial = rig.desk().views().iter().next().unwrap().serial;
    rig.desk().activate_tab(0);
    rig.pump();
    rig.desk().show_view(serial);
    rig.nudge();
}

#[test]
fn cmd_p_does_nothing_without_an_open_session() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    assert!(rig.desk().tabs().is_empty());
    rig.cmd('p', code::P);
    assert!(rig.desk().palette().is_none());
    // Cmd-K still opens, and Files then says there is no session
    open(&mut rig);
    rig.type_text("file: x");
    assert!(palette(&mut rig).note().contains("Open a session"));
}

#[test]
fn an_open_palette_pays_for_the_sessions_that_changed_and_not_for_all_of_them() {
    // sessions whose summaries change a hundred times a second: what a
    // generation costs the palette is counted in items the UI thread
    // built, which no load on the machine changes
    for sessions in [1_000, 6_000] {
        let params = ev_live::Params {
            sessions,
            summary_changes_per_sec: 100.0,
            ..calm()
        };
        let mut rig = Rig::new_paused(params, 1);
        rig.settle("every session is listed", |desk| {
            desk.sidebar().snapshot().total as usize >= sessions
        });
        open(&mut rig);
        rig.settle("the palette has the sessions", |desk| {
            desk.palette_mut().is_some_and(|p| {
                p.settle();
                p.len() >= sessions / 2
            })
        });
        let first = rig.desk().sidebar().snapshot().generation;
        let before = ev_desk::palette::built_here();
        rig.settle("generations came in", |desk| {
            desk.sidebar().snapshot().generation >= first + 5
        });
        let generations = rig.desk().sidebar().snapshot().generation - first;
        let built = ev_desk::palette::built_here() - before;
        assert!(
            built <= 3 * generations,
            "{sessions} sessions: {built} items built in {generations} generations"
        );
    }
}

#[test]
fn an_open_palette_draws_no_frame_for_worker_results_that_change_nothing() {
    // summaries churn while the palette shows a query no session matches:
    // the worker keeps answering, and no answer changes what is drawn
    let params = ev_live::Params {
        sessions: 2_000,
        summary_changes_per_sec: 5_000.0,
        ..calm()
    };
    // no tab: nothing streams but the directory
    let mut rig = Rig::new(params, 0);
    rig.settle("every session is listed", |desk| {
        desk.sidebar().snapshot().total >= 2_000
    });
    rig.desk().set_sidebar_open(false);
    open(&mut rig);
    rig.type_text("toggle");
    rig.settle("the palette ranked the query", |desk| {
        desk.palette_mut().is_some_and(|p| {
            p.settle();
            !p.is_empty()
        })
    });
    let shown = labels(&mut rig);
    // the slot's own generation: with no frame, the sidebar's copy stays
    let directory = rig.desk().hub().directory();
    std::thread::sleep(std::time::Duration::from_millis(50));
    // one frame takes the newest directory: the palette asks the worker
    // again, and what the worker answers must not draw again by itself
    rig.nudge();
    let first = directory.generation();
    let before = rig.frames();
    rig.settle("generations came in", |_| {
        directory.generation() >= first + 40
    });
    let drawn = rig.frames() - before;
    let generations = directory.generation() - first;
    assert_eq!(labels(&mut rig), shown, "the rows did not change");
    assert_eq!(
        drawn, 0,
        "{drawn} frames in {generations} generations for answers that changed nothing"
    );
}

/// A source that lists what the test says and takes later listings.
struct Roster {
    first: Vec<ev_live::Summary>,
    later: std::sync::Arc<std::sync::Mutex<Vec<Vec<ev_live::Summary>>>>,
}

impl ev_live::Source for Roster {
    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let first = self.first.clone();
        let later = std::sync::Arc::clone(&self.later);
        Box::pin(async move {
            let listing = |sessions| ev_live::DirectoryUpdate::Listing {
                machine: "alpha".into(),
                sessions,
            };
            let _ = out.send(listing(first)).await;
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = tokio::time::sleep(std::time::Duration::from_millis(5)) => {}
                }
                let more: Vec<_> = std::mem::take(&mut *later.lock().expect("later"));
                for sessions in more {
                    let _ = out.send(listing(sessions)).await;
                }
            }
        })
    }
}

fn named(id: &str, title: &str) -> ev_live::Summary {
    ev_live::Summary {
        incarnation: None,
        key: ev_live::SessionKey::new("alpha", id),
        title: title.into(),
        status: ev_live::SessionStatus::Idle,
        updated_ms: 1_000,
        parent: None,
        depth: 0,
        cwd: "".into(),
        activity: "".into(),
        last_turn: None,
        extra: None,
    }
}

#[test]
fn switching_from_files_to_all_and_pressing_enter_waits_for_sessions() {
    let active = named("a", "one");
    let other = named("b", "Quit");
    let source = Roster {
        first: vec![active.clone(), other.clone()],
        later: std::sync::Arc::default(),
    };
    let setup = ev_desk::app::Setup::new(std::sync::Arc::new(source));
    let firehose = std::sync::Arc::new(ev_live::Firehose::new(ev_live::Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the listing", |desk| desk.sidebar().snapshot().total == 2);
    rig.desk().open_session(&active.key);
    rig.pump();
    rig.cmd('p', code::P);
    rig.type_text("quit");
    assert_eq!(palette(&mut rig).scope(), Scope::Files);
    assert_eq!(palette(&mut rig).text(), "quit");

    // until the first session build finishes only the Quit action matches.
    let (c, hw) = common::digit(1);
    rig.send(Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::char(c))
            .with_modifiers(Modifiers::CTRL)
            .with_code(hw),
    ));
    rig.send(Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::Enter).with_code(code::RETURN),
    ));
    assert!(rig.script.frame(rig.window));
    rig.pump();
    assert!(!rig.desk().quit_requested(), "ran the provisional action");
    assert!(
        rig.desk().palette().is_some() || rig.desk().active_key() == Some(&other.key),
        "closed the palette without opening the matching session"
    );
    rig.settle("opened the matching session", |desk| {
        desk.active_key() == Some(&other.key)
    });
    assert!(!rig.desk().quit_requested());
}

/// A window over three sessions with the sidebar hidden and the palette
/// open on the query "name": a small directory, so the palette ranks
/// inline, and nothing streams.
fn roster_rig() -> (
    Rig,
    std::sync::Arc<std::sync::Mutex<Vec<Vec<ev_live::Summary>>>>,
) {
    let later = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let source = Roster {
        first: vec![
            named("a", "old name"),
            named("b", "other name"),
            named("c", "unrelated"),
        ],
        later: std::sync::Arc::clone(&later),
    };
    let setup = ev_desk::app::Setup::new(std::sync::Arc::new(source));
    let firehose = std::sync::Arc::new(ev_live::Firehose::new(ev_live::Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the listing", |desk| desk.sidebar().snapshot().total >= 3);
    rig.desk().set_sidebar_open(false);
    open(&mut rig);
    rig.type_text("name");
    rig.settle("the palette lists the match", |desk| {
        desk.palette_mut().is_some_and(|p| {
            p.settle();
            p.len() == 2
        })
    });
    // everything drawn: the next frame, if any, is the change's
    rig.pump();
    (rig, later)
}

#[test]
fn renaming_a_listed_session_redraws_the_hidden_sidebar_palette_without_a_nudge() {
    let (mut rig, later) = roster_rig();
    assert!(labels(&mut rig).contains(&"old name".to_owned()));
    // one rename: the palette syncs it inline, and nothing else draws
    later.lock().expect("later").push(vec![
        named("a", "new name"),
        named("b", "other name"),
        named("c", "unrelated"),
    ]);
    rig.settle("the palette holds the new label", |desk| {
        desk.palette_mut().is_some_and(|p| {
            (0..p.len())
                .filter_map(|at| p.row(at))
                .any(|item| item.label == "new name")
        })
    });
    // the state holds it; the window must have drawn it, by its own wake
    assert!(
        rig.rect_of("new name").is_some(),
        "the palette holds the new label and the screen still shows the old one"
    );
}

#[test]
fn a_change_the_palette_does_not_draw_requests_no_frame() {
    let (mut rig, later) = roster_rig();
    let generation = rig.desk().hub().directory().generation();
    // the session the query does not match is renamed: no row moves
    later.lock().expect("later").push(vec![
        named("a", "old name"),
        named("b", "other name"),
        named("c", "still unrelated"),
    ]);
    rig.settle("the directory moved", |desk| {
        desk.hub().directory().generation() > generation
    });
    let before = rig.frames();
    rig.pump();
    assert_eq!(rig.frames(), before, "the rows did not change");
}

#[test]
fn toggle_compact_is_a_palette_command_with_no_key() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    assert!(rig.desk().compact());
    open(&mut rig);
    rig.type_text("toggle compact");
    assert_eq!(labels(&mut rig)[0], "Toggle Compact");
    assert_eq!(palette(&mut rig).row(0).expect("a row").detail, "");
    rig.enter(false);
    assert!(!rig.desk().compact(), "the row opens every group");
}

#[test]
fn a_drag_between_the_panel_and_the_dim_keeps_the_palette() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    open(&mut rig);
    let (x, y, _, h) = rig.rect_of("Palette").expect("palette panel bounds");
    // the panel's own padding, and the dim far from it
    let inside = ev_draw::geom::Point::new(x + 0.5, y + h / 2.0);
    let outside = ev_draw::geom::Point::new(600.0, 700.0);
    rig.drag_text(inside, outside);
    assert!(rig.desk().palette().is_some(), "panel to dim is no click");
    rig.drag_text(outside, inside);
    assert!(rig.desk().palette().is_some(), "dim to panel is no click");
    rig.click(outside.x, outside.y);
    assert!(
        rig.desk().palette().is_none(),
        "a click on the dim closes it"
    );
}

#[test]
fn a_command_does_not_replace_the_message() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    rig.type_text("three paragraphs I have not sent");
    assert_eq!(rig.composer_text(), "three paragraphs I have not sent");
    open(&mut rig);
    rig.type_text("command: model");
    press(&mut rig, Key::Enter);
    assert_eq!(rig.composer_text(), "three paragraphs I have not sent");
    assert_eq!(
        rig.desk().notice(),
        Some("Send or clear the message to use /model.")
    );
}

#[test]
fn the_commands_of_a_session_are_not_listed_over_home() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    rig.cmd('n', code::N);
    open(&mut rig);
    rig.type_text("command: plan");
    assert!(palette(&mut rig).is_empty());
}
