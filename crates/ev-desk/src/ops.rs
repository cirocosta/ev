//! What the user's actions do to the window's state: opening, closing and
//! activating tabs, the keys and menu items, the records, and the second
//! launches' requests. `app` holds the state and the frame.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_host::Time;
use ev_live::{DirectorySnap, SessionKey};
use ev_ui::Ui;

use crate::app::Desk;
use crate::feed::FeedTab;
use crate::instance::Request;
use crate::keys::Action;
use crate::pane_ops::Origin;
use crate::record::{Records, draft_payload, workbench::Draft};
use crate::wiring::Mail;

/// How long a second launch's id is waited for, listed or not.
const PENDING_FOR: Duration = Duration::from_secs(120);
/// The least time between two searches of the directory for such an id.
const SCAN_EVERY: Duration = Duration::from_secs(1);

/// A session a launch or a captured child link waits for.
pub(crate) struct Pending {
    pub(crate) ticket: u64,
    pub(crate) origin: Option<Origin>,
    pub(crate) id: String,
    pub(crate) exact: bool,
    /// The only machine that may list it: a link names one, a second
    /// launch does not.
    pub(crate) machine: Option<String>,
    pub(crate) until: Time,
}

// Count submitted reads until their replies are consumed, even after close.
const DRAFT_READ_LIMIT: usize = 2;

pub(crate) struct DraftRead {
    key: SessionKey,
    draft: Draft,
    revision: (u64, u64),
    route: Option<ev_live::DirectoryRoute>,
    // Taken on admission. Deferred work is dropped when its tab closes.
    deferred: Option<Records>,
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
pub(crate) fn find(snap: &DirectorySnap, wants: &[Want]) -> Vec<Option<SessionKey>> {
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
    found
}

/// What the window says when a live terminal stops a conversation from
/// closing.
pub const CLOSE_BLOCKED: &str = "A terminal of this conversation is still running: close it first";

/// Notes a latency mark of the open path for the session `id`
/// (`ev_live::trace`).
#[cfg(feature = "probe")]
pub(crate) fn mark(hop: ev_live::trace::Hop, id: &str) {
    if ev_live::trace::on() {
        let session = ev_live::trace::session(id);
        ev_live::trace::mark(hop, session, 0, 0, std::time::Instant::now());
    }
}

/// What the window says when unsaved file edits stop a quit; the old
/// viewer's words.
pub const QUIT_BLOCKED: &str = "Save or explicitly discard all file drafts before quitting";

impl Desk {
    // -- tabs -----------------------------------------------------------

    /// Makes the session's tab and activates it; does not do the
    /// bookkeeping of a change (`tabs_changed`).
    pub(crate) fn ensure_tab(&mut self, key: &SessionKey) -> crate::panes::Resource {
        self.admit_tab(key, false)
    }

    pub(crate) fn replace_assistant_tab(&mut self, key: &SessionKey) -> crate::panes::Resource {
        self.admit_tab(key, true)
    }

    /// keep both resources until the pane replacement and draft transfer finish.
    fn admit_tab(&mut self, key: &SessionKey, replacing: bool) -> crate::panes::Resource {
        self.ever_opened = true;
        let restore = self
            .tabs
            .find(key)
            .is_none()
            .then(|| crate::feed::view::Restore {
                edge: self.panel.as_ref().map(|_| crate::panel::EDGE),
                ..self.restored.session_for_tab(key)
            });
        let (cx, styles, hub) = (&self.cx, self.styles, self.wiring.hub());
        let (compact, pictures) = (self.compact, &self.pictures);
        // one rule for "this conversation may not be evicted": local work
        // or a live shell
        let views = &self.views;
        let panes = &self.panes;
        let restoring = self.restoring || replacing;
        let opened = self.tabs.open_keeping(
            key,
            |_| FeedTab::open(hub, cx, styles, pictures, key, restore.as_ref().expect("new tab"), compact),
            |tab| {
                restoring || panes
                    .selected()
                    .any(|resource| match resource {
                        crate::panes::Resource::Session(serial) => serial == tab.serial,
                        crate::panes::Resource::View(serial) => views.get(serial).is_some_and(|view| view.owner == tab.key || matches!(&view.body, crate::views::Body::Files(files) if files.session == tab.key)),
                        crate::panes::Resource::Page(_) => false,
                    })
                    || tab.data.composer.draft_unavailable
                    || tab.data.composer.has_local_work()
                    || views.live_terminal_of(&tab.key).is_some()
            },
        );
        if let Some(route) = self.restored.start_route(key) {
            hub.pin_start_route(key, route.clone());
        }
        if let Some(evicted) = opened.evicted {
            self.close_owned_views(&evicted.key);
            self.let_go(evicted);
        }
        let tab = self.tabs.get_mut(opened.index).expect("opened tab");
        if restore.is_some()
            && let Some(kept) = self.closed_answers.remove(key)
        {
            tab.data.composer.keep_answers(kept);
        }
        let serial = tab.serial;
        if let Some(restore) = restore {
            if let Some((records, draft)) = self.restored.payload(key) {
                self.draft_reads.insert(
                    serial,
                    DraftRead {
                        key: key.clone(),
                        draft: draft.clone(),
                        revision: tab.data.composer.draft_revision(),
                        route: self.wiring.hub().registered_route(&key.machine),
                        deferred: Some(records.clone()),
                    },
                );
                self.admit_draft_reads();
            }
            if !restore.attachments.is_empty() {
                self.start_checks(key);
            }
        }
        let resource = crate::panes::Resource::Session(serial);
        self.claim_resource(resource);
        resource
    }

    fn admit_draft_reads(&mut self) {
        let active = self
            .draft_reads
            .values()
            .filter(|read| read.deferred.is_none())
            .count();
        for (&serial, read) in self
            .draft_reads
            .iter_mut()
            .filter(|(_, read)| read.deferred.is_some())
            .take(DRAFT_READ_LIMIT - active)
        {
            let records = read.deferred.take().expect("deferred read");
            let draft = read.draft.clone();
            let inbox = self.inbox.clone();
            let waker = self.cx.waker.clone();
            self.wiring.hub().compute(
                move || draft_payload::load(&records, &draft),
                move |result| inbox.push(Mail::DraftRead(serial, result), &waker),
            );
        }
    }

    fn draft_read_answer(&mut self, serial: u64, result: std::io::Result<String>) {
        // The tab serial is also the request id: admission happens once per tab.
        if let Some(read) = self.draft_reads.remove(&serial) {
            if read.deferred.is_none()
                && let Ok(text) = result
                && let Some(index) = self.tabs.find_serial(serial)
                && let Some(tab) = self.tabs.get_mut(index)
                && tab.key == read.key
                && self
                    .restored
                    .payload(&read.key)
                    .is_some_and(|(_, draft)| *draft == read.draft)
                && read.route == self.wiring.hub().registered_route(&read.key.machine)
                && read
                    .route
                    .as_ref()
                    .is_none_or(ev_live::DirectoryRoute::is_current)
                && self
                    .restored
                    .start_route(&read.key)
                    .is_none_or(|route| Some(route) == read.route.as_ref())
                && tab.data.composer.draft_unavailable
                && tab.data.composer.draft_revision() == read.revision
            {
                tab.data.composer.restore_draft_text(&text);
                self.again = true;
            }
            self.admit_draft_reads();
        }
    }

    fn remember_closed_tab(&mut self, tab: &mut crate::tabs::Tab<FeedTab>) {
        if self
            .draft_reads
            .get(&tab.serial)
            .is_some_and(|read| read.deferred.is_some())
        {
            self.draft_reads.remove(&tab.serial);
        }
        // A placeholder is unchanged; only actual edits go to the writer.
        let draft = tab.data.composer.changed_draft();
        if let Some(persist) = &self.persist {
            if let Some(text) = draft {
                persist.draft(&tab.key, &text);
            }
            if let Some(chips) = tab.data.composer.changed_chips() {
                persist.chips(&tab.key, chips);
            }
        }
        // held by this run only, unlike the draft
        if let Some(kept) = tab.data.composer.take_answers() {
            self.closed_answers.insert(tab.key.clone(), kept);
        }
        self.restored
            .remember_folds(&tab.key, &tab.data, self.compact);
        self.restored.leave(
            &tab.key,
            &tab.data.composer.unsent_text(),
            tab.data.composer.draft_unavailable,
            tab.data.composer.attach.saved(),
        );
    }

    pub(crate) fn open_tab(&mut self, key: &SessionKey) {
        let resource = self.ensure_tab(key);
        self.panes.open(self.panes.command(), resource);
        self.derive_selection();
    }

    /// Opens the session in a tab, or shows its tab.
    pub fn open_session(&mut self, key: &SessionKey) {
        self.open_session_in((self.panes.command(), self.command_resource()), key);
    }

    pub(crate) fn open_session_in(&mut self, origin: Origin, key: &SessionKey) {
        let snap = Arc::clone(self.sidebar.snapshot());
        self.open_session_in_from(origin, key, &snap);
    }

    fn open_session_in_from(&mut self, origin: Origin, key: &SessionKey, snap: &DirectorySnap) {
        if !self.origin_live(origin) || self.leaves(Some(key), |_| {}) {
            return;
        }
        self.show_session_in(origin, key, snap);
    }

    /// Shows a session in this window, the panel too: its own conversation.
    pub(crate) fn show_session(&mut self, key: &SessionKey) {
        let snap = Arc::clone(self.sidebar.snapshot());
        self.show_session_in((self.panes.command(), self.command_resource()), key, &snap);
    }

    fn show_session_in(&mut self, origin: Origin, key: &SessionKey, snap: &DirectorySnap) {
        self.reveal_from(key, snap);
        let resource = self.ensure_tab(key);
        // a blank Home tab gives its place to where the reader went, as a
        // browser's empty new tab does; one with words in it stays
        if !self.replace_blank_home(origin.0, resource) {
            self.panes.open(origin.0, resource);
        }
        #[cfg(feature = "probe")]
        mark(ev_live::trace::Hop::OpenTab, &key.id);
        // Settings and Home are tabs: they stay open behind the session
        self.close_archives();
        self.tabs_changed();
        self.focus_selected();
    }

    /// A completed link can update its original pane without taking a newer
    /// command pane's keyboard or relocating a resource opened in the meantime.
    fn open_deferred_child(&mut self, origin: Origin, key: &SessionKey) {
        if !self.origin_live(origin) || self.tabs.find(key).is_some() {
            return;
        }
        if self.panes.command() == origin.0 && !self.covered() {
            self.open_session_in(origin, key);
        } else {
            let resource = self.ensure_tab(key);
            self.panes.insert_after(origin.0, resource, origin.1);
            self.panes.select_in(origin.0, resource);
            self.tabs_changed();
        }
    }

    /// Puts `resource` in place of the Home tab when Home is what `pane`
    /// shows and holds nothing: no words, no request on its way.
    fn replace_blank_home(
        &mut self,
        pane: crate::panes::PaneId,
        resource: crate::panes::Resource,
    ) -> bool {
        use crate::panes::Resource;
        let Some(serial) = self.pages.serial(crate::pages::Page::Home) else {
            return false;
        };
        let home = Resource::Page(serial);
        let shown = self
            .panes
            .pane(pane)
            .is_some_and(|p| p.selected() == Some(home));
        if !shown || !self.home_is_blank() || self.panes.placement(resource).is_some() {
            return false;
        }
        self.pages.close(crate::pages::Page::Home);
        if let Some(start) = self.start.take() {
            self.keep_start_text(start);
        }
        self.panes.replace(home, resource);
        true
    }

    /// Makes the sidebar list the session being opened: it clears only the
    /// filters that exclude it (the machine, the label, the search, each
    /// judged alone, as the old viewer's `reveal` does). A session another
    /// one started is listed by the row of that one. A closed session is
    /// archived, not listed, whatever the filters say.
    pub(crate) fn reveal(&mut self, key: &SessionKey) {
        let snap = Arc::clone(self.sidebar.snapshot());
        self.reveal_from(key, &snap);
    }

    fn reveal_from(&mut self, key: &SessionKey, snap: &DirectorySnap) {
        if self.filters.reveal(key, snap) {
            self.filter_dirty = true;
            self.again = true;
        }
    }

    /// Next/previous tab traverses the arrangement, including views.
    fn step_strip(&mut self, forward: bool) {
        let direction = if forward {
            crate::panes::Direction::Next
        } else {
            crate::panes::Direction::Previous
        };
        self.panes.tab_step(direction);
        if let Some(resource) = self.command_resource() {
            self.show_resource(resource);
        }
    }

    /// Numbered shortcuts address only the command pane.
    fn go_strip(&mut self, n: usize) {
        let Some(pane) = self.panes.pane(self.panes.command()) else {
            return;
        };
        let resource = match n {
            0 => None,
            9.. => pane.tabs().last(),
            _ => pane.tabs().get(n - 1),
        }
        .copied();
        if let Some(resource) = resource {
            self.show_resource(resource);
        }
    }

    /// Shows the tab at `index`.
    pub fn activate_tab(&mut self, index: usize) {
        let Some(serial) = self.tabs.get(index).map(|tab| tab.serial) else {
            return;
        };
        self.select_resource(crate::panes::Resource::Session(serial));
        self.drop_blank_start();
        self.tabs_changed();
        self.focus_selected();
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
        self.close_owned_views(&key);
        self.terminals_changed();
        if let Some(tab) = self.tabs.close(index) {
            let focused =
                self.command_resource() == Some(crate::panes::Resource::Session(tab.serial));
            self.let_go(tab);
            self.tabs_changed();
            if focused {
                self.focus_selected();
            }
        }
    }

    pub(crate) fn retire_assistant_tab(&mut self, key: &SessionKey) {
        if self.views.of(key).next().is_none()
            && self.views.terms_of(key).is_empty()
            && let Some(at) = self.tabs.find(key)
            && let Some(tab) = self.tabs.get(at)
            && !tab.data.composer.has_local_work()
            && !tab.data.composer.draft_unavailable
            && self
                .panes
                .placement(crate::panes::Resource::Session(tab.serial))
                .is_none()
            && let Some(tab) = self.tabs.close(at)
        {
            self.tabs.forget(key);
            self.let_go(tab);
        }
    }

    /// The views that go with a conversation, its ended shells too.
    fn close_owned_views(&mut self, key: &SessionKey) {
        for serial in self.views.terms_of(key) {
            let _ = self.views.close_term(serial);
        }
        self.close_session_views(key);
    }

    /// Keeps what is remembered of a tab that left the strip, closed or
    /// over the limit, and frees the rest.
    fn let_go(&mut self, mut tab: crate::tabs::Tab<FeedTab>) {
        self.voice_closed(&tab.key);
        self.panes
            .remove(crate::panes::Resource::Session(tab.serial));
        self.remember_closed_tab(&mut tab);
        self.drop_chips(&mut tab.data);
        tab.data
            .retire_refinement(self.md_retirement.tiles(self.wiring.hub()));
        tab.data.release(self.wiring.hub());
    }

    /// What follows any change of the tabs: watch the slots on screen,
    /// remember the tabs, show the new header.
    pub(crate) fn tabs_changed(&mut self) {
        self.again = true;
        // visibility is solved in the next frame, before new watches can wake it.
        self.cx.waker.wake();
        self.reconcile_panes();
        let active = self.tabs.active_tab().map(|t| t.key.clone());
        self.history.visit(active.as_ref());
        if let Some(key) = active {
            self.used.retain(|used| *used != key);
            self.used.push(key);
        }
        self.sync_watches();
        self.tabs_dirty = true;
    }

    /// Watches every selected feed or secondary-view fact source, and
    /// background titles until they are known. Each slot has one watch.
    pub(crate) fn sync_watches(&mut self) {
        let covered = self.covered();
        let workbench = &self.workbench;
        let voice = self.voice.state();
        for tab in self.tabs.iter_mut() {
            let feed =
                !covered && workbench.is_visible(crate::panes::Resource::Session(tab.serial));
            let facts = !covered && crate::pane_ops::facts_visible(workbench, &tab.key);
            if !feed {
                tab.data.retire_rasters();
            }
            // an open Transcript follows its session though the feed is hidden
            let journal = !covered
                && self.views.iter().any(|view| {
                    matches!(view.body, crate::views::Body::Transcript(_))
                        && view.owner == tab.key
                        && workbench.is_visible(crate::panes::Resource::View(view.serial))
                });
            tab.data.set_watched(
                feed || facts
                    || journal
                    || tab.data.untitled()
                    || tab.data.composer.waits_to_send()
                    || voice.key.as_ref() == Some(&tab.key),
            );
        }
        self.views.sync_term_watches(|serial| {
            !covered && workbench.is_visible(crate::panes::Resource::View(serial))
        });
        for view in &mut self.views.list {
            let visible =
                !covered && workbench.is_visible(crate::panes::Resource::View(view.serial));
            if let crate::views::Body::Timeline(timeline) = &mut view.body {
                timeline.set_watched(visible);
            }
        }
    }

    /// Handles editor-specific commands and consumes session-only ones.
    fn run_local_action(&mut self, action: Action) -> bool {
        match action {
            Action::Palette | Action::Files => self.toggle_palette(crate::palette::Scope::Files),
            Action::ToggleSidebar
                if self.local.as_ref().is_some_and(|workspace| {
                    workspace.target.kind == crate::local::Kind::Directory
                }) =>
            {
                self.toggle_sidebar();
            }
            Action::CloseTab if self.command_resource().is_none() => self.begin_local_close(),
            Action::CloseTab
            | Action::Quit
            | Action::NextTab
            | Action::PreviousTab
            | Action::GoTab(_)
            | Action::Minimize
            | Action::ToggleFilePreview
            | Action::Search
            | Action::Back
            | Action::Forward
            | Action::Pane(_) => return false,
            _ => {}
        }
        true
    }

    /// Runs what a key or a menu item asks for.
    #[allow(clippy::too_many_lines)] // a line for each action
    pub fn run(&mut self, action: Action) {
        if self.expansion.blocked() && action != Action::Quit {
            return;
        }
        if self.local.is_some() && self.run_local_action(action) {
            return;
        }
        if self.run_panel_action(action) {
            return;
        }
        match action {
            Action::Pane(action) => self.run_pane(action),
            Action::Quit => self.quit(),
            Action::ToggleSidebar => self.toggle_sidebar(),
            Action::CloseTab => {
                if let Some(page @ crate::panes::Resource::Page(_)) =
                    self.command_resource().filter(|_| !self.covered())
                {
                    // Home's or Settings' own tab closes, not the session
                    // the window keeps active behind it
                    self.close_resource(page);
                } else if let Some(serial) = self.views.shown_file().map(|t| t.serial) {
                    self.close_file(serial);
                } else if let Some(serial) = self.views.shown_term().map(|t| t.serial) {
                    self.close_terminal(serial);
                } else if let Some(serial) = self.views.shown.filter(|_| !self.covered()) {
                    // Files, Details, Prompt: what is on screen closes, and
                    // its conversation, which is not Cmd-W's, stays
                    self.close_view(serial);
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
            Action::Settings => self.set_settings_open(true),
            Action::NewSession => self.open_home(),
            Action::NewDirectory => self.open_directory_page(),
            Action::ToggleDetails => self.toggle_details(),
            Action::ToggleChanges => {
                if let Some(owner) = self.active_key().cloned() {
                    self.open_view_in(self.panes.command(), &owner, 2);
                }
            }
            Action::ToggleTimeline => self.toggle_timeline(),
            Action::Back => self.go_back(),
            Action::Forward => self.go_forward(),
            Action::Minimize => self.minimize = true,
            Action::NextNeeding => self.open_next_needing(),
            Action::ToggleFiles => self.toggle_files(),
            Action::ToggleFilePreview => self.switch_preview_tab(),
            Action::Transcript => {
                if let Some(owner) = self.active_key().cloned() {
                    self.open_transcript(&owner, None);
                }
            }
            Action::TurnContext => {
                // the latest turn of the conversation on screen
                let latest = self
                    .tabs
                    .active()
                    .and_then(|at| self.tabs.get(at))
                    .and_then(|tab| {
                        let rows = &tab.data.snapshot().rows;
                        let turn = (0..rows.len()).rev().find_map(|at| {
                            rows.get(at)
                                .filter(|r| matches!(&*r.body, ev_live::RowBody::Turn(_)))
                        })?;
                        Some((tab.key.clone(), turn.id.0))
                    });
                if let Some((key, turn)) = latest {
                    self.open_context(&key, turn);
                }
            }
            Action::FocusComposer => {
                if let Some(start) = self.start.as_mut().filter(|_| self.home_shown) {
                    // Home's message box is the box on screen
                    start.focus = true;
                    self.again = true;
                } else if self.show_conversation_first() {
                    self.focus_composer();
                }
            }
            Action::ToggleCompact => self.set_compact(!self.compact.on()),
            Action::Search => self.start_search(),
            Action::OpenTerminal => self.open_terminal(),
            Action::NewTerminal => self.new_terminal(),
            Action::EditDraft => {
                if self.show_conversation_first() {
                    self.open_draft();
                }
            }
            Action::AssistantDetails => {
                if let Some(who) = self.active_key().and_then(|key| self.named_identity(key)) {
                    self.edit_named_assistant(who);
                }
            }
            Action::Palette => self.toggle_palette(crate::palette::Scope::All),
            Action::Files => self.toggle_palette(crate::palette::Scope::Files),
            Action::Voice => self.toggle_voice(),
            #[cfg(target_os = "macos")]
            Action::AssistantPanel => self.ask_for_panel(),
            #[cfg(not(target_os = "macos"))]
            Action::AssistantPanel => self.unbuilt("app.assistant_panel"),
            Action::Unbuilt(id) => self.unbuilt(id),
        }
    }

    /// Says that the catalog command `id` is not built, in the status bar.
    fn unbuilt(&mut self, id: &'static str) {
        let name = crate::shortcuts::catalog::find(id).map_or(id, |entry| entry.name);
        self.notify(format!("{name} is not built yet"));
    }

    /// Toggle Files: the Files view of the session's folder opens, or
    /// shows when it is open; with it on screen, the conversation does.
    fn toggle_files(&mut self) {
        let on_screen = self
            .views
            .shown
            .and_then(|serial| self.views.files_view(serial))
            .zip(self.active_key().cloned())
            .is_some_and(|(view, key)| {
                *view.machine == *key.machine && *view.root == *self.session_root(&key)
            });
        if on_screen {
            self.show_conversation();
        } else {
            self.open_files_view();
        }
    }

    /// Next Session Needing You: the session after the open one among
    /// those that need the reader (an approval, a question, a result not
    /// seen), most pressing first and then most recent, wrapping around.
    /// With none it says so.
    fn open_next_needing(&mut self) {
        use crate::sidebar::{Mark, mark_of};
        let mut waiting: Vec<(u8, i64, SessionKey)> = Vec::new();
        let snap = self.wiring.directory().load();
        let lost = |key: &SessionKey| {
            snap.machines.iter().any(|machine| {
                machine.name == key.machine
                    && matches!(machine.status, ev_live::MachineStatus::Lost(_))
            })
        };
        let seen = self.sidebar.seen_index();
        // Desk always hides archived sessions, even before its filter
        // has been applied to the first directory publication.
        snap.visit_unfiltered(true, |row| {
            let summary = &row.summary;
            let unread = summary.status == ev_live::SessionStatus::Idle
                && summary.parent.is_none()
                && seen.unread(summary);
            let rank = match mark_of(summary, &row.descendants, false, unread) {
                Mark::Approval => 0,
                Mark::Question => 1,
                Mark::NewResult => 2,
                _ => return,
            };
            if !lost(&summary.key) {
                waiting.push((rank, summary.updated_ms, summary.key.clone()));
            }
        });
        // the assistants have rows of their own, in the header
        for summary in snap.assistants.iter() {
            let rank = match summary.status {
                ev_live::SessionStatus::Approval => 0,
                ev_live::SessionStatus::Question => 1,
                _ => continue,
            };
            if !lost(&summary.key) && !waiting.iter().any(|(_, _, key)| *key == summary.key) {
                waiting.push((rank, summary.updated_ms, summary.key.clone()));
            }
        }
        waiting.sort_by_key(|(rank, updated, _)| (*rank, std::cmp::Reverse(*updated)));
        let current = self.tabs.active_tab().map(|tab| {
            snap.session(&tab.key)
                .map_or_else(|| tab.key.clone(), |summary| snap.top(summary).key.clone())
        });
        let at = current
            .as_ref()
            .and_then(|key| waiting.iter().position(|(_, _, k)| k == key));
        let pick = match at {
            Some(i) => waiting.get(i + 1).or_else(|| waiting.first()),
            None => waiting.first(),
        };
        match pick.map(|(_, _, key)| key.clone()) {
            // Reveal against the same snapshot that selected this session, even
            // while the pointer holds an older sidebar order.
            Some(key) => self.open_session_in_from(
                (self.panes.command(), self.command_resource()),
                &key,
                &snap,
            ),
            None => self.notify("Nothing needs you".to_owned()),
        }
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

    /// One step of a drag of the sidebar's edge, which is `width` wide now
    /// where the pointer is: under 150 points it hides and keeps the width
    /// the drag started with, and dragging back out shows it again (old
    /// `Panes::drag_sidebar_to`).
    pub fn drag_sidebar_to(&mut self, width: f32, from: f32) {
        let (low, high) = crate::record::layout::SIDEBAR_RANGE;
        self.again = true;
        if width < crate::record::layout::SIDEBAR_FOLD {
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
        }
    }

    pub(crate) fn quit(&mut self) {
        // as the old viewer: unsaved file edits refuse the quit, and the
        // reader saves or discards them first (nothing keeps a copy)
        if self.quit_requested || self.quit_blocked() {
            return;
        }
        self.local_quit = true;
    }

    /// Whether unsaved file edits stop the window from ending: it shows
    /// the first such file and says why. A quit and the window's close
    /// button ask the same question.
    pub(crate) fn quit_blocked(&mut self) -> bool {
        if self.pull_recovery.is_some() {
            self.again = true;
            return true;
        }
        // a deletion that runs would end without its report
        if self.deleting.is_some() {
            self.notify(crate::archives_ops::QUIT_DELETING.to_owned());
            return true;
        }
        if self.review_home_setup() {
            return true;
        }
        if let Some((&serial, _)) = self
            .pending_starts
            .iter()
            .find(|(_, pending)| pending.has_local_work())
        {
            self.close_pending_start(serial);
            return true;
        }
        if let Some(serial) = self.views.first_blocking_file() {
            self.show_file_editor(serial);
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
        // Details drafts belong to the session, even after its tab closes.
        if let Some(key) = self
            .details
            .iter()
            .find(|(_, details)| details.blocks_close())
            .map(|(key, _)| key.clone())
        {
            self.show_session(&key);
            self.open_details_view();
            if let Some(details) = self.details.get_mut(&key) {
                details.reveal_edit();
            }
            self.notify("Finish the current Details edit before quitting.".to_owned());
            return true;
        }
        if self.prompt_pull_recovery() {
            return true;
        }
        // unsaved Settings edits too: the page shows with its question,
        // as the old viewer's settings window did
        if self.settings.blocks_close() {
            self.set_settings_open(true);
            self.settings.general.confirming = true;
            self.again = true;
            return true;
        }
        false
    }

    /// A resident viewer keeps its service and instance when the window hides.
    pub(crate) fn close_window(&mut self, cx: &mut ev_ui::EventCx) {
        if self.local.is_some() {
            self.begin_local_close();
            cx.handled();
            cx.request_frame();
        } else if self.quit_blocked() {
            cx.handled();
            cx.request_frame();
        } else if self
            .dictation
            .as_ref()
            .is_some_and(crate::dictation::Host::resident)
            || self.voice.state().key.is_some()
        {
            cx.handled();
            if let Some(window) = cx.native_window() {
                window.hide();
            }
        } else {
            cx.handled();
            self.begin_quit(cx.host(), None);
        }
    }

    /// Writes the records and releases the instance: before the process
    /// ends.
    pub fn shutdown(&mut self) {
        if !self.quit_requested {
            self.try_shutdown();
        }
    }

    fn try_shutdown(&mut self) -> bool {
        self.remember();
        // the cursor lines of the open files, as they are now
        if let Some(persist) = &self.persist {
            persist.files(&self.open_files());
        }
        self.remember_draft();
        self.remember_layout();
        if let Some(persist) = self.persist.take() {
            // AppKit needs an answer in the quit callback. Keep JSON and
            // file work on the worker, but wait before answering the host.
            let failure = std::thread::scope(|scope| {
                scope
                    .spawn(move || match persist.flush() {
                        Ok(()) => None,
                        Err(error) if persist.blocks_exit(&error) => Some((Some(persist), error)),
                        Err(error) => Some((None, error)),
                    })
                    .join()
                    .expect("persistence flush worker")
            });
            match failure {
                Some((Some(persist), error)) => {
                    self.persist = Some(persist);
                    self.notify(format!("Workspace state not saved. Your drafts are still open. Fix the problem and try again: {error}"));
                    return false;
                }
                Some((None, error)) => {
                    self.notify(format!("Could not save workspace state: {error}"));
                }
                None => {}
            }
        }
        self.finish_shutdown();
        true
    }

    pub(crate) fn finish_shutdown(&mut self) {
        self.cancel_voice_start();
        self.voice.shutdown();
        if let Some(dictation) = &mut self.dictation {
            dictation.stop();
        }
        self.dismiss_expansion(false);
        self.expansion.accepted_close();
        // the socket and the lock go with the owner
        if !self.voice.releasing() {
            self.owner = None;
        }
        self.retire_file_previews();
    }

    // -- second launches -------------------------------------------------

    /// Whether the window waits for a machine to list a session `id`
    /// names.
    pub fn wants(&self, id: &str) -> bool {
        self.pending.iter().any(|p| p.id == id)
    }

    /// Waits for a machine to list the session `id` names.
    pub(crate) fn want(&mut self, id: &str, exact: bool) {
        self.want_on(None, id, exact, None);
    }

    /// [`Desk::want`] on one machine only, when `machine` is given.
    pub(crate) fn want_on(
        &mut self,
        machine: Option<&str>,
        id: &str,
        exact: bool,
        origin: Option<Origin>,
    ) {
        if id.is_empty() {
            return;
        }
        self.pending_serial += 1;
        self.pending.push(Pending {
            ticket: self.pending_serial,
            origin,
            id: id.to_owned(),
            exact,
            machine: machine.map(str::to_owned),
            until: Time::default(),
        });
        // armed at the next frame, which knows the time; a new request
        // is looked up at once, and only the repeats of a lookup that
        // found nothing wait for the pace of `SCAN_EVERY`
        self.scan_gen = u64::MAX;
        self.scan_after = Time::default();
    }

    fn apply_instance_request(&mut self, request: Request) {
        // outside navigation must respect the sheet just like window input
        if self
            .canvas
            .as_ref()
            .is_some_and(crate::canvas::Canvas::has_marks)
            && !matches!(request, Request::Activate | Request::Monitor { .. })
        {
            self.bring_forward();
            return;
        }
        match request {
            Request::Editor { target } if self.local.is_some() => self.handoff_local(target),
            Request::Editor { .. } => return,
            Request::Activate => {}
            Request::Settings => self.set_settings_open(true),
            Request::Open { session } => self.want(&session, false),
            Request::OpenLocal { session } => self.want(&session, true),
            Request::Review { root } => self.open_local_review(root),
            Request::Monitor {
                machine,
                root,
                owner,
                name,
                number,
            } => {
                self.monitor_request(&machine, &root, &owner, &name, number);
                return;
            }
        }
        self.bring_forward();
    }

    #[allow(clippy::too_many_lines)] // one dispatch arm per mailbox message
    pub(crate) fn handle_mail(
        &mut self,
        ui: &mut Ui,
        completed_starts: &mut Vec<(u64, Result<ev_live::CreatedSession, ev_live::RequestError>)>,
        budget: Duration,
    ) -> Vec<u64> {
        let mut reloads = Vec::new();
        let mut sync_picker = false;
        let mut refill_picker = false;
        let mut started = None;
        for _ in 0..64 {
            if self.labels_mail_remaining == 0 {
                break;
            }
            let Some(mail) = self.inbox.pop() else { break };
            if self.local.is_some()
                && matches!(&mail, Mail::Request(Request::Editor { .. }))
                && ui.events().next().is_some()
            {
                self.inbox.requeue_front(mail);
                ui.request_frame();
                break;
            }
            let start = *started.get_or_insert_with(Instant::now);
            match mail {
                Mail::Request(request) => self.apply_instance_request(request),
                Mail::Created(id, answer) => {
                    if let Some(serial) = self.pending_start_serial(&id) {
                        completed_starts.push((serial, answer));
                    } else {
                        self.created(&id, answer);
                    }
                }
                Mail::HasAssistant(machine, ask, has) => self.has_assistant(&machine, ask, has),
                Mail::Assistant(machine, ask, number, answer) => {
                    self.assistant_answer(&machine, ask, number, answer);
                }
                Mail::NamedAssistant(reply) => {
                    self.named_assistant_reply(ui.frame_time().now, *reply);
                }
                Mail::DraftRead(serial, result) => self.draft_read_answer(serial, result),
                Mail::StartProgress(serial, step) => self.start_progress(serial, step),
                Mail::SourcesRetry(host, why) => self.notify_at(host, why),
                Mail::HomeDirectories(ticket, answer) => self.home_directories(ticket, answer),
                Mail::HomeRouteMoved => self.again = true,
                Mail::Models(machine, models) => {
                    for tab in self.tabs.iter_mut() {
                        if *tab.key.machine == *machine {
                            tab.data.composer.models = Some(Arc::clone(&models));
                        }
                    }
                    self.home_models(&machine, &models);
                    self.again = true;
                }
                Mail::Credentials(machine, answer) => self.home_credentials(&machine, answer),
                Mail::ShellCopy(request, answer) => {
                    if ui.clipboard_request_current(request) {
                        self.shell_copy_reply = Some((request, answer));
                    }
                }
                Mail::TranscriptRead(reply) => self.transcript_reads.push(reply),
                #[cfg(any(test, feature = "probe"))]
                Mail::ProbeCopy(text) => ui.clipboard_set(&text),
                Mail::Refreshed(serial, key, answer) => self.refreshed(serial, &key, answer),
                Mail::Fork(event) => self.fork_event(event),
                Mail::Question(event) => self.question_event(event),
                Mail::Plan(key, generation, draft) => self.plan_answer(&key, generation, draft),
                Mail::Review(serial, ticket, answer) => {
                    self.review_answer(ui, serial, ticket, answer);
                }
                Mail::Pulls(serial, ticket, answer) => {
                    self.pulls_answer(ui, serial, ticket, *answer);
                }
                Mail::MdPreview(serial, answer) => self.md_preview_answer(serial, *answer, ui),
                Mail::JsonPreviewReady => self.again = true,
                Mail::HtmlPreview(serial, html) => self.html_preview_answer(serial, html),
                Mail::TablePreview(answer) => {
                    self.table_preview_answer(*answer);
                    self.again = true;
                }
                Mail::MdPreviewImage(serial, answer) => {
                    if let Some(preview) = self.views.preview_mut(serial)
                        && preview.image_answer(answer)
                    {
                        ui.request_frame();
                    }
                }
                Mail::TimelineLabels(hint) => {
                    self.labels_mail_remaining -= 1;
                    let _ = hint.dispatch();
                    #[cfg(feature = "probe")]
                    {
                        self.labels_mail_pumps.frame += 1;
                        self.labels_mail_pumps.last_frame += 1;
                        self.labels_mail_pumps.peak_frame = self
                            .labels_mail_pumps
                            .peak_frame
                            .max(self.labels_mail_pumps.last_frame);
                    }
                }
                Mail::Listing(key, path, answer) => {
                    #[cfg(test)]
                    let start = crate::palette_ops::refresh_test::start();
                    refill_picker |= self.listing(&key, &path, answer, ui.frame_time().now);
                    #[cfg(test)]
                    crate::palette_ops::refresh_test::record(
                        start,
                        crate::palette_ops::refresh_test::Stage::Listing,
                    );
                    self.files_consumed.0 += 1;
                    sync_picker |=
                        self.palette.as_ref().and_then(|p| p.context.as_ref()) == Some(&key.key);
                }
                Mail::Status(key, path, answer) => {
                    self.git_status(&key, &path, answer);
                    self.files_consumed.1 += 1;
                }
                Mail::Journal(read) => self.journal_read(*read),
                Mail::JournalRow(serial, seq, row) => self.journal_row(serial, seq, row),
                Mail::Noticed(ask, answer) => self.noticed(&ask, &answer),
                Mail::Document(serial, ticket, answer) => {
                    if self.document_answer(ui, serial, ticket, answer) {
                        reloads.push(serial);
                    }
                }
                Mail::Attach(asked, step) => self.attached(&asked, step),
                Mail::HomeAttach(owner, ticket, step) => self.home_attached(owner, ticket, step),
                Mail::Canvas(ticket, answer) => self.canvas_answer(ticket, answer),
                Mail::Draft(serial, ticket, answer) => {
                    self.draft_answer(serial, ticket, answer);
                }
                Mail::Settings(answer) => self.settings_answer(answer, ui),
                Mail::Archives(ticket, answer) => self.archives_answer(ticket, answer),
                Mail::ArchivesStep(ticket, done) => self.archives_step(ticket, done),
                Mail::Archived(host, key, name, report) => {
                    self.archived(host, &key, &name, &report);
                }
                Mail::Found(found) => self.found_sessions(found, ui.frame_time().now),
            }
            // budget between completions: one oversized answer still makes progress
            if start.elapsed() >= budget {
                break;
            }
        }
        if sync_picker || refill_picker {
            self.palette_sync_files(refill_picker);
        }
        if started.is_some() && self.inbox.waiting() {
            self.cx.waker.wake();
        }
        self.arm_pending(ui);
        reloads
    }

    fn found_sessions(&mut self, found: Vec<(u64, SessionKey)>, now: Time) {
        self.scanning = false;
        for (ticket, key) in found {
            let Some(at) = self.pending.iter().position(|p| p.ticket == ticket) else {
                continue;
            };
            let pending = self.pending.remove(at);
            if pending.until <= now {
                continue;
            }
            #[cfg(feature = "probe")]
            mark(ev_live::trace::Hop::OpenMatched, &key.id);
            match pending.origin {
                None => self.open_session(&key),
                Some(origin) => self.open_deferred_child(origin, &key),
            }
        }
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
        let tickets: Vec<u64> = self.pending.iter().map(|p| p.ticket).collect();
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
                let found = tickets
                    .into_iter()
                    .zip(find(&slot.load(), &wants))
                    .filter_map(|(ticket, key)| key.map(|key| (ticket, key)))
                    .collect();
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
    pub(crate) fn fetch_models_at(&mut self, tab_index: usize, ui: &Ui) {
        const RETRY: Duration = Duration::from_secs(30);
        let now = ui.frame_time().now;
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let composer = &mut tab.data.composer;
        let due = composer.models_asked.is_none_or(|at| now.since(at) > RETRY);
        // asked when the reader opens a picker, not for every composer
        // that is shown: an idle window has no use for the lists
        // a picker is open, or `/model` and `/effort` list the values
        let wanted = composer.slash_items().is_some();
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

    /// Answers a launch that names a pull request. Only the monitoring window
    /// that reads exactly that target answers; any other window ignores the
    /// request, because the instance key alone is a hash and not the identity.
    fn monitor_request(&mut self, machine: &str, root: &str, owner: &str, name: &str, number: u64) {
        let repository = format!("{owner}/{name}");
        let Some(target) = self.monitor.clone() else {
            eprintln!(
                "ev-view: a request for {repository}#{number} reached a window that reads no pull request; it was ignored"
            );
            return;
        };
        if !target.names(machine, root, &repository, number) {
            eprintln!(
                "ev-view: this window reads {}#{}, not {repository}#{number} on {machine:?} at {root}; the request was ignored",
                target.repository(),
                target.number()
            );
            return;
        }
        self.reveal_monitor(&target);
    }

    /// Raises the window, opening its reader again when the tab was closed.
    /// An open reader keeps its pane, scroll and content: the handoff raises
    /// the window, and the reader's own Refresh is how it reads again.
    fn reveal_monitor(&mut self, target: &crate::monitor::Monitor) {
        let pull = crate::review::PullTarget {
            number: target.number(),
            repository: Some(target.expected()),
        };
        if self
            .pull_view(target.machine(), target.root(), &pull)
            .is_none()
        {
            self.open_pull_review(target);
        }
        self.bring_forward();
    }

    /// Asks to bring the window to the front. `Host::activate` needs a
    /// host, which `App::build` does not have, so the call is made by the
    /// next event or command (`Desk::reach_host`).
    pub(crate) fn bring_forward(&mut self) {
        self.activate = true;
    }
}
