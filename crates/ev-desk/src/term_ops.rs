//! What the window does with terminal tabs: open one, show one, close
//! one, and follow what the data plane reports of them. The tabs
//! themselves are in [`term_tabs`](crate::term_tabs).

use ev_live::SessionKey;
use ev_ui::Ui;

use crate::app::Desk;

impl Desk {
    /// The session a new terminal belongs to: the one on screen.
    fn terminal_owner(&mut self) -> Option<SessionKey> {
        let owner = self.active_key().cloned();
        if owner.is_none() {
            self.notify(
                "No session open: open a session first, a terminal starts in its column".to_owned(),
            );
        }
        owner
    }

    /// Whether the session is closed (archived): its own journal says so
    /// when its tab is open (read from the slot: a covered feed is not
    /// synced), and the directory when it lists it.
    pub(crate) fn session_closed(&self, key: &SessionKey) -> bool {
        if self
            .tabs
            .iter()
            .find(|tab| tab.key == *key)
            .is_some_and(|tab| tab.data.slot().load().closed)
        {
            return true;
        }
        let closed = |directory: &ev_live::DirectorySnap| {
            directory
                .session(key)
                .is_some_and(|s| s.status == ev_live::SessionStatus::Closed)
        };
        let directory = self.wiring.directory();
        if directory.generation() == self.dir_taken {
            return closed(self.sidebar.snapshot());
        }
        let current = directory.load();
        let result = closed(&current);
        self.wiring.hub().retire(current);
        result
    }

    /// Open Terminal: shows the live terminal of the session on screen,
    /// or starts one when it has none.
    pub fn open_terminal(&mut self) {
        let Some(owner) = self.terminal_owner() else {
            return;
        };
        // a terminal that cannot take input is not the one to show
        let live = self
            .terms()
            .of(&owner)
            .find(|tab| tab.snapshot().status.is_live())
            .map(|tab| tab.serial);
        match live {
            Some(serial) => self.show_terminal(serial),
            None => self.start_terminal(&owner),
        }
    }

    /// New Terminal: another shell for the session on screen.
    pub fn new_terminal(&mut self) {
        if let Some(owner) = self.terminal_owner() {
            self.start_terminal(&owner);
        }
    }

    fn start_terminal(&mut self, owner: &SessionKey) {
        self.open_terminal_in(self.panes.command(), owner, true);
    }

    pub(crate) fn open_terminal_in(
        &mut self,
        origin: crate::panes::PaneId,
        owner: &SessionKey,
        new: bool,
    ) {
        if self.panes.pane(origin).is_none() {
            return;
        }
        let live = (!new)
            .then(|| {
                self.views
                    .term_iter()
                    .find(|tab| tab.session == *owner && tab.snapshot().status.is_live())
                    .map(|tab| tab.serial)
            })
            .flatten();
        if let Some(serial) = live {
            self.show_terminal(serial);
            return;
        }
        if self.session_closed(owner) {
            self.notify("A closed session takes no new terminal".to_owned());
            return;
        }
        let serial = self
            .views
            .open_term(self.wiring.hub(), &self.cx, owner, None, self.dark);
        self.register_view_in(origin, serial);
        self.show_terminal(serial);
        self.terminals_changed();
    }

    /// Shows the terminal tab `serial` over its session and gives it the
    /// keyboard.
    pub fn show_terminal(&mut self, serial: u64) {
        let Some(_) = self.views.term(serial) else {
            return;
        };
        self.set_settings_open(false);
        self.drop_start();
        self.select_resource(crate::panes::Resource::View(serial));
        self.views.show_term(serial);
        // the focus is saved with the tabs, also when the session was
        // already the one on screen
        self.terminals_changed();
        self.sync_watches();
        self.again = true;
    }

    /// Closes the terminal tab `serial`: it goes at once and the shell
    /// ends in the background.
    pub fn close_terminal(&mut self, serial: u64) {
        // a refused close leaves the tab, with the reason on its line
        let owner = self.views.get(serial).map(|view| view.owner.clone());
        if self.views.close_term(serial).is_ok() {
            self.forget_view(serial, owner.as_ref());
        }
        self.leave_closed_terminal();
        self.terminals_changed();
        self.sync_watches();
        self.again = true;
    }

    /// When the terminal on screen went, shows the conversation it sat
    /// under, which is the active one while a view is on screen, as closing
    /// any shown view does.
    fn leave_closed_terminal(&mut self) {
        if self.views.take_left_shown() && !self.tabs.is_empty() {
            self.reconcile_panes();
            self.focus_selected();
        }
    }

    /// Attaches the terminal `id` of the session on screen and shows it:
    /// it only looks, and a server that does not have it says so in the
    /// tab.
    pub fn attach_terminal(&mut self, id: &str) {
        let Some(owner) = self.terminal_owner() else {
            return;
        };
        let serial = self
            .views
            .open_term(self.wiring.hub(), &self.cx, &owner, Some(id), self.dark);
        self.show_terminal(serial);
        self.terminals_changed();
    }

    /// Types `text` into the terminal on screen, as the grid does.
    pub fn terminal_text(&mut self, text: &str) {
        if let Some(tab) = self.views.shown_term() {
            let _ = tab.send_text(text);
        }
    }

    /// Attaches the terminals the records keep, each to the terminal the
    /// server has under its id: a tab restores by looking, and a server
    /// that lost the terminal says so in the tab. Nothing is started.
    pub(crate) fn restore_terminals(&mut self) {
        let kept = self.restored.terminals.clone();
        let mut serials = Vec::with_capacity(kept.len());
        for (owner, id) in &kept {
            serials.push(self.views.open_term(
                self.wiring.hub(),
                &self.cx,
                owner,
                Some(id),
                self.dark,
            ));
        }
        let shown = self.restored.terminal_active.and_then(|at| serials.get(at));
        // a launch into Settings (or onto a page) is not undone by the
        // terminal that had the focus: it comes back in the background
        if let Some(&serial) = shown.filter(|_| !self.covered()) {
            self.show_terminal(serial);
        }
        if !kept.is_empty() {
            self.terminals_changed();
        }
    }

    /// The terminals changed in a way the records keep.
    pub(crate) fn terminals_changed(&mut self) {
        self.reconcile_panes();
        self.tabs_dirty = true;
        self.again = true;
        // the next frame activates demand for the newly visible terminal.
        self.cx.waker.wake();
    }

    /// Takes what the data plane published of the terminals, once a
    /// frame, and says what needs saying.
    pub(crate) fn sync_terminals(&mut self) {
        // the server closes a session's terminals when it is archived: its
        // tabs go, and no close is sent for what is already gone
        let closed: Vec<SessionKey> = self
            .views
            .term_sessions()
            .filter(|key| self.session_closed(key))
            .cloned()
            .collect();
        let archived =
            !closed.is_empty() && self.views.retain_term_sessions(|key| !closed.contains(key));
        if archived {
            self.sync_watches();
            self.terminals_changed();
        }
        let changed = self.views.sync_terms();
        for (id, why) in changed.uncertain {
            self.notify(format!(
                "Terminal close uncertain: {id}: {why}; the tab was restored in the background. Close it again to retry."
            ));
        }
        self.leave_closed_terminal();
        if changed.ids {
            self.terminals_changed();
        }
        let covered = self.covered();
        let workbench = &self.workbench;
        self.views.sync_term_watches(|serial| {
            !covered
                && workbench
                    .visible
                    .contains(&crate::panes::Resource::View(serial))
        });
    }

    /// Declares the page of the terminal on screen.
    pub(crate) fn term_page(&mut self, ui: &mut Ui, serial: u64) {
        let page = self
            .views
            .declare_term(ui, &self.styles, &self.keys, serial);
        if page.reconnect {
            self.views.reconnect_term(serial);
            self.again = true;
        }
    }
}
