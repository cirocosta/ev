//! The window's application: its state, the top-level frame, and what
//! the user's actions do. `page` declares the nodes, `sidebar` and `feed`
//! own the two surfaces, `wiring` owns the data plane's handle.
//!
//! The frame, in order: take the sample of the frame before (when
//! measuring), let the script steer, handle mail (second launches),
//! bring the shown snapshots up to date (the directory, the active tab,
//! the commands' outcomes: a generation compare each, a diff when it
//! moved), then declare. Nothing in a frame walks sessions or rows: the
//! counts come from the snapshots' fields, and the surfaces are told only
//! what changed.
//!
//! Idle (rule 5): [`App::wake`] answers whether a slot the window shows
//! changed in a way the window shows; a publish to a slot that is not on
//! screen wakes nothing, and a directory change while the sidebar is
//! hidden wakes the UI only when the totals or a machine's state moved.

use std::sync::Arc;
use std::time::Duration;

use ev_host::{Command, Event, Time};
use ev_live::{Command as Cmd, Config, DirectorySnap, Firehose, Hub, Requests, SessionKey, Source};
use ev_ui::surface::Anchor;
use ev_ui::{App, Capture, Context, EventCx, Id, PaintCx, Theme, Ui};

use crate::chrome::titlebar::TabAction;
use crate::cli::Launch;
use crate::feed::FeedTab;
use crate::instance::Owner;
use crate::keys::{Action, Keys};
use crate::meter::{Meter, Script, Sink};
use crate::ops::Pending;
use crate::persist::{Persist, Restored};
use crate::record::Compact;
use crate::sidebar::{Sidebar, row_id};
use crate::tabs::Tabs;
use crate::theme::{Palettes, Styles, make_theme, size};
use crate::wiring::{Inbox, Mail, Wiring};

/// The clock ages are measured by, in milliseconds since the epoch.
pub type Clock = Arc<dyn Fn() -> i64 + Send + Sync>;

/// The least time between two marks of the session on screen as seen.
const SEEN_EVERY_MS: i64 = 2_000;
/// How far ahead of the clock a mark as seen reaches.
const SEEN_AHEAD_MS: i64 = 5_000;

/// How often the ages in the sidebar are looked at.
const RETIME_EVERY: Duration = Duration::from_secs(30);

/// The system clock.
pub fn system_clock() -> Clock {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(0))
    })
}

/// How the window starts.
pub struct Setup {
    /// Where sessions and the directory come from.
    pub source: Arc<dyn Source>,
    /// How the hub runs.
    pub config: Config,
    /// The key bindings.
    pub keys: Keys,
    /// The records, when this run keeps any.
    pub persist: Option<Persist>,
    /// What the records said.
    pub restored: Restored,
    /// The instance this window owns, whose second launches it handles.
    pub owner: Option<Owner>,
    /// `EV_VIEW_THEME`: light or dark whatever the system says.
    pub forced_dark: Option<bool>,
    /// Show the frame counters in the status bar.
    pub trace: bool,
    /// The clock of ages.
    pub clock: Clock,
    /// The synthetic source, when the source is one.
    pub firehose: Option<Arc<Firehose>>,
    /// What the command line asked for.
    pub launch: Launch,
    /// Sessions to open at start, besides the restored tabs.
    pub open: Vec<SessionKey>,
}

impl Setup {
    /// Defaults over `source`: no records, no instance, system clock.
    pub fn new(source: Arc<dyn Source>) -> Self {
        Self {
            source,
            config: Config::default(),
            keys: Keys::defaults(),
            persist: None,
            restored: Restored::empty(),
            owner: None,
            forced_dark: None,
            trace: false,
            clock: system_clock(),
            firehose: None,
            launch: Launch::Activate,
            open: Vec::new(),
        }
    }
}

/// The text of the window that depends on counts, formatted when they
/// change and not before.
#[derive(Default)]
pub(crate) struct Texts {
    pub sidebar_counts: String,
    pub status_total: String,
    counts: (u32, u32, u32),
}

impl Texts {
    fn update(&mut self, snap: &DirectorySnap) {
        use crate::chrome::thousands;
        let counts = (snap.running, snap.waiting, snap.total);
        if counts == self.counts && !self.status_total.is_empty() {
            return;
        }
        self.counts = counts;
        let mut n = String::new();
        self.sidebar_counts.clear();
        thousands(u64::from(snap.running), &mut n);
        self.sidebar_counts.push_str(&n);
        self.sidebar_counts.push_str(" running   ");
        thousands(u64::from(snap.waiting), &mut n);
        self.sidebar_counts.push_str(&n);
        self.sidebar_counts.push_str(" waiting   ");
        thousands(u64::from(snap.total), &mut n);
        self.sidebar_counts.push_str(&n);
        self.sidebar_counts.push_str(" total");
        self.status_total.clear();
        self.status_total.push_str(&n);
        self.status_total.push_str(if snap.total == 1 {
            " session"
        } else {
            " sessions"
        });
    }
}

/// The window.
// independent switches of the window, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Desk {
    pub(crate) cx: Context,
    pub(crate) wiring: Wiring,
    pub(crate) config: Config,
    pub(crate) inbox: Arc<Inbox>,
    pub(crate) tabs: Tabs<FeedTab>,
    pub(crate) sidebar: Sidebar,
    pub(crate) sidebar_open: bool,
    pub(crate) sidebar_width: f32,
    /// The viewer-wide Compact setting.
    pub(crate) compact: Compact,
    pub(crate) settings_open: bool,
    pub(crate) styles: Styles,
    pub(crate) palettes: Palettes,
    pub(crate) dark: bool,
    pub(crate) forced: Option<bool>,
    pub(crate) switch_to: Option<bool>,
    pub(crate) keys: Keys,
    pub(crate) persist: Option<Persist>,
    pub(crate) restored: Restored,
    pub(crate) owner: Option<Owner>,
    pub(crate) requests: Arc<Requests>,
    pub(crate) requests_seen: u64,
    pub(crate) requests_checked: u64,
    pub(crate) dir_checked: u64,
    pub(crate) header: crate::chrome::header::Header,
    pub(crate) header_for: Option<(u64, u64)>,
    pub(crate) texts: Texts,
    pub(crate) actions: Vec<TabAction>,
    pub(crate) tabs_dirty: bool,
    pub(crate) pending: Vec<Pending>,
    pub(crate) scanning: bool,
    pub(crate) scan_gen: u64,
    pub(crate) scan_after: Time,
    pub(crate) clock: Clock,
    pub(crate) retime_at: Option<Time>,
    pub(crate) showcase: Option<Arc<Firehose>>,
    pub(crate) meter: Meter,
    pub(crate) measuring: bool,
    pub(crate) script: Option<Box<dyn Script>>,
    pub(crate) sink: Option<Sink>,
    pub(crate) quit_requested: bool,
    /// A second launch or a reopen asked to bring the window forward and
    /// the host has not been reached yet (see `Desk::reach_host`).
    pub(crate) activate: bool,
    /// The pointer is over the sidebar or it has the keyboard: the order
    /// of its rows holds still.
    pub(crate) sidebar_held: bool,
    /// The session last marked as seen, and when.
    pub(crate) seen_at: Option<(SessionKey, i64)>,
    /// A click changed state after the tree was declared: one more frame.
    pub(crate) again: bool,
    /// What opens a link: the system's opener, or a test's recorder.
    pub(crate) opener: Box<dyn FnMut(&str) + Send>,
    /// Focus the feed in the next frame.
    pub(crate) focus_feed: bool,
}

/// Opens `url` with the system's opener. The host's own `open_url` is
/// out of reach of a click: `ev_ui` hands `App::event` no pointer events,
/// and a click is handled while the frame is built, where there is no
/// host. `open` and `xdg-open` take any URL or path.
fn open_url(url: &str) {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
}

/// The directory snapshots show the same totals and machines.
fn same_status(a: &DirectorySnap, b: &DirectorySnap) -> bool {
    a.total == b.total
        && (Arc::ptr_eq(&a.machines, &b.machines)
            || (a.machines.len() == b.machines.len()
                && a.machines
                    .iter()
                    .zip(b.machines.iter())
                    .all(|(x, y)| x.name == y.name && x.status == y.status)))
}

impl Desk {
    /// The window, with the data plane started, the records applied, and
    /// the command line handled.
    pub fn new(cx: &Context, setup: Setup) -> Desk {
        let Setup {
            source,
            config,
            keys,
            persist,
            restored,
            mut owner,
            forced_dark,
            trace,
            clock,
            firehose,
            launch,
            open,
        } = setup;
        let styles = Styles::new(&*cx.shaper);
        let dark = forced_dark.unwrap_or(cx.appearance == ev_host::Appearance::Dark);
        let wiring = Wiring::new(source, cx.waker.clone(), config.clone());
        let inbox = Arc::new(Inbox::default());
        if let Some(owner) = owner.as_mut() {
            let (inbox, waker) = (Arc::clone(&inbox), cx.waker.clone());
            // second launches arrive on the listener's thread; they are
            // handled on this one, from the inbox
            let _ = owner.forward(move |request| inbox.push(Mail::Request(request), &waker));
        }
        let mut desk = Desk {
            cx: cx.clone(),
            wiring,
            config,
            inbox,
            tabs: Tabs::default(),
            sidebar: Sidebar::new(cx, styles, clock()),
            sidebar_open: restored.sidebar_open,
            sidebar_width: restored.sidebar_width,
            compact: restored.compact,
            settings_open: false,
            styles,
            palettes: Palettes::default(),
            dark,
            forced: forced_dark,
            switch_to: None,
            keys,
            persist,
            restored,
            owner,
            requests: Arc::new(Requests::default()),
            requests_seen: 0,
            requests_checked: 0,
            dir_checked: 0,
            header: crate::chrome::header::Header::default(),
            header_for: None,
            texts: Texts::default(),
            actions: Vec::with_capacity(4),
            tabs_dirty: false,
            pending: Vec::new(),
            scanning: false,
            scan_gen: u64::MAX,
            scan_after: Time::default(),
            clock,
            retime_at: None,
            showcase: firehose,
            meter: Meter::new(trace),
            measuring: trace,
            script: None,
            sink: None,
            quit_requested: false,
            activate: false,
            sidebar_held: false,
            seen_at: None,
            again: false,
            opener: Box::new(open_url),
            focus_feed: false,
        };
        desk.apply_seen();
        desk.restore(launch, &open);
        desk
    }

    /// Replaces the record of what the reader has seen: the scripted
    /// screenshots start it at a date before their sessions.
    pub fn set_seen_record(&mut self, seen: crate::record::Seen) {
        self.restored.seen = seen;
        self.seen_at = None;
        self.apply_seen();
    }

    /// Gives the sidebar what the records say the reader has seen.
    fn apply_seen(&mut self) {
        let index = std::sync::Arc::new(crate::sidebar::SeenIndex::new(&self.restored.seen));
        self.sidebar.set_seen(index);
    }

    /// Restores the tabs, opens what the command line named.
    fn restore(&mut self, launch: Launch, open: &[SessionKey]) {
        let tabs = self.restored.tabs.clone();
        for key in tabs.iter().chain(open) {
            self.open_tab(key);
        }
        // opening activates each tab: put the remembered one back, and
        // with nothing remembered show the first
        let active = self.restored.active.filter(|&at| at < self.tabs.len());
        if let Some(at) = active.or((!open.is_empty()).then_some(0)) {
            self.tabs.activate(at);
        }
        match launch {
            Launch::Activate => {}
            Launch::Settings => self.settings_open = true,
            Launch::Cluster(id) => self.want(&id, false),
            Launch::Local(id) => self.want(&id, true),
        }
        self.tabs_changed();
    }

    /// The theme for the first frame.
    pub fn theme(&self) -> Theme {
        make_theme(&*self.cx.shaper, self.dark)
    }

    /// Installs a script that steers the window.
    pub fn set_script(&mut self, script: Box<dyn Script>) {
        self.script = Some(script);
        self.measuring = true;
    }

    /// Replaces what opens a link (tests record instead of opening).
    pub fn set_opener(&mut self, opener: Box<dyn FnMut(&str) + Send>) {
        self.opener = opener;
    }

    /// Sets where captured frames go.
    pub fn set_sink(&mut self, sink: Sink) {
        self.sink = Some(sink);
    }

    /// Switches the palette, and nothing else, in the frame being built.
    pub fn set_dark(&mut self, ui: &mut Ui, dark: bool) {
        self.dark = dark;
        ui.set_palette(self.palettes.get(dark).clone());
    }

    /// Whether the dark palette is in use.
    pub fn dark(&self) -> bool {
        self.dark
    }

    /// The tabs.
    pub fn tabs(&self) -> &Tabs<FeedTab> {
        &self.tabs
    }

    /// The sidebar.
    pub fn sidebar(&mut self) -> &mut Sidebar {
        &mut self.sidebar
    }

    /// The active tab's feed.
    pub fn feed(&mut self) -> Option<&mut FeedTab> {
        self.tabs.active_tab_mut().map(|tab| &mut tab.data)
    }

    /// The mail of second launches.
    pub fn inbox(&self) -> &Arc<Inbox> {
        &self.inbox
    }

    /// The data plane's hub.
    pub fn hub(&self) -> &Hub {
        self.wiring.hub()
    }

    /// The synthetic source, in the showcase.
    pub fn firehose(&self) -> Option<&Arc<Firehose>> {
        self.showcase.as_ref()
    }

    /// Whether the sidebar shows.
    pub fn sidebar_open(&self) -> bool {
        self.sidebar_open
    }

    /// Whether the Settings page replaces the feed.
    pub fn settings_open(&self) -> bool {
        self.settings_open
    }

    /// Shows or hides the sidebar.
    pub fn set_sidebar_open(&mut self, open: bool) {
        if self.sidebar_open != open {
            self.toggle_sidebar();
        }
    }

    /// Shows or hides the Settings page.
    pub fn set_settings_open(&mut self, open: bool) {
        self.settings_open = open;
    }

    /// The sidebar's width.
    pub fn sidebar_width(&self) -> f32 {
        self.sidebar_width
    }

    /// Whether the window asked to quit (headless runs record it).
    pub fn quit_requested(&self) -> bool {
        self.quit_requested
    }

    /// A request to bring the window forward is waiting for the host.
    pub fn activation_pending(&self) -> bool {
        self.activate
    }

    /// The session of the active tab.
    pub fn active_key(&self) -> Option<&SessionKey> {
        self.tabs.active_tab().map(|tab| &tab.key)
    }

    /// The commands' outcomes as the window shows them.
    pub fn requests(&self) -> &Arc<Requests> {
        &self.requests
    }

    /// The text of the sidebar's counts, for tests.
    pub fn sidebar_counts(&self) -> &str {
        &self.texts.sidebar_counts
    }

    /// Ends the data plane of the showcase and starts another over
    /// `source`: the tabs are released and `open` are opened. The scripted
    /// run uses it to measure each load on its own.
    pub fn restart(
        &mut self,
        source: Arc<dyn Source>,
        firehose: Arc<Firehose>,
        open: &[SessionKey],
    ) {
        while !self.tabs.is_empty() {
            if let Some(tab) = self.tabs.close(0) {
                tab.data.release(self.wiring.hub());
            }
        }
        self.wiring = Wiring::new(source, self.cx.waker.clone(), self.config.clone());
        self.showcase = Some(firehose);
        self.sidebar = Sidebar::new(&self.cx, self.styles, (self.clock)());
        self.apply_seen();
        self.texts = Texts::default();
        self.requests = Arc::new(Requests::default());
        (self.requests_seen, self.requests_checked, self.dir_checked) = (0, 0, 0);
        self.header_for = None;
        self.settings_open = false;
        for key in open {
            self.open_tab(key);
        }
        if !open.is_empty() {
            self.tabs.activate(0);
        }
        self.tabs_changed();
    }

    // -- the frame ---------------------------------------------------------

    /// Brings every snapshot the window shows up to date.
    fn sync(&mut self, ui: &mut Ui) {
        let generation = self.wiring.directory().generation();
        // while the pointer is over the sidebar the order holds still: the
        // frame after it leaves takes the newest directory
        if generation != self.sidebar.seen() && !self.holds_order() {
            let next = self.wiring.directory().load();
            self.texts.update(&next);
            self.sidebar.apply(next, generation, self.wiring.hub());
        }
        let generation = self.wiring.requests().generation();
        if generation != self.requests_seen {
            self.requests = self.wiring.requests().load();
            self.requests_seen = generation;
            for tab in self.tabs.iter_mut() {
                tab.data
                    .composer
                    .observe(&self.requests, &tab.key, generation);
            }
        }
        let hub = self.wiring.hub();
        let shown = self.shown_tab();
        let mut opened = false;
        for (at, tab) in self.tabs.iter_mut().enumerate() {
            if shown == Some(at) {
                tab.data.sync(hub, ui);
                // the matches a worker found, and the folds opening a
                // match changed
                opened |= tab.data.frame_search(ui);
            } else {
                tab.data.glance(hub);
            }
        }
        if opened {
            self.remember_folds();
        }
        self.sync_watches();
        if let Some(tab) = self.tabs.active_tab() {
            let print = (tab.serial, tab.data.seen());
            if self.header_for != Some(print) {
                self.header_for = Some(print);
                self.header.update(&tab.key, tab.data.snapshot());
            }
        }
        self.see_active();
        self.keep_time(ui);
        self.remember(ui);
        self.remember_draft();
    }

    /// The width the tabs share.
    pub(crate) fn tab_area(&self, ui: &Ui) -> f32 {
        let side = if self.sidebar_open {
            self.sidebar_width + size::GRIP
        } else {
            0.0
        };
        // the sidebar button, the padding and the gaps
        (ui.input().size.w - side - 52.0).max(120.0)
    }

    /// The order of the sidebar's rows holds still: the pointer is over it
    /// or it has the keyboard. An empty sidebar has no order to hold.
    fn holds_order(&self) -> bool {
        self.sidebar_held && !self.sidebar.is_empty()
    }

    /// Marks the session on screen as seen, at most every two seconds: its
    /// row in the sidebar loses a new result. The mark is a few seconds
    /// ahead of the clock, so what the session does while the reader
    /// watches is not a new result when it ends.
    fn see_active(&mut self) {
        let Some(key) = self
            .shown_tab()
            .and_then(|at| self.tabs.get(at))
            .map(|t| t.key.clone())
        else {
            return;
        };
        let now = (self.clock)();
        if self
            .seen_at
            .as_ref()
            .is_some_and(|(seen, at)| *seen == key && now - at < SEEN_EVERY_MS)
        {
            return;
        }
        self.seen_at = Some((key.clone(), now));
        let at = now + SEEN_AHEAD_MS;
        let index = self.sidebar.seen_index().with(&key, at);
        self.sidebar.set_seen(index);
        if let (Some(persist), Some(time)) =
            (&self.persist, chrono::DateTime::from_timestamp_millis(at))
        {
            persist.see(&key, time.fixed_offset());
        }
    }

    /// Moves the sidebar's clock when it is due, and asks for the frame
    /// after it.
    fn keep_time(&mut self, ui: &mut Ui) {
        let now = ui.frame_time().now;
        match self.retime_at {
            Some(at) if now < at => {}
            _ => {
                self.sidebar.retime((self.clock)());
                self.retime_at = Some(now + RETIME_EVERY);
                ui.request_frame_at(now + RETIME_EVERY);
            }
        }
    }

    /// Hands the records what changed: the tabs, the active feed's
    /// anchor. Nothing here waits or allocates unless something changed.
    fn remember(&mut self, _ui: &Ui) {
        let Some(persist) = &self.persist else {
            return;
        };
        if self.tabs_dirty {
            persist.tabs(self.tabs.iter().map(|t| &t.key), self.tabs.active());
            self.tabs_dirty = false;
        }
        if let Some(tab) = self.tabs.active_tab().filter(|_| !self.settings_open) {
            let anchor = match tab.data.anchor() {
                Anchor::Tail => None,
                Anchor::Row { id, offset } => Some((id, offset)),
            };
            // `false` means the writer holds the model: the next frame
            // tries again, because nothing was recorded
            persist.anchor(&tab.key, anchor);
        }
    }

    /// What a click on a sidebar row does.
    pub(crate) fn click_row(&mut self, index: usize) {
        if let Some(key) = self.sidebar.key_at(index) {
            self.open_session(&key);
        }
    }

    /// Toggles the fold of the row at `index` of the active feed, when
    /// it can fold, and remembers it. Opening a collapsed group while
    /// Compact is on turns Compact off and leaves every other group
    /// collapsed.
    pub fn toggle_fold(&mut self, index: usize) -> Option<(u64, bool)> {
        self.again = true;
        let compact = self.compact.on();
        let tab = self.tabs.active_tab_mut()?;
        if compact && tab.data.is_closed_group(index) {
            let id = tab.data.row(index)?.id.0;
            self.release_compact(id);
            return Some((id, true));
        }
        let toggled = tab.data.toggle(index)?;
        if let Some(persist) = &self.persist {
            persist.folds(&tab.key, &tab.data.folds(), compact);
        }
        Some(toggled)
    }

    /// Whether activity groups start collapsed.
    pub fn compact(&self) -> bool {
        self.compact.on()
    }

    /// Turns Compact on or off for every conversation: the groups follow
    /// it, and the folds the reader chose in them are dropped.
    pub fn set_compact(&mut self, on: bool) {
        if self.compact.on() == on {
            return;
        }
        self.compact = if on { Compact::On } else { Compact::Off };
        for tab in self.tabs.iter_mut() {
            tab.data.set_compact(on);
        }
        self.remember_compact();
    }

    /// The reader opened the group `opened` of the active feed while
    /// Compact was on: Compact is off from now, and the groups that were
    /// collapsed stay so; those that come later start open.
    fn release_compact(&mut self, opened: u64) {
        self.compact = Compact::Released;
        let active = self.tabs.active();
        for (at, tab) in self.tabs.iter_mut().enumerate() {
            tab.data
                .release_compact((active == Some(at)).then_some(opened));
        }
        self.remember_compact();
    }

    /// Hands the records Compact and the folds that follow from it.
    fn remember_compact(&mut self) {
        self.again = true;
        let Some(persist) = &self.persist else {
            return;
        };
        persist.compact(self.compact);
        for tab in self.tabs.iter() {
            persist.folds(&tab.key, &tab.data.folds(), self.compact.on());
        }
    }

    /// Sends the decision of the approval that waits.
    pub(crate) fn decide(&mut self, approved: bool) {
        let Some(tab) = self.tabs.active_tab() else {
            return;
        };
        let Some(approval) = &tab.data.snapshot().approval else {
            return;
        };
        let command = Cmd::Decide {
            approval: approval.id.clone(),
            approved,
            reason: String::new(),
        };
        self.wiring.hub().request(&tab.key, command);
    }

    /// The id the active session has in the sidebar.
    pub(crate) fn active_row_id(&self) -> Option<u64> {
        self.tabs.active_tab().map(|tab| row_id(&tab.key))
    }

    /// Applies what the user did in the tab bar.
    pub(crate) fn apply_tab_actions(&mut self) {
        let actions = std::mem::take(&mut self.actions);
        for action in &actions {
            match *action {
                TabAction::Activate(at) => self.activate_tab(at),
                TabAction::Close(at) => self.close_tab(at),
                TabAction::ToggleSidebar => self.toggle_sidebar(),
            }
        }
        self.actions = actions;
        self.actions.clear();
    }

    /// Does what needs the host and could not be done where it was
    /// asked: `App::build` and `App::wake` have no host in reach, so a
    /// second launch only raises `activate`, and the next call that has
    /// one (an event, a command) brings the window forward.
    fn reach_host(&mut self, cx: &mut EventCx) {
        if std::mem::take(&mut self.activate) {
            cx.host().activate();
        }
    }

    fn directory_wants_frame(&mut self) -> bool {
        let generation = self.wiring.directory().generation();
        if generation == self.sidebar.seen() || generation == self.dir_checked || self.holds_order()
        {
            return false;
        }
        self.dir_checked = generation;
        if self.sidebar_open {
            return true;
        }
        // hidden: only what the status bar shows can matter
        let next = self.wiring.directory().load();
        let changed = !same_status(self.sidebar.snapshot(), &next);
        self.wiring.hub().retire(next);
        changed
    }

    fn requests_want_frame(&mut self) -> bool {
        let generation = self.wiring.requests().generation();
        if generation == self.requests_seen || generation == self.requests_checked {
            return false;
        }
        self.requests_checked = generation;
        let Some(tab) = self.tabs.active_tab().filter(|_| !self.settings_open) else {
            return false;
        };
        let next = self.wiring.requests().load();
        // a send waits for the word that it was accepted, which changes
        // nothing a comparison sees
        tab.data.composer.awaits() || next.session(&tab.key) != self.requests.session(&tab.key)
    }
}

impl App for Desk {
    fn build(&mut self, ui: &mut Ui) {
        let sample = self.measuring.then(|| self.meter.sample(ui)).flatten();
        if let Some(mut script) = self.script.take() {
            script.frame(self, ui, sample.as_ref());
            self.script = Some(script);
        }
        if let Some(dark) = self.switch_to.take() {
            self.set_dark(ui, dark);
        }
        self.handle_mail(ui);
        self.sync(ui);
        self.declare(ui);
        // what the reader typed in this frame is recorded in this frame:
        // no later frame is promised
        self.remember_draft();
        // clicks and keys of this frame's widgets are applied after the
        // tree is built, so the declaration did not change under them
        self.apply_tab_actions();
        if std::mem::take(&mut self.again) {
            ui.request_frame();
        }
    }

    fn paint(&mut self, cx: &mut PaintCx) {
        self.paint_surfaces(cx);
    }

    fn wake(&mut self) -> bool {
        self.wiring.take_wake();
        if self.inbox.waiting() {
            return true;
        }
        let mut frame = self.directory_wants_frame();
        frame |= self.requests_want_frame();
        let shown = self.shown_tab();
        for (at, tab) in self.tabs.iter().enumerate() {
            frame |= if shown == Some(at) {
                tab.data.stale() || tab.data.search_ready()
            } else {
                tab.data.watched() && tab.data.glance_stale()
            };
        }
        // results from the pool for rows in view: the layout the view
        // asked for says whether this window shows them
        frame || self.surfaces_need_frame()
    }

    fn start(&mut self, cx: &mut EventCx) {
        cx.host().set_menus(&self.keys.menus());
    }

    fn event(&mut self, cx: &mut EventCx, _target: Option<Id>, event: &Event) {
        self.reach_host(cx);
        match event {
            Event::Appearance(appearance) => {
                let dark = *appearance == ev_host::Appearance::Dark;
                if self.forced.is_none() && dark != self.dark {
                    // the next build swaps the palette and nothing else
                    self.switch_to = Some(dark);
                }
            }
            Event::Key(key) => {
                if key.state == ev_host::KeyState::Down
                    && key.modifiers.contains(ev_host::Modifiers::META)
                    && matches!(key.key, ev_host::Key::Char { base: 'l', .. })
                    && !self.settings_open
                {
                    // Cmd-L: the message box
                    self.focus_composer();
                    cx.request_frame();
                } else if key.state == ev_host::KeyState::Down
                    && key.modifiers.contains(ev_host::Modifiers::META)
                    && matches!(key.key, ev_host::Key::Char { base: 'f', .. })
                    && !self.settings_open
                {
                    // Cmd-F: search this chat
                    self.start_search();
                    cx.request_frame();
                } else if let Some(action) = self.keys.action(key) {
                    self.run(action);
                    if self.quit_requested {
                        cx.host().quit();
                    }
                } else if key.state == ev_host::KeyState::Down
                    && key.key == ev_host::Key::Escape
                    && self.settings_open
                {
                    self.settings_open = false;
                }
            }
            Event::CloseRequested => self.shutdown(),
            _ => {}
        }
    }

    fn command(&mut self, cx: &mut EventCx, command: Command) {
        match command {
            Command::Menu(id) => {
                if let Some(action) = Action::from_menu(id) {
                    self.run(action);
                    if self.quit_requested {
                        cx.host().quit();
                    }
                }
            }
            // a system quit (Cmd-Q from the application menu, the Dock, a
            // logout): the records are written first, then the host is
            // told yes, which ends the process from inside AppKit
            Command::QuitRequested => {
                self.quit();
                cx.host().quit();
            }
            Command::Reopen => cx.host().activate(),
            Command::OpenUrls(_) | Command::Timer(_) => {}
        }
        self.reach_host(cx);
    }

    fn captured(&mut self, tag: u64, capture: &Capture) {
        if let Some(sink) = &mut self.sink {
            sink(tag, capture);
        }
    }
}
