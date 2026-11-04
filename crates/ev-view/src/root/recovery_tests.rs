//! Recovery uses the real window dispatch tree and application bindings.
use super::{Key, Root, fixture};
use crate::attention::Seen;
use ev_gui::{TestAppContext, VisualTestContext, px};

fn key(id: u64) -> Key {
    ("mac".into(), format!("{id:032x}"))
}

pub(super) fn setup(cx: &mut TestAppContext) -> (ev_gui::Entity<Root>, &mut VisualTestContext) {
    setup_with_client(cx, None)
}

pub(super) fn setup_with_client(
    cx: &mut TestAppContext,
    client: Option<ev_client::Client>,
) -> (ev_gui::Entity<Root>, &mut VisualTestContext) {
    let (_, rx) = async_channel::bounded(1);
    let (root, cx) = cx.add_window_view(|window, cx| {
        let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
        let mut machines = fixture::listing((5..8).map(fixture::session));
        if let Some(client) = client {
            machines[0].server.client = client;
        }
        root.machines = Ok(machines);
        for id in 5..8 {
            root.select_tab(&key(id), cx);
            root.session.as_ref().unwrap().update(cx, |view, cx| {
                view.prefill(&format!("draft {id}"), cx);
            });
        }
        root.workbench.beside(&key(7));
        root.watch_window(window, cx);
        root
    });
    cx.update(|window, cx| {
        crate::layout::init(cx);
        crate::shortcuts::init(cx);
        super::window_keys::window_keys(&root.downgrade(), window.window_handle(), cx);
    });
    cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        root.read(cx)
            .session
            .as_ref()
            .unwrap()
            .read(cx)
            .focus_box(window, cx);
    });
    (root, cx)
}

#[ev_gui::test]
fn recovery_blocks_physical_text(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    cx.simulate_keystrokes("x");
    root.read_with(cx, |root, cx| {
        assert_eq!(root.retained[&key(7)].read(cx).box_text(cx), "draft 7");
    });
}

#[ev_gui::test]
fn recovery_blocks_bound_pane_navigation(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-alt-[");
    root.read_with(cx, |root, _| assert_eq!(root.selected, Some(key(7))));
}

#[ev_gui::test]
fn recovery_keyboard_toggle_restores_typing_baseline(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    // Toggle is an explicit keyboard-close route, independent of row activation.
    cx.simulate_keystrokes("cmd-alt-shift-r");
    cx.run_until_parked();
    cx.simulate_keystrokes("x");
    root.read_with(cx, |root, cx| {
        assert!(root.retained[&key(7)].read(cx).box_text(cx).contains('x'));
    });
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    cx.dispatch_action(super::RecoveryDrafts);
    cx.run_until_parked();
}

#[ev_gui::test]
fn recovery_escape_restores_composer_and_recover_focuses_hidden_b(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    root.read_with(cx, |root, _| assert_eq!(root.selected, Some(key(7))));
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        assert!(
            root.read(cx).retained[&key(7)]
                .read(cx)
                .box_focused(window, cx)
        );
    });
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    let row = cx
        .debug_bounds("recover-local-00000000000000000000000000000006")
        .unwrap();
    cx.simulate_click(row.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    root.read_with(cx, |root, _| assert_eq!(root.selected, Some(key(6))));
    cx.update(|window, cx| {
        assert!(
            root.read(cx).retained[&key(6)]
                .read(cx)
                .box_focused(window, cx)
        );
    });
    cx.simulate_keystrokes("x cmd-a cmd-c");
    cx.update(|_, cx| {
        assert!(
            cx.read_from_clipboard()
                .unwrap()
                .text()
                .unwrap()
                .contains("draft 6x")
        );
        assert_eq!(
            root.read(cx).retained[&key(7)].read(cx).box_text(cx),
            "draft 7"
        );
    });
}

#[ev_gui::test]
fn recovery_guards_bound_and_native_menu_actions(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let before = root.read_with(cx, |root, _| root.workbench.clone());
    let panes = cx.update(|_, cx| crate::layout::Panes::of(cx));
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    for keys in [
        "cmd-alt-[",
        "cmd-alt-]",
        "cmd-shift-]",
        "cmd-alt-shift-left",
        "cmd-alt-shift-right",
        "cmd-ctrl-alt-left",
        "cmd-ctrl-alt-right",
        "cmd-alt-right",
        "cmd-1",
        "cmd-e",
        "cmd-f",
        "cmd-b",
        "cmd-r",
    ] {
        cx.simulate_keystrokes(keys);
        root.read_with(cx, |root, _| {
            assert_eq!(root.workbench, before, "{keys}");
            assert_eq!(root.selected, Some(key(7)), "{keys}");
        });
    }
    // App dispatch is the native menu route, separate from a physical shortcut.
    cx.update(|window, _| window.activate_window());
    cx.cx.update(|cx| {
        for action in [
            Box::new(super::FocusPreviousPane) as Box<dyn ev_gui::Action>,
            Box::new(super::MoveTabToPreviousColumn),
            Box::new(super::MoveTabLeft),
            Box::new(super::CloseColumn),
            Box::new(super::WidenPane),
            Box::new(super::SelectTab1),
            Box::new(super::NextTab),
            Box::new(super::TogglePalette),
            Box::new(crate::session::ToggleChanges),
            Box::new(crate::session::OpenExplorer),
            Box::new(crate::layout::ToggleInspector),
        ] {
            cx.dispatch_action(action.as_ref());
        }
    });
    cx.run_until_parked();
    root.update(cx, Root::request_settings);
    root.read_with(cx, |root, _| {
        assert_eq!(root.workbench, before);
        assert_eq!(root.selected, Some(key(7)));
        assert!(!root.settings.visible);
        assert!(matches!(root.palette, super::palette::State::Closed));
    });
    cx.update(|_, cx| {
        assert_eq!(
            crate::layout::Panes::of(cx).inspector_open,
            panes.inspector_open
        );
        assert_eq!(crate::layout::Panes::of(cx).sidebar, panes.sidebar);
    });
}

#[ev_gui::test]
fn recovery_cancels_pending_composer_and_shields_background_click(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    let behind = cx
        .debug_bounds("surface-mac-00000000000000000000000000000005")
        .unwrap();
    root.update(cx, |root, cx| {
        root.focus_composer(cx);
        assert!(root.composer_focus.is_some());
        root.show_recovery_drafts(cx);
        assert!(root.composer_focus.is_none());
    });
    cx.run_until_parked();
    let focus = cx.update(|window, cx| window.focused(cx).unwrap());
    root.update(cx, |root, cx| {
        root.focus_composer(cx);
    });
    cx.run_until_parked();
    cx.update(|window, _| assert!(focus.is_focused(window)));
    // Top-left of A is outside the centered panel but inside its full-window dimmer.
    cx.simulate_click(
        behind.origin + ev_gui::point(px(15.), px(15.)),
        ev_gui::Modifiers::default(),
    );
    cx.simulate_keystrokes("x");
    root.read_with(cx, |root, cx| {
        assert_eq!(root.selected, Some(key(7)));
        assert_eq!(root.retained[&key(5)].read(cx).box_text(cx), "draft 5");
        assert_eq!(root.retained[&key(7)].read(cx).box_text(cx), "draft 7");
        assert!(root.composer_focus.is_none());
    });
}

#[ev_gui::test]
fn recovery_dimmer_shields_background_horizontal_scroll(cx: &mut TestAppContext) {
    let (root, cx) = setup(cx);
    cx.simulate_resize(ev_gui::size(px(1000.), px(900.)));
    cx.run_until_parked();
    root.read_with(cx, |root, _| {
        root.workbench_scroll
            .set_offset(ev_gui::point(px(0.), px(0.)));
    });
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear();
    });
    let bounds = cx.debug_bounds("workbench-columns").unwrap();
    let position = bounds.origin + ev_gui::point(px(20.), px(80.));
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    let before = root.read_with(cx, |root, _| root.workbench_scroll.offset());
    cx.simulate_event(ev_gui::ScrollWheelEvent {
        position,
        delta: ev_gui::ScrollDelta::Pixels(ev_gui::point(px(-200.), px(0.))),
        modifiers: ev_gui::Modifiers::default(),
        touch_phase: ev_gui::TouchPhase::Moved,
    });
    cx.run_until_parked();
    root.read_with(cx, |root, _| {
        assert_eq!(root.workbench_scroll.offset(), before);
    });
    cx.simulate_keystrokes("escape");
    cx.simulate_event(ev_gui::ScrollWheelEvent {
        position,
        delta: ev_gui::ScrollDelta::Pixels(ev_gui::point(px(-200.), px(0.))),
        modifiers: ev_gui::Modifiers::default(),
        touch_phase: ev_gui::TouchPhase::Moved,
    });
    cx.run_until_parked();
    root.read_with(cx, |root, _| {
        assert_ne!(
            root.workbench_scroll.offset(),
            before,
            "positive scroll control"
        );
    });
}
