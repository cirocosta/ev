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

use ev_live::{SessionKey, SessionStatus};
use ev_ui::{Id, Ui};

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
}

impl Focused {
    fn kind(&self) -> Return {
        match self.at {
            Some(at) if Some(at) == self.composer => Return::Composer,
            Some(at) if Some(at) == self.feed => Return::Feed,
            Some(at) if Some(at) == self.sidebar => Return::Sidebar,
            _ => Return::Nowhere,
        }
    }
}

/// How a session's status reads in its context line.
fn status_word(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::Idle => "idle",
        SessionStatus::Running => "running",
        SessionStatus::Approval => "approval",
        SessionStatus::Question => "question",
        SessionStatus::Closed => "closed",
    }
}

/// A session's id cut to the length the old viewer shows.
fn short(id: &str) -> &str {
    id.char_indices().nth(12).map_or(id, |(at, _)| &id[..at])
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
        let items = self.palette_items();
        let mut palette = Palette::new(items, scope);
        palette.context = self.tabs.active_tab().map(|t| t.key.clone());
        palette.directory = self.sidebar.snapshot().generation;
        palette.back = self.focused.kind();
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
            Return::Nowhere => {}
        }
    }

    /// The items of every scope but Files.
    fn palette_items(&self) -> Vec<Item> {
        let snap = self.sidebar.snapshot();
        let active = self.tabs.active_tab().map(|t| t.key.clone());
        let recent = |key: &SessionKey| {
            self.used
                .iter()
                .rev()
                .position(|used| used == key)
                .unwrap_or(usize::MAX)
        };
        let mut sessions: Vec<((usize, bool, usize), Item)> = Vec::new();
        for (position, summary) in snap.rows.iter().enumerate() {
            let label = if summary.title.trim().is_empty() {
                short(&summary.key.id).to_owned()
            } else {
                summary.title.to_string()
            };
            let project = summary
                .project
                .as_deref()
                .unwrap_or(crate::sidebar::PROJECT);
            let detail = format!("{project} \u{b7} {}", summary.key.machine);
            let worker = summary.parent.is_some();
            let mut context = format!("{detail} \u{b7} {}", status_word(summary.status));
            if worker {
                context.push_str(" \u{b7} worker");
            }
            for part in [&*summary.cwd, &*summary.key.id] {
                context.push('\n');
                context.push_str(part);
            }
            let mut item = Item::session(label, detail, context, summary.key.clone());
            item.hide_default =
                active.as_ref() == Some(&summary.key) || summary.status == SessionStatus::Closed;
            sessions.push(((recent(&summary.key), worker, position), item));
        }
        sessions.sort_by_key(|(order, _)| *order);
        let mut items: Vec<Item> = sessions.into_iter().map(|(_, item)| item).collect();
        if active.is_some() {
            for (name, detail) in crate::slash::catalog() {
                items.push(Item::new(
                    "Command",
                    name.to_owned(),
                    detail.to_owned(),
                    Target::Command(name),
                ));
            }
        }
        for (name, key, action) in self.keys.actions() {
            items.push(Item::new(
                "Action",
                name.to_owned(),
                key,
                Target::Action(action),
            ));
        }
        for machine in snap.machines.iter() {
            let state = match machine.status {
                ev_live::MachineStatus::Connected => "machine page",
                ev_live::MachineStatus::Lost(_) => "unavailable",
            };
            items.push(Item::new(
                "Machine",
                machine.name.to_string(),
                state.to_owned(),
                Target::Machine(machine.name.to_string()),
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
        let Some(palette) = &self.palette else {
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
        let (root, files, more) = (tree.root(), tree.known_files(), tree.unasked_folders());
        if let Some(palette) = &mut self.palette {
            match root {
                Some(Ok(())) => {
                    let items: Vec<Item> = files.into_iter().map(Item::file).collect();
                    palette.set_files(Ok(items));
                }
                Some(Err(why)) => palette.set_files(Err(why.to_owned())),
                None => {}
            }
        }
        let left = FOLDERS.saturating_sub(self.palette_folders);
        for folder in more.into_iter().take(left) {
            self.palette_folders += 1;
            self.list_folder(&key, &folder);
        }
    }

    /// Declares the palette for one frame and carries out what the reader
    /// did.
    pub(crate) fn declare_palette(&mut self, ui: &mut Ui) {
        if let Some(palette) = &self.palette {
            let here = self.tabs.active_tab().map(|t| &t.key);
            // another session shows: the palette's context is gone
            if palette.context.as_ref() != here {
                self.palette = None;
                self.again = true;
                return;
            }
            let generation = self.sidebar.snapshot().generation;
            if palette.directory != generation {
                let items = self.palette_items();
                if let Some(palette) = &mut self.palette {
                    palette.directory = generation;
                    palette.replace_items(items, false);
                }
            }
        }
        let Some(palette) = &mut self.palette else {
            return;
        };
        let out = palette::declare(ui, &self.styles, palette);
        if out.changed {
            self.palette_files();
        }
        if out.close {
            self.close_palette();
        } else if let Some(target) = out.run {
            self.run_target(target);
        }
    }

    /// What Enter, Tab or a click does with a row.
    fn run_target(&mut self, target: Target) {
        let context = self.palette.as_ref().and_then(|p| p.context.clone());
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
            Target::File(path) => self.open_file(&path, 0),
            Target::Action(action) => {
                self.focus_composer();
                self.run(action);
            }
        }
    }
}
