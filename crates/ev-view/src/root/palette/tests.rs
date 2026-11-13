use super::*;

struct Activations {
    sessions: Vec<Key>,
    _subscription: ev_gui::Subscription,
}

fn held_click_refresh(cx: &mut ev_gui::TestAppContext, items: Vec<Item>, expected: &[Key]) {
    let (palette, cx) = cx.add_window_view(|window, cx| {
        Palette::new(
            vec![session(1, "one"), session(2, "two"), session(3, "three")],
            Scope::All,
            window,
            cx,
        )
    });
    let activations = cx.new(|cx| Activations {
        sessions: Vec::new(),
        _subscription: cx.subscribe(&palette, |this: &mut Activations, _, event, _| {
            if let PaletteEvent::Run(Target::Session(key)) = event {
                this.sessions.push(key.clone());
            }
        }),
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let point = cx.debug_bounds("palette-row-1").unwrap().center();
    cx.simulate_mouse_down(
        point,
        ev_gui::MouseButton::Left,
        ev_gui::Modifiers::default(),
    );
    palette.update(cx, |palette, cx| palette.replace_items(items, false, cx));
    cx.update(|window, cx| window.draw(cx).clear());
    cx.simulate_mouse_up(
        point,
        ev_gui::MouseButton::Left,
        ev_gui::Modifiers::default(),
    );
    cx.run_until_parked();
    activations.read_with(cx, |activations, _| {
        assert_eq!(activations.sessions.as_slice(), expected);
    });
}

#[ev_gui::test]
fn a_held_click_activates_only_the_same_target(cx: &mut ev_gui::TestAppContext) {
    // reordered, then removed: another row sits under the press.
    held_click_refresh(
        cx,
        vec![session(2, "two"), session(1, "one"), session(3, "three")],
        &[],
    );
    held_click_refresh(cx, vec![session(1, "one"), session(3, "three")], &[]);
    // renamed: the row is still the one pressed.
    held_click_refresh(
        cx,
        vec![
            session(1, "one"),
            session(2, "renamed"),
            session(3, "three"),
        ],
        &[("mac".into(), format!("{:032x}", 2))],
    );
}

fn palette_root(cx: &mut ev_gui::TestAppContext) -> (Entity<Root>, &mut ev_gui::VisualTestContext) {
    let (_, rx) = async_channel::unbounded();
    cx.add_window_view(|_, cx| {
        Root::with_feed(
            rx,
            crate::attention::Seen::new(super::super::fixture::at(150)),
            cx,
        )
    })
}

fn command_from_independent_file(cx: &mut ev_gui::TestAppContext, closed: bool) {
    use super::super::{fixture, workbench::Surface};
    let (root, cx) = palette_root(cx);
    let owner: Key = ("mac".into(), format!("{:032x}", 5));
    let other: Key = ("mac".into(), format!("{:032x}", 6));
    cx.update(|window, cx| {
        crate::shortcuts::init(cx);
        super::super::window_keys::window_keys(&root.downgrade(), window.window_handle(), cx);
    });
    let view = root.update(cx, |root, cx| {
        root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
        root.select_tab(&owner, cx);
        let view = root.session.clone().unwrap();
        view.update(cx, |view, cx| {
            view.prefill("owner draft", cx);
            view.show_file("a.rs", "file draft".into(), cx);
            view.file_editor().unwrap().update(cx, |editor, cx| {
                editor.saved("baseline".into(), cx);
            });
        });
        view
    });
    cx.run_until_parked();
    let file = Surface::File {
        owner: owner.clone(),
    };
    root.update(cx, |root, cx| {
        root.workbench
            .move_to_column(super::super::workbench::Direction::Previous);
        root.select_tab(&other, cx);
        root.retained[&other].update(cx, |view, cx| view.prefill("other draft", cx));
        if closed {
            root.close_tab(&owner, cx);
        }
        root.activate_surface(&file, cx);
        root.focus_composer(cx);
        assert!(!root.workbench.visible(&owner));
    });
    cx.run_until_parked();
    let editor = view.read_with(cx, |view, _| view.file_editor().unwrap());
    let placement = root.read_with(cx, |root, _| {
        let column = root
            .workbench
            .columns
            .iter()
            .find(|c| c.tabs.contains(&file))
            .unwrap();
        (
            column.id,
            column.tabs.iter().position(|tab| tab == &file).unwrap(),
        )
    });
    cx.simulate_keystrokes("cmd-k");
    cx.run_until_parked();
    cx.update(|window, cx| {
        root.update(cx, |root, cx| {
            let State::Open(palette, _) = &root.palette else {
                panic!("Cmd-K did not open the palette")
            };
            let palette = palette.clone();
            root.palette_event(
                &palette,
                &PaletteEvent::Run(Target::Command("/model")),
                window,
                cx,
            );
            assert_eq!(
                root.workbench.focused,
                Some(Surface::Session(owner.clone()))
            );
            assert!(root.workbench.visible(&owner));
            assert_eq!(root.session.as_ref(), Some(&view));
            assert_eq!(view.read(cx).capture_local(cx).1, "/model ");
            assert_eq!(
                root.retained[&other].read(cx).capture_local(cx).1,
                "other draft"
            );
            assert_eq!(view.read(cx).file_editor().unwrap(), editor);
            assert_eq!(editor.read(cx).text(), "file draft");
            assert!(view.read(cx).dirty_file(cx));
            let column = root
                .workbench
                .columns
                .iter()
                .find(|c| c.tabs.contains(&file))
                .unwrap();
            assert_eq!(
                (
                    column.id,
                    column.tabs.iter().position(|tab| tab == &file).unwrap()
                ),
                placement
            );
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear();
        assert!(view.read(cx).box_focused(window, cx));
    });
    assert!(cx.debug_bounds("session-composer").is_some());
}

#[ev_gui::test]
fn independent_file_command_reveals_a_hidden_or_closed_owner(cx: &mut ev_gui::TestAppContext) {
    command_from_independent_file(cx, false);
    command_from_independent_file(cx, true);
}

#[ev_gui::test]
fn stale_palette_events_and_changed_context_cannot_activate(cx: &mut ev_gui::TestAppContext) {
    let (root, cx) = palette_root(cx);
    let old = cx.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.palette = State::Wanted(Scope::All);
            root.open_wanted_palette(window, cx);
            let State::Open(palette, _) = &root.palette else {
                panic!("palette did not open")
            };
            palette.clone()
        })
    });
    cx.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.palette = State::Closed;
            root.palette_event(
                &old,
                &PaletteEvent::Run(Target::Machine("mac".into())),
                window,
                cx,
            );
            assert!(root.page.is_none());
            root.palette = State::Wanted(Scope::All);
            root.open_wanted_palette(window, cx);
            root.palette_event(&old, &PaletteEvent::Close, window, cx);
            assert!(
                root.palette.is_open(),
                "a previous palette cannot close its replacement"
            );
            let State::Open(active, _) = &root.palette else {
                unreachable!()
            };
            let active = active.clone();
            active.update(cx, |palette, _| {
                palette.context = Some(("mac".into(), "old-session".into()));
            });
            assert!(!root.active_palette(&active, cx));
            root.palette_event(
                &active,
                &PaletteEvent::Run(Target::File("src/main.rs".into())),
                window,
                cx,
            );
            root.open_wanted_palette(window, cx);
            assert!(
                !root.palette.is_open(),
                "all session-context changes dismiss the palette"
            );
        });
    });
}

#[ev_gui::test]
fn listing_refresh_changes_candidates_without_changing_enter_target(
    cx: &mut ev_gui::TestAppContext,
) {
    let (root, cx) = palette_root(cx);
    cx.update(|window, cx| {
        root.update(cx, |root, cx| {
            root.machines = Ok(super::super::fixture::listing(
                (5..8).map(super::super::fixture::session),
            ));
            root.palette = State::Wanted(Scope::All);
            root.open_wanted_palette(window, cx);
            let State::Open(palette, _) = &root.palette else {
                unreachable!()
            };
            let palette = palette.clone();
            let before = palette.read(cx).selected_identity();
            let mut listing =
                super::super::fixture::listing((5..9).map(super::super::fixture::session));
            listing[0].sessions_mut().unwrap()[0].title = "Renamed session".into();
            root.take_listing(Ok(listing), cx);
            assert_eq!(palette.read(cx).selected_identity(), before);
            assert!(
                palette
                    .read(cx)
                    .items
                    .iter()
                    .any(|item| item.label.as_ref() == "Renamed session")
            );
            assert!(
                palette
                    .read(cx)
                    .items
                    .iter()
                    .any(|item| item.label.starts_with("Session 8"))
            );
        });
    });
}

#[ev_gui::test]
fn scope_keyboard_shortcut_and_short_window_layout(cx: &mut ev_gui::TestAppContext) {
    let items = (0..64)
        .map(|i| session(i, &format!("Session {i}")))
        .collect();
    let (palette, cx) =
        cx.add_window_view(|window, cx| Palette::new(items, Scope::All, window, cx));
    cx.update(|window, cx| {
        cx.bind_keys(crate::editor::bindings());
        window.draw(cx).clear();
    });
    cx.simulate_keystrokes("ctrl-2");
    cx.run_until_parked();
    assert_eq!(
        palette.read_with(cx, |palette, _| palette.effective_scope),
        Scope::Sessions
    );
    for (width, height) in [(700., 240.), (400., 320.), (700., 700.)] {
        cx.simulate_resize(ev_gui::size(px(width), px(height)));
        cx.update(|window, cx| window.draw(cx).clear());
        let bounds = cx.debug_bounds("palette").unwrap();
        assert!(
            bounds.bottom() <= px(height),
            "palette overflows short window: {bounds:?}"
        );
        assert!(
            bounds.right() <= px(width),
            "palette overflows narrow window: {bounds:?}"
        );
        let row = cx.debug_bounds("palette-row-0").unwrap();
        assert!(
            (row.size.width - bounds.size.width).abs() <= px(2.),
            "rows must fill the palette: {row:?}, {bounds:?}"
        );
    }
}

fn session(i: usize, label: &str) -> Item {
    Item::new(
        "Session",
        label.into(),
        "ev on mac".into(),
        Target::Session(("mac".into(), format!("{i:032x}"))),
    )
}

fn labels(palette: &Palette) -> Vec<&str> {
    palette
        .shown
        .iter()
        .map(|&i| palette.items[i].label.as_ref())
        .collect()
}

#[test]
fn prefixes_are_explicit_and_unknown_colons_remain_text() {
    assert_eq!(
        scoped_query(" ACTION: toggle changes"),
        (Some(Scope::Actions), "toggle changes")
    );
    assert_eq!(
        scoped_query("file:src/main"),
        (Some(Scope::Files), "src/main")
    );
    assert_eq!(scoped_query("https://example"), (None, "https://example"));
    assert_eq!(scoped_query("src/name:thing"), (None, "src/name:thing"));
}

#[test]
fn file_rows_preserve_paths_and_normalize_only_search_fields() {
    for (path, name, dir, key) in [
        ("Makefile", "Makefile", "", "makefile"),
        ("src/Main.rs", "Main.rs", "src", "src/main.rs"),
        ("資料/ÉTAT.rs", "ÉTAT.rs", "資料", "資料/état.rs"),
        (
            "a directory/a file.rs",
            "a file.rs",
            "a directory",
            "a directory/a file.rs",
        ),
    ] {
        let item = file_item(path.into());
        assert_eq!(item.kind, "File");
        assert_eq!(item.label.as_ref(), name);
        assert_eq!(item.detail.as_ref(), dir);
        assert_eq!(item.key, key);
        assert_eq!(item.context.as_ref(), path);
        assert!(matches!(item.target, Target::File(ref p) if p == path));
    }
    let item = file_item("view/src/main.rs".into());
    assert!(search::rank(&item.name_key, &item.key, &Query::new("src/main")).is_some());
}

#[ev_gui::test]
fn every_ranked_result_is_reachable_and_query_edits_reset_selection(
    cx: &mut ev_gui::TestAppContext,
) {
    let items = (0..64)
        .map(|i| session(i, &format!("Session {i}")))
        .collect();
    let (palette, cx) =
        cx.add_window_view(|window, cx| Palette::new(items, Scope::All, window, cx));
    palette.update(cx, |palette, cx| {
        assert_eq!(palette.shown.len(), 64);
        palette.move_by(12, cx);
        assert_eq!(palette.selected, Some(12));
        assert_eq!(
            palette.selected_identity(),
            Some(Target::Session(("mac".into(), format!("{:032x}", 12))))
        );
        palette.move_by(64, cx);
        assert_eq!(palette.selected, Some(12));
        palette.filter("session 63");
        assert_eq!(labels(palette), ["Session 63"]);
        assert_eq!(palette.selected, Some(0));
        palette.filter("missing");
        palette.move_by(1, cx);
        assert_eq!(palette.selected, None);
    });
}

#[ev_gui::test]
fn empty_defaults_mix_categories_but_explicit_search_finds_hidden_sessions(
    cx: &mut ev_gui::TestAppContext,
) {
    let mut items: Vec<_> = (0..20)
        .map(|i| session(i, &format!("Session {i}")))
        .collect();
    items[0].hide_default = true;
    items[1].hide_default = true;
    items.push(Item::new(
        "Command",
        "/help".into(),
        "Help".into(),
        Target::Command("/help"),
    ));
    items.push(Item::new(
        "Action",
        "Toggle Changes".into(),
        "cmd-shift-c".into(),
        Target::Action(std::rc::Rc::new(crate::session::ToggleChanges)),
    ));
    items.push(Item::new(
        "Machine",
        "mac".into(),
        "machine page".into(),
        Target::Machine("mac".into()),
    ));
    let (palette, cx) =
        cx.add_window_view(|window, cx| Palette::new(items, Scope::All, window, cx));
    palette.update(cx, |palette, _| {
        assert_eq!(
            &labels(palette)[..4],
            ["Session 2", "Toggle Changes", "/help", "mac"]
        );
        palette.filter("session 0");
        assert_eq!(labels(palette)[0], "Session 0");
        palette.filter("action: changes");
        assert_eq!(labels(palette), ["Toggle Changes"]);
        palette.filter("machine: mac");
        assert_eq!(labels(palette), ["mac"]);
    });
}

#[ev_gui::test]
fn caret_notifications_do_not_rearm_a_removed_target(cx: &mut ev_gui::TestAppContext) {
    let (palette, cx) = cx.add_window_view(|window, cx| {
        Palette::new(
            vec![session(1, "Session one"), session(2, "Session two")],
            Scope::All,
            window,
            cx,
        )
    });
    palette.update(cx, |palette, cx| {
        palette
            .query
            .update(cx, |editor, cx| editor.set_text("session", cx));
    });
    cx.run_until_parked();
    palette.update(cx, |palette, cx| {
        palette.move_by(1, cx);
        palette.replace_items(vec![session(1, "Session one")], false, cx);
        assert!(palette.disarmed);
    });
    cx.update(|window, cx| {
        cx.bind_keys(crate::editor::bindings());
        window.draw(cx).clear();
    });
    cx.simulate_keystrokes("cmd-left");
    cx.run_until_parked();
    palette.read_with(cx, |palette, _| {
        assert!(
            palette.disarmed,
            "moving the query caret is not a new result choice"
        );
        assert_eq!(palette.selected, None);
    });
}

#[ev_gui::test]
fn refresh_preserves_identity_and_removal_disarms_enter(cx: &mut ev_gui::TestAppContext) {
    let (palette, cx) = cx.add_window_view(|window, cx| {
        Palette::new(
            vec![session(1, "one"), session(2, "two")],
            Scope::All,
            window,
            cx,
        )
    });
    palette.update(cx, |palette, cx| {
        palette.move_by(1, cx);
        let before = palette.selected_identity();
        palette.replace_items(vec![session(2, "renamed"), session(1, "one")], false, cx);
        assert_eq!(palette.selected_identity(), before);
        assert_eq!(palette.selected, Some(0));
        palette.replace_items(vec![session(1, "one")], false, cx);
        assert_eq!(palette.selected, None);
        assert!(palette.disarmed);
        palette.replace_items(vec![session(1, "one"), session(3, "three")], false, cx);
        assert_eq!(palette.selected, None);
        palette.move_by(1, cx);
        assert_eq!(palette.selected, Some(0));
        assert!(!palette.disarmed);
    });
}

#[ev_gui::test]
fn first_file_arrival_selects_a_match_but_never_rearms_a_removed_target(
    cx: &mut ev_gui::TestAppContext,
) {
    let (palette, cx) =
        cx.add_window_view(|window, cx| Palette::new(Vec::new(), Scope::Files, window, cx));
    palette.update(cx, |palette, cx| {
        palette
            .query
            .update(cx, |editor, cx| editor.set_text("main", cx));
        palette.filter("main");
        palette.set_files(Ok(vec![file_item("src/main.rs".into())]), cx);
        assert_eq!(labels(palette), ["main.rs"]);
        assert_eq!(palette.selected, Some(0));
        palette.set_files(Ok(Vec::new()), cx);
        assert!(palette.disarmed);
        palette.set_files(Ok(vec![file_item("test/main.rs".into())]), cx);
        assert_eq!(palette.selected, None);
    });
}

#[ev_gui::test]
fn files_request_is_lazy_once_per_palette_and_unavailable_without_session(
    cx: &mut ev_gui::TestAppContext,
) {
    let (palette, cx) =
        cx.add_window_view(|window, cx| Palette::new(Vec::new(), Scope::All, window, cx));
    palette.update(cx, |palette, cx| {
        palette.request_files(cx);
        assert_eq!(palette.files, Files::NotRequested);
        palette.filter("file:main");
        palette.request_files(cx);
        assert_eq!(palette.files, Files::Unavailable);
        assert!(palette.note().contains("Open a session"));
        palette.files = Files::NotRequested;
        palette.context = Some(("mac".into(), "session".into()));
        palette.request_files(cx);
        assert_eq!(palette.files, Files::Loading);
        palette.request_files(cx);
        assert_eq!(palette.files, Files::Loading);
        palette.set_files(Err("offline".into()), cx);
        assert_eq!(palette.note(), "offline");
        palette.request_files(cx);
        assert_eq!(palette.files, Files::Failed("offline".into()));
    });
}

#[ev_gui::test]
fn scope_controls_remove_prefix_and_keep_query_focus(cx: &mut ev_gui::TestAppContext) {
    let (palette, cx) = cx.add_window_view(|window, cx| {
        Palette::new(vec![session(1, "one")], Scope::All, window, cx)
    });
    palette.update(cx, |palette, cx| {
        palette
            .query
            .update(cx, |editor, cx| editor.set_text("action: one", cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        palette.update(cx, |palette, cx| {
            palette.choose_scope(Scope::Sessions, window, cx);
            assert_eq!(palette.query.read(cx).text(), "one");
            assert!(palette.query.focus_handle(cx).is_focused(window));
            assert_eq!(palette.effective_scope, Scope::Sessions);
            assert_eq!(labels(palette), ["one"]);
        });
    });
}

#[ev_gui::test]
fn listing_candidates_use_navigation_recency_and_human_project_context(
    cx: &mut ev_gui::TestAppContext,
) {
    let root = cx.new(|cx| {
        let (_, rx) = async_channel::unbounded();
        Root::with_feed(
            rx,
            crate::attention::Seen::new(super::super::fixture::at(150)),
            cx,
        )
    });
    root.update(cx, |root, cx| {
        let mut sessions: Vec<_> = (5..9).map(super::super::fixture::session).collect();
        sessions[1].parent = Some(ev_protocol::Parent {
            machine: "mac".into(),
            session: sessions[0].id.clone(),
            ..Default::default()
        });
        sessions[0].cwd = "/managed/01234567890123456789".into();
        let mut machines = super::super::fixture::listing(sessions.into_iter());
        // the catalog names the explicit project; no remote or directory does.
        machines[0].work_projects = Ok(super::super::fixture::work_projects());
        root.machines = Ok(machines);
        root.tab_used = vec![
            ("mac".into(), format!("{:032x}", 6)),
            ("mac".into(), format!("{:032x}", 8)),
        ];
        root.selected = Some(("mac".into(), format!("{:032x}", 8)));
        let items = root.palette_items(cx);
        let suggested_action = items
            .iter()
            .filter(|item| item.scope() == Scope::Actions)
            .min_by_key(|item| item.suggestion_priority())
            .unwrap();
        assert_eq!(suggested_action.label.as_ref(), "Open File");
        let sessions: Vec<_> = items
            .iter()
            .filter(|item| item.scope() == Scope::Sessions)
            .collect();
        assert_eq!(
            sessions[0].target,
            Target::Session(("mac".into(), format!("{:032x}", 8)))
        );
        assert_eq!(
            sessions[1].target,
            Target::Session(("mac".into(), format!("{:032x}", 6)))
        );
        assert!(sessions[0].hide_default);
        let item = sessions
            .iter()
            .find(|item| item.context.contains("01234567890123456789"))
            .unwrap();
        assert!(item.detail.contains("x/project-5"));
        assert!(!item.detail.contains("01234567890123456789"));
    });
}

#[ev_gui::test]
fn listing_refresh_does_not_reveal_the_selection(cx: &mut ev_gui::TestAppContext) {
    let (palette, cx) = cx.add_window_view(|window, cx| {
        Palette::new(
            (0..64)
                .map(|i| session(i, &format!("Session {i}")))
                .collect(),
            Scope::All,
            window,
            cx,
        )
    });
    palette.update(cx, |palette, cx| {
        let offset = ev_gui::point(px(0.), px(-720.));
        {
            let mut scroll = palette.scroll.0.borrow_mut();
            scroll.deferred_scroll_to_item = None;
            scroll.base_handle.set_offset(offset);
        }
        let selected = palette.selected_identity();
        palette.replace_items(
            (0..64)
                .map(|i| session(i, &format!("Renamed {i}")))
                .collect(),
            false,
            cx,
        );
        assert_eq!(palette.selected_identity(), selected);
        let scroll = palette.scroll.0.borrow();
        assert_eq!(scroll.base_handle.offset(), offset);
        assert!(scroll.deferred_scroll_to_item.is_none());
    });
}

#[ev_gui::test]
fn files_scope_listing_refresh_preserves_large_result_set(cx: &mut ev_gui::TestAppContext) {
    // mixed constructor input must also establish the stable file prefix.
    let mut items = vec![session(1, "one")];
    items.extend((0..50_000).map(|i| file_item(format!("src/needle_{i:05}.rs"))));
    items.push(session(2, "two"));
    let (palette, cx) =
        cx.add_window_view(|window, cx| Palette::new(items, Scope::Files, window, cx));
    palette.update(cx, |palette, cx| {
        palette.filter("needle");
        palette.move_by(123, cx);
        let selected = palette.selected_identity();
        let shown = palette.shown.clone();
        let shown_storage = palette.shown.as_ptr();
        let scored_storage = palette.scored.as_ptr();
        let offset = ev_gui::point(px(0.), px(-1440.));
        {
            let mut scroll = palette.scroll.0.borrow_mut();
            scroll.deferred_scroll_to_item = None;
            scroll.base_handle.set_offset(offset);
        }
        palette.replace_items(vec![session(3, "three")], false, cx);
        assert_eq!(palette.shown.len(), 50_000);
        assert_eq!(palette.shown, shown);
        assert_eq!(palette.shown.as_ptr(), shown_storage);
        assert_eq!(palette.scored.as_ptr(), scored_storage);
        assert_eq!(palette.selected, Some(123));
        assert_eq!(palette.selected_identity(), selected);
        assert!(!palette.disarmed);
        assert_eq!(palette.items.len(), 50_001);
        assert_eq!(palette.items[50_000].label.as_ref(), "three");
        let scroll = palette.scroll.0.borrow();
        assert_eq!(scroll.base_handle.offset(), offset);
        assert!(scroll.deferred_scroll_to_item.is_none());
    });
}

#[ev_gui::test]
fn mixed_refreshes_keep_partition_and_never_rearm_removed_files(cx: &mut ev_gui::TestAppContext) {
    let (palette, cx) = cx.add_window_view(|window, cx| {
        Palette::new(
            vec![session(1, "one"), session(2, "two")],
            Scope::All,
            window,
            cx,
        )
    });
    palette.update(cx, |palette, cx| {
        palette.move_by(1, cx);
        let selected = palette.selected_identity();
        for paths in [
            vec!["src/a.rs"],
            vec!["src/a.rs", "src/b.rs", "src/c.rs"],
            vec!["src/c.rs"],
        ] {
            palette.set_files(
                Ok(paths
                    .into_iter()
                    .map(|path| file_item(path.into()))
                    .collect()),
                cx,
            );
            assert_eq!(palette.selected_identity(), selected);
            let file_count = palette
                .items
                .partition_point(|item| item.scope() == Scope::Files);
            assert!(
                palette.items[file_count..]
                    .iter()
                    .all(|item| item.scope() != Scope::Files)
            );
        }
        palette.filter("file:");
        assert_eq!(labels(palette), ["c.rs"]);
        palette.set_files(Ok(Vec::new()), cx);
        assert!(palette.disarmed);
        palette.replace_items(vec![session(3, "three")], false, cx);
        assert!(palette.disarmed);
        assert_eq!(palette.selected, None);
        palette.set_files(Ok(vec![file_item("src/d.rs".into())]), cx);
        assert!(palette.disarmed);
        assert_eq!(palette.selected, None);
        palette.filter("");
        assert_eq!(labels(palette), ["three"]);
    });
}

#[ev_gui::test]
fn restrictive_query_extensions_agree_with_full_scans(cx: &mut ev_gui::TestAppContext) {
    let mut hidden = session(3, "foobar barman");
    hidden.hide_default = true;
    let (palette, cx) = cx.add_window_view(|window, cx| {
        Palette::new(
            vec![
                session(1, "foo bar"),
                session(2, "foo barman"),
                hidden,
                session(4, "İtem État"),
                file_item("foo/bar.rs".into()),
            ],
            Scope::All,
            window,
            cx,
        )
    });
    palette.update(cx, |palette, cx| {
        for query in [
            "",
            "f",
            "foo",
            "foo b",
            "foo bar",
            "foo barman",
            "foo",
            "bar foo",
            "file:f",
            "file:foo",
            "file:foo b",
            "session:i",
            "session:i\u{307}",
            "session:i\u{307}t",
            "",
            "foobar",
        ] {
            palette.filter(query);
            let narrowed = palette.shown.clone();
            palette.rank(query, false);
            assert_eq!(palette.shown, narrowed, "full scan for {query:?}");
        }
        // Replacing candidates always invalidates the restricted source.
        palette.filter("session:missing");
        palette.replace_items(vec![session(5, "missing destination")], false, cx);
        assert_eq!(labels(palette), ["missing destination"]);
        palette.filter("session:missing dest");
        assert_eq!(labels(palette), ["missing destination"]);
    });
}

#[ev_gui::test]
fn worker_palette_context_follows_local_and_remote_root_projects(cx: &mut ev_gui::TestAppContext) {
    use super::super::fixture;
    let root = cx.new(|cx| fixture::root(crate::attention::Seen::new(fixture::at(150)), cx));
    root.update(cx, |root, cx| {
        let mut parent = fixture::session(5);
        parent.project_id = Some("alpha".into());
        let mut worker = fixture::session(7);
        worker.project_id = None;
        worker.parent = Some(ev_protocol::Parent {
            session: parent.id.clone(),
            machine: "mac".into(),
            call: "c".into(),
        });
        let mut nested = fixture::session(8);
        nested.project_id = None;
        nested.parent = Some(ev_protocol::Parent {
            session: worker.id.clone(),
            machine: String::new(),
            call: "d".into(),
        });
        let mut machines = fixture::listing([parent, worker].into_iter());
        machines[0].work_projects = Ok([("alpha", "Research"), ("beta", "Delivery")]
            .map(|(id, name)| ev_client::WorkProject {
                id: id.into(),
                name: name.into(),
                archived: false,
                description: None,
            })
            .into());
        let mut remote = machines[0].clone();
        remote.server.machine = "remote".into();
        remote.work_projects = Ok(Vec::new());
        remote.sessions = Ok(vec![nested].into());
        machines.push(remote);
        root.replace_listing(Ok(machines));
        for (project, name) in [("alpha", "Research"), ("beta", "Delivery")] {
            root.listed_mut(&("mac".into(), format!("{:032x}", 5)))
                .unwrap()
                .project_id = Some(project.into());
            let items = root.palette_items(cx);
            for (machine, id) in [("mac", 7), ("remote", 8)] {
                let item = items
                    .iter()
                    .find(|item| {
                        item.target == Target::Session((machine.into(), format!("{id:032x}")))
                    })
                    .unwrap();
                assert_eq!(item.detail.as_ref(), format!("{name} · {machine}"));
                assert!(item.key.contains(&name.to_lowercase()));
                assert!(item.context.contains(name));
            }
        }
    });
}
