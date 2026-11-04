//! What the main pane shows: a session the reader opens, from the
//! sidebar, a link, or a notification, or a machine's or project's page
//! in its place.

use ev_client::{Client, SessionInfo};
use ev_gui::{AnyView, AppContext as _, Context, Entity, Subscription};

use super::listing::entries;
use super::{Key, Root};
use crate::attention::{self, Mark};
use crate::crumbs::Reveal;
use crate::machine::MachineView;
use crate::session::{JevContinue, Named, NewSession, OpenSession, SessionView, short};
use std::rc::Rc;

/// A session to open at startup, across the cluster or only locally.
pub enum OpenTarget {
    Cluster(String),
    Local(String),
}

/// A session to open once a machine lists it.
pub(super) struct Wanted {
    /// Local startup resolves an exact id only on the socket's server.
    pub(super) local: bool,
    /// The machine that lists it; any when `None`.
    pub(super) machine: Option<String>,
    /// A prefix of its id.
    pub(super) prefix: String,
    pub(super) seq: Option<u64>,
}

impl From<OpenTarget> for Wanted {
    fn from(target: OpenTarget) -> Self {
        let (prefix, local) = match target {
            OpenTarget::Cluster(prefix) => (prefix, false),
            OpenTarget::Local(prefix) => (prefix, true),
        };
        Self {
            local,
            machine: None,
            prefix,
            seq: None,
        }
    }
}

/// A page the main pane shows instead of a session.
#[derive(Clone)]
pub(super) enum Page {
    Machine(Entity<MachineView>),
    Starting(Entity<super::starting::Starting>),
    Directory(Entity<crate::directory_session::DirectorySession>),
    NewSession(Entity<crate::new_session::NewSession>),
    WorkProjects(Entity<crate::work_project_manager::Manager>),
    Archive(Entity<crate::archives::Library>),
    /// A project's memory.
    Memory(Entity<crate::memory::ProjectMemory>),
}

impl Page {
    pub(super) fn view(&self) -> AnyView {
        match self {
            Page::Starting(page) => page.clone().into(),
            Page::Directory(page) => page.clone().into(),
            Page::NewSession(page) => page.clone().into(),
            Page::WorkProjects(page) => page.clone().into(),
            Page::Archive(page) => page.clone().into(),
            Page::Machine(page) => page.clone().into(),
            Page::Memory(page) => page.clone().into(),
        }
    }
}

impl Root {
    /// accept a launch from another process without replacing the workbench.
    pub(crate) fn request_open(&mut self, target: OpenTarget, cx: &mut Context<Self>) {
        if self.launches.len() >= 32 {
            self.report("failed", "Cannot open session", "32 launch requests are still waiting for session discovery; try again after they resolve", cx);
            return;
        }
        self.launches.push(target.into());
        self.open_requested(cx);
        if !self.launches.is_empty()
            && let Some(refresh) = &self.refresh
        {
            // the worker refreshes the listing before replying; no reply is needed here.
            let _ = refresh.request(String::new());
        }
        cx.notify();
    }

    pub(super) fn open_requested(&mut self, cx: &mut Context<Self>) {
        let navigation = self
            .open
            .take()
            .filter(|wanted| !self.resolve_requested(wanted, cx));
        for wanted in std::mem::take(&mut self.launches) {
            if !self.resolve_requested(&wanted, cx) {
                self.launches.push(wanted);
            }
        }
        self.open = navigation;
    }

    fn resolve_requested(&mut self, wanted: &Wanted, cx: &mut Context<Self>) -> bool {
        let Ok(machines) = &self.machines else {
            return false;
        };
        let found = machines
            .iter()
            .filter(|m| {
                let name = &m.server.machine;
                (!wanted.local || m.server.local)
                    && wanted.machine.as_ref().is_none_or(|w| w == name)
            })
            .find_map(|m| {
                let sessions = m.sessions.as_deref().ok()?;
                let s = sessions.iter().find(|s| {
                    if wanted.local {
                        s.id == wanted.prefix
                    } else {
                        s.id.starts_with(wanted.prefix.as_str())
                    }
                })?;
                Some((
                    m.server.machine.clone(),
                    s.id.clone(),
                    m.server.client.clone(),
                ))
            });
        if let Some((machine, id, client)) = found {
            let seq = wanted.seq;
            self.navigate_session(machine, id, &client, cx);
            if let Some(seq) = seq
                && let Some(session) = &self.session
            {
                session.update(cx, |view, cx| view.reveal_message(seq, cx));
            }
            return true;
        }
        false
    }

    /// Opens a session another view points at, such as a subagent's child.
    fn open_session(&mut self, request: &OpenSession, cx: &mut Context<Self>) {
        // a link from an older server names no machine.
        self.open = Some(Wanted {
            local: false,
            machine: Some(request.machine.clone()).filter(|m| !m.is_empty()),
            prefix: request.session.clone(),
            seq: None,
        });
        self.open_requested(cx);
        if self.open.is_some() {
            self.report(
                "info",
                "Session not listed yet",
                format!(
                    "{} is not listed on {} yet",
                    short(&request.session),
                    request.machine
                ),
                cx,
            );
            cx.notify();
        }
    }

    /// Opens a session just created on a machine whose client is known,
    /// before any listing names it.
    pub(crate) fn open_new(&mut self, request: &OpenSession, cx: &mut Context<Self>) {
        let client = self.clients.borrow().get(&request.machine).cloned();
        match client {
            Some(client) => {
                self.navigate_session(
                    request.machine.clone(),
                    request.session.clone(),
                    &client,
                    cx,
                );
            }
            None => self.open_session(request, cx),
        }
    }

    /// User navigation leaves settings; a setup completing in the background does not.
    pub(super) fn navigate_session(
        &mut self,
        machine: String,
        id: String,
        client: &Client,
        cx: &mut Context<Self>,
    ) {
        if !self.leave_archive_review(cx) {
            return;
        }
        if self.page.is_some()
            || self.settings.visible
            || self.selected.as_ref() != Some(&(machine.clone(), id.clone()))
        {
            self.remember_navigation(cx);
        }
        self.hide_settings(cx);
        self.select(machine, id, client, cx);
        self.sync_focus(cx);
        self.mark_shown(cx);
    }

    pub(super) fn select(
        &mut self,
        machine: String,
        id: String,
        client: &Client,
        cx: &mut Context<Self>,
    ) {
        if !self.leave_archive_review(cx) {
            return;
        }
        if self.selected.as_ref() == Some(&(machine.clone(), id.clone()))
            && self.workbench.focused.as_ref()
                == Some(&super::workbench::Surface::Session((
                    machine.clone(),
                    id.clone(),
                )))
        {
            self.show_tab(&(machine, id));
            self.reveal_focused_column();
            cx.notify();
            if let Some(session) = &self.session {
                session.update(cx, SessionView::refresh_services);
            }
            return;
        }
        if let Some(session) = &self.session {
            session.update(cx, |view, cx| {
                view.cancel_dictation(cx);
                view.workbench_mode(false, cx);
            });
        }
        self.page = None;
        self.page_events = Rc::default();
        self.selected = Some((machine.clone(), id.clone()));
        self.reveal(&machine, &id);
        // a newer choice replaces a request still waiting for its session.
        self.open = None;
        let key = (machine, id);
        let session = self.ensure_tab(key.clone(), client, cx);
        self.workbench.focus(&key);
        self.reveal_focused_column();
        self.show_tab(&key);
        self.session = Some(session);
        self.sync_surface_focus(cx);
        self.mark_shown(cx);
        self.sync_label(cx);
        self.sync_focus(cx);
        self.sync_notification(cx);
        cx.notify();
    }

    pub(super) fn reveal_focused_column(&self) {
        self.column_reveal
            .borrow_mut()
            .clone_from(&self.workbench.focused);
    }

    /// Retains one view and one set of listeners per conversation, even off screen.
    pub(super) fn ensure_tab(
        &mut self,
        key: Key,
        client: &Client,
        cx: &mut Context<Self>,
    ) -> Entity<SessionView> {
        if !self.tabs.contains(&key) {
            self.tabs.push(key.clone());
            self.trim_tabs(&key, cx);
        }
        self.workbench.ensure(&key);
        let (machine, id) = key.clone();
        let preparing = self.preparing_composer(&machine, &id);
        let session = self
            .retained
            .entry(key.clone())
            .or_insert_with(|| {
                preparing.unwrap_or_else(|| {
                    cx.new(|cx| {
                        SessionView::new(machine, id, client.clone(), self.clients.clone(), cx)
                    })
                })
            })
            .clone();
        session.update(cx, |view, cx| {
            view.workbench_mode(
                self.workbench.focused.as_ref()
                    == Some(&super::workbench::Surface::Session(key.clone())),
                cx,
            );
        });
        self.restore_surface(&key, &session, cx);
        if self.session_events.contains_key(&key) {
            session.update(cx, SessionView::refresh_services);
            return session;
        }
        let mut events = Self::companion_events(&session, cx);
        events.extend(Self::navigation_events(&session, cx));
        events.push(cx.subscribe(
            &session,
            |root, view, _: &crate::session::RequestArchive, cx| {
                let view = view.read(cx);
                let key = (view.machine.clone(), view.id.clone());
                root.begin_archive(&key, cx);
            },
        ));
        let file = session.read(cx).file_tab(cx);
        Self::keep_file_tab(&mut self.file_tabs, &key, file);
        let tab = key.clone();
        events.push(cx.subscribe(
            &session,
            |root, view, _: &crate::session::PresentFile, cx| {
                let view = view.read(cx);
                let owner = (view.machine.clone(), view.id.clone());
                root.workbench.open_file(&owner);
                root.activate_surface(&super::workbench::Surface::File { owner }, cx);
                root.focus_composer(cx);
            },
        ));
        events.push(cx.observe(&session, move |root, view, cx| {
            let next = view.read(cx).file_tab(cx);
            let closed = next.is_none();
            if Self::keep_file_tab(&mut root.file_tabs, &tab, next) {
                if closed {
                    root.remove_file_surface(&tab, cx);
                }
                cx.notify();
            }
        }));
        self.session_events.insert(key, events);
        session
    }

    fn companion_events(
        session: &Entity<SessionView>,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let mut child_keys = session.read(cx).direct_child_keys();
        vec![
            cx.observe(session, move |_, view, cx| {
                let next = view.read(cx).direct_child_keys();
                if next != child_keys {
                    child_keys = next;
                    cx.notify();
                }
            }),
            cx.subscribe(
                session,
                |root, source, created: &crate::session::CompanionCreated, cx| {
                    let source = source.read(cx);
                    let owner = (source.machine.clone(), source.id.clone());
                    let target = (
                        created.session.machine.clone(),
                        created.session.session.clone(),
                    );
                    if let Some(client) = root.client_for(&target.0) {
                        let referenced = root.workbench.references().contains(&owner);
                        // register previews before retaining their view so ensure does not
                        // turn an unopened context dock into a full-session tab.
                        if referenced && created.dock {
                            root.workbench.dock(&owner, &target);
                        }
                        root.ensure_tab(target.clone(), &client, cx);
                        if referenced {
                            if !created.dock {
                                root.workbench.open_right(&owner, &target);
                            }
                            root.bind_context_docks(cx);
                        }
                        root.reveal_focused_column();
                        // completion changes presentation, never the reader's focus.
                        cx.notify();
                    }
                },
            ),
            cx.subscribe(
                session,
                |root, source, _: &crate::session::OpenContextDock, cx| {
                    let source = source.read(cx);
                    let owner = (source.machine.clone(), source.id.clone());
                    let target = root
                        .workbench
                        .groups
                        .iter()
                        .find(|group| group.owner == owner)
                        .and_then(|group| group.dock.clone());
                    if let Some(target) = target {
                        root.workbench.open_right(&owner, &target);
                        root.workbench.group(&owner).dock = None;
                        root.bind_context_docks(cx);
                        root.select_tab(&target, cx);
                        root.focus_composer(cx);
                        root.reveal_focused_column();
                        cx.notify();
                    }
                },
            ),
            cx.subscribe(
                session,
                |root, source, _: &crate::session::HideContextDock, cx| {
                    let source = source.read(cx);
                    let owner = (source.machine.clone(), source.id.clone());
                    root.workbench.group(&owner).dock = None;
                    root.bind_context_docks(cx);
                },
            ),
            cx.subscribe(
                session,
                |root, view, settled: &crate::session::ForkSettled, cx| {
                    let key = {
                        let view = view.read(cx);
                        (view.machine.clone(), view.id.clone())
                    };
                    if !root.tabs.contains(&key)
                        && let Some(error) = &settled.0
                    {
                        root.report("failed", "Could not open companion", error.clone(), cx);
                        root.workbench.ensure(&key);
                        root.tabs.push(key);
                    }
                    root.refresh_fork_intents(cx);
                    root.drop_hidden(None, cx);
                    cx.notify();
                },
            ),
        ]
    }

    fn navigation_events(
        session: &Entity<SessionView>,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        vec![
            cx.subscribe(session, |root, _, request: &OpenSession, cx| {
                if !root.settings.visible {
                    root.open_session(request, cx);
                }
            }),
            cx.subscribe(session, |root, _, request: &crate::session::OpenAt, cx| {
                if root.settings.visible {
                    return;
                }
                root.open = Some(Wanted {
                    local: false,
                    machine: Some(request.session.machine.clone()).filter(|m| !m.is_empty()),
                    prefix: request.session.session.clone(),
                    seq: Some(request.seq),
                });
                root.open_requested(cx);
            }),
            cx.subscribe(
                session,
                |root, _, request: &crate::session::RequestNew, cx| {
                    if root.settings.visible {
                        return;
                    }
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
            cx.subscribe(session, |root, view, NewSession(request), cx| {
                root.created_from(&view, request, cx);
            }),
            cx.subscribe(session, |root, _, reveal: &Reveal, cx| {
                if !root.settings.visible {
                    root.reveal_place(reveal.clone(), cx);
                }
            }),
            cx.subscribe(session, |root, view, Named(meta), cx| {
                let key = {
                    let view = view.read(cx);
                    (view.machine.clone(), view.id.clone())
                };
                root.named(&key, meta, cx);
            }),
            cx.subscribe(session, |root, _, request: &JevContinue, cx| {
                if root.settings.visible {
                    return;
                }
                let key = (
                    request.machine.clone(),
                    format!("session/{}", request.session),
                );
                root.inbox
                    .update(cx, |inbox, cx| inbox.act(&key, "continue", cx));
            }),
        ]
    }

    fn created_from(
        &mut self,
        source: &Entity<SessionView>,
        request: &OpenSession,
        cx: &mut Context<Self>,
    ) {
        let active = !self.settings.visible
            && self.page.is_none()
            && self.session.as_ref().is_some_and(|view| view == source);
        if active {
            self.open_new(request, cx);
            self.focus_selected_composer();
        } else if let Some(client) = self.client_for(&request.machine) {
            self.ensure_tab(
                (request.machine.clone(), request.session.clone()),
                &client,
                cx,
            );
            cx.notify();
        }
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
            self.report("info", "Nothing needs you", "", cx);
            cx.notify();
            return;
        };
        let (machine, id) = (machine.to_string(), s.id.clone());
        if let Some(client) = self.client(&machine) {
            self.hide_card(cx);
            self.navigate_session(machine, id, &client, cx);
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
        let page =
            cx.new(|cx| MachineView::new(&m.server, m.sessions.clone(), self.refresh.clone(), cx));
        page.update(cx, |page, _| {
            page.set_work_projects(m.work_projects.clone().unwrap_or_default());
        });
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
    pub(super) fn show_page(
        &mut self,
        page: Page,
        events: Vec<Subscription>,
        cx: &mut Context<Self>,
    ) {
        self.connection_selection = None;
        if !self.leave_archive_review(cx) {
            return;
        }
        let same = self
            .page
            .as_ref()
            .is_some_and(|current| current.view().entity_id() == page.view().entity_id());
        let creating = matches!(page, Page::Starting(_))
            && matches!(self.page, Some(Page::NewSession(_) | Page::Directory(_)));
        if (!same || self.settings.visible)
            && !creating
            && (self.page.is_some() || self.selected.is_some() || self.settings.visible)
        {
            self.remember_navigation(cx);
        }
        self.hide_settings(cx);
        if let Some(session) = &self.session {
            session.update(cx, |view, cx| {
                view.cancel_dictation(cx);
                view.workbench_mode(false, cx);
            });
        }
        let retained_events = if same {
            Some(self.page_events.clone())
        } else {
            self.history.page_events(page.view().entity_id())
        };
        self.open = None;
        self.page = Some(page);
        // reused page entities keep one live set of action handlers.
        self.page_events = retained_events.unwrap_or_else(|| Rc::new(events));
        self.selected = None;
        self.sync_focus(cx);
        self.session = None;
        self.drop_hidden(None, cx);
        cx.notify();
    }

    /// Releases closed views without local work, never open tabs.
    pub(super) fn drop_hidden(&mut self, keep: Option<&Key>, cx: &mut Context<Self>) {
        let references = self.workbench.references();
        self.retained.retain(|k, view| {
            references.contains(k)
                || self.tabs.contains(k)
                || Some(k) == keep
                || (view.read(cx).has_local_work(cx) || view.read(cx).has_fork_work())
        });
        self.session_events.retain(|key, _| {
            self.tabs.contains(key)
                || references.contains(key)
                || self
                    .retained
                    .get(key)
                    .is_some_and(|view| view.read(cx).has_fork_work())
        });
        self.file_tabs
            .retain(|key, _| self.session_events.contains_key(key));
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
                if let Ok(projects) = &m.work_projects {
                    page.set_work_projects(projects.clone());
                }
                cx.notify();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::root::workbench::Surface;
    use ev_gui::TestAppContext;

    #[ev_gui::test]
    fn context_dock_creation_hide_and_fork_route_independently(cx: &mut TestAppContext) {
        use super::super::{Seen, fixture};
        let key = |id| (String::from("mac"), format!("{id:032x}"));
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root
        });
        let source = root.read_with(cx, |root, _| root.retained[&key(5)].clone());
        source.update(cx, |_, cx| {
            cx.emit(crate::session::CompanionCreated {
                session: OpenSession {
                    machine: "mac".into(),
                    session: key(6).1,
                },
                dock: true,
            });
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            assert_eq!(root.selected, Some(key(5)));
            assert_eq!(root.workbench.focused, Some(Surface::Session(key(5))));
            assert_eq!(root.workbench.columns.len(), 1);
            assert_eq!(root.workbench.group(&key(5)).dock, Some(key(6)));
            assert!(!root.workbench.visible(&key(6)));
            assert!(
                !root
                    .workbench
                    .columns
                    .iter()
                    .any(|c| c.tabs.contains(&Surface::Session(key(6))))
            );
            root.tabs.retain(|tab| tab != &key(6));
            root.drop_hidden(None, cx);
            assert!(root.retained.contains_key(&key(6)));
            assert!(root.session_events.contains_key(&key(6)));
            root.tabs.push(key(6));
        });
        source.update(cx, |_, cx| cx.emit(crate::session::HideContextDock));
        cx.run_until_parked();
        root.update(cx, |root, _| {
            assert_eq!(root.workbench.group(&key(5)).dock, None);
            assert!(root.tabs.contains(&key(6)));
            assert!(root.retained.contains_key(&key(6)));
        });
        source.update(cx, |_, cx| {
            cx.emit(crate::session::CompanionCreated {
                session: OpenSession {
                    machine: "mac".into(),
                    session: key(7).1,
                },
                dock: false,
            });
        });
        cx.run_until_parked();
        root.update(cx, |root, _| {
            assert!(
                root.workbench.columns[1]
                    .tabs
                    .contains(&Surface::Session(key(7)))
            );
            assert_eq!(root.selected, Some(key(5)));
            root.workbench.dock(&key(5), &key(6));
        });
        source.update(cx, |_, cx| cx.emit(crate::session::OpenContextDock));
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            assert_eq!(root.workbench.group(&key(5)).dock, None);
            assert!(root.workbench.visible(&key(6)));
            assert!(root.retained.contains_key(&key(6)));
            assert_eq!(root.selected, Some(key(6)));
            assert_eq!(
                root.composer_focus,
                Some(root.retained[&key(6)].entity_id())
            );
            root.close_tab_by_reader(&key(6), cx);
            assert_eq!(root.workbench.group(&key(5)).dock, None);
            assert!(root.closed_tabs.contains(&key(6)));
        });
    }

    #[ev_gui::test]
    fn listing_reconnects_remote_inline_child_of_local_parent(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        let old_feed = root.update(cx, |root, cx| {
            let local = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/local/s".into()),
                "viewer",
            );
            let old = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/old-ssh/s".into()),
                "viewer",
            );
            root.clients.borrow_mut().insert("xps".into(), old);
            let (_, rx) = async_channel::unbounded();
            let parent = cx.new(|cx| {
                SessionView::with_feed(
                    "mac".into(),
                    "parent".into(),
                    local.clone(),
                    root.clients.clone(),
                    rx,
                    cx,
                )
            });
            let tx = parent.update(cx, SessionView::stage_inline_child);
            assert!(!tx.is_closed(), "old child feed is retained before listing");
            root.retained
                .insert(("mac".into(), "parent".into()), parent.clone());
            let mut listing =
                super::super::fixture::listing(std::iter::once(super::super::fixture::session(0)));
            listing[0].server.machine = "mac".into();
            listing[0].server.client = local.clone();
            let mut remote = listing[0].clone();
            remote.server.machine = "xps".into();
            remote.server.local = false;
            remote.server.client = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/new-ssh/s".into()),
                "discovery",
            );
            listing.push(remote);
            root.take_listing(Ok(listing), cx);
            assert_eq!(
                root.clients.borrow()["xps"].endpoint(),
                &ev_client::Endpoint::Socket("/nonexistent/new-ssh/s".into())
            );
            assert_eq!(
                root.retained.get(&("mac".into(), "parent".into())),
                Some(&parent)
            );
            assert_eq!(parent.read(cx).client().endpoint(), local.endpoint());
            parent.update(cx, SessionView::assert_inline_child_reconnected);
            tx
        });
        cx.run_until_parked();
        assert!(
            old_feed.is_closed(),
            "listing must release old remote inline child feed even when local parent endpoint is unchanged; sync_children must not retain it"
        );
        let unchanged_feed = root.update(cx, |root, cx| {
            let parent = root.retained[&("mac".into(), "parent".into())].clone();
            let feed = parent.update(cx, SessionView::hold_inline_child);
            root.take_listing(root.machines.clone(), cx);
            feed
        });
        cx.run_until_parked();
        assert!(
            !unchanged_feed.is_closed(),
            "unchanged listings keep the existing feed"
        );
    }

    #[ev_gui::test]
    fn listing_reconnects_retained_tabs_without_replacing_them(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        let tx = root.update(cx, |root, cx| {
            let old = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/old/s".into()),
                "viewer",
            );
            let (tx, rx) = async_channel::unbounded();
            let key: Key = ("ssh:mini".into(), "test".into());
            let retained = cx.new(|cx| {
                SessionView::with_feed(
                    key.0.clone(),
                    key.1.clone(),
                    old.clone(),
                    root.clients.clone(),
                    rx,
                    cx,
                )
            });
            root.retained.insert(key.clone(), retained.clone());
            root.ensure_tab(key.clone(), &old, cx);
            assert!(!tx.is_closed());
            let mut listing =
                super::super::fixture::listing(std::iter::once(super::super::fixture::session(0)));
            listing[0].server.machine = key.0.clone();
            listing[0].server.client = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/new/s".into()),
                "discovery",
            );
            root.take_listing(Ok(listing), cx);
            assert_eq!(root.retained.get(&key), Some(&retained));
            assert!(root.tabs.contains(&key));
            tx
        });
        // dropping a task schedules cancellation; the executor releases its future.
        cx.run_until_parked();
        assert!(
            tx.is_closed(),
            "the original feed must be released even for a background tab"
        );
    }

    #[ev_gui::test]
    fn operation_feedback_stays_in_the_center_after_navigation(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            );
            let mut session = super::super::fixture::session(0);
            session.status = "idle".into();
            root.machines = Ok(super::super::fixture::listing(std::iter::once(session)));
            root
        });
        root.update(cx, |root, cx| {
            let before = root.session_list_rows(None).0;
            root.next_needing_you(cx);
            assert_eq!(root.session_list_rows(None).0, before);
            let (_, n) = root
                .inbox
                .read(cx)
                .all()
                .next()
                .expect("feedback in center");
            assert_eq!(n.title, "Nothing needs you");
            assert!(!n.important());
            root.show_work_projects(cx);
            assert_eq!(
                root.inbox.read(cx).all().count(),
                1,
                "navigation keeps history"
            );
        });
    }

    #[ev_gui::test]
    fn local_startup_never_selects_a_remote_copy_or_prefix(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        let exact = super::super::fixture::session(1);
        let mut prefix = exact.clone();
        prefix.id.push('a');
        let mut remote = super::super::fixture::listing(std::iter::once(exact.clone()));
        remote[0].server.local = false;
        remote[0].server.machine = "remote".into();
        let mut local = super::super::fixture::listing(std::iter::once(prefix));
        remote.append(&mut local);
        root.update(cx, |root, cx| {
            root.machines = Ok(remote);
            root.open = Some(Wanted {
                local: true,
                machine: None,
                prefix: exact.id.clone(),
                seq: None,
            });
            root.open_requested(cx);
            assert!(root.selected.is_none(), "no exact local session exists yet");
            assert!(
                root.open.is_some(),
                "remote match must not consume local intent"
            );
            root.machines.as_mut().unwrap()[1]
                .sessions_mut()
                .unwrap()
                .push(exact.clone());
            root.open_requested(cx);
            assert_eq!(root.selected, Some(("mac".into(), exact.id)));
            assert!(root.open.is_none());
        });
    }
    #[ev_gui::test]
    fn launch_requests_reuse_tabs_and_keep_local_routing(cx: &mut TestAppContext) {
        let (root, cx) = super::super::recovery_tests::setup(cx);
        cx.cx.update(|cx| {
            let count = cx.windows().len();
            crate::handle_launch(crate::instance::Request::Local(format!("{:032x}", 5)), cx);
            assert_eq!(
                cx.windows().len(),
                count,
                "handoff must reuse the main window"
            );
        });
        root.update(cx, |root, cx| {
            assert_eq!(root.selected, Some(("mac".into(), format!("{:032x}", 5))));
            let existing = root.retained[&("mac".into(), format!("{:032x}", 5))].clone();
            let count = root.retained.len();
            root.request_open(OpenTarget::Local(format!("{:032x}", 5)), cx);
            assert_eq!(root.selected, Some(("mac".into(), format!("{:032x}", 5))));
            assert_eq!(root.retained.len(), count);
            assert_eq!(
                root.retained[&("mac".into(), format!("{:032x}", 5))],
                existing
            );
            let missing = format!("{:032x}", 99);
            root.request_open(OpenTarget::Local(missing.clone()), cx);
            assert!(root.launches.last().unwrap().local);
            assert_eq!(root.launches.last().unwrap().prefix, missing);
            root.request_open(OpenTarget::Cluster("0000".into()), cx);
            assert!(
                root.launches.len() == 1,
                "cluster prefixes resolve while the missing local launch remains queued"
            );
        });
    }
    #[ev_gui::test]
    fn pending_launches_preserve_startup_and_each_other(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root::with_feed(
                Some(format!("{:032x}", 1)),
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        root.update(cx, |root, cx| {
            root.request_open(OpenTarget::Local(format!("{:032x}", 2)), cx);
            root.request_open(OpenTarget::Local(format!("{:032x}", 3)), cx);
            root.take_listing(
                Ok(super::super::fixture::listing(
                    (1..=3).map(super::super::fixture::session),
                )),
                cx,
            );
            for id in 1..=3 {
                assert!(
                    root.tabs.contains(&("mac".into(), format!("{id:032x}"))),
                    "accepted target {id} must open"
                );
            }
        });
    }
    #[ev_gui::test]
    fn pending_launches_are_bounded_and_overflow_is_visible(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root::with_feed(
                None,
                rx,
                super::super::Seen::new(chrono::Utc::now().fixed_offset()),
                cx,
            )
        });
        root.update(cx, |root, cx| {
            for id in 0..33 {
                root.request_open(OpenTarget::Local(format!("{id:032x}")), cx);
            }
            assert_eq!(root.launches.len(), 32);
            assert_eq!(root.launches[0].prefix, format!("{:032x}", 0));
            assert!(
                root.inbox
                    .read(cx)
                    .all()
                    .any(|(_, notice)| notice.title == "Cannot open session")
            );
        });
    }
}
