//! What the user's actions do to the window's state: opening, closing and
//! activating tabs, the keys and menu items, the records, and the second
//! launches' requests. `app` holds the state and the frame.

use std::sync::Arc;
use std::time::Duration;

use ev_host::Time;
use ev_live::{DirectorySnap, SessionKey};
use ev_ui::Ui;

use crate::app::Desk;
use crate::feed::{FeedTab, Restore};
use crate::instance::Request;
use crate::keys::Action;
use crate::views::{Body, Entry, strip};
use crate::wiring::Mail;

/// How long a second launch's id is waited for, listed or not.
const PENDING_FOR: Duration = Duration::from_secs(120);
/// The least time between two searches of the directory for such an id.
const SCAN_EVERY: Duration = Duration::from_secs(1);

/// A session a second launch named that no machine lists yet.
pub(crate) struct Pending {
    pub(crate) id: String,
    pub(crate) exact: bool,
    /// The only machine that may list it: a link names one, a second
    /// launch does not.
    pub(crate) machine: Option<String>,
    pub(crate) until: Time,
}

/// One session to find: its id (whole when `exact`, else a prefix) and
/// the machine it must be on, when one is named.
pub(crate) type Want = (String, bool, Option<String>);

/// Whether `key` is the session `want` names: a machine's own entries
/// only when one is named (another machine's session with the same prefix
/// is not the one a link names), and the id whole or as a prefix.
fn names((id, exact, machine): &Want, key: &SessionKey) -> bool {
    if machine.as_deref().is_some_and(|m| *key.machine != *m) {
        return false;
    }
    if *exact {
        *key.id == **id
    } else {
        key.id.starts_with(id.as_str())
    }
}

/// The sessions the directory lists for the ids: the first match of each.
pub(crate) fn find(snap: &DirectorySnap, wants: &[Want]) -> Vec<SessionKey> {
    let mut found: Vec<Option<SessionKey>> = vec![None; wants.len()];
    for summary in &snap.rows {
        for (want, slot) in wants.iter().zip(&mut found) {
            if names(want, &summary.key) && slot.is_none() {
                *slot = Some(summary.key.clone());
            }
        }
        if found.iter().all(Option::is_some) {
            break;
        }
    }
    found.into_iter().flatten().collect()
}

/// What the window says when a live terminal stops a conversation from
/// closing.
pub const CLOSE_BLOCKED: &str = "A terminal of this conversation is still running: close it first";
/// What the window says when unsaved file edits stop a quit; the old
/// viewer's words.
pub const QUIT_BLOCKED: &str = "Save or explicitly discard all file drafts before quitting";

impl Desk {
    // -- tabs -----------------------------------------------------------

    /// Makes the session's tab and activates it; does not do the
    /// bookkeeping of a change (`tabs_changed`).
    pub(crate) fn open_tab(&mut self, key: &SessionKey) {
        self.ever_opened = true;
        let restore: Restore = self.restored.session(key);
        let (cx, styles, hub) = (&self.cx, self.styles, self.wiring.hub());
        let (compact, pictures) = (self.compact.on(), &self.pictures);
        // one rule for "this conversation may not be evicted": local work
        // or a live shell
        let views = &self.views;
        let opened = self.tabs.open_keeping(
            key,
            |_| FeedTab::open(hub, cx, styles, pictures, key, &restore, compact),
            |tab| tab.data.composer.has_local_work() || views.live_terminal_of(&tab.key).is_some(),
        );
        if let Some(mut evicted) = opened.evicted {
            self.drop_chips(&mut evicted.data);
            evicted.data.release(self.wiring.hub());
        }
    }

    /// Opens the session in a tab, or shows its tab.
    pub fn open_session(&mut self, key: &SessionKey) {
        self.reveal(key);
        self.open_tab(key);
        self.settings_open = false;
        self.start = None;
        self.tabs_changed();
    }

    /// Makes the sidebar list the session being opened: it clears only the
    /// filters that exclude it (the machine, the project, the search, each
    /// judged alone, as the old viewer's `reveal` does) and opens the
    /// branches that hide it. A closed session is archived, not listed,
    /// whatever the filters say.
    fn reveal(&mut self, key: &SessionKey) {
        let snap = Arc::clone(self.sidebar.snapshot());
        let Some(found) = snap.find(key).filter(|f| f.shown.is_none()) else {
            return;
        };
        let why = &found.hiding;
        if why.machine {
            self.filters.machine = None;
        }
        if why.project {
            self.filters.project = None;
        }
        if why.query {
            self.filters.field.clear();
        }
        if !why.closed {
            for parent in &why.ancestors {
                self.wiring.hub().fold_children(parent, false);
                self.wiring.hub().expand_children(parent, true);
            }
        }
        self.filter_dirty = true;
        self.again = true;
    }

    /// The projects the window knows, as `(id, name)`: the project menu
    /// lists them after "Unassigned", and the search matches a session
    /// by its project's name. The frame calls it when the hub publishes a
    /// new catalog (`sync_projects`).
    pub fn set_projects(&mut self, projects: Vec<(String, String)>) {
        let mut names: Vec<(Arc<str>, Arc<str>)> = projects
            .iter()
            .filter(|(id, _)| !id.is_empty())
            .map(|(id, name)| (Arc::from(id.as_str()), Arc::from(name.as_str())))
            .collect();
        names.sort();
        self.filters.names = names.into();
        self.side_projects = std::iter::once((String::new(), crate::sidebar::PROJECT.to_owned()))
            .chain(projects)
            .collect();
        self.filter_dirty = true;
        self.again = true;
    }

    /// The project menu's choices: `(id, name)`, "Unassigned" first.
    pub fn project_choices(&self) -> &[(String, String)] {
        &self.side_projects
    }

    /// The name of the project of `key` as the breadcrumb shows it: its
    /// own association, or the nearest ancestor's (a subagent files under
    /// its parent's), "Project unavailable" for a project the catalog does
    /// not list, "Unassigned" for none.
    fn project_of(&self, key: &SessionKey) -> String {
        let snap = self.sidebar.snapshot();
        let mut at = snap.session(key);
        // a cycle is cut by the directory; the depth bounds the walk
        for _ in 0..=u32::from(at.map_or(0, |s| s.depth)) {
            let Some(summary) = at else { break };
            if let Some(id) = &summary.project {
                let found = self
                    .filters
                    .names
                    .binary_search_by(|(k, _)| (**k).cmp(&**id))
                    .ok();
                return found.map_or_else(
                    || "Project unavailable".to_owned(),
                    |n| self.filters.names[n].1.to_string(),
                );
            }
            at = summary.parent.as_ref().and_then(|p| snap.session(p));
        }
        crate::sidebar::PROJECT.to_owned()
    }

    /// The project the breadcrumb names.
    pub fn crumb_project(&self) -> &str {
        &self.crumb_project
    }

    /// Rebuilds the breadcrumb's project when the shown session, the
    /// directory or the catalog changed.
    pub(crate) fn sync_crumb(&mut self) {
        let Some(tab) = self.tabs.active_tab() else {
            return;
        };
        let print = (tab.serial, self.dir_taken, self.projects_taken);
        if self.crumb_for == Some(print) {
            return;
        }
        let name = self.project_of(&tab.key);
        self.crumb_for = Some(print);
        self.crumb_project = name;
    }

    /// Gives the menus and the search the project catalog when the data
    /// plane published a new one.
    pub(crate) fn sync_projects(&mut self) {
        let slot = self.wiring.hub().projects();
        let generation = slot.generation();
        if generation == self.projects_taken {
            return;
        }
        self.projects_taken = generation;
        let projects = slot.load();
        let list = projects
            .list()
            .iter()
            .map(|p| (p.id.to_string(), p.name.to_string()))
            .collect();
        self.set_projects(list);
    }

    /// The place of the strip on screen: the view shown, else the active
    /// conversation.
    fn strip_current(&self) -> Option<Entry> {
        match self.views.shown {
            Some(serial) => Some(Entry::View(serial)),
            None => self.tabs.active().map(Entry::Tab),
        }
    }

    /// Shows a place of the strip.
    pub(crate) fn show_entry(&mut self, entry: Entry) {
        match entry {
            Entry::Tab(at) => {
                self.tabs.activate(at);
                self.activate_current();
            }
            Entry::View(serial) => match self.views.get(serial).map(|view| &view.body) {
                Some(Body::File(_)) => self.show_file(serial),
                Some(Body::Terminal(_)) => self.show_terminal(serial),
                None => {}
            },
        }
    }

    /// Next Tab and Previous Tab: the strip, views included, wrapping.
    fn step_strip(&mut self, forward: bool) {
        let count = strip(&self.tabs, &self.views).count();
        let at = self
            .strip_current()
            .and_then(|now| strip(&self.tabs, &self.views).position(|e| e == now));
        let (Some(at), true) = (at, count > 1) else {
            return;
        };
        let to = if forward { at + 1 } else { at + count - 1 } % count;
        let entry = strip(&self.tabs, &self.views).nth(to);
        if let Some(entry) = entry {
            self.show_entry(entry);
        }
    }

    /// Cmd-`n` (from 1): the nth place of the strip for 1 to 8, the last
    /// for 9.
    fn go_strip(&mut self, n: usize) {
        let entry = match n {
            0 => None,
            9.. => strip(&self.tabs, &self.views).last(),
            _ => strip(&self.tabs, &self.views).nth(n - 1),
        };
        if let Some(entry) = entry {
            self.show_entry(entry);
        }
    }

    /// Shows the tab at `index`.
    pub fn activate_tab(&mut self, index: usize) {
        self.tabs.activate(index);
        self.settings_open = false;
        self.start = None;
        self.tabs_changed();
    }

    /// Closes the tab at `index`; the follow stays warm in the hub for a
    /// reopen.
    pub fn close_tab(&mut self, index: usize) {
        // a draft editor with unsaved text goes with its tab: refuse, and
        // show it, as a quit does
        if self.tabs.get(index).is_some_and(|tab| {
            tab.data
                .composer
                .draft
                .as_ref()
                .is_some_and(crate::draft_editor::Draft::blocks)
        }) {
            self.show_blocking_draft(index);
            self.notify(crate::draft_editor::CLOSE_BLOCKED.to_owned());
            return;
        }
        let Some(key) = self.tabs.get(index).map(|tab| tab.key.clone()) else {
            return;
        };
        // a live shell is the reader's: it stays, shown, until closed by
        // its own tab; the ones that ended close with the conversation
        if let Some(serial) = self.views.live_terminal_of(&key) {
            self.show_terminal(serial);
            self.notify(CLOSE_BLOCKED.to_owned());
            return;
        }
        for serial in self.views.terms_of(&key) {
            let _ = self.views.close_term(serial);
        }
        self.terminals_changed();
        if let Some(mut tab) = self.tabs.close(index) {
            // what the box held goes to the records and stays for a reopen
            // in this run, which would read the launch's copy otherwise
            if let Some(persist) = &self.persist {
                if let Some(text) = tab.data.composer.changed_draft() {
                    persist.draft(&tab.key, text);
                }
                if let Some(chips) = tab.data.composer.changed_chips() {
                    persist.chips(&tab.key, chips);
                }
            }
            self.restored.leave(
                &tab.key,
                tab.data.composer.field.text(),
                tab.data.composer.attach.saved(),
            );
            self.drop_chips(&mut tab.data);
            tab.data.release(self.wiring.hub());
            self.tabs_changed();
        }
    }

    /// What follows any change of the tabs: watch the slots on screen,
    /// remember the tabs, show the new header.
    pub(crate) fn tabs_changed(&mut self) {
        self.again = true;
        // a session tab is on screen from here on, unless the caller shows a file
        // or a terminal
        self.views.shown = None;
        // a conversation that becomes the shown page has the keyboard: the
        // box takes it in the first frame that shows it, and a file tab
        // shown right after leaves the request waiting for the way back
        // unless its draft editor is open: the editor takes the keyboard
        // back if it had it, and the box keeps it if the reader moved it
        if let Some(tab) = self.tabs.active_tab_mut()
            && tab.data.composer.draft.is_none()
        {
            tab.data.composer.focus();
        }
        let active = self.tabs.active_tab().map(|t| t.key.clone());
        self.history.visit(active.as_ref());
        if let Some(key) = active {
            self.used.retain(|used| *used != key);
            self.used.push(key);
        }
        self.sync_watches();
        self.header_for = None;
        self.tabs_dirty = true;
    }

    /// Watches the active tab's slot, and the slot of a background tab
    /// until its title is known: those are the slots whose snapshots show.
    pub(crate) fn sync_watches(&mut self) {
        let shown = self.shown_tab();
        for (at, tab) in self.tabs.iter_mut().enumerate() {
            tab.data
                .set_watched(shown == Some(at) || tab.data.untitled());
        }
        self.views.sync_term_watches();
    }

    /// The tab whose feed is on screen: the active one, unless the
    /// Settings page covers it.
    pub(crate) fn shown_tab(&self) -> Option<usize> {
        // a terminal on screen covers the session under it: that feed is
        // not watched, synced or woken for until it shows again
        self.tabs
            .active()
            .filter(|_| !self.settings_open && !self.views.term_shown())
    }

    /// Runs what a key or a menu item asks for.
    pub fn run(&mut self, action: Action) {
        match action {
            Action::Quit => self.quit(),
            Action::ToggleSidebar => self.toggle_sidebar(),
            Action::CloseTab => {
                if let Some(serial) = self.views.shown_file().map(|t| t.serial) {
                    self.close_file(serial);
                } else if let Some(serial) = self.views.shown_term().map(|t| t.serial) {
                    self.close_terminal(serial);
                } else if !self.covered() && self.close_draft() {
                    // Cmd-W closes the draft editor first, as the old viewer's did
                } else if let Some(at) = self.tabs.active() {
                    self.close_tab(at);
                }
            }
            Action::ReopenTab => {
                if let Some(key) = self.tabs.reopen() {
                    self.open_session(&key);
                }
            }
            Action::NextTab => self.step_strip(true),
            Action::PreviousTab => self.step_strip(false),
            Action::GoTab(n) => self.go_strip(usize::from(n)),
            Action::Settings => self.settings_open = true,
            Action::NewSession => self.open_home(),
            Action::NewDirectory => self.open_directory_page(),
            Action::ToggleInspector => self.toggle_inspector(),
            Action::Back => self.go_back(),
            Action::Forward => self.go_forward(),
            Action::Minimize => self.minimize = true,
            Action::NextNeeding => self.open_next_needing(),
            Action::ToggleFiles => self.toggle_files(),
            // the file tabs have no Markdown preview yet
            Action::ToggleFilePreview => self.unbuilt("app.file_preview"),
            Action::FocusComposer => {
                if self.conversation_shown() {
                    self.focus_composer();
                }
            }
            Action::Search => self.start_search(),
            Action::OpenTerminal => self.open_terminal(),
            Action::NewTerminal => self.new_terminal(),
            Action::EditDraft => self.open_draft(),
            Action::Palette => self.toggle_palette(crate::palette::Scope::All),
            Action::Files => self.toggle_palette(crate::palette::Scope::Files),
            Action::Unbuilt(id) => self.unbuilt(id),
        }
    }

    /// Says that the catalog command `id` is not built, in the status bar.
    fn unbuilt(&mut self, id: &'static str) {
        let name = crate::shortcuts::catalog::find(id).map_or(id, |entry| entry.name);
        self.notify(format!("{name} is not built yet"));
    }

    /// Toggle Files: the right panel opens on Files, docked when it fits
    /// and over the session when it does not; with Files showing, it
    /// hides.
    fn toggle_files(&mut self) {
        use crate::chrome::inspector::{Mode, Tab};
        self.again = true;
        if self.panel_mode() != Mode::Collapsed && self.inspector_tab == Tab::Files {
            self.toggle_inspector();
            return;
        }
        self.inspector_tab = Tab::Files;
        if self.panel_mode() == Mode::Collapsed {
            self.toggle_inspector();
        }
    }

    /// Shows Files in the right panel (`/files`): docked when it fits and
    /// over the session when it does not; unlike Toggle Files it never
    /// hides it.
    pub(crate) fn open_files_panel(&mut self) {
        use crate::chrome::inspector::{Mode, Tab};
        self.again = true;
        self.inspector_tab = Tab::Files;
        if self.panel_mode() == Mode::Collapsed {
            self.toggle_inspector();
        }
    }

    /// Next Session Needing You: the session after the open one among
    /// those that need the reader (an approval, a question, a result not
    /// seen), most pressing first and then most recent, wrapping around.
    /// With none it says so.
    fn open_next_needing(&mut self) {
        use crate::sidebar::Mark;
        let mut waiting: Vec<(u8, i64, SessionKey)> = Vec::new();
        for at in 0..self.sidebar.len() {
            let Some(row) = self.sidebar.row(at) else {
                continue;
            };
            let mark = row.mark();
            if row.more.is_none()
                && matches!(mark, Mark::Approval | Mark::Question | Mark::NewResult)
            {
                let rank = match mark {
                    Mark::Approval => 0,
                    Mark::Question => 1,
                    _ => 2,
                };
                waiting.push((rank, row.summary.updated_ms, row.summary.key.clone()));
            }
        }
        waiting.sort_by_key(|(rank, updated, _)| (*rank, std::cmp::Reverse(*updated)));
        let current = self.tabs.active_tab().map(|t| t.key.clone());
        let at = current
            .as_ref()
            .and_then(|key| waiting.iter().position(|(_, _, k)| k == key));
        let pick = match at {
            Some(i) => waiting.get(i + 1).or_else(|| waiting.first()),
            None => waiting.first(),
        };
        match pick.map(|(_, _, key)| key.clone()) {
            Some(key) => self.open_session(&key),
            None => self.notify("Nothing needs you".to_owned()),
        }
    }

    pub(crate) fn activate_current(&mut self) {
        self.settings_open = false;
        self.start = None;
        self.tabs_changed();
    }

    /// Back: the tab visited before this one.
    pub(crate) fn go_back(&mut self) {
        if let Some(key) = self.history.back() {
            self.open_session(&key);
        }
    }

    /// Forward: the tab Back came from.
    pub(crate) fn go_forward(&mut self) {
        if let Some(key) = self.history.forward() {
            self.open_session(&key);
        }
    }

    /// Shows or hides the sidebar.
    pub fn toggle_sidebar(&mut self) {
        self.again = true;
        self.sidebar_open = !self.sidebar_open;
        self.remember_layout();
    }

    /// Shows or hides the right panel, keeping its width.
    pub fn toggle_inspector(&mut self) {
        use crate::chrome::inspector::Mode;
        self.again = true;
        match self.panel_mode() {
            // too narrow to dock: look at it over the session, or put it away
            Mode::Overlay => self.inspector_overlay = false,
            Mode::Collapsed if !self.panel_fits() => self.inspector_overlay = true,
            Mode::Docked | Mode::Collapsed => {
                self.inspector_open = !self.inspector_open;
                self.remember_layout();
            }
        }
    }

    /// Where the right panel sits now.
    pub fn panel_mode(&self) -> crate::chrome::inspector::Mode {
        crate::chrome::inspector::mode(
            self.panel_fits(),
            self.inspector_open,
            self.inspector_overlay,
        )
    }

    /// Whether the panel could dock at its width and leave the session its
    /// minimum.
    pub(crate) fn panel_fits(&self) -> bool {
        let sidebar = if self.sidebar_open {
            self.sidebar_width
        } else {
            0.0
        };
        crate::chrome::inspector::fits(self.window_w, sidebar, self.inspector_width)
    }

    /// The width the session column has now.
    pub(crate) fn main_width(&self) -> f32 {
        let sidebar = if self.sidebar_open {
            self.sidebar_width
        } else {
            0.0
        };
        let panel = if self.panel_mode() == crate::chrome::inspector::Mode::Docked {
            self.inspector_width
        } else {
            0.0
        };
        (self.window_w - sidebar - panel).max(0.0)
    }

    /// One step of a drag of the right panel's edge, which is `width` wide
    /// now where the pointer is: past the fold point the panel hides and
    /// keeps the width the drag started with, and dragging back out shows
    /// it again, within what the page leaves it (old `Panes::drag_to`).
    pub fn drag_inspector_to(&mut self, width: f32, room: f32, from: f32) {
        let (low, high) = crate::record::layout::INSPECTOR_RANGE;
        self.again = true;
        if width < crate::record::layout::INSPECTOR_FOLD {
            self.inspector_open = false;
            self.inspector_width = from;
            return;
        }
        self.inspector_open = true;
        let widest = high.min(room - crate::record::layout::TRANSCRIPT).max(low);
        self.inspector_width = width.clamp(low, widest);
    }

    /// One step of a drag of the sidebar's edge, which is `width` wide now
    /// where the pointer is: under 150 points it hides and keeps the width
    /// the drag started with, and dragging back out shows it again (old
    /// `Panes::drag_sidebar_to`).
    pub fn drag_sidebar_to(&mut self, width: f32, from: f32) {
        let (low, high) = crate::record::layout::SIDEBAR_RANGE;
        self.again = true;
        if width < crate::record::layout::INSPECTOR_FOLD {
            self.sidebar_open = false;
            self.sidebar_width = from.clamp(low, high);
            return;
        }
        self.sidebar_open = true;
        self.sidebar_width = width.clamp(low, high);
    }

    /// Sets the sidebar's width, within the product's limits.
    pub fn set_sidebar_width(&mut self, width: f32) {
        let (lo, hi) = crate::record::layout::SIDEBAR_RANGE;
        self.sidebar_width = width.clamp(lo, hi);
    }

    pub(crate) fn remember_layout(&self) {
        if let Some(persist) = &self.persist {
            persist.layout(self.sidebar_width, self.sidebar_open);
            persist.inspector(self.inspector_width, self.inspector_open);
        }
    }

    pub(crate) fn quit(&mut self) {
        // as the old viewer: unsaved file edits refuse the quit, and the
        // reader saves or discards them first (nothing keeps a copy)
        if self.quit_blocked() {
            return;
        }
        self.shutdown();
        self.quit_requested = true;
    }

    /// Whether unsaved file edits stop the window from ending: it shows
    /// the first such file and says why. A quit and the window's close
    /// button ask the same question.
    pub(crate) fn quit_blocked(&mut self) -> bool {
        if let Some(serial) = self.views.first_blocking_file() {
            self.show_file(serial);
            self.notify(QUIT_BLOCKED.to_owned());
            return true;
        }
        // the same rule for a draft editor: it holds the reader's text
        // until it is saved back to the box or discarded
        if let Some(at) = self.first_blocking_draft() {
            self.show_blocking_draft(at);
            self.notify(QUIT_BLOCKED.to_owned());
            return true;
        }
        // unsaved Settings edits too: the page shows with its question,
        // as the old viewer's settings window did
        if self.settings.blocks_close() {
            self.settings_open = true;
            self.settings.general.confirming = true;
            self.again = true;
            return true;
        }
        false
    }

    /// Writes the records and releases the instance: before the process
    /// ends.
    pub fn shutdown(&mut self) {
        // the cursor lines of the open files, as they are now
        if let Some(persist) = &self.persist {
            persist.files(&self.open_files());
        }
        self.remember_draft();
        self.remember_layout();
        if let Some(persist) = self.persist.take()
            && let Err(error) = persist.flush()
        {
            eprintln!("ev-view: {error}");
        }
        // the socket and the lock go with the owner
        self.owner = None;
    }

    // -- second launches -------------------------------------------------

    /// Whether the window waits for a machine to list a session `id`
    /// names.
    pub fn wants(&self, id: &str) -> bool {
        self.pending.iter().any(|p| p.id == id)
    }

    /// Waits for a machine to list the session `id` names.
    pub(crate) fn want(&mut self, id: &str, exact: bool) {
        self.want_on(None, id, exact);
    }

    /// [`Desk::want`] on one machine only, when `machine` is given.
    pub(crate) fn want_on(&mut self, machine: Option<&str>, id: &str, exact: bool) {
        if id.is_empty() {
            return;
        }
        self.pending.push(Pending {
            id: id.to_owned(),
            exact,
            machine: machine.map(str::to_owned),
            until: Time::default(),
        });
        // armed at the next frame, which knows the time
        self.scan_gen = u64::MAX;
    }

    pub(crate) fn handle_mail(&mut self, ui: &mut Ui) {
        while let Some(mail) = self.inbox.pop() {
            match mail {
                Mail::Request(Request::Activate) => self.bring_forward(),
                Mail::Request(Request::Settings) => {
                    self.settings_open = true;
                    self.bring_forward();
                }
                Mail::Request(Request::Open { session }) => {
                    self.want(&session, false);
                    self.bring_forward();
                }
                Mail::Request(Request::OpenLocal { session }) => {
                    self.want(&session, true);
                    self.bring_forward();
                }
                Mail::Created(id, answer) => self.created(&id, answer),
                Mail::Models(machine, models) => {
                    for tab in self.tabs.iter_mut() {
                        if *tab.key.machine == *machine {
                            tab.data.composer.models = Some(Arc::clone(&models));
                        }
                    }
                    self.again = true;
                }
                Mail::Copy(Ok(text)) => ui.clipboard_set(&text),
                Mail::Copy(Err(why)) => self.notify(format!("Could not copy: {why}")),
                Mail::Journal(answer) => self.journal_answer(answer),
                Mail::Remembered(key, answer) => self.remembered(&key, answer),
                Mail::Refreshed(key, answer) => self.refreshed(&key, answer),
                Mail::Plan(key, generation, draft) => self.plan_answer(&key, generation, draft),
                Mail::Listing(key, path, answer) => {
                    self.listing(&key, &path, answer);
                    self.files_consumed.0 += 1;
                    self.palette_sync_files();
                }
                Mail::Status(key, path, answer) => {
                    self.git_status(&key, &path, &answer);
                    self.files_consumed.1 += 1;
                }
                Mail::Prompt(key, turn, answer) => {
                    if let Some(page) = &mut self.prompt
                        && page.session == key
                        && page.turn == turn
                    {
                        match &answer {
                            Ok(prompt) => page.set(Ok(prompt)),
                            Err(why) => page.set(Err(why)),
                        }
                    }
                    self.again = true;
                }
                Mail::Noticed(ask, answer) => self.noticed(&ask, &answer),
                Mail::Document(serial, ticket, answer) => {
                    self.document_answer(serial, ticket, answer);
                }
                Mail::Attach(asked, step) => self.attached(&asked, step),
                Mail::Draft(serial, ticket, answer) => {
                    self.draft_answer(serial, ticket, answer);
                }
                Mail::Settings(answer) => self.settings_answer(answer, ui),
                Mail::Found(keys) => {
                    self.scanning = false;
                    // what was found is no longer waited for: a wait that
                    // outlived its session would open it again at every
                    // change of the directory until it expired
                    self.pending.retain(|p| {
                        let want = (p.id.clone(), p.exact, p.machine.clone());
                        !keys.iter().any(|key| names(&want, key))
                    });
                    for key in keys {
                        self.open_session(&key);
                    }
                }
            }
        }
        self.arm_pending(ui);
    }

    /// Stamps new waits with their deadline, drops the expired, and starts
    /// a search of the directory when one is due and the directory has
    /// moved since the last.
    pub(crate) fn arm_pending(&mut self, ui: &mut Ui) {
        if self.pending.is_empty() {
            return;
        }
        let now = ui.frame_time().now;
        for p in &mut self.pending {
            if p.until == Time::default() {
                p.until = now + PENDING_FOR;
            }
        }
        self.pending.retain(|p| p.until > now);
        if self.pending.is_empty() || self.scanning {
            return;
        }
        let generation = self.wiring.directory().generation();
        if generation == self.scan_gen {
            // nothing new to look in: look again when the directory moves
            return;
        }
        if now < self.scan_after {
            ui.request_frame_at(self.scan_after);
            return;
        }
        self.scan_gen = generation;
        self.scan_after = now + SCAN_EVERY;
        self.scanning = true;
        let wants: Vec<Want> = self
            .pending
            .iter()
            .map(|p| (p.id.clone(), p.exact, p.machine.clone()))
            .collect();
        let (slot, inbox, waker) = (
            self.wiring.directory().clone(),
            Arc::clone(&self.inbox),
            self.cx.waker.clone(),
        );
        // the search reads every session, which the UI thread never does
        let spawned = std::thread::Builder::new()
            .name("find-session".into())
            .spawn(move || {
                let found = find(&slot.load(), &wants);
                inbox.push(Mail::Found(found), &waker);
            });
        if spawned.is_err() {
            self.scanning = false;
        }
    }

    /// Asks the active session's machine for the models and efforts its
    /// pickers list, when a picker is open and the composer has none: the hub keeps an answer
    /// for a while, so this asks the server once for all tabs. A failed
    /// ask is tried again after a while.
    pub(crate) fn fetch_models(&mut self, ui: &Ui) {
        const RETRY: Duration = Duration::from_secs(30);
        let now = ui.frame_time().now;
        let Some(tab) = self.tabs.active_tab_mut() else {
            return;
        };
        let composer = &mut tab.data.composer;
        let due = composer.models_asked.is_none_or(|at| now.since(at) > RETRY);
        // asked when the reader opens a picker, not for every composer
        // that is shown: an idle window has no use for the lists
        // a picker is open, or `/model` and `/effort` list the values
        let wanted = composer.open.is_some() || composer.slash_items().is_some();
        if composer.models.is_some() || !wanted || !due {
            return;
        }
        composer.models_asked = Some(now);
        let machine = tab.key.machine.to_string();
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let name = machine.clone();
        self.wiring.hub().models(&machine, move |answer| {
            if let Ok(models) = answer {
                inbox.push(Mail::Models(name, models), &waker);
            }
        });
    }

    /// Asks to bring the window to the front. `Host::activate` needs a
    /// host, which `App::build` does not have, so the call is made by the
    /// next event or command (`Desk::reach_host`).
    pub(crate) fn bring_forward(&mut self) {
        self.activate = true;
    }
}
