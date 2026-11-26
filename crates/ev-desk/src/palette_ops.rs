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

use ev_ui::{Id, Ui};
use rustc_hash::FxHashMap;

use crate::app::Desk;
use crate::palette::{self, Files, Item, Palette, Return, Scope, Target};

/// The most folders the palette lists for its Files scope.
const FOLDERS: usize = 400;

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

/// The machines' items.
fn machine_items(machines: &Arc<[ev_live::MachineSnap]>) -> Vec<Item> {
    machines
        .iter()
        .map(|machine| {
            let state = match machine.status {
                ev_live::MachineStatus::Connected => "machine page",
                ev_live::MachineStatus::Lost(_) => "unavailable",
            };
            Item::new(
                "Machine",
                machine.name.to_string(),
                state.to_owned(),
                Target::Machine(machine.name.to_string()),
            )
        })
        .collect()
}

impl Desk {
    /// The palette, when it is open.
    pub fn palette(&self) -> Option<&Palette> {
        self.palette.as_ref()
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
            palette.switch_to(wanted);
            palette.focus = true;
            self.palette_files();
            return;
        }
        if self.palette.is_some() {
            self.close_palette();
        } else if wanted != Scope::Files || self.tabs.active_tab().is_some() {
            self.open_palette(wanted);
        }
    }

    fn open_palette(&mut self, scope: Scope) {
        let snap = Arc::clone(self.sidebar.snapshot());
        let others = self.palette_others();
        let mut palette = Palette::with_waker(self.cx.waker.clone(), others, scope);
        palette.set_machines(&snap.machines, machine_items(&snap.machines));
        let mut recent = FxHashMap::default();
        for (at, key) in self.used.iter().rev().enumerate() {
            recent.entry(key.clone()).or_insert(at);
        }
        palette.set_recent(recent);
        palette.context = self
            .command_resource()
            .and_then(|resource| self.resource_owner(resource))
            .cloned();
        palette.origin = Some((self.panes.command(), self.command_resource()));
        palette.back = self.focused.kind();
        // the sessions come from the directory: the palette builds
        // their items for the scopes that search them
        palette.sync_sessions(&snap);
        self.palette_folders = 0;
        self.palette = Some(palette);
        self.palette_files();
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
        if self.tabs.active_tab().is_some() {
            for (name, detail) in crate::slash::catalog() {
                items.push(Item::new(
                    "Command",
                    name.to_owned(),
                    detail.to_owned(),
                    Target::Command(name),
                ));
            }
        }
        if self.tabs.active_tab().is_some() {
            // the box's command is in the catalog but not in the table of
            // the application's: the row runs the same opening as Ctrl-G
            items.push(Item::new(
                "Action",
                "Edit Message in Editor".to_owned(),
                self.keys.key_of("composer.edit").unwrap_or_default(),
                Target::Action(crate::keys::Action::EditDraft),
            ));
        }
        for (name, key, action) in self.keys.actions() {
            if items
                .iter()
                .any(|item| item.target == Target::Action(action))
            {
                continue;
            }
            items.push(Item::new(
                "Action",
                name.to_owned(),
                key,
                Target::Action(action),
            ));
        }
        items
    }

    /// Asks for the workspace's files when the scope needs them, and
    /// shows what the Files tab's tree already knows.
    pub(crate) fn palette_files(&mut self) {
        let Some(palette) = &mut self.palette else {
            return;
        };
        if palette.wants_files()
            && let Some(key) = palette.context.clone()
            && self.files.get(&key).is_none_or(|t| t.root().is_none())
        {
            self.list_folder(&key, "");
        }
        self.palette_sync_files();
    }

    /// Takes the files the tree knows into the palette, and asks for the
    /// folders found in them that nobody listed (the data plane has no
    /// recursive listing), up to a bound.
    pub(crate) fn palette_sync_files(&mut self) {
        let Some(palette) = &mut self.palette else {
            return;
        };
        if palette.scope() != Scope::Files || palette.files == Files::Unavailable {
            return;
        }
        let Some(key) = palette.context.clone() else {
            return;
        };
        let Some(tree) = self.files.get(&key) else {
            return;
        };
        if palette.names_ticket == tree.names_ticket {
            return;
        }
        palette.names_ticket = tree.names_ticket;
        match tree.root() {
            Some(Ok(())) => {}
            Some(Err(why)) => return palette.set_file_paths(Err(why.to_owned())),
            None => return,
        }
        let (files, more, partial) = tree.picker_paths();
        palette.set_file_paths(Ok(files));
        if partial {
            palette.files = Files::Partial;
        }
        let left = FOLDERS.saturating_sub(self.palette_folders);
        for folder in more.into_iter().take(left) {
            self.palette_folders += 1;
            self.list_folder(&key, &folder);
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
        if palette.machines_differ(&snap.machines) {
            palette.set_machines(&snap.machines, machine_items(&snap.machines));
        }
        palette.sync_sessions(&snap);
        palette.poll();
        let out = palette::declare(ui, &self.styles, palette);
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
        if out.changed {
            self.palette_files();
        }
        if out.close {
            self.close_palette();
        } else if let Some(target) = run {
            self.run_target(target);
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
                        tab.data.composer.field.set_text(&format!("{name} "));
                    }
                }
                self.focus_composer();
            }
            Target::Machine(_) => {
                self.notify("Machine pages are not built yet".to_owned());
                self.focus_composer();
            }
            Target::File(path) => {
                if let Some(key) = context {
                    let root = self.session_root(&key);
                    self.open_workspace_file_in(&key, &root, &path, 0);
                }
            }
            // the editor takes the keyboard, not the box
            Target::Action(crate::keys::Action::EditDraft) => self.open_draft(),
            Target::Action(action) => {
                self.focus_composer();
                self.run(action);
            }
        }
    }
}
