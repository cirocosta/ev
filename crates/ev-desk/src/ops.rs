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
use crate::wiring::Mail;

/// How long a second launch's id is waited for, listed or not.
const PENDING_FOR: Duration = Duration::from_secs(120);
/// The least time between two searches of the directory for such an id.
const SCAN_EVERY: Duration = Duration::from_secs(1);

/// A session a second launch named that no machine lists yet.
pub(crate) struct Pending {
    pub(crate) id: String,
    pub(crate) exact: bool,
    pub(crate) until: Time,
}

/// The sessions the directory lists for the ids: the first match of each.
pub(crate) fn find(snap: &DirectorySnap, wants: &[(String, bool)]) -> Vec<SessionKey> {
    let mut found: Vec<Option<SessionKey>> = vec![None; wants.len()];
    for summary in &snap.rows {
        for ((id, exact), slot) in wants.iter().zip(&mut found) {
            let hit = if *exact {
                *summary.key.id == **id
            } else {
                summary.key.id.starts_with(id.as_str())
            };
            if hit && slot.is_none() {
                *slot = Some(summary.key.clone());
            }
        }
        if found.iter().all(Option::is_some) {
            break;
        }
    }
    found.into_iter().flatten().collect()
}

impl Desk {
    // -- tabs -----------------------------------------------------------

    /// Makes the session's tab and activates it; does not do the
    /// bookkeeping of a change (`tabs_changed`).
    pub(crate) fn open_tab(&mut self, key: &SessionKey) {
        let restore: Restore = self.restored.session(key);
        let (cx, styles, hub) = (&self.cx, self.styles, self.wiring.hub());
        let opened = self
            .tabs
            .open(key, |_| FeedTab::open(hub, cx, styles, key, &restore));
        if let Some(evicted) = opened.evicted {
            evicted.data.release(self.wiring.hub());
        }
    }

    /// Opens the session in a tab, or shows its tab.
    pub fn open_session(&mut self, key: &SessionKey) {
        self.open_tab(key);
        self.settings_open = false;
        self.tabs_changed();
    }

    /// Shows the tab at `index`.
    pub fn activate_tab(&mut self, index: usize) {
        self.tabs.activate(index);
        self.settings_open = false;
        self.tabs_changed();
    }

    /// Closes the tab at `index`; the follow stays warm in the hub for a
    /// reopen.
    pub fn close_tab(&mut self, index: usize) {
        if let Some(tab) = self.tabs.close(index) {
            tab.data.release(self.wiring.hub());
            self.tabs_changed();
        }
    }

    /// What follows any change of the tabs: watch the slots on screen,
    /// remember the tabs, show the new header.
    pub(crate) fn tabs_changed(&mut self) {
        self.again = true;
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
    }

    /// The tab whose feed is on screen: the active one, unless the
    /// Settings page covers it.
    pub(crate) fn shown_tab(&self) -> Option<usize> {
        self.tabs.active().filter(|_| !self.settings_open)
    }

    /// Runs what a key or a menu item asks for.
    pub fn run(&mut self, action: Action) {
        match action {
            Action::Quit => self.quit(),
            Action::ToggleSidebar => self.toggle_sidebar(),
            Action::CloseTab => {
                if let Some(at) = self.tabs.active() {
                    self.close_tab(at);
                }
            }
            Action::ReopenTab => {
                if let Some(key) = self.tabs.reopen() {
                    self.open_session(&key);
                }
            }
            Action::NextTab => {
                self.tabs.next();
                self.activate_current();
            }
            Action::PreviousTab => {
                self.tabs.previous();
                self.activate_current();
            }
            Action::GoTab(n) => {
                if self.tabs.activate_nth(usize::from(n)) {
                    self.activate_current();
                }
            }
            Action::Settings => self.settings_open = true,
        }
    }

    pub(crate) fn activate_current(&mut self) {
        self.settings_open = false;
        self.tabs_changed();
    }

    /// Shows or hides the sidebar.
    pub fn toggle_sidebar(&mut self) {
        self.again = true;
        self.sidebar_open = !self.sidebar_open;
        self.remember_layout();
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
        self.shutdown();
        self.quit_requested = true;
        if self.exit_on_quit {
            std::process::exit(0);
        }
    }

    /// Writes the records and releases the instance: before the process
    /// ends.
    pub fn shutdown(&mut self) {
        self.remember_draft();
        self.remember_layout();
        if let Some(persist) = self.persist.take()
            && let Err(error) = persist.flush()
        {
            eprintln!("ev-desk: {error}");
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
        if id.is_empty() {
            return;
        }
        self.pending.push(Pending {
            id: id.to_owned(),
            exact,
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
                Mail::Found(keys) => {
                    self.scanning = false;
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
        let wants: Vec<(String, bool)> = self
            .pending
            .iter()
            .map(|p| (p.id.clone(), p.exact))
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

    /// Brings the window to the front.
    ///
    /// The host's public API has no call for it (`ev_host::Window` can
    /// minimize and go full screen, not activate), so this counts the ask
    /// and does nothing else. Fill it in when the host grows
    /// `Window::activate`; it is the one place the application needs it.
    pub(crate) fn bring_forward(&mut self) {
        self.activations += 1;
    }
}
