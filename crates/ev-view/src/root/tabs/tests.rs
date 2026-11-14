use super::*;
use crate::{attention::Seen, root::fixture};
use ev_gui::TestAppContext;

#[ev_gui::test]
fn independent_file_tab_name_stays_on_one_line(cx: &mut TestAppContext) {
    let key: Key = ("mac".into(), format!("{:032x}", 5));
    let (root, cx) = cx.add_window_view(|_, cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        let mut session = fixture::session(5);
        session.title = "Distinguish secondary viewer ownership".into();
        root.machines = Ok(fixture::listing(std::iter::once(session)));
        root.select_tab(&key, cx);
        root.session.as_ref().unwrap().update(cx, |view, cx| {
            view.show_file("CONTRIBUTING.md", "contribution guide".into(), cx);
        });
        root
    });
    cx.run_until_parked();
    for dirty in [false, true] {
        if dirty {
            root.read_with(cx, |root, _| root.session.clone().unwrap())
                .update(cx, |view, cx| {
                    view.file_editor()
                        .unwrap()
                        .update(cx, |editor, cx| editor.saved("original guide".into(), cx));
                });
            cx.run_until_parked();
        }
        // cached strips reuse scene commands; measure a fresh paint.
        cx.redraw();
        let tab = cx
            .debug_bounds("file-tab-00000000000000000000000000000005")
            .unwrap();
        let name = cx.debug_bounds("file-name").unwrap();
        let close = cx
            .debug_bounds("file-close-00000000000000000000000000000005")
            .unwrap();
        assert!(name.top() >= tab.top());
        assert!(name.bottom() <= tab.bottom());
        assert!(name.size.width > px(0.));
        assert!(name.right() <= close.left());
        assert!(close.right() <= tab.right());
        let modified = cx.debug_bounds("file-modified");
        assert_eq!(modified.is_some(), dirty);
        if let Some(modified) = modified {
            assert!(modified.left() >= name.right());
            assert!(modified.right() <= close.left());
            assert_eq!(modified.center().y, name.center().y);
        }
    }
}

fn tabs_root(cx: &mut TestAppContext, ids: std::ops::Range<usize>) -> ev_gui::Entity<Root> {
    cx.new(|cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing(ids.map(fixture::session)));
        root
    })
}

fn delayed_fork_server() -> (
    ev_client::Client,
    std::sync::mpsc::Sender<()>,
    std::thread::JoinHandle<Vec<Vec<u8>>>,
) {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::time::Duration;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = ev_client::Client::new(
        ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "viewer",
    );
    let (release, wait) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut bodies = Vec::new();
        for index in 0..2 {
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(_) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(err) => panic!("accept: {err}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            bodies.push(body);
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            // the first fork loses its answer.
            if index == 0 {
                continue;
            }
            let body =
                r#"{"id":"forked","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        bodies
    });
    (client, release, worker)
}

#[test]
fn closed_source_keeps_delayed_fork_completion_and_retry_identity() {
    let (client, release, worker) = delayed_fork_server();
    let mut cx = TestAppContext::single();
    let root = cx.new(|cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
        root.persistence.status = super::super::persistence::Status::Unavailable;
        root
    });
    let source_key = ("mac".into(), format!("{:032x}", 5));
    let other = ("mac".into(), format!("{:032x}", 6));
    release.send(()).unwrap();
    root.update(&mut cx, |root, cx| {
        root.ensure_tab(source_key.clone(), &crate::bench_client(), cx);
        root.select_tab(&source_key, cx);
        root.session.as_ref().unwrap().update(cx, |view, cx| {
            view.set_fork_client(client);
            view.fork_from(123, cx);
        });
        root.select_tab(&other, cx);
        root.close_tab(&source_key, cx);
        assert!(root.retained.contains_key(&source_key));
        assert!(root.session_events.contains_key(&source_key));
    });
    cx.run_until_parked();
    release.send(()).unwrap();
    root.update(&mut cx, |root, cx| {
        assert_eq!(root.selected.as_ref(), Some(&other));
        assert!(
            root.inbox
                .read(cx)
                .all()
                .next()
                .unwrap()
                .1
                .detail
                .contains("again to retry")
        );
        assert!(
            root.tabs.contains(&source_key),
            "failed source must be reachable"
        );
        let source = root.retained[&source_key].clone();
        source.update(cx, |view, cx| view.fork_from(123, cx));
        root.close_tab(&source_key, cx);
    });
    cx.run_until_parked();
    let bodies = worker.join().unwrap();
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0], bodies[1]);
    root.update(&mut cx, |root, _| {
        assert_eq!(root.selected.as_ref(), Some(&other));
        assert!(root.tabs.contains(&("mac".into(), "forked".into())));
        assert!(!root.retained.contains_key(&source_key));
        assert!(!root.session_events.contains_key(&source_key));
        assert!(root.composer_focus.is_none());
    });
}

#[test]
fn keyboard_closes_reopens_and_numbers_tabs() {
    let mut cx = TestAppContext::single();
    let root = tabs_root(&mut cx, 5..8);
    root.update(&mut cx, |root, cx| {
        let keys: Vec<Key> = (5..8)
            .map(|id| ("mac".into(), format!("{id:032x}")))
            .collect();
        for key in &keys {
            root.select_tab(key, cx);
        }
        root.select_tab_at(Some(0), cx);
        assert_eq!(root.selected.as_ref(), Some(&keys[0]));
        root.select_tab_at(None, cx);
        assert_eq!(root.selected.as_ref(), Some(&keys[2]));
        root.select_tab_at(Some(7), cx);
        assert_eq!(
            root.selected.as_ref(),
            Some(&keys[2]),
            "past the end, nothing"
        );
        root.close_selected_tab(cx);
        root.close_tab_by_reader(&keys[0], cx);
        assert_eq!(root.tabs, [keys[1].clone()]);
        root.reopen_closed_tab(cx);
        assert_eq!(root.selected.as_ref(), Some(&keys[0]));
        root.reopen_closed_tab(cx);
        assert_eq!(root.selected.as_ref(), Some(&keys[2]));
        assert_eq!(root.tabs.len(), 3);
        // closed for the reader, such as by a deletion: not reopened.
        root.close_tab(&keys[1], cx);
        root.reopen_closed_tab(cx);
        assert_eq!(root.tabs.len(), 2);
    });
}

#[test]
fn dismissal_closes_the_page_and_hands_the_keys_to_the_box() {
    let mut cx = TestAppContext::single();
    let root = tabs_root(&mut cx, 5..6);
    root.update(&mut cx, |root, cx| {
        let key: Key = ("mac".into(), format!("{:032x}", 5));
        root.select_tab(&key, cx);
        root.show_directory(cx);
        assert!(root.page.is_some());
        root.composer_focus = None;
        // escape dismisses the page; back revisits history instead.
        root.dismiss_page(cx);
        assert!(root.page.is_none());
        assert_eq!(root.selected.as_ref(), Some(&key));
        assert_eq!(
            root.composer_focus,
            root.session.as_ref().map(ev_gui::Entity::entity_id)
        );
    });
}

#[test]
fn new_session_opens_prompt_without_reusing_the_open_sessions_directory() {
    let mut cx = TestAppContext::single();
    let root = tabs_root(&mut cx, 5..7);
    root.update(&mut cx, |root, cx| {
        let key: Key = ("mac".into(), format!("{:032x}", 6));
        root.select_tab(&key, cx);
        root.show_new_session(cx);
        assert!(root.setups.is_empty());
        assert!(matches!(root.page, Some(super::super::Page::NewSession(_))));
        assert!(root.new_session.is_some());
    });
}

#[test]
fn closing_tabs_only_hides_conversations_and_releases_listeners() {
    let mut cx = TestAppContext::single();
    let root = tabs_root(&mut cx, 5..8);
    root.update(&mut cx, |root, cx| {
        let keys: Vec<Key> = (5..8)
            .map(|id| ("mac".into(), format!("{id:032x}")))
            .collect();
        for key in &keys {
            root.select_tab(key, cx);
        }
        root.select_tab(&keys[1], cx);
        assert_eq!(root.tabs, keys);
        root.close_tab(&keys[1], cx);
        assert_eq!(root.selected.as_ref(), Some(&keys[2]));
        assert!(root.listed(&keys[1]).is_some());
        assert!(!root.session_events.contains_key(&keys[1]));
        assert!(!root.retained.contains_key(&keys[1]));
        root.close_tab(&keys[0], cx);
        assert_eq!(root.selected.as_ref(), Some(&keys[2]));
        root.close_tab(&keys[2], cx);
        assert!(root.selected.is_none());
        assert_eq!(root.tabs, Vec::<Key>::new());
        assert!(root.session_events.is_empty());
    });
}

#[test]
fn inactive_creation_is_subscribed_without_taking_selection() {
    let mut cx = TestAppContext::single();
    let root = tabs_root(&mut cx, 5..7);
    root.update(&mut cx, |root, cx| {
        let first = ("mac".into(), format!("{:032x}", 5));
        let second = ("mac".into(), format!("{:032x}", 6));
        root.select_tab(&first, cx);
        let source = root.session.clone().unwrap();
        root.select_tab(&second, cx);
        let request = crate::session::OpenSession {
            machine: "mac".into(),
            session: "new".into(),
        };
        source.update(cx, |_, cx| cx.emit(crate::session::NewSession(request)));
    });
    cx.run_until_parked();
    root.update(&mut cx, |root, cx| {
        assert_eq!(root.selected, Some(("mac".into(), format!("{:032x}", 6))));
        let key = ("mac".into(), "new".into());
        assert!(root.tabs.contains(&key));
        assert!(root.session_events.contains_key(&key));
        assert!(root.composer_focus.is_none());
        // the same id on another machine is a different conversation.
        let client = root.client("mac").unwrap();
        root.ensure_tab(("peer".into(), "new".into()), &client, cx);
        assert_eq!(root.tabs.len(), 4);
    });
}
#[ev_gui::test]
fn closing_a_file_draft_keeps_quit_protection_and_reopening_reuses_it(cx: &mut TestAppContext) {
    let root = tabs_root(cx, 5..6);
    root.update(cx, |root, cx| {
        let key = ("mac".into(), format!("{:032x}", 5));
        root.select_tab(&key, cx);
        let view = root.session.clone().unwrap();
        view.update(cx, crate::session::SessionView::stage_file_draft);
        root.close_tab(&key, cx);
        assert_eq!(root.tabs, Vec::<Key>::new());
        assert!(root.has_dirty_files(cx));
        assert!(root.keep_drafts(cx));
        assert!(root.session_events.is_empty());
        root.select_tab(&key, cx);
        assert_eq!(root.session.as_ref(), Some(&view));
        assert_eq!(root.session_events.len(), 1);
    });
}

#[ev_gui::test]
fn close_tab_intercepts_clean_file_before_closing_session(cx: &mut TestAppContext) {
    let root = tabs_root(cx, 5..6);
    let key = ("mac".into(), format!("{:032x}", 5));
    let view = root.update(cx, |root, cx| {
        root.select_tab(&key, cx);
        let view = root.session.clone().unwrap();
        view.update(cx, |view, cx| view.show_file("a.rs", "clean".into(), cx));
        view
    });
    cx.run_until_parked();
    root.update(cx, |root, cx| {
        root.close_selected_tab(cx);
        assert_eq!(root.tabs.as_slice(), std::slice::from_ref(&key));
        assert_eq!(root.closed_tabs, Vec::<Key>::new());
        assert!(view.read(cx).file_editor().is_none());
        assert!(!view.read(cx).composer_hidden());
        root.close_selected_tab(cx);
        assert_eq!(root.tabs, Vec::<Key>::new());
        assert_eq!(root.closed_tabs, [key]);
    });
}

#[ev_gui::test]
fn close_tab_keeps_dirty_independent_file_and_session(cx: &mut TestAppContext) {
    let root = tabs_root(cx, 5..6);
    let key = ("mac".into(), format!("{:032x}", 5));
    let view = root.update(cx, |root, cx| {
        root.select_tab(&key, cx);
        let view = root.session.clone().unwrap();
        view.update(cx, |view, cx| {
            view.show_file("a.rs", "draft".into(), cx);
            view.file_editor()
                .unwrap()
                .update(cx, |editor, cx| editor.saved("baseline".into(), cx));
        });
        view
    });
    cx.run_until_parked();
    root.update(cx, |root, cx| {
        root.close_selected_tab(cx);
        assert_eq!(root.tabs, std::slice::from_ref(&key));
        assert_eq!(root.closed_tabs, Vec::<Key>::new());
        assert!(
            !view.read(cx).composer_hidden(),
            "the independent file does not cover the composer"
        );
        assert!(view.read(cx).dirty_file(cx));
        assert_eq!(root.workbench.focused, Some(Surface::File { owner: key }));
    });
}

#[ev_gui::test]
fn native_close_tab_action_closes_the_visible_draft_first(cx: &mut TestAppContext) {
    let (root, cx) = cx.add_window_view(|window, cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
        root.watch_window(window, cx);
        root
    });
    let view = root.update(cx, |root, cx| {
        root.select_tab(&("mac".into(), format!("{:032x}", 5)), cx);
        let view = root.session.clone().unwrap();
        view.update(cx, |view, cx| view.prefill("original", cx));
        view
    });
    cx.update(|window, cx| {
        cx.bind_keys(crate::editor::bindings());
        cx.bind_keys(crate::file_editor::bindings());
        cx.bind_keys(crate::draft_editor::bindings());
        cx.bind_keys([ev_gui::KeyBinding::new(
            "ctrl-g",
            crate::editor::EditDraft,
            Some("Editor && Composer"),
        )]);
        view.read(cx).focus_box(window, cx);
    });
    cx.simulate_keystrokes("ctrl-g i");
    cx.simulate_input("retained ");
    // macOS menu accelerators dispatch the menu action, not the local binding.
    cx.dispatch_action(super::super::CloseTab);
    cx.run_until_parked();
    root.read_with(cx, |root, _| assert_eq!(root.tabs.len(), 1));
    assert!(cx.debug_bounds("draft-close-confirmation").is_some());
    view.read_with(cx, |view, cx| {
        assert!(view.dirty_draft(cx));
        assert_eq!(view.box_text(cx), "original");
    });
}

#[ev_gui::test]
fn selected_creation_opens_once_and_requests_composer_focus(cx: &mut TestAppContext) {
    let root = cx.new(|cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.take_listing(
            Ok(fixture::listing(std::iter::once(fixture::session(5)))),
            cx,
        );
        root
    });
    root.update(cx, |root, cx| {
        root.select_tab(&("mac".into(), format!("{:032x}", 5)), cx);
        root.session.clone().unwrap().update(cx, |_, cx| {
            cx.emit(crate::session::NewSession(crate::session::OpenSession {
                machine: "mac".into(),
                session: "created".into(),
            }));
        });
    });
    cx.run_until_parked();
    root.update(cx, |root, cx| {
        assert_eq!(root.selected, Some(("mac".into(), "created".into())));
        assert_eq!(
            root.composer_focus,
            root.session.as_ref().map(ev_gui::Entity::entity_id)
        );
        let current = root.session.clone();
        root.open_new(
            &crate::session::OpenSession {
                machine: "mac".into(),
                session: "created".into(),
            },
            cx,
        );
        assert_eq!(root.session, current);
        assert_eq!(root.tabs.len(), 2);
        root.cycle_tab(Direction::Previous, cx);
        assert_eq!(root.selected, Some(("mac".into(), format!("{:032x}", 5))));
        root.cycle_tab(Direction::Next, cx);
        assert_eq!(root.session, current);
    });
}

#[ev_gui::test]
fn dragging_session_and_file_with_same_owner_keeps_surface_identity(cx: &mut TestAppContext) {
    let key: Key = ("mac".into(), format!("{:032x}", 5));
    let (root, cx) = cx.add_window_view(|_, cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
        root.select_tab(&key, cx);
        root.session.as_ref().unwrap().update(cx, |view, cx| {
            view.show_file("CONTRIBUTING.md", "contribution guide".into(), cx);
        });
        root
    });
    cx.run_until_parked();
    root.update(cx, |root, cx| {
        root.workbench.beside(Surface::File { owner: key.clone() });
        assert_eq!(root.workbench.columns.len(), 2);
        cx.notify();
    });
    let modifiers = ev_gui::Modifiers::default();
    for (selector, expected) in [
        (
            "peer-tab-00000000000000000000000000000005",
            Surface::Session(key.clone()),
        ),
        (
            "file-tab-00000000000000000000000000000005",
            Surface::File { owner: key.clone() },
        ),
    ] {
        cx.redraw();
        let from = cx.debug_bounds(selector).unwrap().center();
        let to = ev_gui::point(from.x + px(20.), from.y);
        cx.simulate_mouse_move(from, None, modifiers);
        cx.simulate_mouse_down(from, ev_gui::MouseButton::Left, modifiers);
        cx.simulate_mouse_move(to, Some(ev_gui::MouseButton::Left), modifiers);
        cx.update(|_, cx| {
            let drag = cx
                .active_drag::<super::super::workbench_ui::PaneTab>()
                .unwrap();
            assert_eq!(drag.0, expected);
            assert_ne!(
                drag.0,
                match &expected {
                    Surface::Session(key) => Surface::File { owner: key.clone() },
                    Surface::File { owner }
                    | Surface::Terminal { owner, .. }
                    | Surface::Changes { owner } => {
                        Surface::Session(owner.clone())
                    }
                }
            );
        });
        cx.simulate_keystrokes("escape");
        assert!(cx.update(|_, cx| {
            cx.active_drag::<super::super::workbench_ui::PaneTab>()
                .is_none()
        }));
        cx.simulate_mouse_up(to, ev_gui::MouseButton::Left, modifiers);
    }
}

/// A drop in a pane's outer third gives the tab its own column; the middle
/// third keeps moving it into that column.
#[ev_gui::test]
fn dropping_a_tab_outside_the_middle_splits_the_column(cx: &mut TestAppContext) {
    let key: Key = ("mac".into(), format!("{:032x}", 5));
    let (root, cx) = cx.add_window_view(|_, cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
        root.select_tab(&key, cx);
        root.session.as_ref().unwrap().update(cx, |view, cx| {
            view.show_file("CONTRIBUTING.md", "contribution guide".into(), cx);
        });
        root
    });
    cx.run_until_parked();
    root.update(cx, |root, _| {
        root.workbench.open_file(&key);
        assert_eq!(root.workbench.columns.len(), 1);
    });
    let modifiers = ev_gui::Modifiers::default();
    let drag = |cx: &mut ev_gui::VisualTestContext, to: ev_gui::Point<ev_gui::Pixels>| {
        cx.redraw();
        let from = cx
            .debug_bounds("file-tab-00000000000000000000000000000005")
            .unwrap()
            .center();
        cx.simulate_mouse_move(from, None, modifiers);
        cx.simulate_mouse_down(from, ev_gui::MouseButton::Left, modifiers);
        cx.simulate_mouse_move(
            ev_gui::point(from.x + px(20.), from.y),
            Some(ev_gui::MouseButton::Left),
            modifiers,
        );
        cx.simulate_mouse_move(to, Some(ev_gui::MouseButton::Left), modifiers);
        cx.run_until_parked();
        cx.redraw();
    };

    // the middle of the pane means "into this column", which a tab already in
    // it does not need, so nothing is offered there.
    let column = root.read_with(cx, |root, _| root.workbench.columns[0].id);
    // the fixture opens one column, whose id is the first the workbench hands out.
    let bounds = cx.debug_bounds("peer-column-1").unwrap();
    drag(cx, bounds.center());
    root.read_with(cx, |root, _| assert_eq!(root.tab_destination, None));
    cx.simulate_mouse_up(bounds.center(), ev_gui::MouseButton::Left, modifiers);
    root.read_with(cx, |root, _| assert_eq!(root.workbench.columns.len(), 1));

    // its outer third splits: the file gets a column of its own on that side.
    drag(
        cx,
        ev_gui::point(bounds.right() - px(24.), bounds.center().y),
    );
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.tab_destination,
            Some(super::super::TabDestination::Split {
                column,
                side: super::super::workbench::Side::Right,
            })
        );
    });
    // where it sits, not only that it laid out: the right half, below the
    // bar and the strip that keep meaning "into this column".
    let overlay = cx
        .debug_bounds("split-overlay")
        .expect("the split is shown");
    assert!(
        (overlay.left() - bounds.center().x).abs() < px(1.)
            && overlay.right() == bounds.right()
            && overlay.top() == bounds.top() + px(theme::BAR + theme::TABS),
        "the overlay covers the right half under the strip: {overlay:?} of {bounds:?}",
    );
    cx.simulate_mouse_up(
        ev_gui::point(bounds.right() - px(24.), bounds.center().y),
        ev_gui::MouseButton::Left,
        modifiers,
    );
    root.read_with(cx, |root, _| {
        assert_eq!(root.workbench.columns.len(), 2);
        assert_eq!(
            root.workbench.columns[1].active,
            Some(Surface::File { owner: key.clone() })
        );
        assert_eq!(
            root.workbench.columns[0].tabs,
            [Surface::Session(key.clone())],
            "the session keeps its column",
        );
    });
}

/// The layout a new window opens in: one column, a session showing, a second
/// session tab beside it. Dragging that tab to the pane's right third is the
/// gesture this feature exists for, and it must split there too.
#[ev_gui::test]
fn two_sessions_in_one_column_split_into_two_panes(cx: &mut TestAppContext) {
    let session = |i: usize| -> Key { ("mac".into(), format!("{i:032x}")) };
    let (root, cx) = cx.add_window_view(|_, cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
        root.select_tab(&("mac".into(), format!("{:032x}", 5)), cx);
        root.select_tab(&("mac".into(), format!("{:032x}", 6)), cx);
        root.select_tab(&("mac".into(), format!("{:032x}", 5)), cx);
        root
    });
    cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
    cx.run_until_parked();
    cx.redraw();
    root.read_with(cx, |root, _| {
        assert_eq!(root.workbench.columns.len(), 1);
        assert_eq!(root.workbench.columns[0].tabs.len(), 2);
    });
    let modifiers = ev_gui::Modifiers::default();
    let from = cx.debug_bounds("conversation-tab-1").unwrap().center();
    cx.simulate_mouse_move(from, None, modifiers);
    cx.simulate_mouse_down(from, ev_gui::MouseButton::Left, modifiers);
    cx.simulate_mouse_move(
        ev_gui::point(from.x + px(20.), from.y),
        Some(ev_gui::MouseButton::Left),
        modifiers,
    );
    cx.update(|_, cx| {
        assert!(
            cx.active_drag::<super::super::workbench_ui::PaneTab>()
                .is_some(),
            "the drag started",
        );
    });
    // a drag lays the lone column out as a pane, which moves the inspector
    // out of the session view: aim at the pane as it is now.
    cx.run_until_parked();
    cx.redraw();
    let pane = cx
        .debug_bounds("peer-column-1")
        .expect("a drag lays the column out as a pane");
    let to = ev_gui::point(pane.right() - px(40.), pane.center().y);
    cx.simulate_mouse_move(to, Some(ev_gui::MouseButton::Left), modifiers);
    cx.run_until_parked();
    cx.redraw();
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.tab_destination,
            Some(super::super::TabDestination::Split {
                column: 1,
                side: super::super::workbench::Side::Right,
            })
        );
    });
    let overlay = cx
        .debug_bounds("split-overlay")
        .expect("the split is shown");
    assert!(
        (overlay.left() - pane.center().x).abs() < px(1.) && overlay.right() == pane.right(),
        "the overlay covers the right half: {overlay:?} of {pane:?}",
    );
    cx.simulate_mouse_up(to, ev_gui::MouseButton::Left, modifiers);
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.workbench.columns.len(),
            2,
            "{:?}",
            root.workbench.columns
        );
        assert_eq!(
            root.workbench.columns[1].tabs,
            [Surface::Session(session(6))],
            "the dragged session has the right pane to itself",
        );
        assert_eq!(
            root.workbench.columns[0].tabs,
            [Surface::Session(session(5))]
        );
    });
}

/// The bar and the tab strip mean "into this column" everywhere along them, and
/// a tab alone in its column has nothing to split from: neither may open a
/// column. The first is what a press that wobbles past the drag threshold
/// on a tab does.
#[ev_gui::test]
fn the_strip_and_a_lone_tab_never_split(cx: &mut TestAppContext) {
    let session = |i: usize| -> Key { ("mac".into(), format!("{i:032x}")) };
    let (root, cx) = cx.add_window_view(|_, cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
        for i in [5, 6, 7, 5] {
            root.select_tab(&session(i), cx);
        }
        root.workbench.beside(&session(7));
        root
    });
    cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
    cx.run_until_parked();
    cx.redraw();
    let before = root.read_with(cx, |root, _| root.workbench.clone());
    assert_eq!(before.columns.len(), 2);
    let modifiers = ev_gui::Modifiers::default();
    let drag = |cx: &mut ev_gui::VisualTestContext,
                tab: &str,
                to: fn(
        ev_gui::Bounds<ev_gui::Pixels>,
        ev_gui::Point<ev_gui::Pixels>,
    ) -> ev_gui::Point<ev_gui::Pixels>,
                column: &str| {
        cx.redraw();
        let from = cx.debug_bounds(tab.to_owned().leak()).unwrap().center();
        let pane = cx.debug_bounds(column.to_owned().leak()).unwrap();
        cx.simulate_mouse_move(from, None, modifiers);
        cx.simulate_mouse_down(from, ev_gui::MouseButton::Left, modifiers);
        let at = to(pane, from);
        cx.simulate_mouse_move(at, Some(ev_gui::MouseButton::Left), modifiers);
        cx.run_until_parked();
        cx.redraw();
        let destination = root.read_with(cx, |root, _| root.tab_destination);
        cx.simulate_mouse_up(at, ev_gui::MouseButton::Left, modifiers);
        cx.run_until_parked();
        destination
    };

    // a press on a tab in the left third of its column, moved 3 points: a
    // sloppy click, not a request for a new column.
    let wobble = drag(
        cx,
        "peer-tab-00000000000000000000000000000005",
        |_, from| ev_gui::point(from.x + px(3.), from.y),
        "peer-column-1",
    );
    assert_eq!(wobble, None, "a click that wobbles offers nothing");

    // the far right of a column's strip is still the strip.
    let strip = drag(
        cx,
        "peer-tab-00000000000000000000000000000005",
        |pane, from| ev_gui::point(pane.right() - px(20.), from.y),
        "peer-column-2",
    );
    assert_eq!(
        strip,
        Some(super::super::TabDestination::Column(2)),
        "the strip moves the tab, wherever along it the drop is",
    );
    let after = root.read_with(cx, |root, _| root.workbench.clone());
    assert_eq!(after.columns.len(), 2, "the strip never opens a column");

    // the move left session 6 alone in the first column, with nothing to
    // split from.
    root.read_with(cx, |root, _| {
        assert_eq!(
            root.workbench.columns[0].tabs,
            [Surface::Session(session(6))]
        );
    });
    let lone = drag(
        cx,
        "peer-tab-00000000000000000000000000000006",
        |pane, _| ev_gui::point(pane.right() - px(40.), pane.center().y),
        "peer-column-1",
    );
    assert_ne!(
        lone.map(|at| matches!(at, super::super::TabDestination::Split { .. })),
        Some(true),
        "a lone tab is not offered a split of its own column",
    );
    root.read_with(cx, |root, _| {
        let ids: Vec<_> = root.workbench.columns.iter().map(|c| c.id).collect();
        assert_eq!(ids, [1, 2], "no column was renumbered");
    });
}

#[test]
fn shell_exit_codes_close_terminal_and_restore_session_focus() {
    for code in [0, 1, 130] {
        let mut cx = TestAppContext::single();
        let root = tabs_root(&mut cx, 5..6);
        root.update(&mut cx, |root, cx| {
            let key = ("mac".into(), format!("{:032x}", 5));
            root.select_tab(&key, cx);
            let surface = root.workbench.open_terminal(&key, "test-terminal".into());
            root.activate_surface(&surface, cx);
            root.composer_focus = None;
            root.terminal_ended(&surface, Some(ev_view_terminal::Ending::Code(code)), cx);
            assert_eq!(
                root.workbench.focused,
                Some(Surface::Session(key)),
                "exit {code}"
            );
            assert!(root.composer_focus.is_some());
        });
    }
}

#[ev_gui::test]
fn background_terminal_exit_preserves_session_keyboard_focus(cx: &mut TestAppContext) {
    use ev_gui::Focusable as _;

    let key: Key = ("mac".into(), format!("{:032x}", 5));
    let (root, cx) = cx.add_window_view(|_, cx| {
        let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
        root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
        root.select_tab(&key, cx);
        root
    });
    let surface = root.update(cx, |root, cx| {
        let surface = root
            .workbench
            .open_terminal(&key, "background-terminal".into());
        root.select_tab(&key, cx);
        root.focus_composer(cx);
        surface
    });
    cx.update(|window, cx| {
        window.draw(cx).clear();
        window.draw(cx).clear();
        let editor = root
            .read(cx)
            .session
            .as_ref()
            .unwrap()
            .read(cx)
            .composer_editor();
        assert!(editor.read(cx).focus_handle(cx).is_focused(window));
    });
    root.update(cx, |root, cx| {
        root.terminal_ended(&surface, Some(ev_view_terminal::Ending::Code(130)), cx);
        assert_eq!(root.workbench.focused, Some(Surface::Session(key.clone())));
        assert!(
            !root
                .workbench
                .columns
                .iter()
                .any(|column| column.tabs.contains(&surface))
        );
    });
    cx.update(|window, cx| {
        window.draw(cx).clear();
        window.draw(cx).clear();
        let editor = root
            .read(cx)
            .session
            .as_ref()
            .unwrap()
            .read(cx)
            .composer_editor();
        assert!(editor.read(cx).focus_handle(cx).is_focused(window));
    });
}

#[test]
fn signal_exit_keeps_terminal_open() {
    let mut cx = TestAppContext::single();
    let root = tabs_root(&mut cx, 5..6);
    root.update(&mut cx, |root, cx| {
        let key = ("mac".into(), format!("{:032x}", 5));
        root.select_tab(&key, cx);
        let surface = root.workbench.open_terminal(&key, "test-terminal".into());
        root.activate_surface(&surface, cx);
        for ending in [None, Some(ev_view_terminal::Ending::Signal)] {
            root.terminal_ended(&surface, ending, cx);
            assert_eq!(root.workbench.focused, Some(surface.clone()));
        }
    });
}

#[test]
fn closing_terminal_is_immediate_but_failure_keeps_retry_identity() {
    let mut cx = TestAppContext::single();
    let root = tabs_root(&mut cx, 5..6);
    root.update(&mut cx, |root, cx| {
        let key = ("mac".into(), format!("{:032x}", 5));
        root.select_tab(&key, cx);
        let surface = root.workbench.open_terminal(&key, "b".repeat(32));
        root.activate_surface(&surface, cx);
        root.composer_focus = None;
        root.close_surface(&surface, cx);
        // the close request is in flight; the reader does not wait for it
        assert!(
            !root.workbench.contains(&surface),
            "the tab goes as soon as the reader closes it"
        );
        assert_eq!(root.workbench.focused, Some(Surface::Session(key)));
        assert!(
            root.composer_focus.is_some(),
            "keyboard focus returns to the composer without a round trip"
        );
        let saved = root.saved_workbench();
        assert!(saved.contains(&surface), "quit must retain the pending ID");
        let restored: crate::root::workbench::Workbench =
            serde_json::from_slice(&serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(restored.contains(&surface));
        assert_eq!(saved.focused, root.workbench.focused);
        assert_eq!(
            root.composer_focus,
            root.session.as_ref().map(ev_gui::Entity::entity_id)
        );
    });
    cx.run_until_parked();
    root.update(&mut cx, |root, cx| {
        let key = ("mac".into(), format!("{:032x}", 5));
        let surface = Surface::Terminal {
            owner: key.clone(),
            id: "b".repeat(32),
        };
        assert!(
            root.workbench.contains(&surface),
            "a failed request restores a background tab for retry"
        );
        assert_eq!(root.workbench.focused, Some(Surface::Session(key)));
        assert!(root.closing_terminals.is_empty());
        assert!(root.inbox.read(cx).all().any(|(_, report)| {
            report.title == "Terminal close uncertain" && report.detail.contains("again to retry")
        }));
    });
}

fn terminal_close_server(
    statuses: Vec<u16>,
) -> (
    ev_client::Client,
    std::sync::mpsc::Sender<()>,
    std::thread::JoinHandle<Vec<String>>,
) {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::time::{Duration, Instant};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = ev_client::Client::new(
        ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "viewer",
    );
    let (release, gate) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        gate.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut requests = Vec::new();
        for status in statuses {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(_) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(error) => panic!("accept: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            requests.push(request.trim().to_string());
            loop {
                let mut header = String::new();
                assert_ne!(reader.read_line(&mut header).unwrap(), 0);
                if header == "\r\n" {
                    break;
                }
            }
            write!(
                stream,
                "HTTP/1.1 {status} Synthetic\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            )
            .unwrap();
        }
        requests
    });
    (client, release, worker)
}

#[test]
fn terminal_close_retries_only_transient_failures_and_preserves_navigation() {
    for (statuses, cancelled) in [
        (vec![200], false),
        (vec![503, 200], false),
        (vec![403], false),
        (vec![503, 503], false),
        (vec![503, 503], true),
    ] {
        let failed = *statuses.last().unwrap() != 200 && !cancelled;
        let attempts = statuses.len();
        let (client, release, worker) = terminal_close_server(statuses);
        let mut cx = TestAppContext::single();
        let root = tabs_root(&mut cx, 5..8);
        let owner = ("mac".into(), format!("{:032x}", 5));
        let other = ("mac".into(), format!("{:032x}", 6));
        let id = "b".repeat(32);
        let surface = Surface::Terminal {
            owner: owner.clone(),
            id: id.clone(),
        };
        let pane = cx.new(|cx| {
            ev_view_terminal::Terminal::remote(
                cx,
                ev_view_terminal::Origin {
                    session_machine: "mac".into(),
                    directory: "/synthetic".into(),
                },
                ev_view_terminal::screen::Size { cols: 80, rows: 24 },
                ev_view_terminal::Metrics::default(),
            )
        });
        root.update(&mut cx, |root, cx| {
            root.select_tab(&other, cx);
            root.select_tab(&owner, cx);
            root.workbench.open_terminal(&owner, id.clone());
            root.terminals.insert(id.clone(), pane.clone());
            root.activate_surface(&surface, cx);
            root.machines.as_mut().unwrap()[0].server.client = client;
            root.close_surface(&surface, cx);
            root.close_surface(&surface, cx);
            assert!(!root.workbench.contains(&surface));
            assert!(matches!(root.workbench.focused, Some(Surface::Session(_))));
            assert!(!root.terminals.contains_key(&id));
            root.select_tab(&other, cx);
            if cancelled {
                // owner archive/deletion has already made recovery obsolete.
                root.closing_terminals.clear();
            }
        });
        release.send(()).unwrap();
        cx.run_until_parked();
        let requests = worker.join().unwrap();
        assert_eq!(
            requests,
            vec![format!("DELETE /v1/terminals/{id} HTTP/1.1"); attempts]
        );
        root.update(&mut cx, |root, cx| {
            assert!(root.closing_terminals.is_empty());
            assert_eq!(root.workbench.contains(&surface), failed);
            assert_eq!(
                root.terminals.get(&id).map(ev_gui::Entity::entity_id),
                failed.then(|| pane.entity_id())
            );
            assert_eq!(root.saved_workbench().contains(&surface), failed);
            assert_eq!(
                root.workbench.focused,
                Some(Surface::Session(other.clone()))
            );
            assert_eq!(
                root.composer_focus,
                root.session.as_ref().map(ev_gui::Entity::entity_id)
            );
            assert_eq!(
                root.inbox
                    .read(cx)
                    .all()
                    .any(|(_, report)| report.title == "Terminal close uncertain"),
                failed
            );
        });
    }
}
