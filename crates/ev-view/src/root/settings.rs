//! Settings replaces the main pane without dropping its session or page.

use ev_gui::{AppContext as _, Context, Entity, EntityId, FocusHandle, Subscription, Window};

use super::{MainWindow, Root};
use crate::session::SessionView;
use crate::settings::{Closed, Settings};

// visibility and deferred focus work advance independently of each other.
#[allow(clippy::struct_excessive_bools)]
#[derive(Default)]
pub(super) struct Surface {
    pub(super) view: Option<Entity<Settings>>,
    pub(super) visible: bool,
    focus_pending: bool,
    capture_return: bool,
    return_focus: Option<FocusHandle>,
    return_view: Option<EntityId>,
    restore_pending: bool,
    closed: Option<Subscription>,
}

/// Routes the app menu and shortcut to the main window when one exists.
pub fn open(cx: &mut ev_gui::App) -> bool {
    let Some(root) = cx.try_global::<MainWindow>().and_then(|w| w.0.upgrade()) else {
        return false;
    };
    root.update(cx, Root::request_settings);
    true
}

impl Root {
    pub(super) fn settings_recorded_key(
        &mut self,
        event: &ev_gui::KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.visible
            && let Some(view) = &self.settings.view
        {
            view.update(cx, |view, cx| view.capture_recorded_key(event, cx));
        }
    }

    pub(super) fn request_settings(&mut self, cx: &mut Context<Self>) {
        if self.recovery_open() || self.connection.is_some() || !self.leave_archive_review(cx) {
            return;
        }
        if !self.settings.visible {
            self.remember_navigation(cx);
        }
        self.connection_selection = None;
        if let Some(session) = &self.session {
            session.update(cx, crate::session::SessionView::cancel_dictation);
        }
        if !self.settings.visible {
            self.settings.capture_return = true;
        }
        self.settings.visible = true;
        self.settings.focus_pending = true;
        self.hide_card(cx);
        self.menu = None;
        self.sync_focus(cx);
        cx.notify();
    }

    pub(super) fn prepare_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.capture_return {
            self.settings.return_focus = window.focused(cx);
            self.settings.return_view = self.content_id();
            self.settings.capture_return = false;
        }
        if self.settings.visible {
            self.prepare_settings_view(window, cx);
        } else if self.settings.restore_pending {
            self.settings.restore_pending = false;
            self.restore_content_focus(window);
        }
    }

    fn prepare_settings_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.view.is_none() {
            let view = cx.new(|cx| Settings::embedded(window, cx));
            self.settings.closed = Some(cx.subscribe(&view, |root, _, _: &Closed, cx| {
                root.dismiss_settings(cx);
                root.sync_focus(cx);
                root.mark_shown(cx);
                root.settings.restore_pending = true;
            }));
            self.settings.view = Some(view);
        }
        if let (Some(view), Ok(machines)) = (&self.settings.view, &self.machines) {
            let servers = machines.iter().map(|m| m.server.clone()).collect();
            view.update(cx, |view, cx| view.set_machines(servers, cx));
        }
        if self.settings.focus_pending {
            self.settings.focus_pending = false;
            window.activate_window();
            self.settings
                .view
                .as_ref()
                .unwrap()
                .update(cx, |view, cx| view.focus(window, cx));
        }
    }

    /// Navigation retains edits, but a hidden recorder must never intercept keys.
    pub(super) fn hide_settings(&mut self, cx: &mut Context<Self>) {
        if !self.settings.visible {
            return;
        }
        if let Some(session) = &self.session {
            session.update(cx, SessionView::refresh_services);
        }
        self.settings.visible = false;
        self.settings.focus_pending = false;
        self.settings.capture_return = false;
        self.settings.restore_pending = true;
        if let Some(view) = &self.settings.view {
            view.update(cx, Settings::deactivate);
        }
        // navigation publishes focus only after choosing its destination.
        cx.notify();
    }

    pub(super) fn content_id(&self) -> Option<EntityId> {
        self.page
            .as_ref()
            .map(|p| p.view().entity_id())
            .or_else(|| self.session.as_ref().map(Entity::entity_id))
    }

    fn restore_content_focus(&mut self, window: &mut Window) {
        // the window itself held the keys: the box takes them instead.
        let focus = self
            .settings
            .return_focus
            .take()
            .filter(|focus| *focus != self.focus);
        if self.content_id() == self.settings.return_view
            && let Some(focus) = focus
        {
            window.focus(&focus);
        } else {
            window.focus(&self.focus);
            if let Some(view) = &self.session {
                self.composer_focus = Some(view.entity_id());
            }
        }
    }

    /// Root owns the window-close hook, including settings hidden by navigation.
    pub(super) fn settings_keep_open(
        &mut self,
        close_window: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let blocked = self
            .settings
            .view
            .as_ref()
            .is_some_and(|view| view.read(cx).blocks_close(cx));
        if blocked {
            self.request_settings(cx);
            if let Some(view) = &self.settings.view {
                view.update(cx, |view, cx| {
                    if close_window {
                        view.request_window_close(cx);
                    } else {
                        view.request_quit(cx);
                    }
                });
            }
        }
        blocked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attention::Seen;
    use ev_gui::TestAppContext;

    #[ev_gui::test]
    fn embedded_settings_recorder_captures_before_root_key_listeners(cx: &mut TestAppContext) {
        use crate::shortcuts::tests::{candidate, install_owner, platform_key, record};
        cx.update(install_owner);
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|window, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(super::super::fixture::at(150)), cx);
            root.settings.view = Some(cx.new(|cx| Settings::test_embedded(window, cx)));
            root
        });
        root.update(cx, Root::request_settings);
        cx.run_until_parked();
        let settings = root.read_with(cx, |root, _| root.settings.view.clone().unwrap());
        let panel =
            cx.update(|window, cx| settings.update(cx, |s, cx| s.test_shortcuts(window, cx)));
        cx.run_until_parked();
        let actions = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|_, cx| {
            let quit = actions.clone();
            cx.on_action(move |_: &crate::Quit, _| quit.set(quit.get() + 1));
            let palette = actions.clone();
            cx.on_action(move |_: &super::super::TogglePalette, _| palette.set(palette.get() + 1));
        });
        let mut candidates = Vec::new();
        for key in ["cmd-k", "x"] {
            record(&panel, cx);
            cx.simulate_keystrokes(key);
            assert_eq!(actions.get(), 0);
            candidates.push(candidate(&panel, cx));
            root.read_with(cx, |root, _| {
                assert!(matches!(root.palette, super::super::palette::State::Closed));
                assert!(root.settings.visible);
            });
        }
        let cmd_k = platform_key("cmd-k");
        assert_eq!(candidates, vec![Some(cmd_k.clone()), Some("x".into())]);

        record(&panel, cx);
        for key in ["shift", "control", "alt", "platform", "function"] {
            cx.simulate_event(ev_gui::KeyDownEvent {
                keystroke: ev_gui::Keystroke::parse(key).unwrap(),
                is_held: false,
            });
            assert_eq!(candidate(&panel, cx), None);
        }
        cx.simulate_event(ev_gui::KeyDownEvent {
            keystroke: ev_gui::Keystroke::parse("cmd-q").unwrap(),
            is_held: true,
        });
        assert_eq!(candidate(&panel, cx), None);
        cx.simulate_keystrokes("cmd-k x cmd-q");
        assert_eq!(candidate(&panel, cx).as_deref(), Some(cmd_k.as_str()));
        assert_eq!(actions.get(), 0);
        // a conflicting candidate cannot be saved, but controls still receive keys.
        cx.simulate_keystrokes("tab enter");
        assert!(
            crate::shortcuts::tests::recording_error(&panel, cx)
                .unwrap()
                .contains("conflicts")
        );
        assert_eq!(candidate(&panel, cx).as_deref(), Some(cmd_k.as_str()));
        cx.simulate_keystrokes("tab space");
        crate::shortcuts::tests::assert_inactive(&panel, cx);
        cx.simulate_keystrokes("x");
        assert_eq!(crate::shortcuts::tests::search_text(&panel, cx), "x");
        record(&panel, cx);
        cx.update(|window, cx| window.focus(&root.read(cx).focus));
        cx.run_until_parked();
        crate::shortcuts::tests::assert_inactive(&panel, cx);
        record(&panel, cx);
        root.update(cx, Root::hide_settings);
        cx.run_until_parked();
        crate::shortcuts::tests::assert_inactive(&panel, cx);
        root.read_with(cx, |root, _| assert!(!root.settings.visible));
        assert_eq!(actions.get(), 0);
    }

    #[ev_gui::test]
    fn embedded_settings_recorder_preserves_recovery_modal_precedence(cx: &mut TestAppContext) {
        use crate::shortcuts::tests::{assert_inactive, candidate, install_owner, record};
        use ev_gui::Focusable as _;
        cx.update(install_owner);
        let input = cx.new(|cx| crate::editor::Editor::new("Background fixture", cx));
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|window, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(super::super::fixture::at(150)), cx);
            root.probe = Some(input.clone().into());
            root.settings.view = Some(cx.new(|cx| Settings::test_embedded(window, cx)));
            root
        });
        let navigation = std::rc::Rc::new(std::cell::Cell::new(0));
        cx.update(|window, cx| {
            window.activate_window();
            window.focus(&input.focus_handle(cx));
            let navigation = navigation.clone();
            cx.on_action(move |_: &super::super::NextTab, _| {
                navigation.set(navigation.get() + 1);
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("x cmd-shift-]");
        input.read_with(cx, |input, _| assert_eq!(input.text(), "x"));
        assert_eq!(navigation.get(), 1);
        root.update(cx, Root::request_settings);
        cx.run_until_parked();
        let settings = root.read_with(cx, |root, _| root.settings.view.clone().unwrap());
        let panel =
            cx.update(|window, cx| settings.update(cx, |s, cx| s.test_shortcuts(window, cx)));
        cx.run_until_parked();
        record(&panel, cx);
        root.update(cx, Root::show_recovery_drafts);
        cx.run_until_parked();
        root.read_with(cx, |root, _| assert!(!root.recovery_open()));
        cx.simulate_keystrokes("x");
        assert_eq!(candidate(&panel, cx).as_deref(), Some("x"));
        root.update(cx, Root::hide_settings);
        root.update(cx, Root::show_recovery_drafts);
        cx.run_until_parked();
        assert_inactive(&panel, cx);
        cx.simulate_keystrokes("x cmd-shift-]");
        input.read_with(cx, |input, _| assert_eq!(input.text(), "x"));
        assert_eq!(navigation.get(), 1);
        root.read_with(cx, |root, _| {
            assert!(root.recovery_open());
            assert!(root.selected.is_none());
            assert!(root.retained.is_empty());
            assert!(root.session.is_none());
        });
        root.update(cx, Root::show_recovery_drafts);
        cx.run_until_parked();
        cx.simulate_keystrokes("y cmd-shift-]");
        input.read_with(cx, |input, _| assert_eq!(input.text(), "xy"));
        assert_eq!(navigation.get(), 2);
    }

    #[ev_gui::test]
    fn settings_immediately_cancels_every_dictation_phase(cx: &mut TestAppContext) {
        let voice = cx.new(crate::voice::Voice::offline);
        cx.update(|cx| cx.set_global(crate::voice::VoiceHub(voice.clone())));
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|window, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(super::super::fixture::at(150)), cx);
            root.watch_window(window, cx);
            root.voice = Some(voice.clone());
            root.machines = Ok(super::super::fixture::listing(std::iter::once(
                super::super::fixture::session(5),
            )));
            root.select_tab(&("mac".into(), format!("{:032x}", 5)), cx);
            window.activate_window();
            root
        });
        cx.update(|_, cx| {
            cx.on_action(|_: &crate::settings::OpenSettings, cx| crate::settings::open(cx));
        });
        cx.run_until_parked();
        let session = root.read_with(cx, |root, _| root.session.clone().unwrap());
        for phase in ["starting", "recording", "finishing"] {
            root.update(cx, Root::hide_settings);
            cx.run_until_parked();
            let output = cx.update(|window, cx| {
                session.update(cx, |session, cx| session.test_start_dictation(window, cx))
            });
            if phase != "starting" {
                {
                    let mut output = output.lock().unwrap();
                    output.ready = true;
                    output.preview = Some(" provisional".into());
                    output.finishing = phase == "finishing";
                }
                session.update(cx, |session, cx| {
                    assert!(session.test_dictation_woke(cx));
                    assert_eq!(session.test_dictation_text(cx), "original provisional");
                });
            }
            // draw the active dispatch tree, but do not yield after opening:
            // cancellation must precede the deferred Settings focus change.
            cx.update(|window, cx| window.draw(cx).clear());
            voice.read_with(cx, |voice, cx| {
                assert!(voice.meter.read(cx).visible.get(), "{phase}");
                assert!(voice.meter.read(cx).single.get(), "{phase}");
            });
            cx.dispatch_action(crate::settings::OpenSettings);
            root.read_with(cx, |root, _| assert!(root.settings.visible, "{phase}"));
            session.read_with(cx, |session, cx| {
                assert!(!session.dictating(), "{phase}");
                assert_eq!(session.test_dictation_text(cx), "original", "{phase}");
            });
            {
                let mut output = output.lock().unwrap();
                output.ready = true;
                output.preview = Some(" late preview".into());
                output.terminal = Some(Ok(" late final".into()));
            }
            session.update(cx, |session, cx| {
                assert!(!session.test_dictation_woke(cx), "{phase}");
                assert_eq!(session.test_dictation_text(cx), "original", "{phase}");
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
            voice.read_with(cx, |voice, cx| {
                let meter = voice.meter.read(cx);
                assert!(!meter.visible.get(), "{phase}: hide both meter channels");
                assert!(!meter.single.get(), "{phase}: clear dictation meter mode");
            });
        }
    }

    #[ev_gui::test]
    fn tab_navigation_leaves_settings_without_recreating_sessions(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(super::super::fixture::at(150)), cx);
            root.machines = Ok(super::super::fixture::listing(
                (5..7).map(super::super::fixture::session),
            ));
            root
        });
        root.update(cx, |root, cx| {
            let first = ("mac".into(), format!("{:032x}", 5));
            let second = ("mac".into(), format!("{:032x}", 6));
            root.select_tab(&first, cx);
            let original = root.session.clone();
            root.select_tab(&second, cx);
            root.select_tab(&first, cx);
            root.request_settings(cx);
            root.select_tab(&first, cx);
            assert!(!root.settings.visible, "same-tab selection leaves Settings");
            assert_eq!(root.session, original);
            root.request_settings(cx);
            root.cycle_tab(crate::root::workbench::Direction::Next, cx);
            assert!(!root.settings.visible, "cycling leaves Settings");
            assert_eq!(root.selected.as_ref(), Some(&second));
            assert_eq!(root.retained.len(), 2);
            assert_eq!(root.session_events.len(), 2);
        });
    }

    #[ev_gui::test]
    fn hidden_creation_retains_settings_and_selection(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(super::super::fixture::at(150)), cx);
            root.take_listing(
                Ok(super::super::fixture::listing(std::iter::once(
                    super::super::fixture::session(5),
                ))),
                cx,
            );
            root
        });
        root.update(cx, |root, cx| {
            root.select_tab(&("mac".into(), format!("{:032x}", 5)), cx);
            root.request_settings(cx);
            root.session.clone().unwrap().update(cx, |_, cx| {
                cx.emit(crate::session::NewSession(crate::session::OpenSession {
                    machine: "mac".into(),
                    session: "background".into(),
                }));
            });
        });
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(root.settings.visible);
            assert_eq!(root.selected, Some(("mac".into(), format!("{:032x}", 5))));
            assert!(root.tabs.contains(&("mac".into(), "background".into())));
            assert_eq!(root.session_events.len(), 2);
            assert!(root.composer_focus.is_none());
        });
    }

    #[ev_gui::test]
    fn settings_retains_content_and_restores_its_focus(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root::with_feed(None, rx, Seen::new(super::super::fixture::at(150)), cx)
        });
        root.update(cx, Root::show_work_projects);
        cx.run_until_parked();
        let before = root.read_with(cx, |root, _| root.content_id());
        let focus = cx.update(|window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus);
            focus
        });
        root.update(cx, Root::request_settings);
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(root.settings.visible);
            assert_eq!(root.content_id(), before, "retain the return page");
        });
        cx.update(|window, _| assert!(!focus.is_focused(window), "settings owns focus"));
        root.update(cx, Root::hide_settings);
        cx.run_until_parked();
        root.read_with(cx, |root, _| assert_eq!(root.content_id(), before));
        cx.update(|window, _| assert!(focus.is_focused(window)));
    }

    #[ev_gui::test]
    fn settings_suppresses_background_composer_focus(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root::with_feed(None, rx, Seen::new(super::super::fixture::at(150)), cx)
        });
        root.update(cx, Root::request_settings);
        cx.run_until_parked();
        let settings_focus = cx.update(|window, cx| window.focused(cx).unwrap());
        root.update(cx, |root, cx| {
            root.composer_focus = Some(root.settings.view.as_ref().unwrap().entity_id());
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, _| assert!(settings_focus.is_focused(window)));
        root.read_with(cx, |root, _| assert!(root.composer_focus.is_some()));
    }

    #[ev_gui::test]
    fn user_navigation_hides_settings_but_keeps_the_entity(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root::with_feed(None, rx, Seen::new(super::super::fixture::at(150)), cx)
        });
        root.update(cx, Root::request_settings);
        cx.run_until_parked();
        let settings = root.read_with(cx, |root, _| root.settings.view.clone().unwrap());
        root.update(cx, Root::show_work_projects);
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(!root.settings.visible);
            assert_eq!(root.settings.view.as_ref(), Some(&settings));
        });
    }

    #[ev_gui::test]
    fn quit_dispatch_on_watched_root_is_not_reentrant(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|window, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(super::super::fixture::at(150)), cx);
            root.watch_window(window, cx);
            window.focus(&root.focus);
            root
        });
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            assert!(!root.settings.visible);
            assert!(cx.global::<MainWindow>().0.upgrade().is_some());
        });
        // dispatch through the root listener, not the centralized quit function.
        cx.dispatch_action(crate::Quit);
        cx.run_until_parked();
    }

    fn hidden_session(
        cx: &mut TestAppContext,
    ) -> (
        Entity<Root>,
        &mut ev_gui::VisualTestContext,
        ev_client::Client,
    ) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root::with_feed(None, rx, Seen::new(super::super::fixture::at(150)), cx)
        });
        let machine = super::super::fixture::listing(std::iter::empty()).remove(0);
        let client = machine.server.client;
        root.update(cx, |root, cx| {
            root.selected = Some(("mac".into(), "old".into()));
            root.sync_focus(cx);
            root.request_settings(cx);
            let mut note = crate::notify::fixture(1).remove(0);
            note.id = "session/old".into();
            note.target.session = "old".into();
            note.read = false;
            root.inbox.update(cx, |inbox, _| {
                inbox.insert("mac", client.clone(), vec![note]);
            });
        });
        cx.run_until_parked();
        (root, cx, client)
    }

    fn assert_hidden_session_unread(root: &Entity<Root>, cx: &ev_gui::VisualTestContext) {
        root.read_with(cx, |root, cx| {
            let inbox = root.inbox.read(cx);
            assert!(
                !inbox.of_session("mac", "old").unwrap().read,
                "navigation must not mark the session hidden by Settings as read"
            );
        });
    }

    #[ev_gui::test]
    fn settings_to_another_session_does_not_read_hidden_session(cx: &mut TestAppContext) {
        let (root, cx, client) = hidden_session(cx);
        root.update(cx, |root, cx| {
            root.navigate_session("mac".into(), "new".into(), &client, cx);
        });
        cx.run_until_parked();
        assert_hidden_session_unread(&root, cx);
        root.read_with(cx, |root, _| {
            assert!(!root.settings.visible);
            assert_eq!(root.selected, Some(("mac".into(), "new".into())));
        });
    }

    #[ev_gui::test]
    fn settings_to_projects_does_not_read_hidden_session(cx: &mut TestAppContext) {
        let (root, cx, _) = hidden_session(cx);
        root.update(cx, Root::show_work_projects);
        cx.run_until_parked();
        assert_hidden_session_unread(&root, cx);
        root.read_with(cx, |root, _| {
            assert!(!root.settings.visible);
            assert!(root.selected.is_none());
        });
    }

    #[ev_gui::test]
    fn settings_to_same_session_publishes_focus(cx: &mut TestAppContext) {
        let (root, cx, client) = hidden_session(cx);
        root.update(cx, |root, cx| {
            root.navigate_session("mac".into(), "old".into(), &client, cx);
        });
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            assert!(!root.settings.visible);
            assert!(
                root.inbox.read(cx).of_session("mac", "old").unwrap().read,
                "returning to the same session must publish its restored focus"
            );
        });
    }
}
