//! The window: projects and machines on the left, the selected session's
//! transcript in the middle, and its details on the right.

use ev_client::{Client, SessionInfo};
use gpui::{
    AnyElement, AnyView, Context, Div, DragMoveEvent, Entity, FocusHandle, IntoElement,
    ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent, ParentElement, Pixels,
    Point, Render, StyleRefinement, Styled, Subscription, Task, WeakEntity, Window, actions, div,
    list, prelude::*, px,
};

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::time::Duration;

mod card;
#[cfg(any(test, feature = "perf"))]
pub(crate) mod fixture;
#[cfg(test)]
mod idle;
mod machine_card;
#[cfg(feature = "perf")]
pub mod perf;
mod place;
mod routines;

use crate::attention::{self, Halos, Mark, Seen, Spots};

use crate::cards::{chevron, clickable, drag_region};
use crate::crumbs::{Crumb, Reveal, Trail};
use crate::feed::{self, MachineSessions};
use crate::icons::{self, Icon};
use crate::machine::MachineView;
use crate::notify::{Bell, Center, Inbox, InboxEvent, Toasts};
use crate::placement::{Placement, Placements, Preferences};
use crate::session::{JevContinue, Named, NewSession, OpenSession, SessionView, short};
use crate::subagent::Clients;
use crate::theme;

/// A session and the name of the machine that lists it.
pub(crate) type Entry<'a> = (&'a str, &'a SessionInfo);

/// A session by machine name and id.
type Key = (String, String);

actions!(ev_view, [NextNeedingYou]);

pub struct Root {
    pub focus: FocusHandle,
    machines: Result<Vec<MachineSessions>, String>,
    /// The client of every machine the last listing named, shared with
    /// the session view for the children of its subagents.
    clients: Clients,
    selected: Option<(String, String)>,
    session: Option<Entity<SessionView>>,
    /// A session to open once a machine lists it: a machine name, or
    /// empty for any, and an id prefix.
    open: Option<(String, String)>,
    /// Why the last request to open a session failed.
    notice: Option<String>,
    session_events: Vec<Subscription>,
    /// The machine page, shown instead of a session.
    machine_page: Option<Entity<MachineView>>,
    machine_events: Vec<Subscription>,
    /// A project's memory page, shown instead of a session.
    memory_page: Option<Entity<crate::memory::ProjectMemory>>,
    /// What the reader opened of the Routines section, and the editor
    /// of a routine, while it shows.
    routine_folds: routines::Folds,
    editing: Option<routines::Editing>,
    /// Whether the reader folded the projects or the cluster section.
    projects_folded: bool,
    cluster_folded: bool,
    /// Projects the reader opened, by key; they start folded.
    opened_projects: HashSet<String>,
    /// Machines the reader opened in the cluster, by name; they start
    /// folded.
    opened_machines: HashSet<String>,
    /// A machine's project groups the reader opened, by machine and
    /// project key; they start folded.
    opened: HashSet<(String, String)>,
    /// Sessions whose subagents show under them, by machine and id.
    unfolded: HashSet<(String, String)>,
    /// Groups whose archived sessions or projects the reader asked to
    /// see, by the key of their "archived" row.
    archives: HashSet<String>,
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
    /// The row under the pointer, the session whose hover card shows,
    /// and whether the pointer is on that card.
    hover: Option<Key>,
    /// The project header under the pointer, by id: the only one with a
    /// memory button.
    header_hover: Option<String>,
    /// What the sidebar found that the empty pane shows, from the last
    /// time the sidebar drew; the pane takes it.
    facts: std::cell::RefCell<Option<Facts>>,
    card: Option<Key>,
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
    /// first click, by machine, session, and action.
    armed: Option<String>,
    /// Actions on their way, named as `armed` names them.
    sending: HashSet<String>,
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
    probe: Option<AnyView>,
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
            open: open.map(|prefix| (String::new(), prefix)),
            notice: None,
            session_events: Vec::new(),
            machine_page: None,
            memory_page: None,
            machine_events: Vec::new(),
            routine_folds: routines::Folds::default(),
            editing: None,
            projects_folded: false,
            cluster_folded: false,
            opened_projects: HashSet::new(),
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
                if self.card.as_ref() == Some(&(machine.clone(), session.clone())) {
                    cx.notify();
                }
                if self.selected.as_ref() == Some(&(machine.clone(), session.clone())) {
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
        let (Some((machine, prefix)), Ok(machines)) = (&self.open, &self.machines) else {
            return;
        };
        let found = machines
            .iter()
            .filter(|m| machine.is_empty() || m.server.machine == *machine)
            .find_map(|m| {
                let sessions = m.sessions.as_ref().ok()?;
                let s = sessions
                    .iter()
                    .find(|s| s.id.starts_with(prefix.as_str()))?;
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
        self.open = Some((request.machine.clone(), request.session.clone()));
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
        self.machine_page = None;
        self.memory_page = None;
        self.machine_events.clear();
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
        let shown = machines
            .iter()
            .filter(|m| m.server.machine == key.0)
            .filter_map(|m| m.sessions.as_ref().ok())
            .flatten()
            .find(|s| s.id == key.1);
        if let Some(s) = shown
            && self.seen.mark(&key.0, s)
        {
            self.save_seen(cx);
        }
    }

    fn save_seen(&mut self, cx: &mut Context<Self>) {
        if let Some(snapshot) = self.seen.snapshot() {
            cx.background_executor()
                .spawn(async move { attention::save(snapshot) })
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

    /// Redraws the dots as often as the moving ones drawn last ask, and
    /// not at all when none moves.
    fn sync_breath(&mut self, cx: &mut Context<Self>) {
        let want = self.frames.get();
        if self.breath.as_ref().map(|(every, _)| *every) == want {
            return;
        }
        let halos = self.halos.downgrade();
        self.breath = want.map(|every| {
            let task = cx.spawn(async move |_, cx| {
                loop {
                    cx.background_executor().timer(every).await;
                    if halos.update(cx, |_, cx| cx.notify()).is_err() {
                        return;
                    }
                }
            });
            (every, task)
        });
    }

    /// Notes that a dot of `mark` is drawn this frame.
    fn drawn(&self, mark: Mark) {
        if let Some(every) = attention::frame_interval([mark]) {
            let fastest = self.frames.get().map_or(every, |f| f.min(every));
            self.frames.set(Some(fastest));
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
        let (Some((machine, id)), Some(view), Ok(machines)) =
            (&self.selected, &self.session, &self.machines)
        else {
            return;
        };
        let listed = machines
            .iter()
            .filter(|m| m.server.machine == *machine)
            .filter_map(|m| m.sessions.as_ref().ok())
            .flatten()
            .find(|s| s.id == *id);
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
        let trail = trail(&all, &Keys::new(&all), (machine, id), local);
        view.update(cx, |view, cx| {
            view.set_label(label, titles, cx);
            view.set_trail(trail, cx);
            view.set_verdict(verdict, cx);
        });
    }

    /// Unfolds a project or the cluster, and scrolls the sidebar there.
    fn reveal_place(&mut self, place: Reveal, cx: &mut Context<Self>) {
        match &place {
            Reveal::Project(key) => {
                self.projects_folded = false;
                self.opened_projects.insert(key.clone());
            }
            Reveal::Cluster => self.cluster_folded = false,
        }
        self.scroll_to = Some(place);
        cx.notify();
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
        self.machine_events = vec![
            cx.subscribe(&page, |root, _, request: &OpenSession, cx| {
                root.open_session(request, cx);
            }),
            cx.subscribe(&page, |root, _, reveal: &Reveal, cx| {
                root.reveal_place(reveal.clone(), cx);
            }),
        ];
        self.machine_page = Some(page);
        self.memory_page = None;
        self.selected = None;
        self.session = None;
        self.session_events.clear();
        self.notice = None;
        cx.notify();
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
        self.machine_events =
            vec![
                cx.subscribe(&page, |root, _, open: &crate::memory::OpenSource, cx| {
                    let request = OpenSession {
                        machine: open.machine.clone(),
                        session: open.session.clone(),
                    };
                    root.open_session(&request, cx);
                }),
            ];
        self.memory_page = Some(page);
        self.machine_page = None;
        self.selected = None;
        self.sync_focus(cx);
        self.session = None;
        self.session_events.clear();
        self.notice = None;
        cx.notify();
    }

    /// Hands the machine page the latest listing of its sessions.
    fn refresh_machine_page(&self, cx: &mut Context<Self>) {
        let (Some(page), Ok(machines)) = (&self.machine_page, &self.machines) else {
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

    fn mark_closed(&mut self, machine: &str, id: &str) {
        let Ok(machines) = &mut self.machines else {
            return;
        };
        let sessions = machines
            .iter_mut()
            .filter(|m| m.server.machine == machine)
            .filter_map(|m| m.sessions.as_mut().ok());
        for s in sessions.flatten().filter(|s| s.id == id) {
            s.status = "closed".into();
        }
    }

    /// Freezes the sidebar's order while the pointer is over it, and lets
    /// it catch up when the pointer leaves.
    fn hold_order(&mut self, hovered: bool) {
        self.frozen = None;
        let Ok(machines) = &self.machines else {
            return;
        };
        if hovered {
            let ranks = entries(machines)
                .iter()
                .enumerate()
                .map(|(i, (m, s))| ((m.to_string(), s.id.clone()), i))
                .collect();
            self.frozen = Some(ranks);
        }
    }

    /// Whether a machine missed the last listing and shows what it
    /// listed before.
    fn stale(&self, machine: &str) -> bool {
        self.machines.as_ref().is_ok_and(|ms| {
            ms.iter()
                .any(|m| m.server.machine == machine && m.stale.is_some())
        })
    }

    /// Opens the project and parent that hold a session, in both sections,
    /// so the sidebar shows it.
    fn reveal(&mut self, machine: &str, id: &str) {
        let Ok(machines) = &self.machines else {
            return;
        };
        let all = entries(machines);
        let Some(&entry) = all.iter().find(|(m, s)| *m == machine && s.id == id) else {
            return;
        };
        let keys = Keys::new(&all);
        // a nested subagent shows under its parent, in the parent's project.
        let parent = all.iter().copied().find(|&p| is_child(entry, p));
        let project = keys.of(parent.unwrap_or(entry).1);
        // a machine's own list nests only under a parent on that machine.
        let local = parent.filter(|(m, _)| *m == machine).unwrap_or(entry);
        let local = (machine.to_string(), keys.of(local.1));
        let closed = archived(parent.map_or(entry.1, |p| p.1));
        let parent = parent.map(|(m, s)| (m.to_string(), s.id.clone()));
        self.unfolded.extend(parent);
        if closed {
            self.archives.insert("projects".into());
            self.archives.insert(format!("p/{project}"));
            self.archives.insert(format!("m/{machine}"));
            self.archives.insert(format!("m/{machine}/{}", local.1));
        }
        self.projects_folded = false;
        self.opened_projects.insert(project);
        self.opened.insert(local);
    }

    fn sidebar(&mut self, scroll_to: Option<&Reveal>, cx: &mut Context<Self>) -> AnyElement {
        let bar = drag_region("sidebar-bar").h(px(theme::BAR)).flex_none();
        let (rows, at) = self.side_rows(scroll_to);
        self.splice_side(rows);
        if let Some(at) = at {
            self.sidebar_list.scroll_to(ListOffset {
                item_ix: at,
                offset_in_item: px(0.),
            });
        }
        let root = cx.entity().downgrade();
        let rows = list(self.sidebar_list.clone(), move |ix, _, cx| {
            root.update(cx, |root, cx| root.side_row(ix, cx))
                .unwrap_or_else(|_| div().into_any_element())
        })
        .flex_1()
        .pb_4();
        let list = div()
            .id("sidebar")
            .on_hover(cx.listener(|root, hovered: &bool, _, cx| {
                root.hold_order(*hovered);
                cx.notify();
            }))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(rows);
        // the root sizes the cached view; a full width follows its edge.
        div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::panel())
            .border_r_1()
            .border_color(theme::border())
            .child(bar)
            .child(list)
            .into_any_element()
    }

    /// Has the list measure only the rows that changed. A reader whose
    /// top row stays keeps it in place, wherever it moved.
    fn splice_side(&mut self, rows: Vec<SideRow>) {
        let old = &self.side;
        let prefix = old.iter().zip(&rows).take_while(|(a, b)| a == b).count();
        let room = old.len().min(rows.len()) - prefix;
        let suffix = old
            .iter()
            .rev()
            .zip(rows.iter().rev())
            .take(room)
            .take_while(|(a, b)| a == b)
            .count();
        if prefix + suffix != old.len() || old.len() != rows.len() {
            let range = prefix..old.len() - suffix;
            let new = &rows[prefix..rows.len() - suffix];
            let top = self.sidebar_list.logical_scroll_top();
            let keep = old
                .get(top.item_ix)
                .filter(|_| range.contains(&top.item_ix))
                .and_then(|row| new.iter().position(|r| r == row))
                .map(|at| ListOffset {
                    item_ix: prefix + at,
                    offset_in_item: top.offset_in_item,
                });
            self.sidebar_list.splice(range, new.len());
            if let Some(top) = keep {
                self.sidebar_list.scroll_to(top);
            }
        }
        self.side = rows;
    }

    /// The sidebar's rows: the projects across machines, then the cluster
    /// of machines, each under a header that folds it; and where `place`
    /// is among them.
    fn side_rows(&self, place: Option<&Reveal>) -> (Vec<SideRow>, Option<usize>) {
        let mut out = Vec::new();
        if let Some(notice) = &self.notice {
            out.push(SideRow::new(0., Side::Notice(notice.clone())));
        }
        let machines = match &self.machines {
            Err(why) => {
                out.push(SideRow::new(0., Side::Message(why.clone(), true)));
                return (out, None);
            }
            Ok(machines) if machines.is_empty() => {
                let looking = "Looking for ev servers".to_string();
                out.push(SideRow::new(0., Side::Message(looking, false)));
                return (out, None);
            }
            Ok(machines) => machines,
        };
        let at = locate(machines);
        let mut all = entries(machines);
        if let Some(frozen) = &self.frozen {
            // sessions new since the pointer came keep their place at the
            // top; the rest keep the order the reader saw.
            all.sort_by_key(|(m, s)| {
                frozen
                    .get(&(m.to_string(), s.id.clone()))
                    .map_or(0, |i| i + 1)
            });
        }
        let keys = Keys::new(&all);
        let needing = self.needing(&all);
        // the empty pane draws after the sidebar and says the same.
        *self.facts.borrow_mut() = Some(Facts {
            waiting: needing,
            start: self.start_of(&all, &keys),
        });
        out.push(SideRow::new(
            0.,
            Side::Section {
                projects: true,
                open: !self.projects_folded,
                needing,
            },
        ));
        let mut found = None;
        if !self.projects_folded {
            let find = match place {
                Some(Reveal::Project(key)) => Some(key.as_str()),
                _ => None,
            };
            // a routine's runs show under it, not among the projects.
            let projects: Vec<Entry> = all
                .iter()
                .copied()
                .filter(|(_, s)| s.routine.is_none())
                .collect();
            found = self.project_rows(&projects, &keys, find, &at, &mut out);
        }
        self.routine_rows(&all, &at, &mut out);
        if place == Some(&Reveal::Cluster) {
            found = Some(out.len());
        }
        out.push(SideRow::new(
            0.,
            Side::Section {
                projects: false,
                open: !self.cluster_folded,
                needing: 0,
            },
        ));
        if !self.cluster_folded {
            for (mi, m) in machines.iter().enumerate() {
                self.machine_rows(mi, m, &keys, &at, &mut out);
            }
        }
        (out, found)
    }

    /// Every project across machines, most recently updated first; and
    /// where the header of the project keyed `find` is.
    fn project_rows(
        &self,
        all: &[Entry],
        keys: &Keys,
        find: Option<&str>,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) -> Option<usize> {
        let mut found = None;
        let (top, children) = nest(all);
        let shown = self.archives.contains("projects");
        for slot in slots(by_project(&top, keys), shown) {
            let (key, members) = match slot {
                Slot::Archived(n) => {
                    let label = archived_projects(n);
                    let key = "projects".to_string();
                    out.push(SideRow::new(INDENT, Side::Archived { key, label, shown }));
                    continue;
                }
                Slot::Project(key, members) => (key, members),
            };
            if find == Some(key.as_str()) {
                found = Some(out.len());
            }
            let open = self.opened_projects.contains(&key);
            out.push(SideRow::new(
                INDENT,
                Side::Project {
                    id: format!("project/{key}"),
                    key: key.clone(),
                    count: (live_count(&members), self.needing(&members)),
                    open,
                    toggle: Toggle::Project(key.clone()),
                },
            ));
            if open {
                let auto = self
                    .placements
                    .projects
                    .get(&key)
                    .and_then(Placement::auto)
                    .map(|c| (c.machine.clone(), c.cwd.clone().unwrap_or_default()));
                let new = Side::New {
                    key: format!("new/{key}"),
                    at: at.of(newest(&members)),
                    project: Some(key.clone()),
                    auto,
                };
                out.push(SideRow::new(2. * INDENT, new));
                let archive = format!("p/{key}");
                self.session_rows(&members, &children, &archive, 2. * INDENT, at, out);
            }
        }
        found
    }

    /// A machine's row, then its sessions grouped by project when open.
    fn machine_rows(
        &self,
        mi: usize,
        m: &MachineSessions,
        keys: &Keys,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) {
        out.push(SideRow::new(INDENT, Side::Machine(mi)));
        if !self.opened_machines.contains(&m.server.machine) {
            return;
        }
        let Ok(sessions) = &m.sessions else {
            out.push(SideRow::new(2. * INDENT, Side::MachineError(mi)));
            return;
        };
        let machine = m.server.machine.as_str();
        let mine: Vec<Entry> = sessions.iter().map(|s| (machine, s)).collect();
        let (top, children) = nest(&mine);
        let archive = format!("m/{machine}");
        let shown = self.archives.contains(&archive);
        for slot in slots(by_project(&top, keys), shown) {
            let (key, members) = match slot {
                Slot::Archived(n) => {
                    let label = archived_projects(n);
                    let key = archive.clone();
                    out.push(SideRow::new(
                        2. * INDENT,
                        Side::Archived { key, label, shown },
                    ));
                    continue;
                }
                Slot::Project(key, members) => (key, members),
            };
            let rows_key = format!("m/{machine}/{key}");
            let open = self.opened.contains(&(machine.to_string(), key.clone()));
            out.push(SideRow::new(
                2. * INDENT,
                Side::Project {
                    id: format!("project/{machine}/{key}"),
                    key: key.clone(),
                    count: (live_count(&members), self.needing(&members)),
                    open,
                    toggle: Toggle::Machine(machine.to_string(), key.clone()),
                },
            ));
            if open {
                let new = Side::New {
                    key: format!("new/{rows_key}"),
                    at: at.of(newest(&members)),
                    project: None,
                    auto: None,
                };
                out.push(SideRow::new(3. * INDENT, new));
                self.session_rows(&members, &children, &rows_key, 3. * INDENT, at, out);
            }
        }
    }

    /// A machine's row: its name opens the machine's page, and its
    /// chevron folds its sessions.
    fn machine_header(
        &self,
        m: &MachineSessions,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = m.server.machine.clone();
        let shown = self
            .machine_page
            .as_ref()
            .is_some_and(|p| p.read(cx).machine == name);
        let (dot, state) = match &m.sessions {
            Ok(_) if m.stale.is_some() => (theme::faint(), "offline".to_string()),
            Ok(sessions) => (theme::added(), activity(sessions)),
            Err(_) => (theme::danger(), "unreachable".to_string()),
        };
        let needing = match &m.sessions {
            Ok(sessions) => {
                let mine: Vec<Entry> = sessions.iter().map(|s| (name.as_str(), s)).collect();
                self.needing(&mine)
            }
            Err(_) => 0,
        };
        let page = name.clone();
        let hover_key = machine_card::key(&name);
        let card = (self.card.as_ref() == Some(&hover_key) && self.placing.is_none())
            .then(|| self.machine_card(m, cx));
        clickable(gpui::ElementId::Name(format!("machine/{name}").into()))
            .relative()
            .on_hover(cx.listener(move |root, on: &bool, _, cx| {
                root.hovered(hover_key.clone(), *on, cx);
            }))
            .h(px(28.))
            .px_2()
            .flex()
            .items_center()
            .rounded_md()
            .text_sm()
            .when(shown, |row| row.bg(theme::selected()))
            .when(!shown, |row| row.hover(|h| h.bg(theme::hover())))
            .on_click(cx.listener(move |root, _, _, cx| root.show_machine(&page, cx)))
            .child(div().min_w_0().truncate().child(name.clone()))
            .child(
                div()
                    .ml_1p5()
                    .flex_none()
                    .size(px(5.))
                    .rounded_full()
                    .bg(dot),
            )
            .child(
                div()
                    .ml_auto()
                    .pl_2()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(state)
                    .children((needing > 0 && !open).then(|| attention::badge(needing)))
                    .child(
                        clickable(gpui::ElementId::Name(format!("fold/{name}").into()))
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .rounded_sm()
                            .hover(|h| h.bg(theme::hover()))
                            .on_click(cx.listener(move |root, _, _, cx| {
                                cx.stop_propagation();
                                toggle(&mut root.opened_machines, name.clone());
                                cx.notify();
                            }))
                            .child(chevron(open)),
                    ),
            )
            .children(card)
            .into_any_element()
    }

    /// A section's header, such as Projects, which folds the section.
    fn section_header(
        label: &'static str,
        open: bool,
        needing: usize,
        cx: &mut Context<Self>,
        on_toggle: impl Fn(&mut Self) + 'static,
    ) -> AnyElement {
        clickable(gpui::ElementId::Name(format!("section/{label}").into()))
            .mt_3()
            .flex()
            .items_center()
            .h(px(24.))
            .px_2()
            .rounded_md()
            .text_xs()
            .text_color(theme::faint())
            .hover(|h| h.bg(theme::hover()))
            .on_click(cx.listener(move |root, _, _, cx| {
                on_toggle(root);
                cx.notify();
            }))
            .child(label)
            .child(div().flex_1())
            // the rows' dots say it while the section is open.
            .children((needing > 0 && !open).then(|| div().mr_1().child(attention::badge(needing))))
            .child(chevron(open))
            .into_any_element()
    }

    /// A project's header, which folds its sessions.
    fn project_header(
        id: String,
        key: &str,
        (count, needing): (usize, usize),
        (open, hovered): (bool, bool),
        cx: &mut Context<Self>,
        on_toggle: impl Fn(&mut Self) + 'static,
    ) -> AnyElement {
        // a project keyed by its origin has memory; a local path has none.
        let has_memory = !key.starts_with('/') && key.contains('/');
        // only the header under the pointer builds its memory button, so
        // the headers in view build no hidden ones.
        let memory = (has_memory && hovered).then(|| {
            let key = key.to_string();
            clickable(gpui::ElementId::Name(format!("memory-{id}").into()))
                .absolute()
                .right(px(28.))
                .top(px(5.))
                .size(px(18.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .hover(|b| b.bg(theme::selected()))
                .on_click(cx.listener(move |root, _, _, cx| root.show_memory(&key, cx)))
                .child(crate::icons::icon(
                    crate::icons::Icon::Bookmark,
                    11.,
                    theme::faint(),
                ))
        });
        let hover_id = id.clone();
        let header = clickable(gpui::ElementId::Name(id.into()))
            .on_hover(cx.listener(move |root, on: &bool, _, cx| {
                if *on {
                    root.header_hover = Some(hover_id.clone());
                } else if root.header_hover.as_ref() == Some(&hover_id) {
                    root.header_hover = None;
                }
                cx.notify();
            }))
            .flex()
            .items_center()
            .h(px(28.))
            .px_2()
            .rounded_md()
            .text_sm()
            .hover(|h| h.bg(theme::hover()))
            .on_click(cx.listener(move |root, _, _, cx| {
                on_toggle(root);
                cx.notify();
            }))
            .child(div().min_w_0().truncate().child(project_name(key)))
            .child(
                div()
                    .ml_1p5()
                    .flex_none()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(count.to_string()),
            )
            .child(div().flex_1())
            .children(
                (needing > 0 && !open)
                    .then(|| div().ml_2().mr_1().child(attention::badge(needing))),
            )
            .when(has_memory, |h| h.child(div().w(px(20.)).flex_none()))
            .child(div().pl_2().child(chevron(open)));
        match memory {
            Some(memory) => div()
                .relative()
                .child(header)
                .child(memory)
                .into_any_element(),
            None => header.into_any_element(),
        }
    }

    /// A project's sessions: the live ones, then a row that shows the
    /// archived ones, which follow when the reader asked to see them.
    fn session_rows(
        &self,
        members: &[Entry],
        children: &[Entry],
        archive: &str,
        indent: f32,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) {
        let (live, gone): (Vec<Entry>, Vec<Entry>) =
            members.iter().copied().partition(|e| !archived(e.1));
        for &entry in &live {
            self.session_tree(entry, children, indent, at, out);
        }
        if gone.is_empty() {
            return;
        }
        let shown = self.archives.contains(archive);
        // a project whose sessions all closed shows them without asking.
        if !live.is_empty() {
            let label = format!("{} archived", gone.len());
            let key = archive.to_string();
            out.push(SideRow::new(indent, Side::Archived { key, label, shown }));
        }
        if live.is_empty() || shown {
            for &entry in &gone {
                self.session_tree(entry, children, indent, at, out);
            }
        }
    }

    /// A delicate row atop a project that starts a session, outlined in
    /// dashes only under the pointer. In a project across machines it
    /// starts where Auto places it; its chevron, a right click, or an
    /// Option-click opens the placement menu instead.
    fn new_row(
        key: &str,
        (machine, s): Entry,
        project: Option<&str>,
        auto: Option<&(String, String)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (machine, cwd) = auto
            .cloned()
            .unwrap_or((machine.to_string(), s.cwd.clone()));
        let target = project.map(|_| machine.clone());
        let project = project.map(str::to_string);
        let (clicked, pressed) = (project.clone(), project.clone());
        clickable(gpui::ElementId::Name(key.to_string().into()))
            .group("new-row")
            .flex()
            .items_center()
            .h(px(24.))
            .my(px(2.))
            .px_2()
            .rounded_md()
            .border_1()
            .border_dashed()
            .border_color(gpui::transparent_black())
            .text_xs()
            .text_color(theme::faint())
            .hover(|h| h.border_color(theme::border()).text_color(theme::muted()))
            .on_click(cx.listener(move |root, e: &gpui::ClickEvent, window, cx| {
                // a right click opens the menu on its way down.
                if !e.standard_click() {
                    return;
                }
                if let Some(project) = clicked.clone().filter(|_| e.modifiers().alt) {
                    root.open_placing(project, e.position(), cx);
                    return;
                }
                root.new_session(machine.clone(), cwd.clone(), window, cx);
            }))
            .when_some(pressed, |row, project| {
                row.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |root, e: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        root.open_placing(project.clone(), e.position, cx);
                    }),
                )
            })
            .child(
                div()
                    .w(px(14.))
                    .flex_none()
                    .child(icons::icon(Icon::Plus, 11., theme::faint())),
            )
            .child("New session")
            .children(project.map(|project| Self::place_button(key, project, target, cx)))
            .into_any_element()
    }

    /// The newest live project whose Auto choice can start a session, as
    /// its key, machine and directory.
    fn start_of(&self, all: &[Entry], keys: &Keys) -> Option<(String, String, String)> {
        all.iter().filter(|e| !archived(e.1)).find_map(|e| {
            let key = keys.of(e.1);
            let choice = self.placements.projects.get(&key)?.auto()?;
            Some((key, choice.machine.clone(), choice.cwd.clone()?))
        })
    }

    /// The main pane with no session open: what to do next, in a calm
    /// centered card, with the actions that help most right now.
    fn empty_state(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // when the sidebar listed what the pane needs, only whether any
        // session exists is left to know.
        let all = if self.facts.borrow().is_some() {
            Vec::new()
        } else {
            self.machines
                .as_ref()
                .map(|m| entries(m))
                .unwrap_or_default()
        };
        let any = self.facts.borrow().is_some() || !all.is_empty();
        let (title, body) = match &self.machines {
            Err(_) => (
                "No ev server",
                "Start one with ev serve on this machine; the window finds it on its own.",
            ),
            Ok(_) if !any => (
                "No sessions yet",
                "Start a session in a project, here or on any machine of the cluster.",
            ),
            Ok(_) => (
                "No session open",
                "Pick a session from the sidebar, or start a new one.",
            ),
        };
        let Facts { waiting, start } = match self.facts.borrow_mut().take() {
            Some(facts) => facts,
            None => Facts {
                waiting: self.needing(&all),
                start: self.start_of(&all, &Keys::new(&all)),
            },
        };
        let mut actions = div().flex().items_center().gap_2();
        let mut caption = None;
        if let Some((key, machine, cwd)) = start {
            caption = Some(format!("in {} on {machine}", project_name(&key)));
            actions = actions.child(
                empty_button("empty-new", true)
                    .on_click(cx.listener(move |root, _, window, cx| {
                        root.new_session(machine.clone(), cwd.clone(), window, cx);
                    }))
                    .child(icons::icon(Icon::Plus, 13., theme::ground()))
                    .child("New session"),
            );
        }
        if waiting > 0 {
            actions = actions.child(
                empty_button("empty-next", false)
                    .on_click(cx.listener(|root, _, _, cx| root.next_needing_you(cx)))
                    .child(format!("{waiting} waiting on you"))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::faint())
                            .child("\u{2318}J"),
                    ),
            );
        }
        empty_card(title, body, actions, caption)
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

    /// A faint row that shows or hides what was archived under it.
    fn archived_row(key: &str, label: String, shown: bool, cx: &mut Context<Self>) -> AnyElement {
        let toggled = key.to_string();
        clickable(gpui::ElementId::Name(format!("archived/{key}").into()))
            .flex()
            .items_center()
            .h(px(24.))
            .px_2()
            .rounded_md()
            .text_xs()
            .text_color(theme::faint())
            .hover(|h| h.bg(theme::hover()).text_color(theme::muted()))
            .on_click(cx.listener(move |root, _, _, cx| {
                toggle(&mut root.archives, toggled.clone());
                cx.notify();
            }))
            .child(label)
            .child(div().ml_1().child(chevron(shown)))
            .into_any_element()
    }

    /// A session's row, followed by its subagents' rows when unfolded.
    fn session_tree(
        &self,
        entry: Entry,
        children: &[Entry],
        indent: f32,
        at: &Located,
        out: &mut Vec<SideRow>,
    ) {
        let mine: Vec<Entry> = children
            .iter()
            .copied()
            .filter(|&c| is_child(c, entry))
            .collect();
        let unfolded = self
            .unfolded
            .contains(&(entry.0.to_string(), entry.1.id.clone()));
        self.drawn(attention::mark(entry.0, entry.1, Some(&self.seen)));
        out.push(SideRow::new(
            indent,
            Side::Session {
                at: at.of(entry),
                kids: mine.len(),
                unfolded,
                parent_gone: false,
            },
        ));
        if unfolded {
            let gone = archived(entry.1);
            // subagents line up with the parent's title, past its status dot.
            for child in mine {
                self.drawn(attention::mark(child.0, child.1, Some(&self.seen)));
                out.push(SideRow::new(
                    indent + ROW_INSET + 14.,
                    Side::Session {
                        at: at.of(child),
                        kids: 0,
                        unfolded: false,
                        parent_gone: gone,
                    },
                ));
            }
        }
    }

    /// A project's header, which folds what `which` names.
    fn project_row(
        &self,
        id: &str,
        key: &str,
        count: (usize, usize),
        open: bool,
        which: &Toggle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let which = which.clone();
        let hovered = self.header_hover.as_deref() == Some(id);
        Self::project_header(
            id.to_string(),
            key,
            count,
            (open, hovered),
            cx,
            move |root| match &which {
                Toggle::Project(key) => toggle(&mut root.opened_projects, key.clone()),
                Toggle::Machine(machine, key) => {
                    toggle(&mut root.opened, (machine.clone(), key.clone()));
                }
            },
        )
    }

    /// Draws row `ix` of the sidebar's list.
    fn side_row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.side.get(ix) else {
            return div().into_any_element();
        };
        let machines = self
            .machines
            .as_ref()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let entry = |(mi, si): At| -> Option<Entry> {
            let m = machines.get(mi)?;
            Some((
                m.server.machine.as_str(),
                m.sessions.as_ref().ok()?.get(si)?,
            ))
        };
        let body = match &row.side {
            Side::Notice(notice) => div()
                .px_2()
                .pb_2()
                .text_xs()
                .text_color(theme::accent())
                .child(notice.clone())
                .into_any_element(),
            Side::Message(text, danger) => message(text, *danger),
            Side::Section {
                projects: true,
                open,
                needing,
            } => Self::section_header("Projects", *open, *needing, cx, |root| {
                root.projects_folded = !root.projects_folded;
            }),
            Side::Section { open, .. } => Self::section_header("Cluster", *open, 0, cx, |root| {
                root.cluster_folded = !root.cluster_folded;
            }),
            Side::Project {
                id,
                key,
                count,
                open,
                toggle,
            } => self.project_row(id, key, *count, *open, toggle, cx),
            Side::Archived { key, label, shown } => {
                Self::archived_row(key, label.clone(), *shown, cx)
            }
            Side::New {
                key,
                at,
                project,
                auto,
            } => match entry(*at) {
                Some(entry) => Self::new_row(key, entry, project.as_deref(), auto.as_ref(), cx),
                None => div().into_any_element(),
            },
            Side::Session {
                at,
                kids,
                unfolded,
                parent_gone,
            } => match entry(*at) {
                Some(entry) => {
                    let now = chrono::Utc::now().fixed_offset();
                    self.session_row(entry, (*kids, *unfolded), *parent_gone, now, cx)
                }
                None => div().into_any_element(),
            },
            Side::Machine(mi) => match machines.get(*mi) {
                Some(m) => {
                    let open = self.opened_machines.contains(&m.server.machine);
                    self.machine_header(m, open, cx)
                }
                None => div().into_any_element(),
            },
            Side::Routines { open, count } => Self::routines_header(*open, *count, cx),
            Side::NewRoutine => Self::new_routine_row(cx),
            Side::Routine { mi, ri, open } => self.routine_row(*mi, *ri, *open, cx),
            Side::MachineError(mi) => div()
                .px_2()
                .text_xs()
                .text_color(theme::danger())
                .children(
                    machines
                        .get(*mi)
                        .and_then(|m| m.sessions.as_ref().err().cloned()),
                )
                .into_any_element(),
        };
        // the list lays rows out apart from the tree: they inherit no
        // text style.
        div()
            .w_full()
            .pl(px(SIDE_PAD + row.indent))
            .pr(px(SIDE_PAD))
            .font_family(theme::SANS)
            .text_color(theme::text())
            .text_base()
            .child(body)
            .into_any_element()
    }

    /// A toggle for a session's subagents, after its title; the
    /// inspector says where the session runs.
    fn subagents(
        (machine, s): Entry,
        (children, unfolded): (usize, bool),
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if children == 0 {
            return None;
        }
        let key = (machine.to_string(), s.id.clone());
        let icon = if unfolded {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        let kids = clickable(gpui::ElementId::Name(
            format!("kids/{machine}/{}", s.id).into(),
        ))
        .ml_2()
        .flex()
        .flex_none()
        .items_center()
        .px_1()
        .rounded_sm()
        .text_xs()
        .text_color(theme::faint())
        .hover(|b| b.bg(theme::hover()).text_color(theme::muted()))
        .on_click(cx.listener(move |root, _, _, cx| {
            cx.stop_propagation();
            toggle(&mut root.unfolded, key.clone());
            cx.notify();
        }))
        .child(icons::icon(icon, 11., theme::faint()))
        .child(div().ml_0p5().child(children.to_string()))
        .into_any_element();
        Some(kids)
    }

    fn session_row(
        &self,
        entry: Entry,
        fold: (usize, bool),
        parent_gone: bool,
        now: ev_protocol::Time,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (machine, s) = entry;
        // a subagent of an archived session is archived with it.
        let gone = archived(s) || parent_gone;
        let selected = self
            .selected
            .as_ref()
            .is_some_and(|(m, id)| m == machine && *id == s.id);
        let client = self.client(machine);
        let machine = machine.to_string();
        let id = s.id.clone();
        let untitled = s.display_title().is_empty();
        let title = if untitled {
            "No input yet".to_string()
        } else {
            s.display_title().to_string()
        };
        let kids = Self::subagents(entry, fold, cx);
        let mark = attention::mark(machine.as_str(), s, Some(&self.seen));
        let key: Key = (machine.clone(), s.id.clone());
        let card = (self.card.as_ref() == Some(&key))
            .then(|| self.card(&key, cx))
            .flatten();
        let unread = mark == Mark::Unread;
        let (hover_key, menu_key) = (key.clone(), key);
        let armed = self.armed.as_deref() == Some(&format!("{machine}/{}/archive", s.id));
        let archive = (!gone).then(|| Self::archive_button(&machine, &s.id, armed, cx));
        let stale = self.stale(&machine);
        clickable(gpui::ElementId::Name(format!("{machine}/{}", s.id).into()))
            .group("session-row")
            .when(stale, |row| row.opacity(0.55))
            .relative()
            .flex()
            .px_2()
            .py_1()
            .rounded_md()
            .when(selected, |row| row.bg(theme::selected()))
            .when(!selected, |row| row.hover(|row| row.bg(theme::hover())))
            .on_hover(cx.listener(move |root, on: &bool, _, cx| {
                root.hovered(hover_key.clone(), *on, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |root, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    root.open_menu(menu_key.clone(), e.position, cx);
                }),
            )
            .on_click(cx.listener(move |root, _, _, cx| {
                root.hide_card(cx);
                if let Some(client) = client.clone() {
                    root.select(machine.clone(), id.clone(), client, cx);
                }
            }))
            .child(attention::dot(mark, Some(&self.spots)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .text_size(px(13.))
                    .child(
                        div()
                            .flex_shrink()
                            .min_w_0()
                            .truncate()
                            .when(gone || untitled, |t| t.text_color(theme::faint()))
                            .when(unread, |t| t.font_weight(gpui::FontWeight::MEDIUM))
                            .child(title),
                    )
                    .child(div().flex_1())
                    .children(kids)
                    .child(
                        div()
                            .relative()
                            .ml_2()
                            .flex_none()
                            .text_xs()
                            .text_color(theme::faint())
                            .child(theme::ago(s.updated, now))
                            .children(archive),
                    ),
            )
            .children(card)
            .into_any_element()
    }

    /// The row's archive button, which shows while the pointer is on it.
    /// While `armed`, it asks before it stops what runs or takes control.
    fn archive_button(
        machine: &str,
        id: &str,
        armed: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let key: Key = (machine.to_string(), id.to_string());
        clickable(gpui::ElementId::Name(
            format!("archive/{machine}/{id}").into(),
        ))
        .absolute()
        .right_0()
        .top_0()
        .bottom_0()
        .px_1()
        .flex()
        .items_center()
        .rounded_sm()
        .bg(theme::hover())
        .when(!armed, |b| {
            b.invisible()
                .group_hover("session-row", gpui::StyleRefinement::visible)
        })
        .on_click(cx.listener(move |root, _, _, cx| {
            cx.stop_propagation();
            root.act(key.clone(), card::Act::Archive, cx);
        }))
        .when(armed, |b| {
            b.text_xs()
                .text_color(theme::danger())
                .child("Stop and archive?")
        })
        .when(!armed, |b| {
            b.child(icons::icon(Icon::Archive, 12., theme::muted()))
        })
    }

    /// Draws the sidebar for its own view: the moving dots it draws
    /// decide how often the halos redraw.
    fn draw_sidebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let _trace = crate::perf::span("sidebar");
        let scroll_to = self.scroll_to.take();
        self.spots.borrow_mut().clear();
        self.frames.set(None);
        let sidebar = self.sidebar(scroll_to.as_ref(), cx);
        self.sync_breath(cx);
        sidebar
    }
}

/// Why the sidebar lists nothing, in red when it went wrong.
fn message(text: &str, danger: bool) -> AnyElement {
    let color = if danger {
        theme::danger()
    } else {
        theme::faint()
    };
    div()
        .px_2()
        .text_sm()
        .text_color(color)
        .child(text.to_string())
        .into_any_element()
}

/// The sidebar's padding on each side of its rows.
const SIDE_PAD: f32 = 8.;

/// Where a row's text starts, past its padding.
const ROW_INSET: f32 = 8.;

/// How far a group's rows sit in from their header's text.
const INDENT: f32 = 16.;

/// What the empty pane says of the listed sessions.
struct Facts {
    waiting: usize,
    start: Option<(String, String, String)>,
}

/// A row of the sidebar's list. The list draws only the rows in view, so
/// a row holds what draws it, not elements.
#[derive(Debug, Clone, PartialEq)]
struct SideRow {
    indent: f32,
    side: Side,
}

impl SideRow {
    fn new(indent: f32, side: Side) -> Self {
        Self { indent, side }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Side {
    Notice(String),
    /// Why there is nothing to list, and whether it went wrong.
    Message(String, bool),
    Section {
        projects: bool,
        open: bool,
        needing: usize,
    },
    Project {
        id: String,
        key: String,
        /// The live sessions and those that need the reader.
        count: (usize, usize),
        open: bool,
        toggle: Toggle,
    },
    Archived {
        key: String,
        label: String,
        shown: bool,
    },
    /// A row that starts a session: in a project across machines, where
    /// Auto places it, or else where `at` runs.
    New {
        key: String,
        at: At,
        project: Option<String>,
        auto: Option<(String, String)>,
    },
    Session {
        at: At,
        kids: usize,
        unfolded: bool,
        parent_gone: bool,
    },
    Machine(usize),
    MachineError(usize),
    /// The Routines section's header, open or folded, and how many
    /// routines it holds.
    Routines {
        open: bool,
        count: usize,
    },
    NewRoutine,
    /// A routine by the index of its machine and its index there.
    Routine {
        mi: usize,
        ri: usize,
        open: bool,
    },
}

/// What a project header folds: a project across machines, or one
/// machine's sessions of it.
#[derive(Debug, Clone, PartialEq)]
enum Toggle {
    Project(String),
    Machine(String, String),
}

/// A listed session by the index of its machine and its index there.
type At = (usize, usize);

/// Where each listed session is, by address.
struct Located(HashMap<*const SessionInfo, At>);

impl Located {
    fn of(&self, (_, s): Entry) -> At {
        self.0
            .get(&std::ptr::from_ref(s))
            .copied()
            .unwrap_or((usize::MAX, 0))
    }
}

fn locate(machines: &[MachineSessions]) -> Located {
    let mut at = HashMap::new();
    for (mi, m) in machines.iter().enumerate() {
        for (si, s) in m.sessions.iter().flatten().enumerate() {
            at.insert(std::ptr::from_ref(s), (mi, si));
        }
    }
    Located(at)
}

fn toggle<T: Eq + Hash>(set: &mut HashSet<T>, key: T) {
    if !set.remove(&key) {
        set.insert(key);
    }
}

/// The sessions of every machine that could be listed, most recently
/// updated first.
pub(crate) fn entries(machines: &[MachineSessions]) -> Vec<Entry<'_>> {
    let mut all: Vec<Entry> = machines
        .iter()
        .filter_map(|m| Some((m.server.machine.as_str(), m.sessions.as_ref().ok()?)))
        .flat_map(|(machine, sessions)| sessions.iter().map(move |s| (machine, s)))
        .collect();
    // ties break by machine and id, so equal times keep one order.
    all.sort_by(|(am, a), (bm, b)| {
        b.updated
            .cmp(&a.updated)
            .then_with(|| am.cmp(bm))
            .then_with(|| a.id.cmp(&b.id))
    });
    all
}

/// Whether `child` is a subagent session that `parent` started. Session
/// ids are random, so the id alone finds the parent: the link's machine
/// is empty from older servers, and names this machine differently
/// without Tailscale.
fn is_child((_, child): Entry, (_, parent): Entry) -> bool {
    child
        .parent
        .as_ref()
        .is_some_and(|link| link.session == parent.id)
}

/// Splits sessions into those shown at the top, and subagent sessions
/// whose parent is listed, which show under it.
fn nest<'a>(entries: &[Entry<'a>]) -> (Vec<Entry<'a>>, Vec<Entry<'a>>) {
    entries
        .iter()
        .copied()
        .partition(|&e| !entries.iter().any(|&p| is_child(e, p)))
}

/// What a machine is doing in a few characters, such as
/// `2 running, 1 shell`; empty when nothing runs or keeps a shell. What
/// waits shows as a blue count beside it.
fn activity(sessions: &[SessionInfo]) -> String {
    let count = |status: &str| sessions.iter().filter(|s| s.status == status).count();
    let shells: usize = sessions
        .iter()
        .filter(|s| s.status != "closed")
        .map(|s| s.shells as usize)
        .sum();
    [
        (count("running"), "running"),
        (shells, if shells == 1 { "shell" } else { "shells" }),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, name)| format!("{n} {name}"))
    .collect::<Vec<_>>()
    .join(", ")
}

/// One machine's sessions by project, named as the sidebar names them.
pub fn machine_projects<'a>(
    machine: &'a str,
    sessions: &'a [SessionInfo],
) -> Vec<(String, Vec<&'a SessionInfo>)> {
    let all: Vec<Entry> = sessions.iter().map(|s| (machine, s)).collect();
    let keys = Keys::new(&all);
    by_project(&all, &keys)
        .into_iter()
        .map(|(key, members)| {
            (
                project_name(&key),
                members.into_iter().map(|(_, s)| s).collect(),
            )
        })
        .collect()
}

/// Sessions grouped by project, in the order given.
/// Whether a session is archived: closed sessions leave the sidebar
/// until the reader asks to see them.
pub(crate) fn archived(s: &SessionInfo) -> bool {
    s.status == "closed"
}

/// A place in a list of projects: a project, or the row that shows the
/// archived projects after it.
enum Slot<'a> {
    Project(String, Vec<Entry<'a>>),
    Archived(usize),
}

/// Projects with a live session, then a row for those whose sessions
/// all closed, and those projects when `shown`.
fn slots(groups: Vec<(String, Vec<Entry<'_>>)>, shown: bool) -> Vec<Slot<'_>> {
    let (live, gone): (Vec<_>, Vec<_>) = groups
        .into_iter()
        .partition(|(_, members)| members.iter().any(|e| !archived(e.1)));
    let mut out: Vec<Slot> = live.into_iter().map(|(k, m)| Slot::Project(k, m)).collect();
    if !gone.is_empty() {
        out.push(Slot::Archived(gone.len()));
    }
    if shown {
        out.extend(gone.into_iter().map(|(k, m)| Slot::Project(k, m)));
    }
    out
}

/// Where a project's new sessions start: where its newest live session
/// runs, or its newest one once all closed. Members come newest first.
fn newest<'a>(members: &[Entry<'a>]) -> Entry<'a> {
    members
        .iter()
        .copied()
        .find(|e| !archived(e.1))
        .unwrap_or(members[0])
}

/// What a project's header counts: its live sessions, or all of them
/// once every one closed.
fn live_count(members: &[Entry]) -> usize {
    match members.iter().filter(|e| !archived(e.1)).count() {
        0 => members.len(),
        n => n,
    }
}

fn by_project<'a>(sessions: &[Entry<'a>], keys: &Keys) -> Vec<(String, Vec<Entry<'a>>)> {
    let mut groups: Vec<(String, Vec<Entry>)> = Vec::new();
    for &entry in sessions {
        let key = keys.of(entry.1);
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, members)) => members.push(entry),
            None => groups.push((key, vec![entry])),
        }
    }
    groups
}

/// The project a session belongs to: its repository's origin remote, or,
/// from servers that do not report one, the repository another session
/// in the same directory reports, or that directory.
pub(crate) struct Keys(HashMap<String, String>);

impl Keys {
    pub(crate) fn new(entries: &[Entry]) -> Self {
        Self(
            entries
                .iter()
                .filter(|(_, s)| !s.repo.is_empty())
                .map(|(_, s)| (path_key(&s.cwd), s.repo.clone()))
                .collect(),
        )
    }

    pub(crate) fn of(&self, s: &SessionInfo) -> String {
        if !s.repo.is_empty() {
            return s.repo.clone();
        }
        let path = path_key(&s.cwd);
        self.0.get(&path).cloned().unwrap_or(path)
    }
}

/// Where the session `(machine, id)` sits: the project of its outermost
/// listed parent, as the sidebar files it there, and each parent by its
/// label, title, or id. A parent that no machine lists ends the path.
fn trail(all: &[Entry], keys: &Keys, (machine, id): (&str, &str), local: Option<&str>) -> Trail {
    let current = all
        .iter()
        .copied()
        .find(|(m, s)| *m == machine && s.id == id);
    let mut parents = Vec::new();
    let mut top = current;
    let mut seen = HashSet::from([id.to_string()]);
    while let Some((child_machine, child)) = top {
        let Some(link) = &child.parent else { break };
        // a cycle of links would never end.
        if !seen.insert(link.session.clone()) {
            break;
        }
        let Some(parent) = all.iter().copied().find(|(_, s)| s.id == link.session) else {
            let machine = if link.machine.is_empty() {
                child_machine
            } else {
                &link.machine
            };
            parents.push(Crumb {
                machine: machine.to_string(),
                id: link.session.clone(),
                label: short(&link.session).to_string(),
            });
            break;
        };
        parents.push(Crumb {
            machine: parent.0.to_string(),
            id: parent.1.id.clone(),
            label: crumb_label(parent.1),
        });
        top = Some(parent);
    }
    parents.reverse();
    Trail {
        project: top.map(|(_, s)| {
            let key = keys.of(s);
            let name = project_name(&key);
            (key, name)
        }),
        parents,
        machine: local
            .filter(|local| *local != machine)
            .map(|_| machine.to_string()),
    }
}

/// A session as a crumb names it: by the title a person set, its label,
/// its first line, or its id.
fn crumb_label(s: &SessionInfo) -> String {
    match s.display_title() {
        title if !title.trim().is_empty() => title.to_string(),
        _ => short(&s.id).to_string(),
    }
}

/// A directory as the sidebar groups it, the same on every machine: the
/// home directory is `~` on macOS and Linux, and on macOS `/tmp` and
/// `/var` are links into `/private`, so both spellings name one project.
fn path_key(cwd: &str) -> String {
    let cwd = match cwd.trim_end_matches('/') {
        "" => cwd,
        trimmed => trimmed,
    };
    let cwd = match cwd.strip_prefix("/private") {
        Some(rest)
            if ["/tmp", "/var"]
                .iter()
                .any(|d| rest == *d || rest.starts_with(&format!("{d}/"))) =>
        {
            rest
        }
        _ => cwd,
    };
    if let Some(rest) = cwd.strip_prefix("/root")
        && (rest.is_empty() || rest.starts_with('/'))
    {
        return format!("~{rest}");
    }
    for home in ["/Users/", "/home/"] {
        if let Some(rest) = cwd.strip_prefix(home) {
            let (user, rest) = rest.split_once('/').unwrap_or((rest, ""));
            if !user.is_empty() {
                return format!("~/{rest}").trim_end_matches('/').to_string();
            }
        }
    }
    cwd.to_string()
}

/// A project by the last two parts of its key, such as `cirocosta/ev`.
/// A button of the empty state: dark when primary, outlined otherwise.
fn empty_button(id: &'static str, primary: bool) -> gpui::Stateful<Div> {
    clickable(id)
        .h(px(30.))
        .px_3p5()
        .flex()
        .items_center()
        .gap_1p5()
        .rounded(px(8.))
        .text_size(px(13.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(primary, |b| {
            b.bg(theme::text())
                .text_color(theme::ground())
                .hover(|b| b.opacity(0.9))
        })
        .when(!primary, |b| {
            b.border_1()
                .border_color(theme::border())
                .bg(theme::raised())
                .text_color(theme::text())
                .hover(|b| b.bg(theme::hover()))
        })
}

/// The empty state's centered card: an icon tile, a title, a line of
/// guidance, the actions, and where a new session would start.
fn empty_card(title: &str, body: &str, actions: Div, caption: Option<String>) -> AnyElement {
    // the cached view lays this out as a block, where flex_1 means
    // nothing: without a full size the card hugs the pane's left edge.
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .max_w(px(360.))
                .flex()
                .flex_col()
                .items_center()
                .text_center()
                .child(
                    div()
                        .size(px(40.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(10.))
                        .bg(theme::hover())
                        .child(icons::icon(Icon::MessageSquarePlus, 18., theme::muted())),
                )
                .child(
                    div()
                        .mt_4()
                        .text_size(px(14.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .mt_1p5()
                        .text_size(px(13.))
                        .line_height(gpui::relative(1.5))
                        .text_color(theme::muted())
                        .child(body.to_string()),
                )
                .child(div().mt_5().child(actions))
                .children(caption.map(|c| {
                    div()
                        .mt_2()
                        .text_size(px(12.))
                        .text_color(theme::faint())
                        .child(c)
                })),
        )
        .into_any_element()
}

pub fn project_name(key: &str) -> String {
    let parts: Vec<&str> = key.trim_end_matches('/').rsplit('/').take(2).collect();
    match parts.as_slice() {
        [name, parent] if !parent.is_empty() => format!("{parent}/{name}"),
        [name, ..] if !name.is_empty() => (*name).to_string(),
        _ => key.to_string(),
    }
}

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::frame_start();
        let _trace = crate::perf::span("root");
        theme::set_appearance(window.appearance());
        // the main view redraws only when it changes, not on each frame of
        // the sidebar's dots.
        let cached = |view: AnyView| {
            let mut style = StyleRefinement::default();
            style.size.width = Some(gpui::relative(1.).into());
            style.size.height = Some(gpui::relative(1.).into());
            view.cached(style)
        };
        let view: Option<AnyView> = match (&self.memory_page, &self.machine_page, &self.session) {
            (Some(page), _, _) => Some(page.clone().into()),
            (None, Some(page), _) => Some(page.clone().into()),
            (None, None, Some(session)) => Some(session.clone().into()),
            (None, None, None) => None,
        };
        #[cfg(test)]
        let view = view.or_else(|| self.probe.clone());
        let main = match view {
            Some(view) => div()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(cached(view))
                .into_any_element(),
            None => div()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(cached(AnyView::from(self.empty_view.clone())))
                .into_any_element(),
        };
        let width = crate::layout::Panes::sidebar_width(cx);
        let mut style = StyleRefinement::default();
        style.size.width = Some(px(width).into());
        style.size.height = Some(gpui::relative(1.).into());
        style.flex_shrink = Some(0.);
        let sidebar = AnyView::from(self.sidebar_view.clone()).cached(style);
        let menu = self.menu(cx);
        let placing = self.placing_menu(cx);
        let bell = crate::notify::center::bell_bounds(width);
        div()
            .track_focus(&self.focus)
            .on_action(cx.listener(|root, _: &NextNeedingYou, _, cx| {
                root.next_needing_you(cx);
            }))
            // the session view takes it while it holds the focus.
            .on_action(
                cx.listener(|root, _: &crate::session::ToggleChanges, window, cx| {
                    if let Some(session) = &root.session {
                        session.update(cx, |v, cx| v.toggle_changes(window, cx));
                    }
                }),
            )
            .on_drag_move(|e: &DragMoveEvent<SidebarEdge>, _, cx| {
                let width = f32::from(e.event.position.x - e.bounds.left());
                crate::layout::Panes::drag_sidebar_to(width, cx);
            })
            .on_drop(|_: &SidebarEdge, _, cx| crate::layout::Panes::save(cx))
            .size_full()
            .flex()
            .bg(theme::ground())
            .text_color(theme::text())
            .font_family(theme::SANS)
            .text_base()
            .child(sidebar)
            .child(main)
            .child(sidebar_edge(width))
            .child(self.halos.clone())
            .child(
                div()
                    .absolute()
                    .left(bell.origin.x)
                    .top(bell.origin.y)
                    .child(overlay(self.bell.clone().into(), false)),
            )
            .child(overlay(self.toasts.clone().into(), true))
            .child(overlay(self.center.clone().into(), true))
            .children(self.editing.as_ref().map(|e| e.editor.clone()))
            .children(menu)
            .children(placing)
            .when(crate::perf::tracing(), |root| {
                // painted after everything else, so it ends the frame.
                root.child(
                    gpui::canvas(|_, _, _| {}, |_, (), _, _| crate::perf::frame_end())
                        .absolute()
                        .size_0(),
                )
            })
    }
}

/// The label of the row that holds `n` archived projects.
fn archived_projects(n: usize) -> String {
    if n == 1 {
        "1 archived project".into()
    } else {
        format!("{n} archived projects")
    }
}

/// What a drag of the sidebar's edge carries; it draws nothing under the
/// pointer.
struct SidebarEdge;

impl Render for SidebarEdge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// The strip along the sidebar's right edge, at `width`: dragged, it
/// resizes the sidebar, and a double click sets it back.
fn sidebar_edge(width: f32) -> impl IntoElement {
    div()
        .id("sidebar-edge")
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(width - 3.))
        .w(px(6.))
        .flex()
        .justify_center()
        .cursor_col_resize()
        .group("sidebar-edge")
        .on_mouse_down(MouseButton::Left, |e, _, cx| {
            cx.stop_propagation();
            if e.click_count == 2 {
                crate::layout::Panes::reset_sidebar(cx);
                crate::layout::Panes::save(cx);
            }
        })
        .on_drag(SidebarEdge, |_, _, _, cx| cx.new(|_| SidebarEdge))
        .child(
            div()
                .w(px(2.))
                .h_full()
                .group_hover("sidebar-edge", |b| b.bg(theme::border())),
        )
}

/// A view drawn over the window that draws again only when it changes,
/// not on each frame of the root, such as the halos': the bell at its
/// own size, or a layer over the whole window.
fn overlay(view: AnyView, cover: bool) -> AnyElement {
    let mut layer = if cover {
        div().absolute().inset_0()
    } else {
        div().size(px(crate::notify::center::BELL))
    };
    let style = layer.style().clone();
    view.cached(style).into_any_element()
}

/// A part of the window as a view of its own, drawn by the root, such as
/// the sidebar: a frame of the halos or of the session reuses it, and it
/// draws again only when the root changes.
struct Part {
    root: WeakEntity<Root>,
    draw: fn(&mut Root, &mut Context<Root>) -> AnyElement,
    /// How many times it drew, for tests.
    renders: usize,
    _root: Subscription,
}

impl Part {
    fn new(
        root: &Entity<Root>,
        draw: fn(&mut Root, &mut Context<Root>) -> AnyElement,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            root: root.downgrade(),
            draw,
            renders: 0,
            _root: cx.observe(root, |_, _, cx| cx.notify()),
        }
    }
}

impl Render for Part {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.root
            .update(cx, self.draw)
            .unwrap_or_else(|_| div().into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: &str, cwd: &str, repo: &str, parent: Option<(&str, &str)>) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            cwd: cwd.into(),
            title: String::new(),
            status: "idle".into(),
            updated: chrono::Utc::now().fixed_offset(),
            controller: String::new(),
            shells: 0,
            parent: parent.map(|(machine, session)| ev_protocol::Parent {
                session: session.into(),
                machine: machine.into(),
                call: String::new(),
            }),
            repo: repo.into(),
            label: None,
            meta: None,
            plan: None,
            model: String::new(),
            effort: String::new(),
            turn: String::new(),
            activity: String::new(),
            started: None,
            ended: None,
            approval: None,
            question: None,
            jev: None,
            routine: None,
            goal: None,
        }
    }

    #[test]
    fn activity_counts_shells() {
        let mut running = session("a", "/w", "", None);
        running.status = "running".into();
        running.shells = 1;
        let mut idle = session("b", "/w", "", None);
        idle.shells = 1;
        let mut closed = session("c", "/w", "", None);
        closed.status = "closed".into();
        closed.shells = 3;
        assert_eq!(activity(&[running, idle, closed]), "1 running, 2 shells");
        assert_eq!(activity(&[session("d", "/w", "", None)]), "");
    }

    #[test]
    fn path_keys_match_across_machines() {
        assert_eq!(path_key("/Users/x/workspace/ev"), "~/workspace/ev");
        assert_eq!(path_key("/home/x/workspace/ev"), "~/workspace/ev");
        assert_eq!(path_key("/root/workspace/ev/"), "~/workspace/ev");
        assert_eq!(path_key("/home/x"), "~");
        assert_eq!(path_key("/root"), "~");
        assert_eq!(path_key("/rootfs/ev"), "/rootfs/ev");
        assert_eq!(path_key("/Users/"), "/Users");
        assert_eq!(path_key("/private/tmp/ev-live"), "/tmp/ev-live");
        assert_eq!(path_key("/private/var"), "/var");
        assert_eq!(path_key("/private/tmpfoo"), "/private/tmpfoo");
        assert_eq!(
            project_name(&path_key("/home/x/workspace/ev")),
            "workspace/ev"
        );
        assert_eq!(project_name("github.com/cirocosta/ev"), "cirocosta/ev");
    }

    #[test]
    fn repos_name_projects() {
        let mac = session("a", "/Users/x/w/ev", "github.com/c/ev", None);
        let workspace = session("b", "/Users/x/.agi/ws/one", "github.com/c/ev", None);
        let old = session("c", "/home/x/w/ev", "", None);
        let other = session("d", "/home/x/w/dev", "", None);
        let all = [
            ("mac", &mac),
            ("mac", &workspace),
            ("xps", &old),
            ("xps", &other),
        ];
        let keys = Keys::new(&all);
        let groups = by_project(&all, &keys);
        let names: Vec<(&str, usize)> = groups.iter().map(|(k, m)| (k.as_str(), m.len())).collect();
        assert_eq!(names, [("github.com/c/ev", 3), ("~/w/dev", 1)]);
    }

    #[test]
    fn subagents_nest_across_machines() {
        let parent = session("p", "/Users/x/ev", "", None);
        let here = session("h", "/Users/x/ev", "", Some(("mac", "p")));
        let away = session("a", "/home/x/ev", "", Some(("", "p")));
        let stray = session("s", "/home/x/ev", "", Some(("gcp", "q")));
        let all = [
            ("mac", &parent),
            ("mac", &here),
            ("xps", &away),
            ("xps", &stray),
        ];
        let (top, children) = nest(&all);
        let ids = |e: &[Entry]| e.iter().map(|(_, s)| s.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&top), ["p", "s"]);
        assert_eq!(ids(&children), ["h", "a"]);
    }

    #[test]
    fn trails_climb_parents_across_machines() {
        let mut root = session("r", "/Users/x/ev", "github.com/c/ev", None);
        root.title = "Implement planned feature\nmore".into();
        let mut mid = session("m", "/home/x/ev", "", Some(("mac", "r")));
        mid.label = Some(ev_client::Label {
            title: "Review design".into(),
            ..Default::default()
        });
        let leaf = session("l", "/home/x/other", "", Some(("", "m")));
        let all = [("xps", &leaf), ("xps", &mid), ("mac", &root)];
        let keys = Keys::new(&all);
        let t = trail(&all, &keys, ("xps", "l"), Some("mac"));
        assert_eq!(
            t.project,
            Some(("github.com/c/ev".into(), "c/ev".into())),
            "the outermost parent names the project"
        );
        let labels: Vec<(&str, &str)> = t
            .parents
            .iter()
            .map(|p| (p.machine.as_str(), p.label.as_str()))
            .collect();
        assert_eq!(
            labels,
            [
                ("mac", "Implement planned feature"),
                ("xps", "Review design")
            ]
        );
        assert_eq!(t.machine.as_deref(), Some("xps"));
        let top = trail(&all, &keys, ("mac", "r"), Some("mac"));
        assert!(top.parents.is_empty() && top.machine.is_none());
    }

    #[test]
    fn trails_stop_at_missing_parents() {
        let lost = session(
            "abcdef0123456789",
            "/w/ev",
            "",
            Some(("gcp", "fedcba9876543210")),
        );
        let all = [("mac", &lost)];
        let t = trail(&all, &Keys::new(&all), ("mac", "abcdef0123456789"), None);
        assert_eq!(
            t.parents,
            [Crumb {
                machine: "gcp".into(),
                id: "fedcba9876543210".into(),
                label: "fedcba987654".into(),
            }]
        );
        assert_eq!(t.project.map(|p| p.1).as_deref(), Some("w/ev"));
        assert!(t.machine.is_none(), "no local machine, no tag");

        // a session no machine lists has no path yet.
        assert_eq!(
            trail(&all, &Keys::new(&all), ("mac", "x"), None),
            Trail::default()
        );

        let a = session("a", "/w", "", Some(("", "b")));
        let b = session("b", "/w", "", Some(("", "a")));
        let all = [("mac", &a), ("mac", &b)];
        let t = trail(&all, &Keys::new(&all), ("mac", "a"), None);
        assert_eq!(t.parents.len(), 1, "a cycle of links ends");
    }
}
