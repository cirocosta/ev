//! Explicit machine onboarding; scanning never opens a connection.

use super::Root;
use crate::cards::{Tip, icon_button};
use crate::connect_machine::{ConnectMachine, ConnectMachineEvent};
use crate::icons::Icon;
use crate::settings::store;
use crate::theme;
use ev_gui::{
    AnyElement, Context, Div, Entity, FocusHandle, Subscription, Window, div, prelude::*, px,
};

pub struct Request(pub bool);

pub(super) struct Surface {
    pub(super) view: Entity<ConnectMachine>,
    return_focus: Option<FocusHandle>,
    directory: Option<ev_gui::EntityId>,
    _events: Subscription,
}

impl Root {
    pub(super) fn connection_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.connection.as_ref()?.view.clone();
        Some(
            div()
                .id("machine-overlay")
                .debug_selector(|| "machine-overlay".into())
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_start()
                .justify_center()
                .pt(px(72.))
                .px_4()
                .pb_4()
                .bg(ev_gui::rgba(0x0000_0055))
                .on_mouse_down(
                    ev_gui::MouseButton::Left,
                    cx.listener(|root, _, _, cx| {
                        if let Some(surface) = &root.connection {
                            surface.view.update(cx, ConnectMachine::close);
                        }
                        cx.stop_propagation();
                    }),
                )
                .child(
                    div()
                        .id("machine-dialog-shell")
                        .max_h_full()
                        .overflow_y_scroll()
                        .rounded_xl()
                        .shadow_lg()
                        .on_mouse_down(ev_gui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(view),
                )
                .into_any_element(),
        )
    }

    pub(super) fn open_connection(
        &mut self,
        scan: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.connection.is_some() {
            return;
        }
        self.palette = super::palette::State::Closed;
        self.menu = None;
        self.hide_card(cx);
        if let Some(view) = &self.session {
            view.update(cx, crate::session::SessionView::cancel_dictation);
        }
        let view = cx.new(|cx| ConnectMachine::new(scan, cx));
        let events = cx.subscribe(&view, |root, view, event, cx| {
            if root
                .connection
                .as_ref()
                .is_none_or(|surface| surface.view.entity_id() != view.entity_id())
            {
                return;
            }
            match event {
                ConnectMachineEvent::Closed => {
                    if let Some(surface) = root.connection.take() {
                        root.connection_return = surface.return_focus;
                    }
                    cx.notify();
                }
                ConnectMachineEvent::Ready {
                    name,
                    host,
                    config,
                    socket,
                } => {
                    root.save_connection(
                        view.clone(),
                        store::SSHWorker {
                            name: name.clone(),
                            host: host.clone(),
                            config: config.clone(),
                            socket: socket.clone(),
                        },
                        cx,
                    );
                }
            }
        });
        self.connection = Some(Surface {
            view,
            return_focus: window.focused(cx),
            directory: match &self.page {
                Some(super::Page::Directory(page)) if !self.settings.visible => {
                    Some(page.entity_id())
                }
                _ => None,
            },
            _events: events,
        });
        cx.notify();
    }

    fn save_connection(
        &mut self,
        view: Entity<ConnectMachine>,
        worker: store::SSHWorker,
        cx: &mut Context<Self>,
    ) {
        let directory = self
            .connection
            .as_ref()
            .and_then(|surface| surface.directory);
        let work = cx.background_executor().spawn(async move {
            let worker = store::add_worker(worker)?;
            let machine = crate::feed::wait_for_worker(&format!("ssh:{}", worker.name));
            Ok::<_, String>((worker, machine))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |root, cx| match result {
                Ok((worker, machine)) => {
                    root.connection_selection =
                        directory.map(|page| (page, format!("ssh:{}", worker.name)));
                    if let Some(machine) = machine {
                        root.add_connected_machine(machine, cx);
                        root.report(
                            "info",
                            "Machine connected",
                            format!("{} is ready. New sessions can run there.", worker.host),
                            cx,
                        );
                    } else {
                        root.report(
                            "info",
                            "Connection saved",
                            format!(
                                "{} is still connecting. Ev will retry automatically.",
                                worker.host
                            ),
                            cx,
                        );
                    }
                    root.refresh_connected_machine(&format!("ssh:{}", worker.name));
                    view.update(cx, |view, cx| view.saved(Ok(()), cx));
                }
                Err(error) => {
                    root.connection_selection = None;
                    view.update(cx, |view, cx| view.saved(Err(error), cx));
                }
            });
        })
        .detach();
    }

    fn add_connected_machine(
        &mut self,
        machine: crate::feed::MachineSessions,
        cx: &mut Context<Self>,
    ) {
        let mut machines = self.machines.clone().unwrap_or_default();
        if let Some(old) = machines
            .iter_mut()
            .find(|m| m.server.machine == machine.server.machine)
        {
            *old = machine;
        } else {
            machines.push(machine);
        }
        self.take_listing(Ok(machines), cx);
    }

    pub(super) fn select_connected_directory(&mut self, cx: &mut Context<Self>) {
        let Some((target, name)) = &self.connection_selection else {
            return;
        };
        let Some(super::Page::Directory(page)) = &self.page else {
            self.connection_selection = None;
            return;
        };
        if page.entity_id() != *target || self.settings.visible {
            self.connection_selection = None;
            return;
        }
        if self
            .directory_places()
            .iter()
            .any(|place| &place.machine == name)
        {
            page.update(cx, |page, cx| page.select_machine(name, cx));
            self.connection_selection = None;
        }
    }

    fn refresh_connected_machine(&self, machine: &str) {
        if let Some(refresh) = &self.refresh {
            // retained machine pages share this worker; replacing it strands their handles.
            // a full queue already guarantees fresh discovery of the saved settings.
            let _ = refresh.request(machine.into());
        }
    }
}

pub(crate) fn controls<T: 'static>(
    cx: &mut Context<T>,
    open: fn(&mut T, bool, &mut Window, &mut Context<T>),
) -> Div {
    div().flex().items_center().gap_1().children(
        [
            ("find-ssh-hosts", Icon::Search, true, "Find SSH hosts"),
            ("add-machine", Icon::Plus, false, "Add machine manually"),
        ]
        .map(|(id, icon, scan, tip)| {
            icon_button(id, icon, theme::muted())
                .debug_selector(move || id.into())
                .tab_index(0)
                .focus(|s| s.bg(theme::selected()))
                .tooltip(move |_, cx| cx.new(|_| Tip(tip)).into())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    open(this, scan, window, cx);
                }))
                .on_key_down(
                    cx.listener(move |this, e: &ev_gui::KeyDownEvent, window, cx| {
                        if !e.keystroke.modifiers.modified()
                            && matches!(e.keystroke.key.as_str(), "enter" | "space")
                        {
                            cx.stop_propagation();
                            open(this, scan, window, cx);
                        }
                    }),
                )
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_gui::TestAppContext;

    #[ev_gui::test]
    fn onboarding_refresh_preserves_existing_refresh_handles(cx: &mut TestAppContext) {
        let (tx, rx) = async_channel::bounded(1);
        let (refresh, requested) = crate::feed::refresh_fixture();
        let retained = refresh.clone();
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            root.refresh = Some(refresh);
            root
        });
        root.update(cx, |root, _| root.refresh_connected_machine("ssh:saved-2"));
        assert_eq!(requested().0, "ssh:saved-2");
        let _reply = retained.request("ssh:existing".into()).unwrap();
        assert_eq!(requested().0, "ssh:existing");
        tx.try_send(Err("original feed still owns updates".into()))
            .unwrap();
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(
                root.machines.as_ref().unwrap_err(),
                "original feed still owns updates"
            );
        });
    }

    #[ev_gui::test]
    fn escape_dismisses_modal_without_losing_directory_page(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.bind_keys(crate::editor::bindings());
            cx.bind_keys([ev_gui::KeyBinding::new(
                "cmd-,",
                crate::settings::OpenSettings,
                None,
            )]);
        });
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(std::iter::empty()));
            root.show_directory(cx);
            root
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            root.connection_wanted = Some(false);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("machine-overlay").is_some());
        assert!(cx.debug_bounds("connect-machine").is_some());
        root.read_with(cx, |root, _| assert!(root.connection.is_some()));
        cx.update(|window, cx| {
            let target = root.clone();
            cx.on_action(move |_: &crate::settings::OpenSettings, cx| {
                target.update(cx, Root::request_settings);
            });
            super::super::window_keys::window_keys(&root.downgrade(), window.window_handle(), cx);
            cx.bind_keys([ev_gui::KeyBinding::new(
                "cmd-n",
                super::super::NewSession,
                None,
            )]);
        });
        let before = cx.update(|window, cx| window.focused(cx));
        cx.simulate_keystrokes("cmd-, cmd-n");
        cx.run_until_parked();
        cx.update(|window, cx| assert_eq!(window.focused(cx), before));
        root.update(cx, Root::request_settings);
        cx.run_until_parked();
        root.read_with(cx, |root, _| assert!(!root.settings.visible));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert!(root.connection.is_none());
            assert!(matches!(root.page, Some(super::super::Page::Directory(_))));
        });
    }
    #[ev_gui::test]
    fn late_listing_keeps_intent_until_worker_arrives(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(std::iter::empty()));
            root.show_directory(cx);
            root
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            let page = root.directory_session.as_ref().unwrap();
            page.update(cx, |page, cx| page.write_path("/keep/draft", cx));
            root.connection_selection = Some((page.entity_id(), "ssh:late".into()));
            let mut machines = super::super::fixture::listing(std::iter::empty());
            root.take_listing(Ok(machines.clone()), cx);
            assert!(root.connection_selection.is_some());
            let mut worker = machines[0].clone();
            worker.server.machine = "ssh:late".into();
            worker.server.local = false;
            machines.push(worker);
            root.take_listing(Ok(machines), cx);
            assert!(root.connection_selection.is_none());
            assert!(
                root.directory_session
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .has_draft(cx)
            );
            root.page_events = std::rc::Rc::default();
        });
        let selected = std::rc::Rc::new(std::cell::RefCell::new(None));
        let captured = selected.clone();
        cx.update(|_, cx| {
            let page = root.read(cx).directory_session.as_ref().unwrap().clone();
            cx.subscribe(
                &page,
                move |_, event: &crate::directory_session::Submit, _| {
                    *captured.borrow_mut() = Some(event.machine.clone());
                },
            )
            .detach();
        });
        cx.run_until_parked();
        let button = cx.debug_bounds("start-general").unwrap();
        cx.simulate_click(button.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(selected.borrow().as_deref(), Some("ssh:late"));
    }

    #[ev_gui::test]
    fn directory_input_cancels_late_selection(cx: &mut TestAppContext) {
        cx.update(|cx| cx.bind_keys(crate::editor::bindings()));
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            root.show_directory(cx);
            root
        });
        cx.run_until_parked();
        root.update(cx, |root, _| {
            root.connection_selection = Some((
                root.directory_session.as_ref().unwrap().entity_id(),
                "ssh:late".into(),
            ));
        });
        cx.update(|window, cx| window.focus(&root.read(cx).focus));
        cx.simulate_keystrokes("a");
        root.read_with(cx, |root, _| assert!(root.connection_selection.is_none()));
    }
}
