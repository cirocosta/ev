//! The window: projects and machines on the left, the selected session's
//! transcript in the middle, and its details on the right.

use ev_client::{Client, SessionInfo};
use gpui::{
    AnyView, AppContext as _, Context, Entity, FocusHandle, ListAlignment, ListState, Pixels,
    Point, Subscription, Task, Window, actions, px,
};

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

mod card;
mod empty;
#[cfg(any(test, feature = "perf"))]
pub(crate) mod fixture;
mod frame;
#[cfg(test)]
mod idle;
mod listing;
mod machine_card;
#[cfg(feature = "perf")]
pub mod perf;
mod place;
mod routines;
mod rows;
mod sidebar;

use crate::attention::{self, Halos, Mark, Seen, Spots};
use crate::crumbs::Reveal;
use crate::feed::{self, MachineSessions};
use crate::machine::MachineView;
use crate::notify::{Bell, Center, Inbox, InboxEvent, Toasts};
use crate::placement::{Placements, Preferences};
use crate::session::{JevContinue, Named, NewSession, OpenSession, SessionView, short};
use crate::subagent::Clients;

use card::Hover;
use empty::Facts;
use frame::Part;
use listing::trail;
pub(crate) use listing::{Entry, Keys, archived, entries, machine_projects, project_name};
use sidebar::{Archive, Group, SideRow};

/// A session by machine name and id.
type Key = (String, String);

/// A session to open once a machine lists it.
struct Wanted {
    /// The machine that lists it; any when `None`.
    machine: Option<String>,
    /// A prefix of its id.
    prefix: String,
}

/// A page the main pane shows instead of a session.
enum Page {
    Machine(Entity<MachineView>),
    /// A project's memory.
    Memory(Entity<crate::memory::ProjectMemory>),
}

impl Page {
    fn view(&self) -> AnyView {
        match self {
            Page::Machine(page) => page.clone().into(),
            Page::Memory(page) => page.clone().into(),
        }
    }
}

actions!(ev_view, [NextNeedingYou]);

pub struct Root {
    pub focus: FocusHandle,
    machines: Result<Vec<MachineSessions>, String>,
    /// The client of every machine the last listing named, shared with
    /// the session view for the children of its subagents.
    clients: Clients,
    selected: Option<(String, String)>,
    session: Option<Entity<SessionView>>,
    /// A session to open once a machine lists it.
    open: Option<Wanted>,
    /// Why the last request to open a session failed.
    notice: Option<String>,
    session_events: Vec<Subscription>,
    /// The page shown instead of a session, and what the root hears
    /// from it.
    page: Option<Page>,
    page_events: Vec<Subscription>,
    /// What the reader opened of the Routines section, and the editor
    /// of a routine, while it shows.
    routine_folds: routines::Folds,
    editing: Option<routines::Editing>,
    /// Whether the reader folded the projects or the cluster section.
    projects_folded: bool,
    cluster_folded: bool,
    /// Machines the reader opened in the cluster, by name; they start
    /// folded.
    opened_machines: HashSet<String>,
    /// The project groups the reader opened, in both sections; they
    /// start folded.
    opened: HashSet<Group>,
    /// Sessions whose subagents show under them, by machine and id.
    unfolded: HashSet<(String, String)>,
    /// The lists whose archived sessions or projects the reader asked
    /// to see.
    archives: HashSet<Archive>,
    /// The sidebar's order while the pointer is over it, by machine and
    /// id, so rows never move under the reader; `None` otherwise.
    frozen: Option<HashMap<(String, String), usize>>,
    /// The sidebar's rows as last laid out, the list that draws those in
    /// view, and the place a crumb asked it to show.
    side: Vec<SideRow>,
    sidebar_list: ListState,
    scroll_to: Option<Reveal>,
    /// What this viewer last showed of each session, for unread marks.
    seen: Seen,
    /// What the sidebar found that the empty pane shows, from the last
    /// time the sidebar drew; the pane takes it.
    facts: std::cell::RefCell<Option<Facts>>,
    /// The project header under the pointer: the only one with a
    /// memory button.
    header_hover: Option<Group>,
    /// The row under the pointer, the row whose hover card shows, and
    /// whether the pointer is on that card.
    hover: Option<Hover>,
    card: Option<Hover>,
    card_hovered: bool,
    /// The context menu's session, and where the pointer opened it.
    menu: Option<(Key, Point<Pixels>)>,
    /// Where each project's new sessions may run, from the last listing.
    placements: Placements,
    /// The machine the reader last chose for each project.
    prefs: Preferences,
    /// The project whose placement menu shows, and where.
    placing: Option<(String, Point<Pixels>)>,
    /// An action that takes control from another client, armed by a
    /// first click.
    armed: Option<(Key, card::Act)>,
    /// Actions on their way.
    sending: HashSet<(Key, card::Act)>,
    /// The fastest frame interval the dots drawn last asked for, and the
    /// timer that redraws them; none when no drawn dot moves.
    frames: Cell<Option<Duration>>,
    breath: Option<(Duration, Task<()>)>,
    /// Where the moving dots are, and the view that animates them.
    spots: Spots,
    halos: Entity<Halos>,
    sidebar_view: Entity<Part>,
    /// The main pane with no session open, a view of its own like the
    /// sidebar, so that a frame of the halos does not build it again.
    empty_view: Entity<Part>,
    /// The notifications of every machine, and the views that draw them,
    /// each of its own, so that a notification redraws only them.
    pub(crate) inbox: Entity<Inbox>,
    pub(crate) toasts: Entity<Toasts>,
    bell: Entity<Bell>,
    center: Entity<Center>,
    /// The inbox's events and the window's activation.
    subscriptions: Vec<Subscription>,
    /// A view that stands in for a session in tests.
    #[cfg(test)]
    probe: Option<gpui::AnyView>,
    _machines: Task<()>,
}

impl Root {
    pub fn new(open: Option<String>, cx: &mut Context<Self>) -> Self {
        let mut root = Self::with_feed(open, feed::machines(), Seen::load(), cx);
        root.prefs = Preferences::load();
        root
    }

    /// A window fed listings by `rx`, with `seen` as what it showed.
    fn with_feed(
        open: Option<String>,
        rx: async_channel::Receiver<Result<Vec<MachineSessions>, String>>,
        seen: Seen,
        cx: &mut Context<Self>,
    ) -> Self {
        let me = cx.entity();
        let sidebar_view = cx.new(|cx| Part::new(&me, Root::draw_sidebar, cx));
        let empty_view = cx.new(|cx| Part::new(&me, Root::empty_state, cx));
        let spots = Spots::default();
        let halos = cx.new(|_| Halos::new(spots.clone()));
        let inbox = cx.new(|_| Inbox::new());
        let toasts = cx.new(|cx| Toasts::new(inbox.clone(), cx));
        let bell = cx.new(|cx| Bell::new(inbox.clone(), cx));
        let center = cx.new(|cx| Center::new(inbox.clone(), cx));
        let inbox_events = vec![
            cx.subscribe(&inbox, |root, _, event: &InboxEvent, cx| {
                root.inbox_event(event, cx);
            }),
            // a dragged edge moves the sidebar and the bell; the
            // inspector's edge leaves the root alone.
            cx.observe_global::<crate::layout::Panes>({
                let mut width = crate::layout::Panes::sidebar_width(cx);
                move |_, cx| {
                    let now = crate::layout::Panes::sidebar_width(cx);
                    if (now - width).abs() > 0.1 {
                        width = now;
                        cx.notify();
                    }
                }
            }),
        ];
        let task = cx.spawn(async move |this, cx| {
            while let Ok(update) = rx.recv().await {
                let applied = this.update(cx, |root, cx| {
                    if let Ok(machines) = &update {
                        *root.clients.borrow_mut() = machines
                            .iter()
                            .map(|m| (m.server.machine.clone(), m.server.client.clone()))
                            .collect();
                    }
                    root.machines = update;
                    root.follow_notifications(cx);
                    root.replace();
                    root.mark_shown(cx);
                    root.sync_label(cx);
                    root.refresh_machine_page(cx);
                    root.open_requested(cx);
                    cx.notify();
                });
                if applied.is_err() {
                    return;
                }
            }
        });
        Self {
            focus: cx.focus_handle(),
            machines: Ok(Vec::new()),
            clients: Clients::default(),
            selected: None,
            session: None,
            open: open.map(|prefix| Wanted {
                machine: None,
                prefix,
            }),
            notice: None,
            session_events: Vec::new(),
            page: None,
            page_events: Vec::new(),
            routine_folds: routines::Folds::default(),
            editing: None,
            projects_folded: false,
            cluster_folded: false,
            opened_machines: HashSet::new(),
            opened: HashSet::new(),
            unfolded: HashSet::new(),
            archives: HashSet::new(),
            frozen: None,
            side: Vec::new(),
            sidebar_list: ListState::new(0, ListAlignment::Top, px(200.)),
            scroll_to: None,
            seen,
            hover: None,
            header_hover: None,
            facts: std::cell::RefCell::default(),
            card: None,
            card_hovered: false,
            menu: None,
            placements: Placements::default(),
            prefs: Preferences::default(),
            placing: None,
            armed: None,
            sending: HashSet::new(),
            frames: Cell::new(None),
            breath: None,
            spots,
            halos,
            sidebar_view,
            empty_view,
            inbox,
            toasts,
            bell,
            center,
            subscriptions: inbox_events,
            #[cfg(test)]
            probe: None,
            _machines: task,
        }
    }

    /// Follows the window's activation, so that what the reader sees is
    /// read and what they miss may reach macOS.
    pub fn watch_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let activation = cx.observe_window_activation(window, |root, window, cx| {
            root.tell_focus(Some(window.is_window_active()), cx);
        });
        self.subscriptions.push(activation);
        self.tell_focus(Some(window.is_window_active()), cx);
    }

    /// Tells the inbox where the reader looks, and whether the window is
    /// active when that changed.
    fn tell_focus(&self, active: Option<bool>, cx: &mut Context<Self>) {
        let selected = self.selected.clone();
        self.inbox.update(cx, |inbox, cx| {
            let active = active.unwrap_or(inbox.active());
            inbox.set_focus(active, selected, cx);
        });
    }

    fn sync_focus(&self, cx: &mut Context<Self>) {
        self.tell_focus(None, cx);
    }

    /// Follows the notifications of each listed machine.
    fn follow_notifications(&self, cx: &mut Context<Self>) {
        let Ok(machines) = &self.machines else {
            return;
        };
        let servers: Vec<(String, Client)> = machines
            .iter()
            .filter(|m| m.stale.is_none() && m.sessions.is_ok())
            .map(|m| (m.server.machine.clone(), m.server.client.clone()))
            .collect();
        self.inbox
            .update(cx, |inbox, cx| inbox.follow(&servers, cx));
    }

    fn inbox_event(&mut self, event: &InboxEvent, cx: &mut Context<Self>) {
        match event {
            InboxEvent::Open { machine, session } => {
                let request = OpenSession {
                    machine: machine.clone(),
                    session: session.clone(),
                };
                self.open_new(&request, cx);
            }
            InboxEvent::Changed { machine, session } => {
                // the hover card shows a session's notification; nothing
                // else here draws one.
                let key = (machine.clone(), session.clone());
                if self.shows_card(&key) {
                    cx.notify();
                }
                if self.selected.as_ref() == Some(&key) {
                    self.sync_notification(cx);
                }
            }
            InboxEvent::OpenMemory { machine, repo } if repo.is_empty() => {
                self.show_machine(machine, cx);
            }
            InboxEvent::OpenMemory { repo, .. } => self.show_memory(repo, cx),
            InboxEvent::Raised(_) => {}
        }
    }

    /// Hands the open session what its notification says: Jev's verdict
    /// and whether it offers Continue.
    fn sync_notification(&self, cx: &mut Context<Self>) {
        let (Some((machine, session)), Some(view)) = (&self.selected, &self.session) else {
            return;
        };
        let state = self
            .inbox
            .read(cx)
            .of_session(machine, session)
            .map(|n| (n.jev.clone(), n.actions.iter().any(|a| a.id == "continue")));
        view.update(cx, |view, cx| view.set_notification(state, cx));
    }

    fn open_requested(&mut self, cx: &mut Context<Self>) {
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
    fn open_new(&mut self, request: &OpenSession, cx: &mut Context<Self>) {
        let client = self.clients.borrow().get(&request.machine).cloned();
        match client {
            Some(client) => {
                self.select(request.machine.clone(), request.session.clone(), client, cx);
            }
            None => self.open_session(request, cx),
        }
    }

    fn select(&mut self, machine: String, id: String, client: Client, cx: &mut Context<Self>) {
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
        let session = cx.new(|cx| SessionView::new(machine, id, client, self.clients.clone(), cx));
        self.session_events = vec![
            cx.subscribe(&session, |root, _, request: &OpenSession, cx| {
                root.open_session(request, cx);
            }),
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

    /// Records that the reader saw the open session as listed, so a turn
    /// that ends while it shows is not unread.
    fn mark_shown(&mut self, cx: &mut Context<Self>) {
        let (Some(key), Ok(machines)) = (&self.selected, &self.machines) else {
            return;
        };
        if let Some(s) = listing::listed(machines, key)
            && self.seen.mark(&key.0, s)
        {
            self.save_seen(cx);
        }
    }

    fn save_seen(&mut self, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.seen.snapshot() {
            cx.background_executor()
                .spawn(async move { crate::record::save(snapshot) })
                .detach();
        }
    }

    /// Opens the next session that needs the reader, after the open one.
    fn next_needing_you(&mut self, cx: &mut Context<Self>) {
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

    /// How many listed sessions need the reader.
    fn needing(&self, sessions: &[Entry]) -> usize {
        sessions
            .iter()
            .filter(|(m, s)| attention::mark(m, s, Some(&self.seen)).needs_you())
            .count()
    }

    /// Gives the open session the label its server last listed, and
    /// where it sits among the sessions of every machine.
    fn sync_label(&mut self, cx: &mut Context<Self>) {
        let (Some(key), Some(view), Ok(machines)) = (&self.selected, &self.session, &self.machines)
        else {
            return;
        };
        let listed = listing::listed(machines, key);
        let label = listed.and_then(|s| s.label.clone());
        let verdict = listed.and_then(|s| s.jev.clone());
        let titles = machines
            .iter()
            .filter_map(|m| m.sessions.as_ref().ok())
            .flatten()
            .map(|s| (s.id.clone(), s.display_title().to_string()))
            .collect();
        let all = entries(machines);
        let local = machines
            .iter()
            .find(|m| m.server.local)
            .map(|m| m.server.machine.as_str());
        let trail = trail(&all, &Keys::new(&all), (&key.0, &key.1), local);
        view.update(cx, |view, cx| {
            view.set_label(label, titles, cx);
            view.set_trail(trail, cx);
            view.set_verdict(verdict, cx);
        });
    }

    /// Shows a machine's page in place of the selected session.
    fn show_machine(&mut self, name: &str, cx: &mut Context<Self>) {
        let Ok(machines) = &self.machines else {
            return;
        };
        let Some(m) = machines.iter().find(|m| m.server.machine == name) else {
            return;
        };
        let page =
            cx.new(|cx| MachineView::new(&m.server, m.sessions.clone(), m.activity.clone(), cx));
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
    fn show_memory(&mut self, key: &str, cx: &mut Context<Self>) {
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
    fn refresh_machine_page(&self, cx: &mut Context<Self>) {
        let (Some(Page::Machine(page)), Ok(machines)) = (&self.page, &self.machines) else {
            return;
        };
        let name = page.read(cx).machine.clone();
        if let Some(m) = machines.iter().find(|m| m.server.machine == name) {
            let (sessions, activity) = (m.sessions.clone(), m.activity.clone());
            page.update(cx, |page, cx| {
                page.set_sessions(sessions);
                page.set_activity(activity);
                cx.notify();
            });
        }
    }

    /// The client of the machine named `machine`.
    fn client(&self, machine: &str) -> Option<Client> {
        let machines = self.machines.as_ref().ok()?;
        let m = machines.iter().find(|m| m.server.machine == machine)?;
        Some(m.server.client.clone())
    }

    /// The listed session `key` names.
    fn listed(&self, key: &Key) -> Option<&SessionInfo> {
        listing::listed(self.machines.as_ref().ok()?, key)
    }

    fn listed_mut(&mut self, (machine, id): &Key) -> Option<&mut SessionInfo> {
        self.machines
            .as_mut()
            .ok()?
            .iter_mut()
            .filter(|m| m.server.machine == *machine)
            .filter_map(|m| m.sessions.as_mut().ok())
            .flatten()
            .find(|s| s.id == *id)
    }

    /// Whether a machine missed the last listing and shows what it
    /// listed before.
    fn stale(&self, machine: &str) -> bool {
        self.machines.as_ref().is_ok_and(|ms| {
            ms.iter()
                .any(|m| m.server.machine == machine && m.stale.is_some())
        })
    }

    /// Starts a session on a machine in a directory with the server's
    /// default settings, and opens it.
    fn new_session(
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
