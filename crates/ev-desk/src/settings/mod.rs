//! The Settings page's state: which tab shows and what the viewer's
//! settings file said.
//!
//! The page has four tabs, as the old viewer's had
//! (`144c5067:crates/ev-view/src/settings.rs:67`). General is the
//! viewer's own file (`store`); Providers and Defaults belong to a
//! machine; Shortcuts is `view-shortcuts.json`.
//!
//! Nothing here touches the disk on the UI thread. The page asks for a
//! read at startup or when it first shows ([`State::begin_load`]). A thread
//! reads the file and the answer comes back as mail ([`Answer`]) tied to the ticket
//! of the ask, so an answer of an older ask is dropped. A missing file is
//! the defaults; a malformed one is an error on the page, and the page
//! never writes the defaults over it.

pub mod general;
pub mod providers;
pub mod shortcuts;
pub mod store;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;

pub use store::Snapshot;

/// Where the files are. `None` is a window that keeps no such file (a
/// test, the showcase): the page says so and writes nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Files {
    /// `$EV_HOME/settings.json`.
    pub settings: Option<PathBuf>,
    /// `$EV_STATE/view-shortcuts.json`.
    pub shortcuts: Option<PathBuf>,
}

/// The tabs of the page, in the order of the navigation.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Tab {
    /// Notification sounds, dictation, SSH workers.
    General,
    /// Model provider connections.
    Providers,
    /// Which connection, model and effort each role uses.
    Defaults,
    /// Key bindings.
    Shortcuts,
}

impl Tab {
    /// The tabs in navigation order.
    pub const ALL: [Tab; 4] = [Tab::General, Tab::Providers, Tab::Defaults, Tab::Shortcuts];

    /// The name in the navigation.
    pub const fn label(self) -> &'static str {
        match self {
            Tab::General => "General",
            Tab::Providers => "Providers",
            Tab::Defaults => "Defaults",
            Tab::Shortcuts => "Shortcuts",
        }
    }

    /// The page's title (`settings.rs:759`): Shortcuts says more.
    pub const fn title(self) -> &'static str {
        match self {
            Tab::Shortcuts => "Keyboard shortcuts",
            other => other.label(),
        }
    }

    /// The line under the title.
    pub const fn description(self) -> &'static str {
        match self {
            Tab::General => "Notifications, dictation, and remote workers for this viewer.",
            Tab::Providers => "Manage model connections and authentication on each machine.",
            Tab::Defaults => "Choose the models and behavior used for new work.",
            Tab::Shortcuts => "Customize the keys for common actions in this viewer.",
        }
    }
}

/// What a thread that read or wrote a file says, with the ticket of the
/// ask it answers.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// The settings file was read.
    Loaded(u64, Result<Snapshot, String>),
    /// The settings file was written: the snapshot of what was written, or
    /// why it was not.
    Saved(u64, Result<Snapshot, String>),
    /// A machine's provider configuration was read or changed.
    Providers(
        u64,
        providers::Kind,
        Result<Arc<ev_live::Providers>, ev_live::ProviderError>,
    ),
    /// The shortcuts file was read (`false`) or written (`true`).
    Shortcuts(u64, bool, Result<shortcuts::Snap, String>),
}

/// The page's state: kept while the page is closed, so that a reader who
/// leaves for a session and comes back finds the tab as it was.
pub struct State {
    /// The files this window reads and writes.
    pub files: Files,
    /// The tab showing.
    pub tab: Tab,
    /// The settings file, as last read or written.
    pub snapshot: Option<Snapshot>,
    /// Why there is no snapshot, or what the last action said.
    pub status: String,
    /// The General tab's edits.
    pub general: general::General,
    /// The Providers and Defaults tabs.
    pub providers: providers::Providers,
    /// The Shortcuts tab.
    pub shortcuts: shortcuts::Shortcuts,
    /// A read or write of the settings file is out.
    pub busy: bool,
    asked: bool,
    ticket: u64,
    /// Answers taken from the mail, applied or dropped as stale: a reader
    /// that waits for an answer it expects to change nothing waits on it.
    pub consumed: u64,
    /// What the page's last frame decided its footer's hairline from: the
    /// paint checks it against the new layout. Layout only.
    pub edge: Option<crate::chrome::settings::Edge>,
    /// The page was scrolled in its last frame: the strip, declared
    /// before it, shows its scroll edge. Layout only.
    pub scrolled: bool,
}

impl State {
    /// A page that has read nothing.
    pub fn new(files: Files) -> Self {
        Self {
            files,
            tab: Tab::General,
            snapshot: None,
            status: String::new(),
            general: general::General::default(),
            providers: providers::Providers::default(),
            shortcuts: shortcuts::Shortcuts::default(),
            busy: false,
            asked: false,
            ticket: 0,
            consumed: 0,
            edge: None,
            scrolled: false,
        }
    }

    /// Whether the first read has not been asked for yet.
    pub fn needs_load(&self) -> bool {
        !self.asked
    }

    /// Starts a read: the ticket the answer must carry and the path to
    /// read. `None` when a read or write is out, or the window has no
    /// settings file (the status says so).
    pub fn begin_load(&mut self) -> Option<(u64, PathBuf)> {
        self.asked = true;
        if self.busy {
            return None;
        }
        let Some(path) = self.files.settings.clone() else {
            self.status = "This window keeps no settings file.".into();
            return None;
        };
        self.busy = true;
        self.ticket += 1;
        Some((self.ticket, path))
    }

    /// Applies a current read, returning its persisted dictation policy.
    /// Stale or failed reads have no runtime effect.
    pub fn loaded(&mut self, ticket: u64, result: Result<Snapshot, String>) -> Option<bool> {
        self.consumed += 1;
        if ticket != self.ticket {
            return None;
        }
        self.busy = false;
        self.finish(result, false)
    }

    /// Applies the answer of a write. A stale one is dropped. A write
    /// that failed keeps the edit on screen and says why. Returns the
    /// persisted dictation policy only for a current successful write.
    pub fn saved(&mut self, ticket: u64, result: Result<Snapshot, String>) -> Option<bool> {
        self.consumed += 1;
        if ticket != self.ticket {
            return None;
        }
        self.busy = false;
        self.finish(result, true)
    }

    fn finish(&mut self, result: Result<Snapshot, String>, saving: bool) -> Option<bool> {
        match result {
            Ok(snapshot) => {
                let enabled = snapshot.form.dictation_on;
                self.general.reset(&snapshot.form);
                self.snapshot = Some(snapshot);
                self.status.clear();
                self.general.conflict = false;
                self.general.reload_confirm = false;
                Some(enabled)
            }
            Err(error) => {
                // what was on screen stays: a failed read changes nothing,
                // and a failed write leaves the edit to try again
                self.general.conflict = saving && error.contains("changed on disk");
                self.status = error;
                None
            }
        }
    }

    /// Whether the General tab can be edited: nothing is out, the page is
    /// not asking about closing, and the file was read well.
    pub fn editable(&self) -> bool {
        !self.busy && !self.general.confirming && self.snapshot.is_some()
    }

    /// Whether closing would lose something: a write is out or an edit
    /// was not saved.
    pub fn blocks_close(&self) -> bool {
        self.busy || self.general.dirty || self.shortcuts.writing || self.providers.blocks_close()
    }

    /// Starts a write of the edits: the ticket the answer must carry, the
    /// file as it was read and the form to write. `None` when nothing
    /// changed, a read or write is out, or there is no file to write over.
    pub fn begin_save(&mut self) -> Option<(u64, Snapshot, store::Form)> {
        if self.busy || !self.general.dirty {
            return None;
        }
        let snapshot = self.snapshot.clone()?;
        let form = self.general.form(&snapshot.form);
        self.busy = true;
        self.ticket += 1;
        Some((self.ticket, snapshot, form))
    }

    /// Reload: a read, once the reader confirmed discarding their edits.
    /// Says so when it waits for the second click.
    pub fn begin_reload(&mut self) -> Option<(u64, PathBuf)> {
        if self.busy {
            return None;
        }
        if self.general.dirty && !self.general.reload_confirm {
            self.general.reload_confirm = true;
            self.status =
                "Reload discards local settings edits. Click Reload again to confirm.".into();
            return None;
        }
        self.begin_load()
    }

    /// Starts a read of the shortcuts file: the ticket the answer must
    /// carry and the path. `None` when one is out or the window has no
    /// such file.
    pub fn begin_shortcuts_load(&mut self) -> Option<(u64, PathBuf)> {
        let tab = &mut self.shortcuts;
        tab.asked = true;
        if tab.busy {
            return None;
        }
        let Some(path) = self.files.shortcuts.clone() else {
            tab.error = Some("This window keeps no shortcuts file.".into());
            return None;
        };
        tab.busy = true;
        tab.ticket += 1;
        Some((tab.ticket, path))
    }

    /// Starts a write of `keymap` over the file as it was read.
    pub fn begin_shortcuts_save(
        &mut self,
        keymap: crate::shortcuts::Keymap,
    ) -> Option<(u64, shortcuts::Snap, crate::shortcuts::Keymap)> {
        let tab = &mut self.shortcuts;
        if tab.busy {
            return None;
        }
        let Some(snap) = tab.snap.clone() else {
            tab.error = Some("Reload a valid shortcuts file before saving.".into());
            return None;
        };
        tab.busy = true;
        tab.writing = true;
        tab.ticket += 1;
        Some((tab.ticket, snap, keymap))
    }

    /// Applies the answer of a read or write of the shortcuts file; the
    /// keymap the window must use from now on, when there is one. A stale
    /// answer is dropped.
    pub fn shortcuts_done(
        &mut self,
        ticket: u64,
        saved: bool,
        result: Result<shortcuts::Snap, String>,
    ) -> Option<crate::shortcuts::Keymap> {
        self.consumed += 1;
        let tab = &mut self.shortcuts;
        if ticket != tab.ticket {
            return None;
        }
        tab.busy = false;
        tab.writing = false;
        match result {
            Ok(snap) => {
                let keymap = snap.keymap.clone();
                tab.show(&keymap);
                tab.snap = Some(snap);
                tab.error = None;
                if saved {
                    tab.recording = None;
                }
                Some(keymap)
            }
            Err(error) => {
                // a failed read leaves nothing to edit; a failed write
                // leaves the edit on screen with the reason
                if !saved {
                    tab.snap = None;
                }
                tab.error = Some(error);
                None
            }
        }
    }
}
