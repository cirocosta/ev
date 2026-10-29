use super::*;
use gpui::{AsKeystroke as _, Focusable, TestAppContext};

#[gpui::test]
fn draft_shortcut_defaults_rebind_unbind_and_noncomposer_scope(cx: &mut TestAppContext) {
    use crate::editor::EditorEvent;
    let (editor, cx) = cx.add_window_view(|_, cx| Editor::new("Message", cx).composer());
    let opened = std::rc::Rc::new(std::cell::Cell::new(0));
    cx.update(|window, cx| {
        cx.bind_keys(model::bindings(&Overrides::new()));
        window.focus(&editor.focus_handle(cx));
        let opened = opened.clone();
        cx.subscribe(&editor, move |_, event, _| {
            if *event == EditorEvent::EditDraft {
                opened.set(opened.get() + 1);
            }
        })
        .detach();
    });
    cx.simulate_keystrokes("ctrl-g");
    assert_eq!(opened.get(), 1);
    cx.update(|_, cx| {
        cx.clear_key_bindings();
        cx.bind_keys(model::bindings(&Overrides::from([(
            "composer.edit".into(),
            Some("ctrl-o".into()),
        )])));
    });
    cx.simulate_keystrokes("ctrl-g");
    assert_eq!(opened.get(), 1);
    cx.simulate_keystrokes("ctrl-o");
    assert_eq!(opened.get(), 2);
    cx.update(|_, cx| {
        cx.clear_key_bindings();
        cx.bind_keys(model::bindings(&Overrides::from([(
            "composer.edit".into(),
            None,
        )])));
    });
    cx.simulate_keystrokes("ctrl-o ctrl-g");
    assert_eq!(opened.get(), 2);
    let (field, cx) = cx.add_window_view(|_, cx| Editor::new("Search", cx).single_line());
    cx.update(|window, cx| {
        cx.clear_key_bindings();
        cx.bind_keys(model::bindings(&Overrides::new()));
        window.focus(&field.focus_handle(cx));
        let opened = opened.clone();
        cx.subscribe(&field, move |_, event, _| {
            if *event == EditorEvent::EditDraft {
                opened.set(opened.get() + 1);
            }
        })
        .detach();
    });
    cx.simulate_keystrokes("ctrl-g");
    assert_eq!(opened.get(), 2);
}

#[test]
fn workbench_defaults_leave_the_macos_dock_shortcut_alone() {
    assert!(
        CATALOG
            .iter()
            .all(|entry| entry.default != Some("cmd-alt-d")),
        "macOS consumes cmd-alt-d to toggle the Dock before the viewer receives it"
    );
}

#[test]
fn sidebar_shortcuts_have_configurable_application_defaults() {
    for (id, key) in [
        ("app.inspector", "cmd-r"),
        ("app.sidebar", "cmd-b"),
        ("app.explorer", "cmd-e"),
    ] {
        let entry = CATALOG.iter().find(|entry| entry.id == id).unwrap();
        assert!(!entry.composer, "{id} must work outside the composer");
        assert_eq!(model::effective(entry, &Overrides::new()), Some(key));
        let rebound = Overrides::from([(id.into(), Some("cmd-o".into()))]);
        assert!(model::validate(&rebound).is_ok());
        assert_eq!(model::effective(entry, &rebound), Some("cmd-o"));
        let cleared = Overrides::from([(id.into(), None)]);
        assert!(model::validate(&cleared).is_ok());
        assert_eq!(model::effective(entry, &cleared), None);
    }
}

#[test]
fn defaults_unbind_reset_and_conflicts() {
    assert!(model::validate(&Overrides::new()).is_ok());
    let send = CATALOG.iter().find(|e| e.id == "composer.send").unwrap();
    let mut values = Overrides::new();
    values.insert("composer.send".into(), None);
    assert_eq!(model::effective(send, &values), None);
    values.remove("composer.send");
    assert_eq!(model::effective(send, &values), Some("enter"));
    values.insert("composer.send".into(), Some("cmd-q".into()));
    assert!(model::validate(&values).unwrap_err().contains("conflicts"));
    values.insert("composer.send".into(), Some("cmd-c".into()));
    assert!(model::validate(&values).unwrap_err().contains("reserved"));
    values.insert("composer.send".into(), Some("a".into()));
    assert!(model::validate(&values).is_err());
}

#[test]
fn malformed_unknown_and_unsafe_preferences_are_rejected() {
    for bytes in [
        b"{".as_slice(),
        b"null",
        b"{\"unknown\":null}",
        b"{\"app.quit\":\"q\"}",
        b"{\"app.quit\":\"cmd-k cmd-q\"}",
    ] {
        assert!(model::decode(Some(bytes)).is_err());
    }
    assert_eq!(
        model::canonical("shift-cmd-k").unwrap(),
        model::canonical("cmd-shift-k").unwrap()
    );
    assert!(model::decode(None).unwrap().is_empty());
    assert_eq!(
        model::decode(Some(b"{\"app.quit\":null}"))
            .unwrap()
            .get("app.quit"),
        Some(&None)
    );
}

#[test]
fn retired_child_deck_shortcut_preserves_other_preferences() {
    for retired in [serde_json::Value::Null, serde_json::json!("cmd-alt-g")] {
        let bytes = serde_json::to_vec(&serde_json::json!({
            "app.expand_children": retired,
            "app.quit": null,
        }))
        .unwrap();
        assert_eq!(
            model::decode(Some(&bytes)).unwrap(),
            Overrides::from([("app.quit".into(), None)])
        );
    }
}

#[test]
fn persistence_roundtrip_and_external_change_guard() {
    let dir = std::env::temp_dir().join(format!("ev-shortcut-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("shortcuts.json");
    let _ = std::fs::remove_file(&path);
    let initial = store::load(&path).unwrap();
    let values = Overrides::from([("app.quit".into(), None)]);
    let saved = store::save(&path, initial.bytes.as_deref(), values.clone()).unwrap();
    assert_eq!(store::load(&path).unwrap().values, values);
    std::fs::write(&path, b"{}").unwrap();
    assert!(store::save(&path, saved.bytes.as_deref(), values).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), b"{}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn live_rebind_and_unbind_remove_old_composer_binding(cx: &mut TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| Editor::new("", cx).composer());
    cx.update(|window, cx| {
        cx.bind_keys(model::bindings(&Overrides::new()));
        window.focus(&editor.focus_handle(cx));
    });
    let sent = std::rc::Rc::new(std::cell::Cell::new(0));
    cx.update(|_, cx| {
        let sent = sent.clone();
        cx.subscribe(&editor, move |_, event, _| {
            if *event == crate::editor::EditorEvent::Send {
                sent.set(sent.get() + 1);
            }
        })
        .detach();
    });
    cx.simulate_keystrokes("enter");
    assert_eq!(sent.get(), 1);
    cx.update(|_, cx| {
        cx.clear_key_bindings();
        cx.bind_keys(model::bindings(&Overrides::from([(
            "composer.send".into(),
            Some("cmd-o".into()),
        )])));
    });
    cx.simulate_keystrokes("enter cmd-o");
    assert_eq!(sent.get(), 2);
    cx.update(|_, cx| {
        cx.clear_key_bindings();
        cx.bind_keys(model::bindings(&Overrides::from([(
            "composer.send".into(),
            None,
        )])));
    });
    cx.simulate_keystrokes("cmd-o enter");
    assert_eq!(sent.get(), 2);
}

#[gpui::test]
fn noncomposer_retains_legacy_submit(cx: &mut TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| Editor::new("", cx));
    cx.update(|window, cx| {
        cx.bind_keys(model::bindings(&Overrides::from([(
            "composer.send".into(),
            None,
        )])));
        window.focus(&editor.focus_handle(cx));
    });
    let sent = std::rc::Rc::new(std::cell::Cell::new(false));
    cx.update(|_, cx| {
        let sent = sent.clone();
        cx.subscribe(&editor, move |_, event, _| {
            if *event == crate::editor::EditorEvent::Send {
                sent.set(true);
            }
        })
        .detach();
    });
    cx.simulate_keystrokes("enter");
    assert!(sent.get());
}

#[gpui::test]
fn recorder_swallows_quit_and_typing_freezes_and_accepts_escape(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, cx| Shortcuts::new(cx));
    cx.run_until_parked();
    ready(&panel, cx);
    let quit = std::rc::Rc::new(std::cell::Cell::new(false));
    cx.update(|window, cx| {
        window.activate_window();
        let quit = quit.clone();
        cx.on_action(move |_: &crate::Quit, _| quit.set(true));
        panel.update(cx, |this, cx| this.record("composer.send", window, cx));
    });
    cx.simulate_keystrokes("cmd-q a escape");
    assert!(!quit.get());
    panel.read_with(cx, |this, cx| {
        assert_eq!(
            this.recording.as_ref().unwrap().candidate.as_deref(),
            Some(platform_key("cmd-q").as_str())
        );
        assert_eq!(this.search.read(cx).text(), "");
    });
    cx.update(|window, cx| {
        panel.update(cx, |this, cx| this.record("composer.interrupt", window, cx));
    });
    cx.simulate_keystrokes("escape");
    panel.read_with(cx, |this, _| {
        assert_eq!(
            this.recording.as_ref().unwrap().candidate.as_deref(),
            Some("escape")
        );
    });
    panel.update(cx, Shortcuts::deactivate);
    panel.read_with(cx, |this, _| assert!(this.recording.is_none()));
}

pub(crate) fn install_owner(cx: &mut App) {
    let owner = cx.new(|_| Owner {
        active: Overrides::new(),
        snapshot: Some(store::Snapshot {
            path: std::env::temp_dir().join(format!(
                "ev-shortcuts-recorder-{}.json",
                ev_client::new_client_id()
            )),
            bytes: None,
            values: Overrides::new(),
        }),
        busy: false,
        error: None,
    });
    cx.set_global(Shared(owner));
    cx.bind_keys(model::bindings(&Overrides::new()));
}

pub(crate) fn record(panel: &Entity<Shortcuts>, cx: &mut gpui::VisualTestContext) {
    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.record("composer.send", window, cx));
    });
}

pub(crate) fn candidate(panel: &Entity<Shortcuts>, cx: &gpui::VisualTestContext) -> Option<String> {
    panel.read_with(cx, |panel, _| {
        panel.recording.as_ref().and_then(|r| r.candidate.clone())
    })
}

pub(crate) fn search_text(panel: &Entity<Shortcuts>, cx: &gpui::VisualTestContext) -> String {
    panel.read_with(cx, |panel, cx| panel.search.read(cx).text().to_owned())
}

pub(crate) fn assert_inactive(panel: &Entity<Shortcuts>, cx: &gpui::VisualTestContext) {
    panel.read_with(cx, |panel, _| {
        assert!(panel.recording.is_none());
        assert!(panel.interceptor.is_none());
        assert!(panel.activation.is_none());
        assert!(panel.focus_loss.is_none());
    });
}

pub(crate) fn recording_error(
    panel: &Entity<Shortcuts>,
    cx: &gpui::VisualTestContext,
) -> Option<String> {
    panel.read_with(cx, |panel, cx| panel.owner.read(cx).error.clone())
}

fn ready(panel: &Entity<Shortcuts>, cx: &mut gpui::VisualTestContext) {
    static ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    cx.update(|window, _| window.activate_window());
    // activation is delivered asynchronously by the test platform.
    cx.run_until_parked();
    let path = std::env::temp_dir().join(format!(
        "ev-shortcut-ui-{}-{}.json",
        std::process::id(),
        ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_file(&path);
    panel.update(cx, |this, cx| {
        this.owner.update(cx, |owner, cx| {
            owner.busy = false;
            owner.snapshot = Some(store::Snapshot {
                path,
                bytes: None,
                values: Overrides::new(),
            });
            owner.error = None;
            cx.notify();
        });
    });
}

#[gpui::test]
fn empty_search_keeps_its_height_with_full_catalog_and_accepts_clicks(cx: &mut TestAppContext) {
    use gpui::{px, size};

    cx.update(install_owner);
    let (settings, cx) = cx.add_window_view(crate::settings::Settings::test_embedded);
    let panel = cx.update(|window, cx| {
        window.activate_window();
        settings.update(cx, |settings, cx| settings.test_shortcuts(window, cx))
    });
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.run_until_parked();
    cx.update(|window, cx| window.focus(&panel.read(cx).focus));
    let layout = |cx: &mut gpui::VisualTestContext, rows: usize, categories: usize| {
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(cx.debug_bounds("shortcuts-no-results").is_some(), rows == 0);
        panel.read_with(cx, |panel, _| {
            let bounds = panel.child_bounds.borrow();
            assert_eq!(bounds.len(), rows + categories + 4 + usize::from(rows == 0));
            let search = bounds[2];
            assert!(search.size.width > px(500.), "search width: {search:?}");
            assert!(search.size.height >= px(19.), "search height: {search:?}");
            assert!(search.top() >= bounds[1].bottom());
            assert!(search.bottom() <= bounds[3].top());
            assert!(search.top() >= px(0.) && search.bottom() <= px(700.));
            search
        })
    };
    let empty = layout(cx, CATALOG.len(), 2);
    for _ in 0..2 {
        cx.simulate_click(empty.center(), gpui::Modifiers::default());
        cx.update(|window, cx| assert!(panel.read(cx).search_focused(window, cx)));
        cx.simulate_input("Toggle Sidebar");
        cx.run_until_parked();
        assert_eq!(search_text(&panel, cx), "Toggle Sidebar");
        assert_eq!(layout(cx, 1, 1), empty, "filtering must not resize search");
        let sidebar = CATALOG
            .iter()
            .position(|entry| entry.id == "app.sidebar")
            .unwrap();
        panel.read_with(cx, |panel, cx| {
            assert_eq!(
                panel.visible_controls(cx),
                vec![0, 3 + sidebar * 3, 4 + sidebar * 3, 5 + sidebar * 3]
            );
        });
        cx.simulate_keystrokes("cmd-a backspace");
        cx.simulate_input("qa-no-such-shortcut-927");
        cx.run_until_parked();
        assert_eq!(layout(cx, 0, 0), empty, "no matches must not resize search");
        panel.read_with(cx, |panel, cx| {
            assert_eq!(panel.visible_controls(cx), vec![0]);
        });
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(panel.read(cx).controls[0].is_focused(window)));
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(panel.read(cx).search_focused(window, cx)));
        cx.simulate_keystrokes("cmd-a backspace");
        cx.run_until_parked();
        assert_eq!(search_text(&panel, cx), "");
        assert_eq!(
            layout(cx, CATALOG.len(), 2),
            empty,
            "clearing must not collapse search"
        );
        cx.simulate_keystrokes("tab");
        cx.update(|window, cx| assert!(panel.read(cx).controls[0].is_focused(window)));
        cx.simulate_keystrokes("shift-tab");
        cx.update(|window, cx| assert!(panel.read(cx).search_focused(window, cx)));
    }
}

#[gpui::test]
fn keyboard_traversal_capture_and_cancel(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, cx| Shortcuts::new(cx));
    cx.run_until_parked();
    ready(&panel, cx);
    cx.update(|window, cx| {
        window.activate_window();
        panel.read(cx).focus(window, cx);
    });
    // search, reload, first row Record.
    cx.simulate_keystrokes("tab tab enter");
    panel.read_with(cx, |this, _| assert!(this.recording.is_some()));
    // the first Tab is a candidate, not navigation.
    cx.simulate_keystrokes("tab");
    panel.read_with(cx, |this, _| {
        assert_eq!(
            this.recording.as_ref().unwrap().candidate.as_deref(),
            Some("tab")
        );
    });
    cx.simulate_keystrokes("tab tab space");
    panel.read_with(cx, |this, _| assert!(this.recording.is_none()));
    cx.update(|window, cx| assert!(panel.read(cx).search_focused(window, cx)));
    cx.simulate_keystrokes("tab tab space escape tab");
    cx.update(|window, cx| assert!(panel.read(cx).controls[1].is_focused(window)));
    cx.simulate_keystrokes("shift-tab");
    cx.update(|window, cx| assert!(panel.read(cx).search_focused(window, cx)));
    cx.simulate_keystrokes("tab tab enter");
    panel.read_with(cx, |this, _| assert!(this.recording.is_none()));
}

#[gpui::test]
fn keyboard_save_rejects_conflict_without_releasing_quit(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, cx| Shortcuts::new(cx));
    cx.run_until_parked();
    ready(&panel, cx);
    cx.update(|window, cx| {
        window.activate_window();
        panel.update(cx, |this, cx| this.record("composer.send", window, cx));
    });
    cx.simulate_keystrokes("cmd-q cmd-q tab enter");
    panel.read_with(cx, |this, cx| {
        assert!(
            this.owner
                .read(cx)
                .error
                .as_ref()
                .unwrap()
                .contains("conflicts")
        );
        assert_eq!(
            this.recording.as_ref().unwrap().candidate.as_deref(),
            Some(platform_key("cmd-q").as_str())
        );
    });
    cx.simulate_keystrokes("tab enter");
    panel.read_with(cx, |this, _| assert!(this.recording.is_none()));
}

#[gpui::test]
fn invalid_or_busy_owner_disables_recording_and_mutations(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, cx| Shortcuts::new(cx));
    cx.run_until_parked();
    for busy in [false, true] {
        cx.update(|window, cx| {
            panel.update(cx, |this, cx| {
                this.owner.update(cx, |owner, _| {
                    owner.busy = busy;
                    owner.snapshot = None;
                });
                this.record("app.quit", window, cx);
                this.change("app.quit", Edit::Unbind, cx);
                assert!(this.recording.is_none());
                assert!(!this.enabled(3, cx));
                assert!(this.owner.read(cx).active.is_empty());
            });
        });
    }
}

#[test]
fn canonical_keys_roundtrip_through_gpui_and_preferences() {
    for (input, expected) in [
        ("shift-cmd-u", "cmd-shift-u"),
        ("CMD-SHIFT-K", "cmd-shift-k"),
        ("super-u", "cmd-u"),
        ("win-u", "cmd-u"),
        ("ctrl-alt-k", "ctrl-alt-k"),
        ("cmd--", "cmd--"),
        ("ESCAPE", "escape"),
    ] {
        let expected = platform_key(expected);
        let canonical = model::canonical(input).unwrap();
        assert_eq!(canonical, expected, "{input}");
        assert_eq!(model::canonical(&canonical).unwrap(), canonical);
        assert_eq!(
            gpui::Keystroke::parse(&canonical).unwrap().unparse(),
            canonical
        );
        let bytes = serde_json::to_vec(&Overrides::from([(
            "composer.interrupt".into(),
            Some(input.into()),
        )]))
        .unwrap();
        assert_eq!(
            model::decode(Some(&bytes)).unwrap()["composer.interrupt"],
            Some(canonical)
        );
    }
}

#[test]
fn modifier_only_keys_are_not_recordable_or_loadable() {
    for key in [
        "shift",
        "ctrl",
        "alt",
        "cmd",
        "super",
        "win",
        "fn",
        "control",
        "platform",
        "function",
        "cmd-shift",
        "ctrl-alt",
        "CMD-SHIFT",
    ] {
        assert!(model::canonical(key).is_err(), "accepted {key}");
        let bytes = serde_json::to_vec(&Overrides::from([(
            "composer.interrupt".into(),
            Some(key.into()),
        )]))
        .unwrap();
        assert!(model::decode(Some(&bytes)).is_err(), "loaded {key}");
    }
}

#[test]
fn app_cannot_take_noncomposer_submit_when_queue_is_unbound() {
    let values = Overrides::from([
        ("composer.queue".into(), None),
        ("app.quit".into(), Some("cmd-enter".into())),
    ]);
    assert!(model::validate(&values).unwrap_err().contains("reserved"));
}

#[gpui::test]
fn first_held_key_is_swallowed_without_becoming_a_candidate(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, cx| Shortcuts::new(cx));
    cx.run_until_parked();
    ready(&panel, cx);
    let quit = std::rc::Rc::new(std::cell::Cell::new(false));
    cx.update(|window, cx| {
        window.activate_window();
        let quit = quit.clone();
        cx.on_action(move |_: &crate::Quit, _| quit.set(true));
        panel.update(cx, |this, cx| this.record("composer.interrupt", window, cx));
    });
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("cmd-q").unwrap(),
        is_held: true,
    });
    assert!(!quit.get());
    panel.read_with(cx, |this, _| {
        assert!(this.recording.as_ref().unwrap().candidate.is_none());
    });
    cx.simulate_keystrokes("escape");
    panel.read_with(cx, |this, _| {
        assert_eq!(
            this.recording.as_ref().unwrap().candidate.as_deref(),
            Some("escape")
        );
    });
}

#[gpui::test]
fn recorder_ignores_other_windows_and_stops_on_focus_loss(cx: &mut TestAppContext) {
    let (panel, panel_cx) = cx.add_window_view(|_, cx| Shortcuts::new(cx));
    let panel_cx = &mut panel_cx.clone();
    panel_cx.run_until_parked();
    ready(&panel, panel_cx);
    let (editor, other_cx) = cx.add_window_view(|_, cx| Editor::new("", cx));
    panel_cx.update(|window, cx| {
        window.activate_window();
        panel.update(cx, |this, cx| this.record("composer.interrupt", window, cx));
    });
    other_cx.update(|window, cx| window.focus(&editor.focus_handle(cx)));
    other_cx.simulate_keystrokes("a");
    editor.read_with(other_cx, |this, _| assert_eq!(this.text(), "a"));
    panel.read_with(panel_cx, |this, _| {
        assert!(this.recording.as_ref().unwrap().candidate.is_none());
    });
    panel_cx.update(|window, _| window.blur());
    panel_cx.run_until_parked();
    panel_cx.update(|window, cx| panel.read(cx).focus(window, cx));
    panel_cx.simulate_keystrokes("b");
    panel.read_with(panel_cx, |this, cx| {
        assert!(this.recording.is_none());
        assert_eq!(this.search.read(cx).text(), "b");
    });
}

#[gpui::test]
fn recorder_stops_when_its_window_deactivates(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, cx| Shortcuts::new(cx));
    cx.run_until_parked();
    ready(&panel, cx);
    cx.update(|window, cx| {
        window.activate_window();
        panel.update(cx, |this, cx| this.record("composer.interrupt", window, cx));
    });
    cx.simulate_keystrokes("escape");
    cx.deactivate_window();
    panel.read_with(cx, |this, _| {
        assert!(this.recording.is_none());
        assert!(this.interceptor.is_none());
    });
}

#[gpui::test]
fn recorder_waits_for_a_nonmodifier_key(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, cx| Shortcuts::new(cx));
    cx.run_until_parked();
    ready(&panel, cx);
    cx.update(|window, cx| {
        window.activate_window();
        panel.update(cx, |this, cx| this.record("composer.interrupt", window, cx));
    });
    for key in ["shift", "control", "alt", "platform", "function"] {
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
            is_held: false,
        });
        panel.read_with(cx, |this, _| {
            assert!(this.recording.as_ref().unwrap().candidate.is_none());
        });
    }
    cx.simulate_keystrokes("escape");
    panel.read_with(cx, |this, _| {
        assert_eq!(
            this.recording.as_ref().unwrap().candidate.as_deref(),
            Some("escape")
        );
    });
}

fn keyboard_control(panel: &Entity<Shortcuts>, cx: &mut gpui::VisualTestContext, control: usize) {
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| window.focus(&panel.read(cx).controls[control]));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
}

#[gpui::test]
fn keyboard_persistence_updates_live_composer_only_after_success(cx: &mut TestAppContext) {
    let (panel, panel_cx) = cx.add_window_view(|_, cx| Shortcuts::new(cx));
    let panel_cx = &mut panel_cx.clone();
    panel_cx.run_until_parked();
    ready(&panel, panel_cx);
    let path = panel.read_with(panel_cx, |this, cx| {
        this.owner.read(cx).snapshot.as_ref().unwrap().path.clone()
    });
    let (editor, composer_cx) = cx.add_window_view(|_, cx| Editor::new("", cx).composer());
    let sent = std::rc::Rc::new(std::cell::Cell::new(0));
    composer_cx.update(|window, cx| {
        window.focus(&editor.focus_handle(cx));
        let sent = sent.clone();
        cx.subscribe(&editor, move |_, event, _| {
            if *event == crate::editor::EditorEvent::Send {
                sent.set(sent.get() + 1);
            }
        })
        .detach();
    });
    let mut check_keys = |keys: &str, expected| {
        composer_cx.update(|window, _| window.activate_window());
        composer_cx.run_until_parked();
        composer_cx.simulate_keystrokes(keys);
        assert_eq!(sent.get(), expected, "keys: {keys}");
    };
    check_keys("enter", 1);
    let record = 3 + CATALOG
        .iter()
        .position(|entry| entry.id == "composer.send")
        .unwrap()
        * 3;
    keyboard_control(&panel, panel_cx, record);
    panel_cx.simulate_keystrokes("cmd-o tab enter");
    panel_cx.run_until_parked();
    let bound = Overrides::from([("composer.send".into(), Some(platform_key("cmd-o")))]);
    assert_eq!(store::load(&path).unwrap().values, bound);
    panel.read_with(panel_cx, |this, cx| {
        assert!(this.recording.is_none());
        assert_eq!(this.owner.read(cx).active, bound);
        assert!(this.owner.read(cx).error.is_none());
    });
    check_keys("enter", 1);
    check_keys("cmd-o", 2);

    // a concurrent disk writer must not replace the last successfully installed keymap.
    let saved = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"{}").unwrap();
    keyboard_control(&panel, panel_cx, record);
    panel_cx.simulate_keystrokes("cmd-y tab enter");
    panel_cx.run_until_parked();
    panel.read_with(panel_cx, |this, cx| {
        let owner = this.owner.read(cx);
        assert!(!owner.busy);
        assert!(owner.error.is_some());
        assert_eq!(owner.active, bound);
        assert_eq!(
            owner.snapshot.as_ref().unwrap().bytes.as_deref(),
            Some(saved.as_slice())
        );
        assert_eq!(
            this.recording.as_ref().unwrap().candidate.as_deref(),
            Some(platform_key("cmd-y").as_str())
        );
    });
    assert_eq!(std::fs::read(&path).unwrap(), b"{}");
    panel_cx.simulate_keystrokes("tab enter");
    check_keys("enter cmd-y", 2);
    check_keys("cmd-o", 3);

    // restore the expected bytes so Clear and Reset can exercise successful saves.
    std::fs::write(&path, saved).unwrap();
    keyboard_control(&panel, panel_cx, record + 1);
    assert_eq!(
        store::load(&path).unwrap().values.get("composer.send"),
        Some(&None)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&path).unwrap()).unwrap()["composer.send"],
        serde_json::Value::Null
    );
    check_keys("enter cmd-o", 3);
    keyboard_control(&panel, panel_cx, record + 2);
    assert!(
        !store::load(&path)
            .unwrap()
            .values
            .contains_key("composer.send")
    );
    check_keys("cmd-o", 3);
    check_keys("enter", 4);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn rebuilt_keymap_preserves_fixed_tab_navigation() {
    use gpui::AsKeystroke as _;
    for values in [
        Overrides::new(),
        Overrides::from([("composer.send".into(), Some("ctrl-enter".into()))]),
        Overrides::from([("app.quit".into(), None)]),
    ] {
        let bindings = model::bindings(&values);
        for key in ["ctrl-tab", "ctrl-shift-tab"] {
            assert!(
                bindings
                    .iter()
                    .all(|binding| { binding.keystrokes()[0].as_keystroke().unparse() != key }),
                "{key} must not switch tabs"
            );
        }
        for (key, next) in [
            ("cmd-shift-]", true),
            ("cmd-shift-[", false),
            ("cmd-}", true),
            ("cmd-{", false),
        ] {
            let binding = bindings
                .iter()
                .find(|binding| {
                    binding.keystrokes()[0].as_keystroke().unparse() == platform_key(key)
                })
                .expect("fixed tab navigation must survive every rebuild");
            assert_eq!(binding.action().as_any().is::<crate::root::NextTab>(), next);
            assert_eq!(
                binding.action().as_any().is::<crate::root::PreviousTab>(),
                !next
            );
        }
    }
}

#[test]
fn overrides_cannot_shadow_fixed_tab_navigation() {
    for entry in CATALOG {
        for key in ["cmd-shift-]", "cmd-shift-[", "cmd-}", "cmd-{"] {
            let values = Overrides::from([(entry.id.into(), Some(key.into()))]);
            assert!(model::validate(&values).is_err(), "{}: {key}", entry.id);
        }
    }
}

#[gpui::test]
fn recorder_swallows_fixed_tab_navigation(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, cx| Shortcuts::new(cx));
    cx.run_until_parked();
    ready(&panel, cx);
    let navigated = std::rc::Rc::new(std::cell::Cell::new(false));
    cx.update(|_, cx| {
        let next = navigated.clone();
        cx.on_action(move |_: &crate::root::NextTab, _| next.set(true));
        let previous = navigated.clone();
        cx.on_action(move |_: &crate::root::PreviousTab, _| previous.set(true));
    });
    for key in ["cmd-shift-]", "cmd-shift-[", "cmd-}", "cmd-{"] {
        cx.update(|window, cx| {
            panel.update(cx, |this, cx| this.record("composer.send", window, cx));
        });
        cx.simulate_keystrokes(key);
        assert!(!navigated.get());
        panel.read_with(cx, |this, _| {
            assert_eq!(
                this.recording.as_ref().unwrap().candidate.as_deref(),
                Some(platform_key(key).as_str())
            );
        });
    }
}

fn finish_values(owner: &Entity<Owner>, values: Overrides, cx: &mut App) {
    owner.update(cx, |owner, cx| {
        owner.finish(
            Ok(store::Snapshot {
                path: "unused-shortcuts-test.json".into(),
                bytes: None,
                values,
            }),
            cx,
        );
    });
}

#[gpui::test]
fn owner_finish_preserves_dispatched_tab_keys_and_error_map(cx: &mut TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| Editor::new("", cx).composer());
    let owner = cx.update(|window, cx| {
        window.focus(&editor.focus_handle(cx));
        cx.new(|_| Owner {
            active: Overrides::new(),
            snapshot: None,
            busy: true,
            error: None,
        })
    });
    let next = std::rc::Rc::new(std::cell::Cell::new(0));
    let previous = std::rc::Rc::new(std::cell::Cell::new(0));
    let sent = std::rc::Rc::new(std::cell::Cell::new(0));
    cx.update(|_, cx| {
        let count = next.clone();
        cx.on_action(move |_: &crate::root::NextTab, _| count.set(count.get() + 1));
        let count = previous.clone();
        cx.on_action(move |_: &crate::root::PreviousTab, _| count.set(count.get() + 1));
        let count = sent.clone();
        cx.subscribe(&editor, move |_, event, _| {
            if *event == crate::editor::EditorEvent::Send {
                count.set(count.get() + 1);
            }
        })
        .detach();
    });
    for (i, values) in [
        Overrides::new(),
        Overrides::from([("composer.send".into(), Some("cmd-o".into()))]),
        Overrides::from([("composer.send".into(), None)]),
        Overrides::new(),
    ]
    .into_iter()
    .enumerate()
    {
        cx.update(|_, cx| finish_values(&owner, values, cx));
        cx.simulate_keystrokes("cmd-shift-] cmd-shift-[ cmd-} cmd-{");
        assert_eq!(next.get(), (i + 1) * 2);
        assert_eq!(previous.get(), (i + 1) * 2);
    }
    cx.update(|_, cx| {
        finish_values(
            &owner,
            Overrides::from([("composer.send".into(), Some("cmd-o".into()))]),
            cx,
        );
    });
    for (i, error) in ["invalid reload", "concurrent save"]
        .into_iter()
        .enumerate()
    {
        cx.update(|_, cx| owner.update(cx, |owner, cx| owner.finish(Err(error.into()), cx)));
        cx.simulate_keystrokes("enter");
        assert_eq!(sent.get(), i);
        cx.simulate_keystrokes("cmd-o cmd-shift-] cmd-shift-[ cmd-} cmd-{");
    }
    assert_eq!(sent.get(), 2);
    assert_eq!(next.get(), 12);
    assert_eq!(previous.get(), 12);
}

struct RetainedHints(std::rc::Rc<std::cell::RefCell<(String, String)>>);
impl Render for RetainedHints {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let composer = hints::composer(false, false, false, cx).to_string();
        let starting = hints::starting(cx);
        *self.0.borrow_mut() = (composer.clone(), starting.clone());
        div().child(composer).child(starting)
    }
}
struct CachedHints(Entity<RetainedHints>);
impl Render for CachedHints {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(gpui::AnyView::from(self.0.clone()).cached(gpui::StyleRefinement::default()))
    }
}
#[gpui::test]
fn owner_finish_refreshes_cached_rendered_hints(cx: &mut TestAppContext) {
    let rendered = std::rc::Rc::new(std::cell::RefCell::new((String::new(), String::new())));
    let (root, cx) = cx.add_window_view(|_, cx| {
        let owner = cx.new(|_| Owner {
            active: Overrides::new(),
            snapshot: None,
            busy: false,
            error: None,
        });
        cx.set_global(Shared(owner));
        CachedHints(cx.new(|_| RetainedHints(rendered.clone())))
    });
    cx.run_until_parked();
    assert!(rendered.borrow().0.starts_with("Enter to send"));
    cx.update(|_, cx| {
        let owner = cx.global::<Shared>().0.clone();
        finish_values(
            &owner,
            Overrides::from([("composer.send".into(), Some("cmd-o".into()))]),
            cx,
        );
        root.update(cx, |_, cx| cx.notify());
    });
    cx.run_until_parked();
    assert!(
        rendered.borrow().0.starts_with("Cmd-O to send"),
        "stale composer: {:?}",
        rendered.borrow().0
    );
    assert!(rendered.borrow().1.starts_with("Cmd-O queues"));
    cx.update(|_, cx| {
        let owner = cx.global::<Shared>().0.clone();
        finish_values(
            &owner,
            Overrides::from([("composer.send".into(), None)]),
            cx,
        );
    });
    cx.run_until_parked();
    assert!(rendered.borrow().0.starts_with("Send button to send"));
    assert!(rendered.borrow().1.starts_with("Send shortcut unbound"));
}

#[gpui::test]
fn recorder_captures_option_space_then_releases_it_on_cancel(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, cx| Shortcuts::new(cx));
    cx.run_until_parked();
    ready(&panel, cx);
    cx.update(|window, cx| {
        panel.update(cx, |this, cx| this.record("composer.send", window, cx));
    });
    cx.simulate_keystrokes("alt-space");
    panel.read_with(cx, |this, _| {
        assert_eq!(
            this.recording.as_ref().unwrap().candidate.as_deref(),
            Some("alt-space")
        );
        assert!(!this.intercepted);
    });
    panel.update(cx, Shortcuts::deactivate);
    panel.read_with(cx, |this, _| {
        assert!(this.recording.is_none());
        assert!(this.interceptor.is_none());
    });
}

#[gpui::test]
fn quit_waits_for_shortcut_save_and_keeps_failures_visible(cx: &mut TestAppContext) {
    for fail in [false, true] {
        let (settings, cx) = cx.add_window_view(crate::settings::Settings::embedded);
        cx.run_until_parked();
        let path = std::env::temp_dir().join(format!(
            "ev-shortcut-quit-{}-{fail}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        cx.update(|_, cx| {
            let owner = cx.global::<Shared>().0.clone();
            owner.update(cx, |owner, cx| {
                owner.finish(Ok(store::load(&path).unwrap()), cx);
                if fail {
                    std::fs::write(&path, b"{}").unwrap();
                }
                owner.save(Overrides::from([("app.quit".into(), None)]), cx);
                assert!(owner.busy);
            });
            settings.update(cx, |settings, cx| {
                assert!(
                    !settings.request_quit(cx),
                    "quit must wait for shortcut persistence"
                );
                assert!(settings.blocks_close(cx));
            });
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let owner = cx.global::<Shared>().0.read(cx);
            assert!(!owner.busy);
            assert_eq!(owner.error.is_some(), fail);
            if !fail {
                assert_eq!(owner.active.get("app.quit"), Some(&None));
            }
            settings.update(cx, |settings, cx| assert!(settings.request_quit(cx)));
        });
        std::fs::remove_file(path).unwrap();
    }
}

struct PaneFocus {
    focus: gpui::FocusHandle,
    composer: Entity<Editor>,
    file: Entity<crate::file_editor::FileEditor>,
}

impl Render for PaneFocus {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.focus)
            .child(self.composer.clone())
            .child(self.file.clone())
    }
}

#[gpui::test]
fn pane_shortcuts_dispatch_from_root_composer_and_file_editor(cx: &mut TestAppContext) {
    let (root, cx) = cx.add_window_view(|_, cx| PaneFocus {
        focus: cx.focus_handle(),
        composer: cx.new(|cx| Editor::new("", cx).composer()),
        file: cx.new(|cx| crate::file_editor::FileEditor::new("text".into(), 1, cx)),
    });
    cx.update(|_, cx| {
        crate::layout::init(cx);
        crate::layout::Panes::drag_sidebar_to(350., 272., cx);
        crate::layout::Panes::drag_to(410., 1000., 280., cx);
    });
    let owner = cx.update(|_, cx| {
        cx.new(|_| Owner {
            active: Overrides::new(),
            snapshot: None,
            busy: false,
            error: None,
        })
    });
    for target in 0..3 {
        cx.update(|window, cx| {
            let root = root.read(cx);
            let focus = match target {
                0 => root.focus.clone(),
                1 => root.composer.focus_handle(cx),
                _ => root.file.focus_handle(cx),
            };
            window.focus(&focus);
            finish_values(&owner, Overrides::new(), cx);
        });
        cx.simulate_keystrokes("cmd-l");
        cx.update(|_, cx| assert_eq!(crate::layout::Panes::sidebar_width(cx), 350.));
        cx.simulate_keystrokes("cmd-b cmd-r");
        cx.update(|_, cx| {
            assert_eq!(crate::layout::Panes::sidebar_width(cx), 0.);
            assert_eq!(crate::layout::Panes::inspector_width(cx), 0.);
        });
        cx.simulate_keystrokes("cmd-b cmd-r");
        cx.update(|_, cx| {
            assert_eq!(crate::layout::Panes::sidebar_width(cx), 350.);
            assert_eq!(crate::layout::Panes::inspector_width(cx), 410.);
            finish_values(
                &owner,
                Overrides::from([
                    ("app.sidebar".into(), Some("cmd-o".into())),
                    ("app.inspector".into(), Some("cmd-u".into())),
                ]),
                cx,
            );
        });
        cx.simulate_keystrokes("cmd-b cmd-r");
        cx.update(|_, cx| {
            assert_eq!(crate::layout::Panes::sidebar_width(cx), 350.);
            assert_eq!(crate::layout::Panes::inspector_width(cx), 410.);
        });
        cx.simulate_keystrokes("cmd-o cmd-u");
        cx.update(|_, cx| {
            assert_eq!(crate::layout::Panes::sidebar_width(cx), 0.);
            assert_eq!(crate::layout::Panes::inspector_width(cx), 0.);
        });
        cx.simulate_keystrokes("cmd-o cmd-u");
        cx.update(|_, cx| {
            finish_values(
                &owner,
                Overrides::from([("app.sidebar".into(), None), ("app.inspector".into(), None)]),
                cx,
            );
        });
        cx.simulate_keystrokes("cmd-b cmd-r cmd-o cmd-u");
        cx.update(|_, cx| {
            assert_eq!(crate::layout::Panes::sidebar_width(cx), 350.);
            assert_eq!(crate::layout::Panes::inspector_width(cx), 410.);
        });
    }
}

#[gpui::test]
fn window_keys_reach_the_window_from_the_composer(cx: &mut TestAppContext) {
    let (editor, cx) = cx.add_window_view(|_, cx| Editor::new("draft", cx).composer());
    let owner = cx.update(|window, cx| {
        window.focus(&editor.focus_handle(cx));
        cx.new(|_| Owner {
            active: Overrides::new(),
            snapshot: None,
            busy: true,
            error: None,
        })
    });
    cx.update(|_, cx| finish_values(&owner, Overrides::new(), cx));
    let fired = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        macro_rules! note {
            ($action:path, $name:literal) => {{
                let fired = fired.clone();
                cx.on_action(move |_: &$action, _| fired.borrow_mut().push($name));
            }};
        }
        note!(crate::root::NewSession, "new");
        note!(crate::root::NewDirectorySession, "directory");
        note!(crate::root::CloseTab, "close");
        note!(crate::root::ReopenClosedTab, "reopen");
        note!(crate::root::SelectTab1, "1");
        note!(crate::root::SelectLastTab, "9");
        note!(crate::root::NextTab, "next");
        note!(crate::root::PreviousTab, "previous");
    });
    cx.simulate_keystrokes(
        "cmd-n cmd-shift-n cmd-w ctrl-w cmd-shift-t cmd-1 cmd-9 cmd-shift-] cmd-shift-[",
    );
    assert_eq!(
        *fired.borrow(),
        [
            "new",
            "directory",
            "close",
            "close",
            "reopen",
            "1",
            "9",
            "next",
            "previous"
        ]
    );
}

pub(crate) fn platform_key(key: &str) -> String {
    if cfg!(target_os = "macos") {
        key.into()
    } else {
        key.replace("cmd-", "super-")
    }
}

#[test]
fn feed_search_key_cannot_be_shadowed_by_an_app_override() {
    let values = Overrides::from([("app.settings".to_string(), Some("cmd-f".to_string()))]);
    assert!(model::validate(&values).is_err());
}

#[test]
fn close_tab_control_alias_is_reserved_across_rebindings() {
    for values in [
        Overrides::new(),
        Overrides::from([("app.close_tab".into(), Some("cmd-o".into()))]),
        Overrides::from([("app.close_tab".into(), None)]),
    ] {
        assert!(model::bindings(&values).iter().any(|binding| {
            binding.keystrokes()[0].as_keystroke().unparse() == "ctrl-w"
                && binding.action().as_any().is::<crate::root::CloseTab>()
        }));
    }
    let values = Overrides::from([("app.quit".into(), Some("ctrl-w".into()))]);
    assert!(model::validate(&values).unwrap_err().contains("reserved"));
}
