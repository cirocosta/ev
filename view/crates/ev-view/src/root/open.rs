//! What the main pane shows: a session the reader opens, from the
//! sidebar, a link, or a notification, or a machine's or project's page
//! in its place.

use ev_client::{Client, SessionInfo};
use gpui::{AnyView, AppContext as _, Context, Entity, Subscription, Window};

use super::Root;
use super::listing::entries;
use crate::attention::{self, Mark};
use crate::crumbs::Reveal;
use crate::machine::MachineView;
use crate::session::{JevContinue, Named, NewSession, OpenSession, SessionView, short};

/// A session to open once a machine lists it.
pub(super) struct Wanted {
    /// The machine that lists it; any when `None`.
    pub(super) machine: Option<String>,
    /// A prefix of its id.
    pub(super) prefix: String,
}

/// A page the main pane shows instead of a session.
pub(super) enum Page {
    Machine(Entity<MachineView>),
    Projects(Entity<crate::project_manager::ProjectManager>),
    /// A project's memory.
    Memory(Entity<crate::memory::ProjectMemory>),
}

impl Page {
    pub(super) fn view(&self) -> AnyView {
        match self {
            Page::Machine(page) => page.clone().into(),
            Page::Memory(page) => page.clone().into(),
            Page::Projects(page) => page.clone().into(),
        }
    }
}

impl Root {
    pub(super) fn open_requested(&mut self, cx: &mut Context<Self>) {
        let (Some(wanted), Ok(machines)) = (&self.open, &self.machines) else {
            return;
        };
        let found = machines
            .iter()
            .filter(|m| {
                let name = &m.server.machine;
                wanted.machine.as_ref().is_none_or(|w| w == name)
            })
            .find_map(|m| {
                let sessions = m.sessions.as_ref().ok()?;
                let s = sessions
                    .iter()
                    .find(|s| s.id.starts_with(wanted.prefix.as_str()))?;
                Some((
                    m.server.machine.clone(),
                    s.id.clone(),
                    m.server.client.clone(),
                ))
            });
        if let Some((machine, id, client)) = found {
            self.open = None;
            self.notice = None;
            self.select(machine, id, client, cx);
        }
    }

    /// Opens a session another view points at, such as a subagent's child.
    fn open_session(&mut self, request: &OpenSession, cx: &mut Context<Self>) {
        // a link from an older server names no machine.
        self.open = Some(Wanted {
            machine: Some(request.machine.clone()).filter(|m| !m.is_empty()),
            prefix: request.session.clone(),
        });
        self.open_requested(cx);
        if self.open.is_some() {
            self.notice = Some(format!(
                "{} is not listed on {} yet",
                short(&request.session),
                request.machine
            ));
            cx.notify();
        }
    }

    /// Opens a session just created on a machine whose client is known,
    /// before any listing names it.
    pub(super) fn open_new(&mut self, request: &OpenSession, cx: &mut Context<Self>) {
        let client = self.clients.borrow().get(&request.machine).cloned();
        match client {
            Some(client) => {
                self.select(request.machine.clone(), request.session.clone(), client, cx);
            }
            None => self.open_session(request, cx),
        }
    }

    pub(super) fn select(
        &mut self,
        machine: String,
        id: String,
        client: Client,
        cx: &mut Context<Self>,
    ) {
        if self.selected.as_ref() == Some(&(machine.clone(), id.clone())) {
            return;
        }
        self.page = None;
        self.page_events.clear();
        self.selected = Some((machine.clone(), id.clone()));
        self.reveal(&machine, &id);
        // a newer choice replaces a request still waiting for its session.
        self.open = None;
        self.notice = None;
        let key = (machine.clone(), id.clone());
        // only a session holding an unsaved file draft stays open in the
        // background; the others drop their streams as before.
        self.retained
            .retain(|k, view| *k == key || view.read(cx).file_blocks_close(cx));
        let session = self
            .retained
            .entry(key)
            .or_insert_with(|| {
                cx.new(|cx| SessionView::new(machine, id, client, self.clients.clone(), cx))
            })
            .clone();
        self.session_events = vec![
            cx.subscribe(&session, |root, _, request: &OpenSession, cx| {
                root.open_session(request, cx);
            }),
            cx.subscribe(
                &session,
                |root, _, request: &crate::session::RequestNew, cx| {
                    root.request_new(
                        crate::session::RequestNew {
                            repository: request.repository.clone(),
                            machine: request.machine.clone(),
                            request: request.request.clone(),
                        },
                        cx,
                    );
                },
            ),
            cx.subscribe(&session, |root, _, NewSession(request), cx| {
                root.open_new(request, cx);
            }),
            cx.subscribe(&session, |root, _, reveal: &Reveal, cx| {
                root.reveal_place(reveal.clone(), cx);
            }),
            cx.subscribe(&session, |root, view, Named(meta), cx| {
                let key = {
                    let view = view.read(cx);
                    (view.machine.clone(), view.id.clone())
                };
                root.named(&key, meta, cx);
            }),
            cx.subscribe(&session, |root, _, request: &JevContinue, cx| {
                let key = (
                    request.machine.clone(),
                    format!("session/{}", request.session),
                );
                root.inbox
                    .update(cx, |inbox, cx| inbox.act(&key, "continue", cx));
            }),
        ];
        self.session = Some(session);
        self.mark_shown(cx);
        self.sync_label(cx);
        self.sync_focus(cx);
        self.sync_notification(cx);
        cx.notify();
    }

    /// Opens the next session that needs the reader, after the open one.
    pub(super) fn next_needing_you(&mut self, cx: &mut Context<Self>) {
        let Ok(machines) = &self.machines else {
            return;
        };
        let all = entries(machines);
        let marked: Vec<(Mark, &str, &SessionInfo)> = all
            .iter()
            .map(|&(m, s)| (attention::mark(m, s, Some(&self.seen)), m, s))
            .collect();
        let current = self
            .selected
            .as_ref()
            .map(|(m, id)| (m.as_str(), id.as_str()));
        let Some((machine, s)) = attention::next(&marked, current) else {
            self.notice = Some("Nothing needs you".into());
            cx.notify();
            return;
        };
        let (machine, id) = (machine.to_string(), s.id.clone());
        if let Some(client) = self.client(&machine) {
            self.hide_card(cx);
            self.select(machine, id, client, cx);
        }
    }

    /// Shows a machine's page in place of the selected session.
    pub(super) fn show_machine(&mut self, name: &str, cx: &mut Context<Self>) {
        let Ok(machines) = &self.machines else {
            return;
        };
        let Some(m) = machines.iter().find(|m| m.server.machine == name) else {
            return;
        };
        let page = cx.new(|cx| MachineView::new(&m.server, m.sessions.clone(), cx));
        let events = vec![
            cx.subscribe(&page, |root, _, request: &OpenSession, cx| {
                root.open_session(request, cx);
            }),
            cx.subscribe(&page, |root, _, reveal: &Reveal, cx| {
                root.reveal_place(reveal.clone(), cx);
            }),
        ];
        self.show_page(Page::Machine(page), events, cx);
    }

    pub(super) fn show_projects(&mut self, cx: &mut Context<Self>) {
        let Ok(machines) = &self.machines else { return };
        let places = machines
            .iter()
            .map(|m| crate::project_manager::Place {
                machine: m.server.machine.clone(),
                client: m.server.client.clone(),
                local: m.server.local,
            })
            .collect();
        let page = self
            .project_manager
            .clone()
            .filter(|page| page.read(cx).has_draft())
            .unwrap_or_else(|| {
                cx.new(|cx| crate::project_manager::ProjectManager::new(places, cx))
            });
        self.project_manager = Some(page.clone());
        let events = vec![cx.subscribe(
            &page,
            |root, _, changed: &crate::project_manager::ProjectChanged, cx| {
                if let Ok(machines) = &mut root.machines
                    && let Some(machine) = machines
                        .iter_mut()
                        .find(|m| m.server.machine == changed.machine)
                {
                    machine.projects = Ok(changed.projects.clone());
                }
                root.replace();
                cx.notify();
            },
        )];
        self.show_page(Page::Projects(page), events, cx);
    }

    /// Shows a project's memory in place of the selected session, from
    /// the local server, which keeps every project's facts.
    pub(super) fn show_memory(&mut self, key: &str, cx: &mut Context<Self>) {
        let Ok(machines) = &self.machines else {
            return;
        };
        let Some(server) = machines.iter().map(|m| &m.server).find(|s| s.local) else {
            return;
        };
        let client = server.client.clone();
        let page = cx.new(|cx| crate::memory::ProjectMemory::new(client, key.to_string(), cx));
        let events = vec![
            cx.subscribe(&page, |root, _, open: &crate::memory::OpenSource, cx| {
                let request = OpenSession {
                    machine: open.machine.clone(),
                    session: open.session.clone(),
                };
                root.open_session(&request, cx);
            }),
        ];
        self.show_page(Page::Memory(page), events, cx);
    }

    /// Shows `page` in place of the selected session.
    fn show_page(&mut self, page: Page, events: Vec<Subscription>, cx: &mut Context<Self>) {
        self.page = Some(page);
        self.page_events = events;
        self.selected = None;
        self.sync_focus(cx);
        self.session = None;
        self.session_events.clear();
        self.notice = None;
        cx.notify();
    }

    /// Hands the machine page the latest listing of its sessions.
    pub(super) fn refresh_machine_page(&self, cx: &mut Context<Self>) {
        let (Some(Page::Machine(page)), Ok(machines)) = (&self.page, &self.machines) else {
            return;
        };
        let name = page.read(cx).machine.clone();
        if let Some(m) = machines.iter().find(|m| m.server.machine == name) {
            let sessions = m.sessions.clone();
            page.update(cx, |page, cx| {
                page.set_sessions(sessions);
                cx.notify();
            });
        }
    }

    /// Starts a session on a machine in a directory with the server's
    /// default settings, and opens it.
    pub(super) fn new_session(
        &mut self,
        machine: String,
        cwd: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client(&machine) else {
            return;
        };
        let request = ev_client::Create {
            id: ev_client::new_input_id(),
            cwd,
            ..ev_client::Create::default()
        };
        cx.spawn_in(window, async move |this, cx| {
            let created = cx
                .background_executor()
                .spawn(async move { client.create(&request) })
                .await;
            let _ = this.update_in(cx, |root, window, cx| {
                match created {
                    Ok(info) => {
                        let request = OpenSession {
                            machine,
                            session: info.id,
                        };
                        root.open_new(&request, cx);
                        if let Some(session) = &root.session {
                            session.read(cx).focus_box(window, cx);
                        }
                    }
                    Err(err) => root.notice = Some(format!("Could not start a session: {err}")),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
