//! The view menu: the strip's "+" lists the views a session can open.

use crate::common;

use common::{Bus, Rig, journal_titled};

fn rig() -> Rig {
    Rig::with_journal(&journal_titled("A named session", &[("hi", "hello")]))
}

fn shown(rig: &Rig, label: &str) -> bool {
    rig.center_of(label).is_some()
}

#[test]
fn the_plus_opens_a_menu_and_a_row_opens_its_view() {
    let mut rig = rig();
    assert!(!shown(&rig, "Details"), "closed: no rows");
    rig.click_label("Open view");
    // the menu is placed in the frame after the one that opens it
    rig.pump();
    assert!(shown(&rig, "Files") && shown(&rig, "Details") && shown(&rig, "Terminal"));
    rig.click_label("Details");
    let serial = rig.desk().views().shown.expect("a view is on screen");
    assert!(matches!(
        rig.desk().views().get(serial).map(|v| &v.body),
        Some(ev_desk::views::Body::Details)
    ));
    // the menu closed with the pick: its rows are gone, the tab remains
    rig.pump();
    assert_eq!(rig.desk().views().len(), 1);
}

#[test]
fn escape_and_a_second_press_on_the_plus_close_it() {
    let mut rig = rig();
    rig.click_label("Open view");
    // the menu is placed in the frame after the one that opens it
    rig.pump();
    assert!(shown(&rig, "Files"));
    rig.key(
        ev_host::Key::Escape,
        ev_host::Modifiers::NONE,
        ev_host::code::ESCAPE,
    );
    rig.pump();
    assert!(!shown(&rig, "Terminal"), "Escape closes it");
    rig.click_label("Open view");
    // the menu is placed in the frame after the one that opens it
    rig.pump();
    assert!(shown(&rig, "Terminal"));
    rig.click_label("Open view");
    // the menu is placed in the frame after the one that opens it
    rig.pump();
    rig.pump();
    assert!(!shown(&rig, "Terminal"), "the plus again closes it");
}

fn press(rig: &mut Rig, key: ev_host::Key, hardware: u16) {
    rig.key(key, ev_host::Modifiers::NONE, hardware);
    rig.pump();
}

#[test]
fn down_and_return_pick_a_row_of_the_menu() {
    let mut rig = rig();
    rig.click_label("Open view");
    rig.pump();
    press(&mut rig, ev_host::Key::Down, ev_host::code::ARROW_DOWN);
    press(&mut rig, ev_host::Key::Enter, ev_host::code::RETURN);
    let serial = rig.desk().views().shown.expect("a view is on screen");
    assert!(
        matches!(
            rig.desk().views().get(serial).map(|v| &v.body),
            Some(ev_desk::views::Body::Details)
        ),
        "the second row, Details"
    );
    // the keyboard is in the view: Return does not open the menu again
    press(&mut rig, ev_host::Key::Enter, ev_host::code::RETURN);
    assert!(!shown(&rig, "Terminal"), "the menu is not open");
}

#[test]
fn escape_gives_the_keyboard_back_to_the_box() {
    let mut rig = rig();
    rig.cmd('l', ev_host::code::L);
    rig.type_text("a");
    rig.click_label("Open view");
    rig.pump();
    press(&mut rig, ev_host::Key::Escape, ev_host::code::ESCAPE);
    assert!(!shown(&rig, "Terminal"));
    rig.type_text("b");
    let text = rig
        .desk()
        .feed()
        .expect("a feed")
        .composer
        .field
        .text()
        .to_owned();
    assert_eq!(text, "ab", "typing goes on where it was");
}

#[test]
fn a_right_click_on_a_tab_names_it_in_full_and_offers_close() {
    let mut rig = rig();
    rig.right_click(300.0, 18.0);
    rig.pump();
    // the full title as the menu's first line, then where the session is
    assert!(shown(&rig, "alpha"), "machine");
    assert!(!shown(&rig, COPY_PATH), "not a file tab");
    // the menu's row, not the selected tab's own close button
    let row = common::views::tree_node(&rig, "Close Tab").expect("the menu's Close Tab");
    rig.click(row.x + row.w / 2.0, row.y + row.h / 2.0);
    rig.pump();
    assert!(rig.desk().tabs().is_empty(), "the tab closed");
}

const COPY_PATH: &str = "Copy Absolute Path";

fn dirty_remote_and_local_files(relative: &str) -> (Rig, Bus, [u64; 2]) {
    use ev_live::SessionKey;
    let local = journal_titled("Local", &[("hi", "hello")]);
    let remote = journal_titled("Remote", &[("hi", "hello")]).replace("\"/w\"", "\"/remote root\"");
    let (mut rig, bus) = Rig::with_children(&local, "", &[("remote", &remote)]);
    rig.resize(1400.0, 800.0);
    let local = SessionKey::new("alpha", "fixture");
    let remote = SessionKey::new("remote-machine", "remote");
    let mut serials = [0; 2];
    for (n, (key, root)) in [(&remote, "/remote root"), (&local, "/w")]
        .into_iter()
        .enumerate()
    {
        rig.desk().open_session(key);
        rig.settle("the session's workspace is known", |desk| {
            desk.tabs()
                .active_tab()
                .is_some_and(|tab| tab.key == *key && &*tab.data.facts().facts.cwd == root)
        });
        rig.desk().open_file(relative, 0);
        rig.settle("the file is requested", |_| bus.file_calls().len() == n + 1);
        super::md_preview::load(&mut rig, &bus, n, "Original\n");
        rig.key(
            ev_host::Key::char('i'),
            ev_host::Modifiers::NONE,
            ev_host::code::I,
        );
        rig.type_text("Unsaved ");
        let tab = rig.desk().file_tabs().shown_tab().unwrap();
        assert!(tab.dirty());
        serials[n] = tab.serial;
    }
    (rig, bus, serials)
}

fn shown_file_selection(rig: &mut Rig) -> Vec<std::ops::Range<usize>> {
    rig.desk()
        .file_tabs()
        .shown_tab()
        .unwrap()
        .host
        .editor()
        .document()
        .selection_ranges()
}

#[test]
fn copying_an_inactive_remote_file_uses_its_captured_identity() {
    use ev_desk::panes::Resource;
    use ev_ui::Role;

    let (mut rig, bus, [remote_file, local_file]) =
        dirty_remote_and_local_files("link/../Résumé notes.md");
    let remote_index = {
        let panes = rig.desk().panes();
        let pane = panes.pane(panes.command()).unwrap();
        assert_eq!(pane.selected(), Some(Resource::View(local_file)));
        pane.tabs()
            .iter()
            .take_while(|tab| **tab != Resource::View(remote_file))
            .filter(|tab| **tab == Resource::View(local_file))
            .count()
    };
    let geometry = rig.script.handler().geometry();
    let at = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|node| node.role() == Role::Tab && node.label() == "Résumé notes.md")
        .nth(remote_index)
        .expect("the inactive remote file tab")
        .rect();
    let files = |rig: &mut Rig| {
        rig.desk()
            .file_tabs()
            .iter()
            .map(|tab| {
                (
                    tab.serial,
                    tab.mode,
                    tab.dirty(),
                    tab.host.editor().document().text().clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    press(&mut rig, ev_host::Key::Escape, ev_host::code::ESCAPE);
    press(&mut rig, ev_host::Key::char('v'), ev_host::code::V);
    press(&mut rig, ev_host::Key::char('l'), ev_host::code::L);
    let selected = shown_file_selection(&mut rig);
    assert_ne!(selected, Vec::<std::ops::Range<usize>>::new());
    assert!(rig.desk().keyboard_in_file());
    let before = files(&mut rig);
    let requests = bus.file_calls();
    let commands = bus.sent();
    rig.right_click(at.x + at.w / 2.0, at.y + at.h / 2.0);
    rig.pump();
    assert!(
        shown(&rig, "remote-machine"),
        "the menu belongs to the remote tab"
    );
    let copy =
        common::views::tree_node(&rig, COPY_PATH).expect("the file tab offers Copy Absolute Path");
    let close = common::views::tree_node(&rig, "Close Tab").unwrap();
    assert!(copy.y < close.y);
    rig.click(copy.x + copy.w / 2.0, copy.y + copy.h / 2.0);
    rig.pump();
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some("/remote root/link/../Résumé notes.md")
    );
    assert!(!shown(&rig, COPY_PATH), "copy dismisses the menu");
    assert_eq!(
        rig.desk().file_tabs().shown_tab().unwrap().serial,
        local_file
    );
    assert_eq!(files(&mut rig), before);
    assert_eq!(
        shown_file_selection(&mut rig),
        selected,
        "the editor selection stays"
    );
    assert!(
        rig.desk().keyboard_in_file(),
        "copy keeps real editor focus"
    );
    press(&mut rig, ev_host::Key::char('c'), ev_host::code::C);
    rig.type_text("Replacement");
    assert!(
        files(&mut rig)
            .iter()
            .any(|(serial, _, _, text)| { *serial == local_file && text.contains("Replacement") })
    );
    assert_eq!(bus.file_calls(), requests, "no new file-source requests");
    assert_eq!(bus.sent(), commands, "no command sent");
}

#[test]
fn copying_from_another_pane_keeps_the_command_pane_and_its_composer() {
    use ev_desk::panes::Resource;
    use ev_live::SessionKey;

    let journal = journal_titled("Local", &[("hi", "hello")]);
    let neighbor = journal_titled("Neighbor", &[("hi", "hello")]);
    let (mut rig, bus) = Rig::with_children(&journal, "", &[("neighbor", &neighbor)]);
    rig.resize(1800.0, 800.0);
    rig.desk().open_file("/w/notes.txt", 0);
    rig.settle("the file is requested", |_| bus.file_calls().len() == 1);
    super::md_preview::load(&mut rig, &bus, 0, "Notes\n");
    let left = rig.desk().panes().command();
    let file = rig.desk().file_tabs().shown_tab().unwrap().serial;
    let neighbor = SessionKey::new("alpha", "neighbor");
    rig.desk().open_session_beside(left, &neighbor);
    rig.settle("the neighbor's composer is ready", |desk| {
        desk.active_key() == Some(&neighbor) && desk.keyboard_in_composer()
    });
    let right = rig.desk().panes().command();
    assert_ne!(left, right);
    let focus = rig.script.handler().focused_node_id().unwrap();
    let at = rig.center_of("notes.txt").unwrap();
    rig.right_click(at.x, at.y);
    let row = common::views::tree_node(&rig, COPY_PATH).unwrap();
    rig.click(row.x + row.w / 2.0, row.y + row.h / 2.0);

    assert_eq!(rig.script.host().clipboard.as_deref(), Some("/w/notes.txt"));
    assert_eq!(rig.script.handler().focused_node_id(), Some(focus));
    let panes = rig.desk().panes();
    assert_eq!(panes.command(), right);
    assert_eq!(
        panes.pane(left).unwrap().selected(),
        Some(Resource::View(file))
    );
    rig.type_text("Still in the neighbor");
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "Still in the neighbor"
    );
}

#[test]
fn closing_the_clean_file_by_shortcut_dismisses_its_menu() {
    let (mut rig, _) = super::md_preview::with_file("/w/notes.md", "# Notes\n");
    let tab = rig.desk().file_tabs().shown_tab().unwrap();
    assert!(!tab.dirty());
    let serial = tab.serial;
    let at = rig.center_of("notes.md").unwrap();
    rig.right_click(at.x, at.y);
    assert!(shown(&rig, COPY_PATH));

    rig.cmd('w', ev_host::code::W);
    rig.pump();
    assert!(rig.desk().views().get(serial).is_none(), "the file closed");
    assert!(rig.desk().conversation_shown());
    assert!(!shown(&rig, COPY_PATH), "the closed tab's menu is gone");
    assert!(common::views::tree_node(&rig, "Close Tab").is_none());
}

#[test]
fn an_absolute_file_path_is_copied_from_both_editor_and_preview() {
    let path = "/outside/link/../notes.md";
    let (mut rig, bus) = super::md_preview::with_file(path, "# Notes\n");
    rig.resize(1400.0, 800.0);
    let serial = rig.desk().file_tabs().shown_tab().unwrap().serial;
    for preview in [false, true] {
        let label = if preview {
            rig.preview_shortcut();
            super::md_preview::shown(&mut rig);
            "notes.md (preview)"
        } else {
            "notes.md"
        };
        rig.script.host_mut().clipboard = Some("sentinel".into());
        let at = rig.center_of(label).unwrap();
        rig.right_click(at.x, at.y);
        let row = common::views::tree_node(&rig, COPY_PATH).unwrap();
        rig.click(row.x + row.w / 2.0, row.y + row.h / 2.0);
        rig.pump();
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(path));
        assert!(!shown(&rig, COPY_PATH));
        let desk = rig.desk();
        let shown = desk.views().shown.unwrap();
        assert_eq!(desk.preview_source(shown).unwrap_or(shown), serial);
    }
    assert_eq!(bus.file_calls().len(), 1, "only the initial read");
}

#[test]
fn a_missing_absolute_root_explains_why_copy_is_disabled() {
    let journal = journal_titled("No workspace", &[("hi", "hello")]).replace("\"/w\"", "\"\"");
    let (mut rig, bus) = Rig::with_bus(&journal);
    rig.desk().open_file("notes.txt", 0);
    rig.settle("the file is requested", |_| bus.file_calls().len() == 1);
    super::md_preview::load(&mut rig, &bus, 0, "Notes\n");
    let at = rig.center_of("notes.txt").unwrap();
    rig.right_click(at.x, at.y);
    assert!(shown(&rig, "No absolute root"));
    let row = common::views::tree_node(&rig, COPY_PATH).unwrap();
    rig.script.host_mut().clipboard = Some("sentinel".into());
    let writes = rig.script.host().clipboard_writes();
    rig.click(row.x + row.w / 2.0, row.y + row.h / 2.0);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("sentinel"));
    assert_eq!(rig.script.host().clipboard_writes(), writes);
    assert!(shown(&rig, COPY_PATH), "disabled row did not activate");
    assert_eq!(bus.file_calls().len(), 1);
}

#[test]
fn a_non_file_view_tab_does_not_offer_copy_path() {
    let mut rig = rig();
    rig.click_label("Open view");
    rig.pump();
    rig.click_label("Details");
    let at = rig.center_of("Details").unwrap();
    rig.right_click(at.x, at.y);
    assert!(common::views::tree_node(&rig, "Close Tab").is_some());
    assert!(!shown(&rig, COPY_PATH));
}

#[test]
fn a_queued_tab_menu_close_keeps_its_resource_after_an_earlier_tab_vanishes() {
    let mut rig = Rig::new_paused(common::calm(), 0);
    rig.ready();
    let keys: Vec<_> = (0..3).map(|at| common::key_of(&rig, at)).collect();
    for key in &keys {
        rig.desk().open_session(key);
    }
    rig.nudge();
    rig.ready();
    let label = {
        let desk = rig.desk();
        desk.tabs()
            .get(desk.tabs().find(&keys[1]).unwrap())
            .unwrap()
            .data
            .label()
            .to_owned()
    };
    let at = rig.center_of(&label).expect("the middle tab");
    rig.right_click(at.x, at.y);
    rig.pump();
    let at = rig.desk().tabs().find(&keys[0]).unwrap();
    rig.desk().close_tab(at);
    rig.nudge();
    rig.pump();
    let close = common::views::tree_node(&rig, "Close Tab").expect("the menu row");
    rig.click(close.x + close.w / 2.0, close.y + close.h / 2.0);
    assert!(rig.desk().tabs().find(&keys[1]).is_none());
    assert!(rig.desk().tabs().find(&keys[2]).is_some());
}

#[cfg(target_os = "macos")]
#[test]
fn browser_navigation_updates_the_address_after_switching_tabs() {
    use ev_host::{BrowserEvent, BrowserEventKind, BrowserId, BrowserNavigation, Event};

    let address = |rig: &Rig| {
        rig.script
            .window(rig.window)
            .unwrap()
            .text_input()
            .unwrap()
            .text
            .clone()
    };

    let mut rig = rig();
    rig.click_label("Open view");
    rig.pump();
    rig.click_label("Browser");
    let serial = rig.desk().views().shown.unwrap();
    rig.click_label("Web address");
    rig.type_text("draft.example");
    assert_eq!(address(&rig), "draft.example");
    rig.desk().open_home();
    rig.nudge();
    assert!(!shown(&rig, "Web address"));

    let url = "https://example.com/next";
    rig.send(Event::Browser(BrowserEvent {
        id: BrowserId(serial),
        kind: BrowserEventKind::Navigation(BrowserNavigation {
            url: url.into(),
            title: "Next page".into(),
            loading: false,
            can_go_back: true,
            can_go_forward: false,
        }),
    }));
    rig.pump();
    rig.desk().show_view(serial);
    rig.nudge();
    rig.click_label("Web address");
    assert_eq!(address(&rig), url);
}

#[cfg(target_os = "macos")]
#[test]
fn browser_opens_beside_its_session_and_closes_with_it() {
    let mut rig = rig();
    rig.click_label("Open view");
    rig.pump();
    rig.click_label("Browser");
    rig.pump();
    let desk = rig.desk();
    let serial = desk.views().shown.expect("Browser is selected");
    assert!(matches!(
        desk.views().get(serial).unwrap().body,
        ev_desk::views::Body::Browser(_)
    ));
    assert_eq!(desk.panes().panes().len(), 2);

    let owner = desk.views().get(serial).unwrap().owner.clone();
    let index = desk.tabs().find(&owner).unwrap();
    desk.close_tab(index);
    assert!(desk.views().get(serial).is_none());
}

/// Cmd-L selects the address so that what is typed replaces it. A page
/// that changes its own address meanwhile must not turn that into typing
/// after the new address.
#[cfg(target_os = "macos")]
#[test]
fn typing_after_cmd_l_replaces_the_address_of_a_page_that_moved() {
    use ev_host::{BrowserEvent, BrowserEventKind, BrowserId, BrowserNavigation};
    use ev_host::{BrowserShortcut, Event};

    let mut rig = Rig::with_journal(&journal_titled("A named session", &[("hi", "hello")]));
    rig.click_label("Open view");
    rig.pump();
    rig.click_label("Browser");
    let id = BrowserId(rig.desk().views().shown.unwrap());
    let navigated = |rig: &mut Rig, url: &str| {
        rig.send(Event::Browser(BrowserEvent {
            id,
            kind: BrowserEventKind::Navigation(BrowserNavigation {
                url: url.into(),
                title: "Page".into(),
                loading: false,
                can_go_back: false,
                can_go_forward: false,
            }),
        }));
        rig.pump();
    };
    let address = |rig: &Rig| {
        let window = rig.script.window(rig.window).unwrap();
        window.text_input().unwrap().text.clone()
    };
    navigated(&mut rig, "https://example.com/app");
    rig.send(Event::Browser(BrowserEvent {
        id,
        kind: BrowserEventKind::Shortcut(BrowserShortcut::Address),
    }));
    rig.pump();
    // the page moves on by itself before the first letter
    navigated(&mut rig, "https://example.com/app#/home");
    rig.type_text("docs.rs");
    assert_eq!(address(&rig), "docs.rs");
}
