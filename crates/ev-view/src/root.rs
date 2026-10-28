//! The window: projects and machines on the left, the selected session's
//! transcript in the middle, and its details on the right.

use ev_client::{Client, SessionInfo};
use gpui::{
    AppContext as _, Context, Entity, FocusHandle, ListAlignment, ListState, Pixels, Point,
    Subscription, Task, Window, actions, px,
};

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

mod activity;
mod ancestry;
mod archive_review;
mod archives;
mod card;
pub(crate) mod connect;
pub use connect::Request as ConnectRequest;
mod delete;
mod directory;
mod empty;
#[cfg(any(test, feature = "perf"))]
pub(crate) mod fixture;
mod frame;
mod history;
#[cfg(test)]
mod idle;
mod listing;
mod machine_card;
mod new_session;
mod open;
mod palette;
#[cfg(feature = "perf")]
pub mod perf;
mod place;
mod project;
mod project_archive;
mod rows;
mod session_filters;
mod session_list;
mod settings;
mod sidebar;

pub use settings::open as open_settings;
mod persistence;
#[cfg(test)]
mod recovery_dispatch_tests;
#[cfg(test)]
mod recovery_tests;
mod starting;
mod tabs;
mod workbench;
mod workbench_ui;

use crate::attention::{self, Halos, Seen, Spots};
use crate::crumbs::Reveal;
use crate::feed::MachineSessions;
use crate::notify::{Bell, Center, Inbox, InboxEvent, Toasts};
use crate::placement::{Placements, Preferences};
use crate::session::{OpenSession, SessionView};
use crate::subagent::Clients;

use card::Hover;
use empty::Facts;
use frame::Part;
use listing::trail;
pub(crate) use listing::{
    Entry, GENERAL_KEY, PROJECT_PREFIX, archived, entries, machine_projects, project_name,
};
pub use open::OpenTarget;
use open::{Page, Wanted};
use sidebar::{Archive, Group, SideRow};

/// A session by machine name and id.
type Key = (String, String);

actions!(
    ev_view,
    [
        NextNeedingYou,
        NextTab,
        MoveBeside,
        MoveTabLeft,
        MoveTabRight,
        MoveTabToNextColumn,
        MoveTabToPreviousColumn,
        RecoveryDrafts,
        CloseColumn,
        CollapseAuxiliary,
        SwapCompanion,
        PromoteSurface,
        WidenPane,
        NarrowPane,
        FocusNextPane,
        FocusPreviousPane,
        PreviousTab,
        NewSession,
        NewDirectorySession,
        CloseTab,
        ReopenClosedTab,
        Minimize,
        SelectTab1,
        SelectTab2,
        SelectTab3,
        SelectTab4,
        SelectTab5,
        SelectTab6,
        SelectTab7,
        SelectTab8,
        SelectLastTab,
        Back,
        Forward,
        Home,
        FocusComposer,
        TogglePalette,
        OpenFilePicker,
    ]
);

pub struct Root {
    pub focus: FocusHandle,
    machines: Result<Vec<MachineSessions>, String>,
    /// The client of every machine the last listing named, shared with
    /// the session view for the children of its subagents.
    clients: Clients,
    selected: Option<Key>,
    session: Option<Entity<SessionView>>,
    retained: HashMap<Key, Entity<SessionView>>,
    /// A session to open once a machine lists it.
    open: Option<Wanted>,
    /// New sessions the servers still prepare, oldest first.
    setups: Vec<starting::Setup>,
    /// The view whose box takes the focus at the next frame.
    composer_focus: Option<gpui::EntityId>,
    directory_session: Option<Entity<crate::directory_session::DirectorySession>>,
    new_session: Option<Entity<crate::new_session::NewSession>>,
    work_project_manager: Option<Entity<crate::work_project_manager::Manager>>,
    archive_library: Option<Entity<crate::archives::Library>>,
    archive_review: Option<Entity<crate::archive_review::Review>>,
    archive_review_key: Option<Key>,
    project_archive: Option<project_archive::Batch>,
    project_moves: HashMap<Key, ev_protocol::ProjectAssociation>,
    session_events: HashMap<Key, Vec<Subscription>>,
    /// The files that tabs show, as their views last said: the tab strip
    /// reads these rather than the views, so that a tab streaming out of
    /// sight does not make the window draw.
    file_tabs: HashMap<Key, crate::session::FileTab>,
    /// Open conversations in the order the reader opened them.
    tabs: Vec<Key>,
    workbench: workbench::Workbench,
    workbench_scroll: gpui::ScrollHandle,
    column_reveal: std::cell::RefCell<Option<Key>>,
    persistence: persistence::Persistence,
    exit_prompt: Option<Task<()>>,
    tab_view: Option<Entity<tabs::Strip>>,
    peer_tab_views: HashMap<u64, Entity<tabs::Strip>>,
    peer_tab_scroll: HashMap<u64, gpui::ScrollHandle>,
    tab_scroll: gpui::ScrollHandle,
    /// reveal after the mounted strip has established its viewport.
    tab_reveal: Option<Key>,
    /// Open conversations, the one used last at the end.
    tab_used: Vec<Key>,
    /// The Cmd-K palette; nothing of it exists while closed.
    palette: palette::State,
    /// Tabs the reader closed, the last one at the end, for Reopen Closed
    /// Tab; at most [`tabs::MAX_TABS`].
    closed_tabs: Vec<Key>,
    /// The page shown instead of a session, and what the root hears
    /// from it.
    page: Option<Page>,
    page_events: Rc<Vec<Subscription>>,
    history: history::History,
    settings: settings::Surface,
    connection: Option<connect::Surface>,
    connection_return: Option<FocusHandle>,
    connection_wanted: Option<bool>,
    connection_selection: Option<(gpui::EntityId, String)>,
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
    unfolded: HashSet<Key>,
    /// The sidebar's forests, kept from frame to frame: their trees
    /// while listings keep them.
    forests: std::cell::RefCell<ancestry::Cache>,
    /// Which change of the listing in place this is, for the sidebar to
    /// tell its rows still apply.
    listing_changes: u64,
    /// What the sidebar's rows were last built from, and how often the
    /// dots they hold breathe: hovering a row redraws the sidebar, and
    /// over tens of thousands of sessions building rows takes longer
    /// than a frame.
    side_built: Option<(u64, Option<Duration>)>,
    /// Where each listed session is, built once per listing: the tab
    /// strip looks every tab up on every frame.
    listed_at: std::cell::RefCell<ListedAt>,
    /// The lists whose archived sessions or projects the reader asked
    /// to see.
    archives: HashSet<Archive>,
    /// The conversation at the top of the sidebar when a listing replaced
    /// the one its rows address, for the next splice to find again.
    side_anchor: Option<sidebar::SideAnchor>,
    /// What the retained views were last told while the root rendered:
    /// the mounted surfaces, and each view with the one docked beside it.
    bound: Option<Bound>,
    /// The titles of the listed sessions by id, for the open session's
    /// links: built once per listing that renames a session, not once
    /// per listing or per session opened.
    titles: Titles,
    /// The sidebar's rows as last laid out, the list that draws those in
    /// view, and the place a crumb asked it to show.
    side: Vec<SideRow>,
    activity: std::cell::RefCell<activity::Activity>,
    session_filters: Entity<session_filters::Controls>,
    sidebar_focus: FocusHandle,
    sidebar_pointer: bool,
    sidebar_keyboard: bool,
    sidebar_cursor: Option<Key>,
    sidebar_list: ListState,
    scroll_to: Option<Reveal>,
    /// What this viewer last showed of each session, for unread marks.
    seen: Seen,
    /// What the sidebar found that the empty pane shows, from the last
    /// time it built its rows, with the hash of what it read then: the
    /// pane shows it while that holds, rather than read every session.
    facts: std::cell::RefCell<Option<(u64, Facts)>>,
    /// The project header under the pointer: the only one with a
    /// memory button.
    header_hover: Option<Group>,
    /// The row under the pointer, the row whose hover card shows, and
    /// whether the pointer is on that card.
    hover: Option<Hover>,
    card: Option<Hover>,
    card_hovered: bool,
    card_context: Option<gpui::WeakEntity<crate::question::QuestionContext>>,
    card_context_subscription: Option<gpui::Subscription>,
    /// The context menu's session, and where the pointer opened it.
    menu: Option<(Key, Point<Pixels>)>,
    menu_mode: card::MenuMode,
    file_path_menu: Option<tabs::FilePathMenu>,
    /// Where each project's new sessions may run, from the last listing.
    placements: Placements,
    /// The machine the reader last chose for each project.
    prefs: Preferences,
    /// The project whose placement menu shows, and where.
    placing: Option<(String, Point<Pixels>)>,
    /// An action that takes control from another client, armed by a
    /// first click.
    armed: Option<(Key, card::Act)>,
    /// The deletion being confirmed or sent.
    deletion: Option<delete::Confirmation>,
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
    /// The voice of the local server, and its meter over the window.
    voice: Option<Entity<crate::voice::Voice>>,
    /// A view that stands in for a session in tests.
    #[cfg(test)]
    probe: Option<gpui::AnyView>,
    refresh: Option<crate::feed::Refresh>,
    _machines: Task<()>,
}

type Bound = (
    Rc<HashSet<Key>>,
    Vec<(gpui::EntityId, Option<gpui::EntityId>)>,
);

/// Whether `update` lists what `machines` do, as most listings of idle
/// machines do. The feed hands an unchanged answer over as the same
/// allocation, which settles it at once; else comparing costs a few
/// milliseconds over tens of thousands of sessions, where taking a
/// listing costs tens. A session edited here was copied first, so the
/// server's answer replaces the edit.
fn relisted(machines: &[MachineSessions], update: &[MachineSessions]) -> bool {
    machines.len() == update.len()
        && machines.iter().zip(update).all(|(m, u)| {
            m.server.machine == u.server.machine
                && m.server.client.endpoint() == u.server.client.endpoint()
                && m.server.local == u.server.local
                && m.server.host == u.server.host
                && m.server.build == u.server.build
                && m.stale == u.stale
                && m.work_projects == u.work_projects
                && match (&m.sessions, &u.sessions) {
                    (Ok(a), Ok(b)) => std::sync::Arc::ptr_eq(a, b) || a == b,
                    (a, b) => a == b,
                }
        })
}

/// Every listed session's machine and place by a hash of its key, and
/// the listing it was built from; and the sessions' orders, kept for
/// the same listing.
#[derive(Default)]
struct ListedAt {
    built: Option<u64>,
    at: rustc_hash::FxHashMap<u64, (usize, usize)>,
    orders: Orders,
}

impl ListedAt {
    /// Where the session `key` may be: `None` when it is not listed.
    fn of(
        &mut self,
        changes: u64,
        machines: &[MachineSessions],
        key: &Key,
    ) -> Option<(usize, usize)> {
        let listing = listing_hash(changes, machines);
        if self.built != Some(listing) {
            self.at.clear();
            for (mi, m) in machines.iter().enumerate() {
                for (si, s) in m.sessions.as_deref().into_iter().flatten().enumerate() {
                    // the first listed copy answers, as a scan finds it.
                    self.at
                        .entry(key_hash(&m.server.machine, &s.id))
                        .or_insert((mi, si));
                }
            }
            self.built = Some(listing);
        }
        self.at.get(&key_hash(&key.0, &key.1)).copied()
    }
}

/// Which listing `machines` is: its changes in place, and where each
/// machine's sessions live.
#[inline]
fn listing_hash(changes: u64, machines: &[MachineSessions]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut listing = rustc_hash::FxHasher::default();
    changes.hash(&mut listing);
    for m in machines {
        let sessions = m
            .sessions
            .as_deref()
            .map(|s| (s.as_ptr() as usize, s.len()));
        sessions.ok().hash(&mut listing);
    }
    listing.finish()
}

/// Every listed session's address, in the order of [`listing::entries`]
/// and of [`listing::sort_created`], sorted once per listing: each
/// session opened and each sidebar built needs them, and sorting tens of
/// thousands of sessions each time costs most of a frame.
#[derive(Default)]
struct Orders {
    built: Option<u64>,
    updated: Vec<sidebar::At>,
    created: Vec<sidebar::At>,
}

impl Orders {
    /// The sessions of `machines`, the listing `changes` names, newest
    /// update first as [`listing::entries`] orders them, or newest created
    /// first as the sidebar shows them.
    fn of<'a>(
        &mut self,
        changes: u64,
        machines: &'a [MachineSessions],
        created: bool,
    ) -> Vec<Entry<'a>> {
        match self.build(changes, machines) {
            Some((updated, created_first)) => {
                if created {
                    created_first
                } else {
                    updated
                }
            }
            None => self.placed(machines, created),
        }
    }

    /// Both orders of the sessions of `machines`: newest update first,
    /// then newest created first.
    fn both<'a>(
        &mut self,
        changes: u64,
        machines: &'a [MachineSessions],
    ) -> (Vec<Entry<'a>>, Vec<Entry<'a>>) {
        self.build(changes, machines)
            .unwrap_or_else(|| (self.placed(machines, false), self.placed(machines, true)))
    }

    /// The sessions at the addresses of an order, which the listing
    /// they were taken from still holds.
    fn placed<'a>(&self, machines: &'a [MachineSessions], created: bool) -> Vec<Entry<'a>> {
        let addresses = if created {
            &self.created
        } else {
            &self.updated
        };
        addresses
            .iter()
            .filter_map(|&(mi, si)| {
                let machine = machines.get(mi)?;
                Some((
                    machine.server.machine.as_str(),
                    machine.sessions.as_deref().ok()?.get(si)?,
                ))
            })
            .collect()
    }

    /// Sorts a listing these are not of yet, and gives the orders it
    /// sorted.
    fn build<'a>(
        &mut self,
        changes: u64,
        machines: &'a [MachineSessions],
    ) -> Option<(Vec<Entry<'a>>, Vec<Entry<'a>>)> {
        let listing = listing_hash(changes, machines);
        if self.built == Some(listing) {
            return None;
        }
        let updated = listing::entries(machines);
        // stable, from the order of entries, as sort_created sorts them.
        let mut created = updated.clone();
        listing::sort_created(&mut created);
        // positions belong to this listing revision; retain machine identity
        // even when two machines share the same session allocation.
        let located = sidebar::locate(machines);
        let address = |&entry: &Entry| located.of(entry);
        self.updated.clear();
        self.updated.extend(updated.iter().map(address));
        self.created.clear();
        self.created.extend(created.iter().map(address));
        self.built = Some(listing);
        Some((updated, created))
    }
}

fn key_hash(machine: &str, id: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = rustc_hash::FxHasher::default();
    (machine, id).hash(&mut hash);
    hash.finish()
}

/// The listed sessions' titles by id, and a hash of the ids and titles
/// they were built from.
#[derive(Default)]
struct Titles {
    hash: u64,
    by_id: Option<Rc<HashMap<String, String>>>,
}

/// The main window's root, which Quit asks about file drafts from any
/// window.
struct MainWindow(gpui::WeakEntity<Root>);

impl gpui::Global for MainWindow {}

/// Whether unsaved drafts in the main window keep the app open.
pub fn keep_drafts(cx: &mut gpui::App) -> bool {
    let Some(root) = cx.try_global::<MainWindow>().and_then(|w| w.0.upgrade()) else {
        return false;
    };
    root.update(cx, Root::keep_drafts)
}

impl Root {
    pub(crate) fn focused_session(&self) -> Option<Entity<SessionView>> {
        self.session.clone()
    }

    /// A window fed listings by `feed`; a listing that is already in
    /// draws in the first frame.
    pub fn new(
        open: Option<OpenTarget>,
        feed: crate::feed::Machines,
        cx: &mut Context<Self>,
    ) -> Self {
        let first = feed.updates.try_recv().ok();
        let mut root = Self::with_feed(None, feed.updates, Seen::load(), cx);
        root.refresh = Some(feed.refresh);
        root.open = open.map(|target| match target {
            OpenTarget::Cluster(prefix) => Wanted {
                machine: None,
                prefix,
                local: false,
            },
            OpenTarget::Local(prefix) => Wanted {
                machine: None,
                prefix,
                local: true,
            },
        });
        root.prefs = Preferences::load();
        root.load_workbench(cx);
        root.follow_voice(cx);
        if let Some(update) = first {
            root.take_listing(update, cx);
        }
        root
    }

    /// Takes a listing of every machine.
    fn take_listing(
        &mut self,
        update: Result<Vec<MachineSessions>, String>,
        cx: &mut Context<Self>,
    ) {
        if let (Ok(machines), Ok(update)) = (&mut self.machines, &update)
            && relisted(machines, update)
        {
            // the same sessions heard again: only when each machine was
            // heard moves, which its card and page show.
            for (m, u) in machines.iter_mut().zip(update) {
                m.heard = u.heard;
                // equal sessions in another allocation: take the feed's,
                // so the next unchanged answer settles by its address.
                m.sessions.clone_from(&u.sessions);
            }
            self.refresh_machine_page(cx);
            if self.card.is_some() {
                cx.notify();
            }
            return;
        }
        if let Ok(machines) = &update {
            self.refresh_clients(machines, cx);
            if machines.iter().any(|m| m.sessions.is_ok()) {
                crate::perf::startup("listing");
                crate::perf::startup_frame("sessions drawn");
            }
        }
        // freeing tens of thousands of sessions takes milliseconds.
        let old = self.replace_listing(update);
        cx.background_executor()
            .spawn(async move { drop(old) })
            .detach();
        self.forget_renamed_titles();
        self.tell_voice(cx);
        self.follow_notifications(cx);
        self.replace();
        self.mark_shown(cx);
        self.sync_label(cx);
        self.refresh_machine_page(cx);
        self.refresh_archive_page(cx);
        self.refresh_directory_places(cx);
        self.select_connected_directory(cx);
        self.open_requested(cx);
        self.rebind_workbench(cx);
        self.refresh_palette(cx);
        if self.new_session.is_none()
            && self.page.is_none()
            && self.selected.is_none()
            && self.open.is_none()
            && self.tabs.is_empty()
            && self.retained.is_empty()
            && !self.settings.visible
            && !self.directory_places().is_empty()
        {
            self.show_new_session(cx);
        }
        cx.notify();
    }

    fn refresh_clients(&mut self, machines: &[MachineSessions], cx: &mut Context<Self>) {
        let changed: Vec<_> = {
            let clients = self.clients.borrow();
            machines
                .iter()
                .filter(|m| {
                    clients
                        .get(&m.server.machine)
                        .is_none_or(|old| old.endpoint() != m.server.client.endpoint())
                })
                .map(|m| &m.server)
                .collect()
        };
        *self.clients.borrow_mut() = machines
            .iter()
            .map(|m| (m.server.machine.clone(), m.server.client.clone()))
            .collect();
        // a local parent may retain files and inline children of a remote worker.
        for view in self.retained.values() {
            for server in &changed {
                view.update(cx, |view, cx| {
                    view.refresh_machine_client(&server.machine, &server.client, cx);
                });
            }
        }
    }

    /// Follows the local server's voice for the whole window; the sidebar
    /// redraws when it starts, moves, or stops.
    fn follow_voice(&mut self, cx: &mut Context<Self>) {
        use crate::voice::{Voice, VoiceEvent, VoiceHub};
        let endpoint = ev_client::Endpoint::Socket(ev_client::default_socket());
        let hub = cx.new(|cx| Voice::new(endpoint, cx));
        cx.set_global(VoiceHub(hub.clone()));
        self.subscriptions
            .push(cx.subscribe(&hub, |_, _, e: &VoiceEvent, cx| {
                if *e == VoiceEvent::Changed {
                    cx.notify();
                }
            }));
        self.voice = Some(hub);
    }

    fn follow_machines(
        rx: async_channel::Receiver<Result<Vec<MachineSessions>, String>>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Ok(update) = rx.recv().await {
                if this
                    .update(cx, |root, cx| root.take_listing(update, cx))
                    .is_err()
                {
                    return;
                }
            }
        })
    }

    /// A window fed listings by `rx`, with `seen` as what it showed.
    #[allow(clippy::too_many_lines)] // one initializer per field of the root.
    fn with_feed(
        open: Option<String>,
        rx: async_channel::Receiver<Result<Vec<MachineSessions>, String>>,
        seen: Seen,
        cx: &mut Context<Self>,
    ) -> Self {
        let me = cx.entity();
        let sidebar_view = cx.new(|cx| Part::new(&me, Root::draw_sidebar, cx));
        let empty_view = cx.new(|cx| Part::new(&me, Root::empty_state, cx));
        let (spots, inbox) = (Spots::default(), cx.new(|_| Inbox::new()));
        let halos = cx.new(|_| Halos::new(spots.clone()));
        let toasts = cx.new(|cx| Toasts::new(inbox.clone(), cx));
        let bell = cx.new(|cx| Bell::new(inbox.clone(), cx));
        let center = cx.new(|cx| Center::new(inbox.clone(), cx));
        let mut inbox_events = Self::inbox_events(&inbox, cx);
        let session_filters = cx.new(session_filters::Controls::new);
        inbox_events.push(cx.subscribe(&session_filters, |root, _, event, cx| {
            root.session_filter_event(event, cx);
        }));
        Self {
            focus: cx.focus_handle(),
            machines: Ok(Vec::new()),
            clients: Clients::default(),
            selected: None,
            session: None,
            retained: HashMap::new(),
            open: open.map(|prefix| Wanted {
                machine: None,
                prefix,
                local: false,
            }),
            setups: Vec::new(),
            composer_focus: None,
            directory_session: None,
            new_session: None,
            work_project_manager: None,
            archive_library: None,
            archive_review: None,
            archive_review_key: None,
            project_archive: None,
            project_moves: HashMap::new(),
            session_events: HashMap::new(),
            file_tabs: HashMap::new(),
            tabs: Vec::new(),
            workbench: workbench::Workbench::default(),
            workbench_scroll: gpui::ScrollHandle::new(),
            column_reveal: std::cell::RefCell::default(),
            persistence: persistence::Persistence::default(),
            exit_prompt: None,
            closed_tabs: Vec::new(),
            palette: palette::State::Closed,
            tab_view: None,
            peer_tab_views: HashMap::new(),
            peer_tab_scroll: HashMap::new(),
            tab_scroll: gpui::ScrollHandle::new(),
            tab_reveal: None,
            tab_used: Vec::new(),
            page: None,
            page_events: Rc::default(),
            history: history::History::default(),
            settings: settings::Surface::default(),
            connection: None,
            connection_return: None,
            connection_wanted: None,
            connection_selection: None,
            projects_folded: false,
            cluster_folded: false,
            opened_machines: HashSet::new(),
            opened: HashSet::new(),
            unfolded: HashSet::new(),
            forests: std::cell::RefCell::default(),
            listing_changes: 0,
            side_built: None,
            listed_at: std::cell::RefCell::default(),
            archives: HashSet::new(),
            titles: Titles::default(),
            side_anchor: None,
            bound: None,
            side: Vec::new(),
            activity: std::cell::RefCell::default(),
            session_filters,
            sidebar_focus: cx.focus_handle().tab_stop(true),
            sidebar_pointer: false,
            sidebar_keyboard: false,
            sidebar_cursor: None,
            sidebar_list: ListState::new(0, ListAlignment::Top, px(200.)),
            scroll_to: None,
            seen,
            hover: None,
            header_hover: None,
            facts: std::cell::RefCell::default(),
            card: None,
            card_hovered: false,
            card_context: None,
            card_context_subscription: None,
            menu: None,
            menu_mode: card::MenuMode::Session,
            file_path_menu: None,
            placements: Placements::default(),
            prefs: Preferences::default(),
            placing: None,
            armed: None,
            deletion: None,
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
            voice: None,
            #[cfg(test)]
            probe: None,
            refresh: None,
            _machines: Self::follow_machines(rx, cx),
        }
    }

    /// What the root hears from the inbox, and from the panes as an edge
    /// is dragged.
    fn inbox_events(inbox: &Entity<Inbox>, cx: &mut Context<Self>) -> Vec<Subscription> {
        vec![
            cx.subscribe(inbox, |root, _, event: &InboxEvent, cx| {
                root.inbox_event(event, cx);
            }),
            // a dragged edge moves the sidebar and the bell; the
            // inspector's edge leaves the root alone.
            cx.observe_global::<crate::layout::Panes>({
                let mut widths = [
                    crate::layout::Panes::sidebar_width(cx),
                    crate::layout::Panes::inspector_width(cx),
                ];
                move |root, cx| {
                    let now = [
                        crate::layout::Panes::sidebar_width(cx),
                        crate::layout::Panes::inspector_width(cx),
                    ];
                    let sidebar = (now[0] - widths[0]).abs() > 0.1;
                    let inspector = (now[1] - widths[1]).abs() > 0.1;
                    widths = now;
                    if sidebar && now[0] <= 0. {
                        // the cached sidebar will not draw to retire its last dots.
                        root.spots.borrow_mut().clear();
                        root.frames.set(None);
                        root.sync_breath(cx);
                    }
                    let external = root.workbench.columns.len() > 1;
                    if sidebar || (inspector && external) {
                        cx.notify();
                    }
                }
            }),
        ]
    }

    /// Whether an unsaved file draft, or a message written while a
    /// session is set up, must keep the app open; it says so in the
    /// sidebar.
    fn keep_drafts(&mut self, cx: &mut Context<Self>) -> bool {
        self.keep_window_open(false, cx)
    }

    fn keep_window_open(&mut self, close_window: bool, cx: &mut Context<Self>) -> bool {
        self.save_workbench(cx);
        if let Some(session) = &self.session {
            session.update(cx, SessionView::cancel_dictation);
        }
        // unsubmitted archive reviews are dismissible, just like navigation away.
        let why = if self
            .archive_review
            .as_ref()
            .is_some_and(|review| review.read(cx).working())
        {
            "Wait for the archive request to finish before quitting"
        } else if self
            .work_project_manager
            .as_ref()
            .is_some_and(|page| page.read(cx).has_draft(cx))
        {
            self.show_work_projects(cx);
            "Save or cancel the project draft before quitting"
        } else if self
            .new_session
            .as_ref()
            .is_some_and(|p| p.read(cx).has_draft(cx))
        {
            self.show_new_session(cx);
            "Send or clear the new session prompt before quitting"
        } else if self
            .directory_session
            .as_ref()
            .is_some_and(|p| p.read(cx).has_draft(cx))
        {
            self.show_directory(cx);
            "Start or cancel the directory session draft before quitting"
        } else if self
            .retained
            .values()
            .any(|view| view.read(cx).has_image_edit(cx))
        {
            "Finish or cancel image annotations before quitting"
        } else if self.has_dirty_files(cx) {
            "Save or explicitly discard all file drafts before quitting"
        } else if self.setups.iter().any(|s| s.view.read(cx).holds_text(cx)) {
            "A new session holds a message you wrote: open it, or cancel and discard it, before quitting"
        } else {
            if self.settings_keep_open(close_window, cx) {
                return true;
            }
            return self.workbench_keep_open(close_window, cx);
        };
        self.confirm_exit(close_window, why, cx);
        true
    }

    fn confirm_exit(&mut self, close_window: bool, why: &str, cx: &mut Context<Self>) {
        if self.exit_prompt.is_some() {
            return;
        }
        let Some(window) = self.persistence.window else {
            self.report("failed", "Quit blocked", why, cx);
            return;
        };
        let detail = format!(
            "{why}\n\nUnsaved local edits may be lost. Server sessions will continue running."
        );
        // schedule after the close hook releases the window borrow.
        self.exit_prompt = Some(cx.spawn(async move |this, cx| {
            let answer = window.update(cx, |_, window, cx| {
                window.activate_window();
                window.prompt(
                    gpui::PromptLevel::Warning,
                    if close_window {
                        "Close anyway?"
                    } else {
                        "Quit anyway?"
                    },
                    Some(&detail),
                    &["Cancel", "Quit Anyway"],
                    cx,
                )
            });
            let confirmed = match answer {
                Ok(answer) => answer.await == Ok(1),
                Err(_) => false,
            };
            let _ = this.update(cx, |root, cx| {
                root.exit_prompt = None;
                if confirmed {
                    // explicit consent bypasses client-only guards, never server lifecycle.
                    if close_window {
                        cx.defer(move |cx| {
                            let _ = window.update(cx, |_, window, _| window.remove_window());
                        });
                    } else {
                        cx.quit();
                    }
                }
            });
        }));
    }

    /// Sends operation feedback to the notification surfaces, not the sidebar.
    fn report(&self, kind: &str, title: &str, detail: impl Into<String>, cx: &mut Context<Self>) {
        self.inbox
            .update(cx, |inbox, cx| inbox.report(kind, title, detail.into(), cx));
    }

    pub fn has_dirty_files(&self, cx: &gpui::App) -> bool {
        self.retained
            .values()
            .any(|view| view.read(cx).file_blocks_close(cx))
    }

    /// Follows the window's activation, so that what the reader sees is
    /// read and what they miss may reach macOS.
    pub fn watch_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = cx.entity().downgrade();
        cx.set_global(MainWindow(root.clone()));
        window.on_window_should_close(cx, move |_, cx| {
            root.upgrade()
                .is_none_or(|root| !root.update(cx, |root, cx| root.keep_window_open(true, cx)))
        });
        let activation = cx.observe_window_activation(window, |root, window, cx| {
            root.tell_focus(Some(window.is_window_active()), cx);
            if window.is_window_active()
                && !root.settings.visible
                && let Some(session) = &root.session
            {
                session.update(cx, SessionView::refresh_services);
            }
        });
        self.subscriptions.push(activation);
        self.tell_focus(Some(window.is_window_active()), cx);
        self.persistence.window = Some(window.window_handle());
        tabs::window_keys(&cx.entity().downgrade(), window.window_handle(), cx);
    }

    /// Tells the inbox where the reader looks, and whether the window is
    /// active when that changed.
    fn tell_focus(&self, active: Option<bool>, cx: &mut Context<Self>) {
        let selected = self.selected.clone().filter(|_| !self.settings.visible);
        self.inbox.update(cx, |inbox, cx| {
            let active = active.unwrap_or(inbox.active());
            inbox.set_focus(active, selected, cx);
        });
    }

    fn sync_focus(&self, cx: &mut Context<Self>) {
        self.tell_focus(None, cx);
    }

    /// Tells the voice the name of this machine, so that it can say where
    /// a remote session runs.
    fn tell_voice(&self, cx: &mut Context<Self>) {
        let (Some(hub), Ok(machines)) = (&self.voice, &self.machines) else {
            return;
        };
        if let Some(local) = machines.iter().find(|m| m.server.local) {
            let name = local.server.machine.clone();
            hub.update(cx, |v, _| v.local = name);
        }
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
                if self.workbench.visible(&key) {
                    self.sync_notification(cx);
                }
            }
            InboxEvent::OpenMemory { machine, repo } if repo.is_empty() => {
                self.show_machine(machine, cx);
            }
            InboxEvent::OpenMemory { repo, .. } => self.show_memory(repo, cx),
            InboxEvent::Raised(key) => {
                if let Some(n) = self.inbox.read(cx).get(key) {
                    crate::sound::notify(n, cx);
                }
            }
        }
    }

    /// Hands the open session what its notification says: Jev's verdict
    /// and whether it offers Continue.
    fn sync_notification(&self, cx: &mut Context<Self>) {
        for (key, view) in &self.retained {
            if !self.workbench.visible(key) {
                continue;
            }
            let state = self
                .inbox
                .read(cx)
                .of_session(&key.0, &key.1)
                .map(|n| (n.jev.clone(), n.actions.iter().any(|a| a.id == "continue")));
            view.update(cx, |view, cx| view.set_notification(state, cx));
        }
    }

    /// Records that the reader saw the open session as listed, so a turn
    /// that ends while it shows is not unread.
    fn mark_shown(&mut self, cx: &mut Context<Self>) {
        if self.settings.visible || !self.inbox.read(cx).active() {
            return;
        }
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

    /// How many of `sessions` need the reader, and whether any runs: one
    /// mark per session, as for `needing`.
    fn tally(&self, sessions: &[Entry]) -> (usize, bool) {
        let mut needing = 0;
        let mut running = false;
        for (m, s) in sessions {
            match attention::mark(m, s, Some(&self.seen)) {
                mark if mark.needs_you() => needing += 1,
                attention::Mark::Running => running = true,
                _ => {}
            }
        }
        (needing, running)
    }

    /// How many listed sessions need the reader.
    fn needing(&self, sessions: &[Entry]) -> usize {
        sessions
            .iter()
            .filter(|(m, s)| attention::mark(m, s, Some(&self.seen)).needs_you())
            .count()
    }

    /// Drops the titles when a listing renamed, added, or dropped a
    /// session: most listings only move statuses, and the views compare
    /// the titles they hold by pointer first.
    fn forget_renamed_titles(&mut self) {
        use std::hash::{Hash as _, Hasher as _};
        let mut hash = rustc_hash::FxHasher::default();
        if let Ok(machines) = &self.machines {
            for s in machines
                .iter()
                .filter_map(|m| m.sessions.as_deref().ok())
                .flatten()
            {
                s.id.hash(&mut hash);
                s.display_title().hash(&mut hash);
            }
        }
        let hash = hash.finish();
        if hash != self.titles.hash {
            self.titles = Titles { hash, by_id: None };
        }
    }

    /// Gives the open session the label its server last listed, and
    /// where it sits among the sessions of every machine.
    fn sync_label(&mut self, cx: &mut Context<Self>) {
        let Ok(machines) = &self.machines else {
            return;
        };
        let titles = self
            .titles
            .by_id
            .get_or_insert_with(|| {
                let titles = machines
                    .iter()
                    .filter_map(|m| m.sessions.as_deref().ok())
                    .flatten()
                    .map(|s| (s.id.clone(), s.display_title().to_string()));
                Rc::new(titles.collect())
            })
            .clone();
        let all: Vec<Entry> = machines
            .iter()
            .filter_map(|m| Some((m.server.machine.as_str(), m.sessions.as_deref().ok()?)))
            .flat_map(|(machine, sessions)| sessions.iter().map(move |s| (machine, s)))
            .collect();
        let local = machines
            .iter()
            .find(|m| m.server.local)
            .map(|m| m.server.machine.as_str());
        for (key, view) in &self.retained {
            if !self.workbench.visible(key) && self.selected.as_ref() != Some(key) {
                continue;
            }
            let listed = listing::listed(machines, key);
            let label = listed.and_then(|s| s.label.clone());
            let verdict = listed.and_then(|s| s.jev.clone());
            let mut trail = trail(&all, (&key.0, &key.1), local);
            if let Some((key, label)) = &mut trail.project {
                *label = self.project_label(key);
            }
            view.update(cx, |view, cx| {
                view.set_label(label, titles.clone(), cx);
                view.set_trail(trail, cx);
                view.set_verdict(verdict, cx);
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
        let machines = self.machines.as_ref().ok()?;
        let (mi, si) = self
            .listed_at
            .borrow_mut()
            .of(self.listing_changes, machines, key)?;
        let m = &machines[mi];
        let s = &m.sessions.as_deref().ok()?[si];
        if m.server.machine == key.0 && s.id == key.1 {
            Some(s)
        } else {
            // two keys of one hash, or a listing changed in place.
            listing::listed(machines, key)
        }
    }

    fn listed_mut(&mut self, (machine, id): &Key) -> Option<&mut SessionInfo> {
        // find it first: changing a listing the feed shares copies it.
        let (mi, si) = self
            .machines
            .as_ref()
            .ok()?
            .iter()
            .enumerate()
            .filter(|(_, m)| m.server.machine == *machine)
            .find_map(|(mi, m)| {
                let sessions = m.sessions.as_deref().ok()?;
                Some((mi, sessions.iter().position(|s| s.id == *id)?))
            })?;
        self.listing_changes += 1;
        self.machines.as_mut().ok()?[mi]
            .sessions_mut()
            .ok()?
            .get_mut(si)
    }

    /// Whether a machine missed the last listing and shows what it
    /// listed before.
    fn stale(&self, machine: &str) -> bool {
        self.machines.as_ref().is_ok_and(|ms| {
            ms.iter()
                .any(|m| m.server.machine == machine && m.stale.is_some())
        })
    }
}

#[cfg(test)]
mod attention_tests {
    use super::*;

    #[test]
    fn reviewed_parent_leaves_no_subagent_completion_badge() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let parent = fixture::session(5);
            let mut child = fixture::session(7);
            child.parent = Some(
                serde_json::from_value(serde_json::json!({
                    "session": parent.id, "call": "c",
                }))
                .unwrap(),
            );
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.seen.mark("mac", &parent);
            root.machines = Ok(fixture::listing([parent, child].into_iter()));
            root
        });
        root.update(&mut cx, |root, _| {
            let all = entries(root.machines.as_ref().unwrap());
            let machine_count = root.needing(&all);
            assert_eq!(
                machine_count, 0,
                "reviewing the parent clears the blue count"
            );
            let (rows, _) = root.side_rows(None);
            assert!(
                rows.iter()
                    .any(|row| matches!(row.side, sidebar::Side::Project { count: (_, 0), .. }))
            );
            assert!(
                rows.iter()
                    .any(|row| matches!(row.side, sidebar::Side::Projects { needing: 0, .. }))
            );
        });
    }
}

#[cfg(test)]
mod file_retention_tests {
    use super::*;

    #[test]
    fn switching_and_pages_retain_open_conversation_views() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root
        });
        root.update(&mut cx, |root, cx| {
            let first = (String::from("mac"), format!("{:032x}", 5));
            let second = (String::from("mac"), format!("{:032x}", 6));
            root.select(
                first.0.clone(),
                first.1.clone(),
                &root.client(&first.0).unwrap(),
                cx,
            );
            let original = root.session.clone().unwrap();
            root.select(
                second.0.clone(),
                second.1.clone(),
                &root.client(&second.0).unwrap(),
                cx,
            );
            assert_ne!(
                root.session.as_ref().unwrap().entity_id(),
                original.entity_id()
            );
            root.select(
                first.0.clone(),
                first.1.clone(),
                &root.client(&first.0).unwrap(),
                cx,
            );
            // open tabs retain the same view even without local work.
            assert_eq!(
                root.session.as_ref().unwrap().entity_id(),
                original.entity_id()
            );
            assert_eq!(root.retained.len(), 2);
            assert_eq!(root.tabs, vec![first.clone(), second]);
            assert_eq!(root.session_events.len(), 2);
            // pages leave conversation tabs available.
            root.show_machine(&first.0, cx);
            assert_eq!(root.retained.len(), 2);
        });
    }
}
