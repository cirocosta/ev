//! What the palette does to the window: opening it over the state the
//! reader was in, building its items from the directory, keeping them
//! current, carrying out the row Enter takes, and putting the keyboard
//! back where it was.
//!
//! The palette is a modal layer, so the window below takes no input
//! while it shows. It is tied to the session it opened over: when
//! another session shows, it closes. Files come through the Files tab's
//! tree (`Hub::list_dir`, one ticketed request per folder), so a late
//! answer for an older request of a folder is refused there.

use std::sync::Arc;
use std::time::Duration;

use ev_host::Time;

use ev_ui::{Id, Ui};
use rustc_hash::FxHashMap;

use crate::app::Desk;
use crate::keys::Action;
use crate::palette::{self, Files, Item, Palette, Return, Scope, Target};
use crate::shortcuts::Chord;

#[cfg(test)]
pub(crate) mod refresh_test;

/// The most folders the palette lists for its Files scope.
const FOLDERS: usize = 400;
const PICKER_READS: usize = 4;
const RETRY_DELAY: Duration = Duration::from_millis(250);
const RETRIES: usize = 4;

#[derive(Default)]
pub(crate) struct Crawl {
    // Carry outstanding tickets across palette lifetimes to keep the global bound.
    reads: Vec<(u64, bool)>,
    next: Vec<String>,
    folders: usize,
    retry_at: Option<Time>,
    retries: usize,
    #[cfg(feature = "probe")]
    projections: usize,
}

impl Crawl {
    fn restart(&mut self) {
        for (_, budgeted) in &mut self.reads {
            *budgeted = false;
        }
        self.next.clear();
        self.folders = 0;
        self.retry_at = None;
        self.retries = 0;
    }

    pub(crate) fn finish(&mut self, ticket: u64, retry: bool, now: Time) -> bool {
        let Some(i) = self.reads.iter().position(|&(t, _)| t == ticket) else {
            return false;
        };
        let (_, budgeted) = self.reads.swap_remove(i);
        if budgeted && retry {
            self.folders -= 1;
            if self.retry_at.is_none() && self.retries <= RETRIES {
                self.retries += 1;
                if self.retries <= RETRIES {
                    self.retry_at = Some(now + RETRY_DELAY);
                }
            }
        }
        true
    }
}

/// The nodes the keyboard can be on, as the last frame declared them.
#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct Focused {
    pub(crate) composer: Option<Id>,
    pub(crate) feed: Option<Id>,
    pub(crate) sidebar: Option<Id>,
    /// Where the keyboard was at the end of the last frame.
    pub(crate) at: Option<Id>,
    /// Where it was before it last moved: a click on a button takes the
    /// keyboard in the frame that opens a popup, so the popup looks here.
    pub(crate) before: Option<Id>,
}

impl Focused {
    pub(crate) fn kind(&self) -> Return {
        match self.at {
            Some(at) if Some(at) == self.composer => Return::Composer,
            Some(at) if Some(at) == self.feed => Return::Feed,
            Some(at) if Some(at) == self.sidebar => Return::Sidebar,
            Some(at) => Return::Control(at),
            None => Return::Nowhere,
        }
    }
}

/// A palette row for an action: its key shown as the system writes it
/// and searched in words, so "cmd" finds it everywhere.
fn action_item(name: &str, chord: Option<Chord>, action: Action) -> Item {
    let shown = chord.map(|c| c.to_string()).unwrap_or_default();
    let words = chord.map(|c| c.words()).unwrap_or_default();
    Item::new("Action", name.to_owned(), shown, Target::Action(action)).searched_as(&words)
}

impl Desk {
    /// The palette, when it is open.
    pub fn palette(&self) -> Option<&Palette> {
        self.palette.as_ref()
    }

    /// Counts full filename projections, including results discarded before ranking.
    #[cfg(feature = "probe")]
    pub fn picker_projection_count(&self) -> usize {
        self.picker_crawl.projections
    }

    /// The palette's query field and list, for a test that types.
    pub fn palette_mut(&mut self) -> Option<&mut Palette> {
        self.palette.as_mut()
    }

    /// Cmd-K (All) or Cmd-P (Files): opens the palette, changes its
    /// scope when it shows another, or closes it. Cmd-P needs a session
    /// to be open, unless the palette already shows.
    pub fn toggle_palette(&mut self, wanted: Scope) {
        self.again = true;
        if let Some(palette) = &mut self.palette
            && palette.scope() != wanted
        {
            palette.switch_with_directory(wanted, Some(self.sidebar.snapshot()));
            palette.focus = true;
            self.palette_sync_files(true);
            return;
        }
        if self.palette.is_some() {
            self.close_palette();
        } else if wanted != Scope::Files || self.tabs.active_tab().is_some() || self.local.is_some()
        {
            self.open_palette(wanted);
        }
    }

    fn open_palette(&mut self, scope: Scope) {
        let snap = Arc::clone(self.sidebar.snapshot());
        let others = self.palette_others();
        let mut recent = FxHashMap::default();
        for (at, key) in self.used.iter().rev().enumerate() {
            recent.entry(key.clone()).or_insert(at);
        }
        let mut palette = Palette::with_recent(self.cx.waker.clone(), others, scope, recent);
        palette.context = self
            .command_resource()
            .and_then(|resource| self.resource_owner(resource))
            .cloned()
            .or_else(|| self.local.as_ref().map(|local| local.key.clone()));
        palette.origin = Some((self.panes.command(), self.command_resource()));
        palette.back = self.focused.kind();
        // the sessions come from the directory: the palette builds
        // their items for the scopes that search them
        palette.follow(Some(&snap));
        self.picker_crawl.restart();
        self.palette = Some(palette);
        self.palette_sync_files(true);
    }

    /// Closes the palette and returns the keyboard to where it was.
    pub fn close_palette(&mut self) {
        let Some(palette) = self.palette.take() else {
            return;
        };
        self.again = true;
        match palette.back {
            Return::Composer => self.focus_composer(),
            Return::Feed => self.focus_feed = true,
            Return::Sidebar => self.sidebar.focus(),
            Return::Control(node)
                if palette.origin == Some((self.panes.command(), self.command_resource()))
                    && self.canvas.is_none()
                    && !self.expansion.blocked()
                    && !self.restore_focus =>
            {
                self.palette_return = palette.origin.map(|origin| (origin, node));
            }
            Return::Control(_) | Return::Nowhere => {}
        }
    }

    /// The commands and the actions: they stay as they are while the
    /// palette is open.
    fn palette_others(&self) -> Vec<Item> {
        let mut items = Vec::new();
        // they are for the message box of the session on screen
        let session = self
            .command_resource()
            .is_some_and(|shown| self.resource_owner(shown).is_some());
        if session {
            for (name, detail) in crate::slash::catalog() {
                items.push(Item::new(
                    "Command",
                    name.to_owned(),
                    detail.to_owned(),
                    Target::Command(name),
                ));
            }
            // the box's command is in the catalog but not in the table of
            // the application's: the row runs the same opening as Ctrl-G
            items.push(action_item(
                "Edit Message in Editor",
                self.keys
                    .keymap()
                    .binding("composer.edit")
                    .and_then(|binding| binding.chord),
                Action::EditDraft,
            ));
        }
        // like the tab menu's entry: only for a named assistant's chapter
        if let Some(key) = self.command_resource().and_then(|r| self.resource_owner(r))
            && self.named_identity(key).is_some()
        {
            items.push(action_item(
                "Assistant details",
                None,
                Action::AssistantDetails,
            ));
        }
        for (name, key, action) in self.keys.actions() {
            if items
                .iter()
                .any(|item| item.target == Target::Action(action))
            {
                continue;
            }
            items.push(action_item(name, key, action));
        }
        items
    }

    /// Adopt changed names and refill admission after completions or a retry wake.
    pub(crate) fn palette_sync_files(&mut self, refill: bool) {
        let Some(palette) = &self.palette else {
            return;
        };
        if palette.scope() != Scope::Files {
            return;
        }
        let Some(key) = palette.context.clone() else {
            self.palette.as_mut().expect("open palette").wants_files();
            return;
        };
        let palette = self.palette.as_mut().expect("open palette");
        palette.wants_files();
        let tree = self.files.entry(key.clone()).or_default();
        let changed = palette.names_ticket != tree.names_ticket;
        if !changed && !refill {
            return;
        }
        palette.names_ticket = tree.names_ticket;
        self.picker_crawl.next.clear();
        let left = FOLDERS - self.picker_crawl.folders;
        let room = PICKER_READS - self.picker_crawl.reads.len();
        let paused = self.picker_crawl.retry_at.is_some() || self.picker_crawl.retries > RETRIES;
        let more = match tree.root() {
            Some(Ok(())) => {
                #[cfg(test)]
                let start = if changed { refresh_test::start() } else { None };
                let (files, more, partial) = tree.picker_paths(changed);
                #[cfg(test)]
                refresh_test::record(start, refresh_test::Stage::Paths);
                #[cfg(feature = "probe")]
                {
                    self.picker_crawl.projections += usize::from(changed);
                }
                if changed {
                    palette.set_file_paths(Ok(files));
                }
                palette.files = if partial || (paused || more.len() > left) && !more.is_empty() {
                    Files::Partial
                } else {
                    Files::Ready
                };
                more
            }
            Some(Err(_)) if tree.can_ask_picker("") => {
                palette.files = if paused {
                    Files::Partial
                } else {
                    Files::Loading
                };
                vec![String::new()]
            }
            Some(Err(why)) => {
                if changed {
                    palette.set_file_paths(Err(why.to_owned()));
                }
                return;
            }
            None => {
                if paused {
                    palette.files = Files::Partial;
                }
                vec![String::new()]
            }
        };
        if !paused {
            self.picker_crawl
                .next
                .extend(more.into_iter().take(left.min(room)));
        }
    }

    fn palette_submit_files(&mut self) {
        let Some(key) = self.palette.as_ref().and_then(|p| p.context.clone()) else {
            return;
        };
        // Mail can prepare a batch before the frame handles Escape or a scope change.
        for folder in std::mem::take(&mut self.picker_crawl.next) {
            if let Some(ticket) = self.list_picker_folder(&key, &folder) {
                self.picker_crawl.folders += 1;
                self.picker_crawl.reads.push((ticket, true));
            }
        }
    }

    // Escape is read after declaring the modal. Wait for the next underlay
    // rather than using the declaration still covered by the palette.
    pub(crate) fn restore_palette_focus(&mut self, ui: &mut Ui) {
        if let Some((origin, node)) = self.palette_return.take()
            && self.palette.is_none()
            && origin == (self.panes.command(), self.command_resource())
            && self.canvas.is_none()
            && !self.expansion.blocked()
            && !self.restore_focus
            && !ui.restore_control(
                node,
                self.tabs
                    .active_tab()
                    .and_then(|tab| tab.data.composer.field_id),
            )
            && !self.restore_selected_draft(ui)
            && !self.covered()
        {
            self.focus_selected();
            self.again = true;
        }
    }

    /// Declares the palette for one frame and carries out what the reader
    /// did.
    pub(crate) fn declare_palette(&mut self, ui: &mut Ui) {
        if let Some(palette) = &self.palette {
            let here = self
                .command_resource()
                .and_then(|resource| self.resource_owner(resource));
            // another session shows: the palette's context is gone
            if palette.context.as_ref() != here
                || palette
                    .origin
                    .is_some_and(|origin| !self.origin_live(origin))
            {
                self.palette = None;
                self.again = true;
                return;
            }
        }
        let Some(palette) = &mut self.palette else {
            return;
        };
        // Native Browser focus is granted by the host, not a Desk return.
        if let Return::Control(id) = palette.back
            && ui.geometry().get(id).is_some_and(|node| {
                node.role() == ev_ui::Role::Group && node.focusable() && !node.interactive()
            })
        {
            palette.back = Return::Nowhere;
        }
        // a generation costs the sessions that changed in it, and the
        // worker's answers are taken before the rows are declared
        let snap = Arc::clone(self.sidebar.snapshot());
        let out = palette::declare_with_directory(ui, &self.styles, palette, Some(&snap));
        // A scope change and Enter can share a frame. Check the file target
        // against the listing generation before syncing the palette below.
        let run = out.run.filter(|target| {
            !matches!(target, Target::File(_))
                || palette.names_ticket
                    == palette
                        .context
                        .as_ref()
                        .and_then(|key| self.files.get(key))
                        .and_then(|tree| tree.names_ticket)
        });
        if out.close {
            self.close_palette();
        } else if let Some(target) = run {
            self.run_target(target);
        } else if self
            .palette
            .as_ref()
            .is_some_and(|p| p.scope() == Scope::Files)
        {
            let mut refill = out.changed;
            if let Some(at) = self.picker_crawl.retry_at {
                if ui.frame_time().now >= at {
                    self.picker_crawl.retry_at = None;
                    refill = true;
                } else {
                    ui.request_frame_at(at);
                }
            }
            if refill {
                self.palette_sync_files(true);
            }
            self.palette_submit_files();
        }
    }

    /// What Enter, Tab or a click does with a row.
    fn run_target(&mut self, target: Target) {
        let context = self.palette.as_ref().and_then(|p| p.context.clone());
        let origin = self.palette.as_ref().and_then(|p| p.origin);
        if let Some(origin) = origin {
            if !self.origin_live(origin) {
                self.palette = None;
                return;
            }
            self.panes.focus(origin.0);
            self.derive_selection();
        }
        self.palette = None;
        self.again = true;
        match target {
            Target::Session(key) => {
                self.open_session(&key);
                self.focus_composer();
            }
            Target::Command(name) => {
                // the command is written into the box and not run
                if let Some(key) = context {
                    self.open_session(&key);
                    if let Some(tab) = self.tabs.active_tab_mut() {
                        let field = &mut tab.data.composer.field;
                        if field.text().trim().is_empty() {
                            field.set_text(&format!("{name} "));
                        } else {
                            self.notify(format!("Send or clear the message to use {name}."));
                        }
                    }
                }
                self.focus_composer();
            }
            Target::Machine(machine) => self.open_machine_page(&machine),
            Target::File(path) => {
                if let Some(key) = context {
                    let root = self.session_root(&key);
                    self.open_workspace_file_in(&key, &root, &path, 0);
                }
            }
            // the editor takes the keyboard, not the box
            Target::Action(Action::EditDraft) => self.open_draft(),
            // the one the palette opened over, not whichever tab is active now
            Target::Action(Action::AssistantDetails) => {
                if let Some(who) = context.and_then(|key| self.named_identity(&key)) {
                    self.edit_named_assistant(who);
                }
            }
            Target::Action(action) => {
                self.focus_composer();
                self.run(action);
            }
        }
    }
}
