//! The Settings page in the window: reads and writes of its files off the
//! UI thread, how their answers reach the page, and what the reader's
//! clicks and keys on the page do.

use std::sync::Arc;

use ev_host::KeyEvent;
use ev_ui::Ui;

use crate::app::Desk;
use crate::chrome::settings::{self, general, shortcuts as view};
use crate::keys::Keys;
use crate::settings::shortcuts::{self, Recording};
use crate::settings::{Answer, Tab};
use crate::shortcuts::{Chord, Keymap};
use crate::wiring::Mail;

impl Desk {
    /// The tab of the Settings page.
    pub fn settings_tab(&self) -> Tab {
        self.settings.tab
    }

    /// Shows a tab of the Settings page.
    pub fn set_settings_tab(&mut self, tab: Tab) {
        if self.settings.tab != tab {
            self.settings.tab = tab;
            self.again = true;
        }
    }

    /// What the page says of the settings file: why it could not be read,
    /// or what the last action said. Empty when all is well.
    pub fn settings_status(&self) -> &str {
        &self.settings.status
    }

    /// What the Shortcuts tab says of its file or of the last change that
    /// failed, in the old viewer's words.
    pub fn shortcuts_status(&self) -> Option<&str> {
        self.settings.shortcuts.error.as_deref()
    }

    /// The key being recorded, as shown, and why it cannot be saved.
    pub fn shortcut_candidate(&self) -> Option<(&str, Option<&str>)> {
        let rec = self.settings.shortcuts.recording.as_ref()?;
        rec.candidate?;
        Some((&rec.shown, rec.error.as_deref()))
    }

    /// Whether the General tab holds edits the file does not.
    pub fn settings_dirty(&self) -> bool {
        self.settings.general.dirty
    }

    /// The answers of reads and writes the page has taken, applied or
    /// dropped as stale. A reader that waits for an answer it expects to
    /// change nothing waits for this to move.
    pub fn settings_consumed(&self) -> u64 {
        self.settings.consumed
    }

    /// Declares the page, and asks for the first read of the files when
    /// the page shows for the first time.
    pub(crate) fn declare_settings(&mut self, ui: &mut Ui) {
        if self.settings.needs_load() {
            self.load_settings();
            self.load_shortcuts();
        }
        if self.settings.shortcuts.table.rows.is_empty() {
            self.settings.shortcuts.show(self.keys.keymap());
        }
        let tab = self.settings.tab;
        let state = &mut self.settings;
        let styles = &self.styles;
        let facts = general::Facts {
            editable: state.editable(),
            busy: state.busy,
            status: if !state.status.is_empty() {
                &state.status
            } else if state.general.dirty {
                "Unsaved changes"
            } else {
                "Preferences for this viewer"
            },
            confirming: state.general.confirming,
            dirty: state.general.dirty,
            conflict: state.general.conflict,
        };
        let (mut general_out, mut footer_out, mut keys_out) =
            (general::Out::default(), general::Out::default(), None);
        let mut banner = (false, false);
        let shows_general = tab == Tab::General;
        let out = settings::frame(
            ui,
            styles,
            tab,
            settings::Parts {
                top: |ui: &mut Ui| {
                    if shows_general && facts.confirming {
                        banner = general::banner(ui, styles, facts.busy);
                    }
                },
                body: |ui: &mut Ui| match tab {
                    Tab::General => {
                        if state.snapshot.is_none() {
                            settings::note(ui, styles, "status", facts.status);
                        }
                        general_out = general::body(ui, styles, &facts, &mut state.general);
                    }
                    Tab::Shortcuts => {
                        let tab = &mut state.shortcuts;
                        tab.refresh();
                        let (editable, busy) = (tab.editable(), tab.busy);
                        let facts = view::Facts {
                            table: &tab.table,
                            visible: &tab.visible,
                            recording: tab.recording.as_ref(),
                            error: tab.error.as_deref(),
                            busy,
                            editable,
                        };
                        keys_out = Some(view::body(ui, styles, &facts, &mut tab.search));
                    }
                    Tab::Providers | Tab::Defaults => {
                        settings::note(ui, styles, "unbuilt", "This tab is not built yet.");
                    }
                },
                footer: |ui: &mut Ui| {
                    if shows_general {
                        general::footer(ui, styles, &facts, &mut footer_out);
                    }
                },
            },
        );
        if let Some(tab) = out.tab {
            self.set_settings_tab(tab);
        }
        if let Some(out) = keys_out {
            self.shortcuts_out(&out);
        }
        general_out.reload = footer_out.reload;
        general_out.save = footer_out.save;
        general_out.keep = banner.0;
        general_out.discard = banner.1;
        self.general_out(&general_out);
        if out.back {
            self.request_close_settings();
        }
    }

    /// What the reader did in the General tab.
    fn general_out(&mut self, out: &general::Out) {
        if *out == general::Out::default() {
            return;
        }
        // what the click changed shows in the next frame
        self.again = true;
        let state = &mut self.settings;
        if out.sounds && state.editable() {
            state.general.sounds_off = !state.general.sounds_off;
        }
        if out.dictation && state.editable() {
            state.general.dictation_on = !state.general.dictation_on;
        }
        if out.toggle_workers {
            state.general.workers_open = !state.general.workers_open;
        }
        if out.add && state.editable() {
            state.general.add_worker();
        }
        if let Some(at) = out.remove.filter(|_| state.editable()) {
            state.general.remove_worker(at);
        }
        let saved = state.snapshot.as_ref().map(|s| &s.form);
        state.general.recompute(saved);
        if out.reload {
            self.reload_settings();
        }
        if out.save {
            self.save_settings();
        }
        if out.keep {
            self.settings.general.confirming = false;
        }
        if out.discard && !self.settings.busy {
            self.discard_settings();
            self.close_settings();
        }
        if out.escaped {
            self.settings_escape();
        }
    }

    /// Puts every edit of the page back as the files say.
    fn discard_settings(&mut self) {
        let state = &mut self.settings;
        if let Some(snapshot) = &state.snapshot {
            state.general.reset(&snapshot.form);
        }
        state.general.confirming = false;
    }

    /// Reload: reads the settings file again once the reader confirmed
    /// that their edits go.
    fn reload_settings(&mut self) {
        if let Some((ticket, path)) = self.settings.begin_reload() {
            self.read_settings(ticket, path);
        }
    }

    /// Reads the settings file, off the UI thread.
    pub(crate) fn load_settings(&mut self) {
        if let Some((ticket, path)) = self.settings.begin_load() {
            self.read_settings(ticket, path);
        }
    }

    fn read_settings(&mut self, ticket: u64, path: std::path::PathBuf) {
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let spawned = std::thread::Builder::new()
            .name("settings-read".into())
            .spawn(move || {
                let answer = crate::settings::store::load(path);
                inbox.push(Mail::Settings(Answer::Loaded(ticket, answer)), &waker);
            });
        if spawned.is_err() {
            self.settings
                .loaded(ticket, Err("Cannot start a read".into()));
        }
    }

    /// Writes the edits of the General tab, off the UI thread.
    fn save_settings(&mut self) {
        let Some((ticket, snapshot, form)) = self.settings.begin_save() else {
            return;
        };
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let spawned = std::thread::Builder::new()
            .name("settings-write".into())
            .spawn(move || {
                let answer = crate::settings::store::save(&snapshot, &form);
                inbox.push(Mail::Settings(Answer::Saved(ticket, answer)), &waker);
            });
        if spawned.is_err() {
            self.settings
                .saved(ticket, Err("Cannot start a write".into()));
        }
    }

    /// Reads the shortcuts file again, off the UI thread.
    pub(crate) fn load_shortcuts(&mut self) {
        let Some((ticket, path)) = self.settings.begin_shortcuts_load() else {
            return;
        };
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let spawned = std::thread::Builder::new()
            .name("shortcuts-read".into())
            .spawn(move || {
                let answer = shortcuts::load(path);
                inbox.push(
                    Mail::Settings(Answer::Shortcuts(ticket, false, answer)),
                    &waker,
                );
            });
        if spawned.is_err() {
            self.settings
                .shortcuts_done(ticket, false, Err("Cannot start a read".into()));
        }
    }

    /// Writes `keymap` to the shortcuts file, off the UI thread.
    fn save_shortcuts(&mut self, keymap: Keymap) {
        let Some((ticket, snap, keymap)) = self.settings.begin_shortcuts_save(keymap) else {
            return;
        };
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let spawned = std::thread::Builder::new()
            .name("shortcuts-write".into())
            .spawn(move || {
                let answer = shortcuts::save(&snap, &keymap);
                inbox.push(
                    Mail::Settings(Answer::Shortcuts(ticket, true, answer)),
                    &waker,
                );
            });
        if spawned.is_err() {
            self.settings
                .shortcuts_done(ticket, true, Err("Cannot start a write".into()));
        }
    }

    /// An answer of a read or a write came back.
    pub(crate) fn settings_answer(&mut self, answer: Answer, ui: &mut Ui) {
        match answer {
            Answer::Loaded(ticket, result) => self.settings.loaded(ticket, result),
            Answer::Saved(ticket, result) => self.settings.saved(ticket, result),
            Answer::Shortcuts(ticket, saved, result) => {
                if let Some(keymap) = self.settings.shortcuts_done(ticket, saved, result) {
                    self.use_keymap(keymap, ui);
                }
            }
        }
        self.again = true;
    }

    /// Puts `keymap` in use at once: the keys of every command, the
    /// message box's rules and the menus' key equivalents, which the menu
    /// would otherwise keep running.
    fn use_keymap(&mut self, keymap: Keymap, ui: &mut Ui) {
        if keymap.encode() == self.keys.keymap().encode() {
            return;
        }
        self.keys = Keys::new(keymap);
        ui.set_menus(self.keys.menus());
    }

    /// What the reader did in the Shortcuts tab.
    fn shortcuts_out(&mut self, out: &view::Out) {
        if *out == view::Out::default() {
            return;
        }
        // what the click changed shows in the next frame
        self.again = true;
        let rows = &self.settings.shortcuts.table.rows;
        let id_of = |at: usize| rows.get(at).map(|row| row.id);
        let (record, clear, reset) = (
            out.record.and_then(id_of),
            out.clear.and_then(id_of),
            out.reset.and_then(id_of),
        );
        if let Some(id) = record {
            self.settings.shortcuts.recording = Some(Recording {
                id,
                candidate: None,
                shown: String::new(),
                error: None,
            });
        }
        if let Some(id) = clear {
            self.change_shortcut(|map| map.with(id, None));
        }
        if let Some(id) = reset {
            self.change_shortcut(|map| map.reset(id));
        }
        if out.reset_all {
            self.change_shortcut(|_| Ok(Keymap::defaults()));
        }
        if out.save
            && let Some(rec) = &self.settings.shortcuts.recording
            && let (Some(chord), None) = (rec.candidate, &rec.error)
        {
            let id = rec.id;
            self.change_shortcut(|map| map.with(id, Some(chord)));
        }
        if out.cancel {
            self.settings.shortcuts.recording = None;
        }
        if out.reload {
            self.load_shortcuts();
        }
        if out.escaped {
            self.settings_escape();
        }
    }

    /// Checks a change of the bindings as a whole and writes it.
    fn change_shortcut(
        &mut self,
        make: impl FnOnce(&Keymap) -> Result<Keymap, crate::shortcuts::Error>,
    ) {
        let tab = &mut self.settings.shortcuts;
        let Some(snap) = tab.snap.as_ref().filter(|_| !tab.busy) else {
            tab.error
                .get_or_insert_with(|| "Reload a valid shortcuts file before saving.".into());
            return;
        };
        match make(&snap.keymap) {
            Ok(keymap) => self.save_shortcuts(keymap),
            Err(error) => tab.error = Some(error.to_string()),
        }
    }

    /// Takes a key press for the recorder when one is recording and the
    /// page shows: it is the key to bind, not a command to run. A hidden
    /// page never takes keys.
    pub(crate) fn settings_takes_key(&mut self, key: &KeyEvent) -> bool {
        if !self.settings_open {
            return false;
        }
        // Cmd-S saves the General tab, as it did
        if self.settings.tab == Tab::General
            && key.state == ev_host::KeyState::Down
            && key.modifiers.meta()
            && matches!(key.key, ev_host::Key::Char { base: 's', .. })
        {
            self.save_settings();
            return true;
        }
        if self.settings.shortcuts.recording.is_none() {
            return false;
        }
        let Some(chord) = Keys::chord_of(key) else {
            return true;
        };
        self.record_chord(chord);
        true
    }

    fn record_chord(&mut self, chord: Chord) {
        let tab = &mut self.settings.shortcuts;
        let base = tab.snap.as_ref().map(|s| &s.keymap);
        let Some(rec) = &mut tab.recording else {
            return;
        };
        // the first key stays until Save or Cancel
        if rec.candidate.is_some() {
            return;
        }
        rec.error = base
            .and_then(|map| map.with(rec.id, Some(chord)).err())
            .map(|e| e.to_string());
        rec.shown = chord.to_string();
        rec.candidate = Some(chord);
    }

    /// Escape on the page: it answers the question about unsaved edits
    /// with "Keep editing", else asks to close.
    pub(crate) fn settings_escape(&mut self) {
        if self.settings.general.confirming {
            self.settings.general.confirming = false;
            self.again = true;
        } else {
            self.request_close_settings();
        }
    }

    /// Closes the page, or asks what to do with the edits that would be
    /// lost: "Keep editing" or "Discard and close".
    pub(crate) fn request_close_settings(&mut self) {
        if self.settings.blocks_close() {
            self.settings.general.confirming = true;
            self.again = true;
        } else {
            self.close_settings();
        }
    }

    /// Puts the page away: what showed under it shows again.
    pub(crate) fn close_settings(&mut self) {
        self.settings_open = false;
        self.again = true;
    }
}
