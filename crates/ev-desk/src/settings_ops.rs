//! The Settings page in the window: reads and writes of its files off the
//! UI thread, how their answers reach the page, and what the reader's
//! clicks and keys on the page do.

use std::sync::Arc;

use ev_host::KeyEvent;
use ev_ui::Ui;

use crate::app::Desk;
use crate::chrome::settings::{self, general, providers, shortcuts as view};
use crate::keys::Keys;
use crate::settings::providers::{Act, Kind};
use crate::settings::shortcuts::{self, Recording};
use crate::settings::{Answer, Tab};
use crate::shortcuts::{Chord, Keymap};
use crate::wiring::Mail;

impl Desk {
    fn recovery_notice(&mut self, notice: &'static str) {
        self.settings.providers.cancel_recovery();
        self.settings.providers.set_recovery_notice(Some(notice));
        self.settings.providers.scroll_to = Some(0.0);
        self.again = true;
    }

    pub(crate) fn recover_connection(&mut self, machine: Option<Arc<str>>, connection: Arc<str>) {
        if self.panel.is_some() {
            self.leaves(None, move |desk| {
                desk.recover_connection(machine, connection);
            });
            return;
        }
        let owned = machine
            .as_deref()
            .and_then(|m| self.settings.providers.recovery_ticket(m));
        self.set_settings_open(true);
        self.settings.providers.set_recovery_notice(None);
        let Some(machine) = machine.filter(|m| !m.is_empty()) else {
            self.recovery_notice(
                "Cannot open connection settings: the originating machine is unknown.",
            );
            return;
        };
        if !self.side_machines.iter().any(|(name, _)| name == &*machine) {
            self.recovery_notice("Cannot open connection settings: that machine is not available.");
            return;
        }
        if let Err(notice) = self
            .settings
            .providers
            .guard_recovery(&machine, &connection)
        {
            self.recovery_notice(notice);
            return;
        }
        if self.settings.providers.busy && owned.is_none() {
            self.recovery_notice("Provider settings are busy. Wait for the current request before opening another connection.");
            return;
        }
        if self.settings.providers.machine.as_deref() == Some(&*machine)
            && self.settings.providers.reply.is_some()
            && !self.settings.providers.busy
        {
            if let Err(notice) = self.settings.providers.select_recovery(&connection) {
                self.recovery_notice(notice);
                return;
            }
            self.set_settings_tab(Tab::Providers);
        } else {
            self.set_settings_tab(Tab::Providers);
            let ticket = if let Some(ticket) = owned {
                ticket
            } else if let Some(ticket) = self.settings.providers.begin_load(&machine) {
                ticket
            } else {
                self.recovery_notice(
                    "Cannot replace the current provider settings edits or request.",
                );
                return;
            };
            self.settings
                .providers
                .recover_after_load(Arc::clone(&machine), connection, ticket);
            if owned.is_none() {
                self.read_providers(&machine, ticket);
            }
        }
        self.again = true;
    }

    /// The tab of the Settings page.
    pub fn settings_tab(&self) -> Tab {
        self.settings.tab
    }

    /// Shows a tab of the Settings page.
    pub fn set_settings_tab(&mut self, tab: Tab) {
        self.settings.providers.cancel_recovery();
        self.settings.providers.set_recovery_notice(None);
        if self.settings.tab != tab {
            // a recording belongs to the Shortcuts tab
            self.settings.shortcuts.recording = None;
            // the key was typed for the Providers tab
            if tab != Tab::Providers {
                self.settings.providers.dismiss_key();
            }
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

    /// Whether a read or write of the settings file, or a write of the
    /// shortcuts file, is out: when this is false after a request that
    /// was to change nothing, no worker holds anything that could still
    /// change a file.
    pub fn settings_busy(&self) -> bool {
        self.settings.busy || self.settings.shortcuts.busy
    }

    /// Whether the General tab holds edits the file does not.
    pub fn settings_dirty(&self) -> bool {
        self.settings.general.dirty
    }

    /// The page, posed for a screenshot: open on `tab`, the workers
    /// section unfolded, the second connection selected, a key being
    /// recorded that another command holds.
    #[cfg(target_os = "macos")]
    pub(crate) fn pose_settings(&mut self, tab: Tab, recording: bool) {
        self.set_settings_open(true);
        self.settings.tab = tab;
        self.settings.general.workers_open = true;
        self.settings.providers.connection = Some(1);
        if recording {
            let chord = Chord::parse("cmd-q").ok();
            let error = chord
                .and_then(|c| self.keys.keymap().with("app.settings", Some(c)).err())
                .map(|e| e.to_string());
            self.settings.shortcuts.recording = Some(Recording {
                id: "app.settings",
                candidate: chord,
                shown: chord.map(|c| c.to_string()).unwrap_or_default(),
                error,
            });
        }
        self.again = true;
    }

    /// The Providers tab posed for a key field state: opens the page and
    /// types a fake key. The state that the server's answers would wipe
    /// follows in [`Self::pose_settings_key_late`].
    #[cfg(target_os = "macos")]
    pub(crate) fn pose_settings_key(&mut self, shot: crate::auto::KeyShot) {
        use crate::auto::KeyShot;
        self.pose_settings(Tab::Providers, false);
        let state = &mut self.settings.providers;
        // the pose before this one may have left a call out and a notice
        state.busy = false;
        state.status.clear();
        state.dismiss_key();
        if shot != KeyShot::Saved {
            state.key.set_text(POSED_KEY);
        }
        state.focus_key = shot == KeyShot::Focused;
        state.reveal = shot == KeyShot::Revealed;
    }

    /// The second step, once the page was read: what the key field says.
    #[cfg(target_os = "macos")]
    pub(crate) fn pose_settings_key_late(&mut self, shot: crate::auto::KeyShot) {
        use crate::auto::KeyShot;
        let state = &mut self.settings.providers;
        // the key row and its controls are below the fold
        state.scroll_to = Some(100_000.0);
        match shot {
            KeyShot::Pending => state.busy = true,
            KeyShot::Saved => crate::settings::providers::KEY_SAVED.clone_into(&mut state.status),
            KeyShot::Failed => {
                "The server refused the key (invalid_key).".clone_into(&mut state.status);
            }
            _ => {}
        }
        self.again = true;
    }

    /// Whether what the posed page shows has been read: the files, and the
    /// machine's providers on the tabs that show them.
    #[cfg(target_os = "macos")]
    pub(crate) fn settings_ready(&self) -> bool {
        let state = &self.settings;
        let files = !state.busy
            && (state.snapshot.is_some() || !state.status.is_empty())
            && !state.shortcuts.busy
            && state.shortcuts.snap.is_some();
        let providers = !matches!(state.tab, Tab::Providers | Tab::Defaults)
            || (!state.providers.busy && state.providers.reply.is_some());
        files && providers
    }

    /// The machine the Providers and Defaults tabs show.
    pub fn providers_machine(&self) -> Option<&str> {
        self.settings.providers.machine.as_deref()
    }

    /// What the Providers and Defaults tabs say: the last call's words.
    pub fn providers_status(&self) -> &str {
        &self.settings.providers.status
    }

    /// Whether a read or write of the machine's configuration is out.
    pub fn providers_busy(&self) -> bool {
        self.settings.providers.busy
    }

    /// Whether those tabs hold edits the machine's server does not.
    pub fn providers_dirty(&self) -> bool {
        self.settings.providers.dirty
    }

    /// How many characters the API key field holds, and how many steps its
    /// undo history holds: what a test asks without reading the key.
    pub fn providers_key(&self) -> (usize, usize) {
        let key = &self.settings.providers.key;
        (key.text().chars().count(), key.undo_steps())
    }

    /// The answers of reads and writes the page has taken, applied or
    /// dropped as stale. A reader that waits for an answer it expects to
    /// change nothing waits for this to move.
    pub fn settings_consumed(&self) -> u64 {
        self.settings.consumed
    }

    /// Declares the page, and asks for the first read of the files when
    /// the page shows for the first time.
    // the page's four tabs, in one frame, then what each did
    #[allow(clippy::too_many_lines)]
    pub(crate) fn declare_settings(&mut self, ui: &mut Ui) {
        if self.settings.needs_load() {
            self.load_settings();
        }
        if !self.settings.shortcuts.asked {
            self.load_shortcuts();
        }
        if self.settings.shortcuts.table.rows.is_empty() {
            self.settings.shortcuts.show(self.keys.keymap());
        }
        let tab = self.settings.tab;
        let scroll_to = self.settings.providers.scroll_to.take();
        if matches!(tab, Tab::Providers | Tab::Defaults)
            && self.settings.providers.needs_load()
            && !self.settings.providers.recovery_pending()
            && self.settings.providers.recovery_notice().is_none()
            && let Some(machine) = self.settings_machine()
        {
            self.load_providers(&machine);
        }
        // Settings is a tab: it fits the pane it shows in
        let width = self.settings_width.unwrap_or_else(|| self.page_width(ui));
        let stacked = !settings::roomy(width);
        let styles = &self.styles;
        let machines = &self.side_machines;
        let mut page = Page {
            state: &mut self.settings,
            general: general::Out::default(),
            footer: general::Out::default(),
            banner: (false, false),
            keys: None,
            providers: None,
            act: None,
        };
        let out = settings::frame(
            ui,
            styles,
            tab,
            &mut page,
            settings::Parts {
                scroll_to,
                width,
                body: |ui: &mut Ui, page: &mut Page, content_width: f32| {
                    if let Some(notice) = page.state.providers.recovery_notice() {
                        settings::note(ui, styles, "recovery-notice", notice);
                    }
                    if page.state.general.confirming {
                        page.banner = general::banner(
                            ui,
                            styles,
                            page.state.busy || page.state.shortcuts.writing,
                        );
                    }
                    match tab {
                        Tab::General => {
                            let state = &mut *page.state;
                            let facts = general::Facts {
                                editable: state.editable(),
                                busy: state.busy,
                                status: status_of(&state.status, state.general.dirty),
                                confirming: state.general.confirming,
                                dirty: state.general.dirty,
                                conflict: state.general.conflict,
                            };
                            if state.snapshot.is_none() {
                                settings::note(ui, styles, "status", facts.status);
                            }
                            page.general = general::body(ui, styles, &facts, &mut state.general);
                        }
                        Tab::Shortcuts => {
                            let tab = &mut page.state.shortcuts;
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
                            page.keys = Some(view::body(ui, styles, &facts, &mut tab.search));
                        }
                        Tab::Providers | Tab::Defaults => {
                            page.providers = Some(providers::body(
                                ui,
                                styles,
                                machines,
                                tab == Tab::Defaults,
                                content_width,
                                &mut page.state.providers,
                            ));
                        }
                    }
                },
                footer: |ui: &mut Ui, page: &mut Page| match tab {
                    Tab::General => {
                        let facts = general_facts(page.state);
                        general::footer(ui, styles, &facts, stacked, &mut page.footer);
                    }
                    Tab::Providers | Tab::Defaults => {
                        page.act = providers::footer(ui, styles, &page.state.providers, stacked);
                    }
                    Tab::Shortcuts => {}
                },
            },
        );
        let Page {
            general: mut general_out,
            footer: footer_out,
            banner,
            keys: keys_out,
            providers: providers_out,
            act,
            ..
        } = page;
        self.settings.edge = out.edge;
        // the strip was declared with the last frame's answer
        if out.scrolled != self.settings.scrolled {
            self.settings.scrolled = out.scrolled;
            self.again = true;
        }
        if let Some(tab) = out.tab {
            self.set_settings_tab(tab);
        }
        if let Some(out) = keys_out {
            self.shortcuts_out(&out);
        }
        if let Some(out) = providers_out {
            self.providers_out(out.act.or(act), out.changed);
        } else if act.is_some() {
            self.providers_out(act, false);
        }
        general_out.reload = footer_out.reload;
        general_out.save = footer_out.save;
        general_out.keep = banner.0;
        general_out.discard = banner.1;
        self.general_out(&general_out);
        if out.back {
            self.request_close_settings();
        }
        self.sync_menus(ui);
    }

    /// A full-window page's width this frame: the window's less the
    /// sidebar's.
    pub(crate) fn page_width(&self, ui: &Ui) -> f32 {
        let side = if self.sidebar_open {
            self.sidebar_width
        } else {
            0.0
        };
        ui.input().size.w - side
    }

    /// Whether a full-window page shows, scrolled: content sits under
    /// the strip.
    pub(crate) fn page_scrolled(&self) -> bool {
        self.settings_scrolled()
            || self.archives.as_ref().is_some_and(|a| a.scrolled)
            || self.machine_page.as_ref().is_some_and(|m| m.scrolled)
    }

    /// Whether the Settings page shows, scrolled: content sits under the
    /// strip.
    pub(crate) fn settings_scrolled(&self) -> bool {
        self.settings_open && self.archives.is_none() && self.settings.scrolled
    }

    /// In the paint, which sees the frame's layout: asks for one more
    /// frame when the page's footer hairline was decided from a layout
    /// that no longer holds (the content grew or shrank in this frame).
    pub(crate) fn check_settings_edge(&self, cx: &mut ev_ui::PaintCx) {
        if self.settings_open
            && self.archives.is_none()
            && self
                .settings
                .edge
                .is_some_and(|e| e.stale(|id| cx.rect(id)))
        {
            cx.request_frame();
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
        if out.discard && !self.settings.busy && !self.settings.shortcuts.writing {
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
            if state.general.reload_confirm {
                // Reload's question was about these edits
                state.status.clear();
            }
            state.general.reset(&snapshot.form);
        }
        state.general.confirming = false;
        state.providers.discard();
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

    /// The machine the Providers and Defaults tabs open on: the local
    /// one, else the first the sidebar lists.
    fn settings_machine(&self) -> Option<String> {
        let names = || self.side_machines.iter().map(|(name, _)| name);
        names()
            .find(|name| *name == "local")
            .or_else(|| names().next())
            .cloned()
    }

    /// Reads the provider configuration of `machine` from its server.
    fn load_providers(&mut self, machine: &str) {
        let Some(ticket) = self.settings.providers.begin_load(machine) else {
            return;
        };
        self.read_providers(machine, ticket);
    }

    fn read_providers(&mut self, machine: &str, ticket: u64) {
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        self.wiring.hub().provider_settings(machine, move |answer| {
            inbox.push(
                Mail::Settings(Answer::Providers(ticket, Kind::Load, answer)),
                &waker,
            );
        });
    }

    /// What the reader did in the Providers or the Defaults tab.
    fn providers_out(&mut self, act: Option<Act>, changed: bool) {
        if act.is_none() && !changed {
            return;
        }
        self.again = true;
        self.settings.providers.cancel_recovery();
        self.settings.providers.set_recovery_notice(None);
        let state = &mut self.settings.providers;
        let editable = !state.busy;
        let Some(act) = act else {
            state.recompute();
            return;
        };
        match act {
            Act::Machine(at) => {
                // the chip that is already selected asks for nothing
                if let Some((name, _)) = self.side_machines.get(at).cloned()
                    && self.settings.providers.machine.as_deref() != Some(name.as_str())
                {
                    self.load_providers(&name);
                }
                return;
            }
            Act::Select(i) if editable => state.select(i),
            Act::Add(at) if editable => state.add(at),
            Act::Remove if editable => state.remove(),
            Act::Choose(role, id) if editable => state.choose(role, &id),
            Act::Toggle(role) if editable => state.toggle(role),
            Act::Set(role, field, text) if editable => state.roles[role][field].set_text(&text),
            Act::Discard if editable => state.discard(),
            Act::Save => {
                self.save_providers();
                return;
            }
            Act::Auth(source) => {
                self.set_login(source);
                return;
            }
            Act::ClearKey => {
                state.dismiss_key();
            }
            Act::Reveal => {
                state.reveal = !state.reveal;
            }
            Act::SetKey => {
                self.set_key();
                return;
            }
            Act::Reload => {
                self.reload_providers();
                return;
            }
            _ => {}
        }
        self.settings.providers.recompute();
    }

    /// Reload: asks a second click when edits would go.
    fn reload_providers(&mut self) {
        let state = &mut self.settings.providers;
        if state.busy {
            return;
        }
        if state.blocks_close() && !state.confirm_reload {
            state.confirm_reload = true;
            state.status =
                "Reload will discard your edits. Click Confirm reload to continue.".into();
            return;
        }
        if let Some(machine) = state.machine.clone() {
            state.dirty = false;
            self.load_providers(&machine);
        }
    }

    /// Writes the edits to the machine's server: the connections too on
    /// the machine this viewer's server runs on, the defaults alone
    /// anywhere else.
    fn save_providers(&mut self) {
        let state = &mut self.settings.providers;
        if state.invalid_budget {
            state.status = "Enter a whole-number budget before saving.".into();
            return;
        }
        let (Some(machine), Some(reply)) = (state.machine.clone(), state.reply.clone()) else {
            return;
        };
        if !state.dirty || !state.can_set_defaults() {
            return;
        }
        let manage = state.manage();
        let config = state.form();
        let Some(ticket) = state.begin_call() else {
            return;
        };
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let revision = reply.snapshot.revision.clone();
        let done = move |answer| {
            inbox.push(
                Mail::Settings(Answer::Providers(ticket, Kind::Save, answer)),
                &waker,
            );
        };
        if manage {
            self.wiring
                .hub()
                .put_provider_settings(&machine, &revision, config, done);
        } else {
            self.wiring
                .hub()
                .put_provider_defaults(&machine, &revision, config.defaults, done);
        }
    }

    /// Automatic or Log out of the selected connection.
    fn set_login(&mut self, source: ev_protocol::providers::AuthSource) {
        if !self.settings.providers.key.is_empty() {
            self.settings.providers.status =
                "Set the key you typed, or clear it, before changing the login.".into();
            return;
        }
        self.send_auth(source, String::new(), Kind::Auth, None);
    }

    /// Set key: sends what the secret field holds, without the spaces
    /// around it (a pasted newline is one). The field keeps the text until
    /// the server says it was saved. Text still being composed by an input
    /// method is not part of the key: Set key refuses until it is
    /// committed, rather than finalize it on the reader's behalf.
    fn set_key(&mut self) {
        let state = &mut self.settings.providers;
        if state.key.composition().is_some() {
            "Finish the text being composed in the key field, then set the key."
                .clone_into(&mut state.status);
            return;
        }
        let key = state.key.text().trim().to_owned();
        if key.is_empty() {
            "Type the key first: the field is empty or holds only spaces."
                .clone_into(&mut state.status);
            return;
        }
        // an edit after this is another key
        let sent = state.key.revision();
        self.send_auth(
            ev_protocol::providers::AuthSource::Key,
            key,
            Kind::Key,
            Some(sent),
        );
    }

    /// Asks the machine's server to change the login of the selected
    /// connection. `key` goes to the request and to the closure that
    /// removes it from an error's words; the page keeps no copy.
    fn send_auth(
        &mut self,
        source: ev_protocol::providers::AuthSource,
        key: String,
        kind: Kind,
        sent: Option<u64>,
    ) {
        let state = &mut self.settings.providers;
        if !state.manage() {
            return;
        }
        if state.dirty {
            state.status = "Save connection changes before changing authentication.".into();
            return;
        }
        let (Some(machine), Some(reply)) = (state.machine.clone(), state.reply.clone()) else {
            return;
        };
        let Some(id) = state
            .connection
            .and_then(|i| state.draft.connections.get(i))
            .map(|c| c.id.clone())
        else {
            return;
        };
        // a key goes only to the connection it was typed for: the list
        // may have changed under the selection since
        if kind == Kind::Key && state.key_for.as_deref() != Some(id.as_str()) {
            "The key was typed for another connection. Clear it and type it again."
                .clone_into(&mut state.status);
            return;
        }
        let Some(ticket) = state.begin_call() else {
            return;
        };
        // an edit after the call began is another key
        state.key_sent = sent;
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let secret = key.clone();
        self.wiring.hub().set_provider_auth(
            &machine,
            &reply.snapshot.revision,
            &id,
            source,
            key,
            move |answer| {
                inbox.push(
                    Mail::Settings(Answer::Providers(
                        ticket,
                        kind,
                        crate::settings::providers::redact(answer, &secret),
                    )),
                    &waker,
                );
            },
        );
    }

    /// An answer of a read or a write came back.
    pub(crate) fn settings_answer(&mut self, answer: Answer, ui: &mut Ui) {
        match answer {
            Answer::Loaded(ticket, result) => {
                if let Some(enabled) = self.settings.loaded(ticket, result)
                    && let Some(dictation) = &mut self.dictation
                {
                    dictation.apply(enabled);
                }
            }
            Answer::Saved(ticket, result) => {
                if let Some(enabled) = self.settings.saved(ticket, result)
                    && let Some(dictation) = &mut self.dictation
                {
                    dictation.apply(enabled);
                }
            }
            Answer::Providers(ticket, kind, result) => {
                let recovery = self.settings.providers.take_recovery_load(ticket, kind);
                let success = result.is_ok();
                self.settings.providers.answered(ticket, kind, result);
                self.settings.consumed += 1;
                if let Some(target) = recovery
                    && self.settings_open
                    && self.settings.tab == Tab::Providers
                    && self.settings.providers.machine.as_deref() == Some(&*target.machine)
                {
                    if success {
                        if let Err(notice) = self
                            .settings
                            .providers
                            .guard_recovery(&target.machine, &target.connection)
                            .and_then(|()| {
                                self.settings.providers.select_recovery(&target.connection)
                            })
                        {
                            self.recovery_notice(notice);
                        }
                    } else {
                        self.recovery_notice("Could not read this machine's provider settings. No connection was selected.");
                    }
                }
            }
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
        self.push_menus(ui);
    }

    /// Sends the menus to the host: with the keymap's key equivalents,
    /// or with none while a key is being recorded, so that the menu does
    /// not claim the key the reader presses to bind.
    fn push_menus(&mut self, ui: &mut Ui) {
        ui.set_menus(self.menu_items());
    }

    pub(crate) fn menu_items(&self) -> Vec<ev_host::Menu> {
        let mut menus = self.local.as_ref().map_or_else(
            || self.keys.menus(),
            |workspace| {
                self.keys
                    .local_menus(workspace.target.kind == crate::local::Kind::Directory)
            },
        );
        if self.menus_plain {
            for item in menus.iter_mut().flat_map(|menu| &mut menu.items) {
                if let ev_host::MenuItem::Item { shortcut, .. } = item {
                    *shortcut = None;
                }
            }
        }
        menus
    }

    /// Keeps the host's menus in step with the recording: a page that is
    /// away holds no recording, and none means the menus' keys are back.
    pub(crate) fn sync_menus(&mut self, ui: &mut Ui) {
        if !self.settings_open {
            self.settings.shortcuts.recording = None;
        }
        let recording = self.settings.shortcuts.recording.is_some();
        if recording != self.menus_plain {
            self.menus_plain = recording;
            self.push_menus(ui);
        }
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
            // a save waits for the question about unsaved edits and for
            // what is out, as the Save button does
            if self.settings.editable() {
                self.save_settings();
            }
            return true;
        }
        if self.settings.tab != Tab::Shortcuts {
            return false;
        }
        let Some(rec) = &self.settings.shortcuts.recording else {
            return false;
        };
        if !rec.takes(key) {
            return false;
        }
        if let Some(chord) = Keys::chord_of(key) {
            self.record_chord(chord);
        }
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
        self.settings.shortcuts.recording = None;
        self.settings.providers.dismiss_key();
        self.set_settings_open(false);
        self.again = true;
    }
}

/// The key the key poses type: a fake, never a secret.
#[cfg(target_os = "macos")]
const POSED_KEY: &str = "fake-key-0000-not-a-secret";

/// What the parts of a frame of the page share: the state they read and
/// what the reader did in each.
struct Page<'a> {
    state: &'a mut crate::settings::State,
    general: general::Out,
    footer: general::Out,
    banner: (bool, bool),
    keys: Option<view::Out>,
    providers: Option<providers::Out>,
    act: Option<Act>,
}

/// The footer's words: what the last action said, else whether edits wait.
fn status_of(status: &str, dirty: bool) -> &str {
    if !status.is_empty() {
        status
    } else if dirty {
        "Unsaved changes"
    } else {
        "Preferences for this viewer"
    }
}

/// What the General tab shows besides its edits.
fn general_facts(state: &crate::settings::State) -> general::Facts<'_> {
    general::Facts {
        editable: state.editable(),
        busy: state.busy,
        status: status_of(&state.status, state.general.dirty),
        confirming: state.general.confirming,
        dirty: state.general.dirty,
        conflict: state.general.conflict,
    }
}
