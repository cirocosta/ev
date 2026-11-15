//! The Settings page in the window: reads of the settings file off the UI
//! thread and how their answers reach the page.

use std::sync::Arc;

use ev_ui::Ui;

use crate::app::Desk;
use crate::chrome::settings;
use crate::settings::{Answer, Tab};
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

    /// The answers of reads and writes the page has taken, applied or
    /// dropped as stale. A reader that waits for an answer it expects to
    /// change nothing waits for this to move.
    pub fn settings_consumed(&self) -> u64 {
        self.settings.consumed
    }

    /// Declares the page, and asks for the first read of the file when
    /// the page shows for the first time.
    pub(crate) fn declare_settings(&mut self, ui: &mut Ui) {
        if self.settings.needs_load() {
            self.load_settings();
        }
        let tab = self.settings.tab;
        let state = &self.settings;
        let styles = &self.styles;
        let out = settings::frame(ui, styles, tab, |ui| match tab {
            Tab::General => settings::note(ui, styles, "status", &state.status),
            Tab::Providers | Tab::Defaults | Tab::Shortcuts => {
                settings::note(ui, styles, "unbuilt", "This tab is not built yet.");
            }
        });
        if let Some(tab) = out.tab {
            self.set_settings_tab(tab);
        }
        if out.back {
            self.close_settings();
        }
    }

    /// Reads the settings file again, off the UI thread.
    pub(crate) fn load_settings(&mut self) {
        let Some((ticket, path)) = self.settings.begin_load() else {
            return;
        };
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let reply = (Arc::clone(&inbox), waker.clone());
        let spawned = std::thread::Builder::new()
            .name("settings-read".into())
            .spawn(move || {
                let answer = crate::settings::store::load(path);
                reply
                    .0
                    .push(Mail::Settings(Answer::Loaded(ticket, answer)), &reply.1);
            });
        if spawned.is_err() {
            self.settings
                .loaded(ticket, Err("Cannot start a read".into()));
        }
    }

    /// An answer of a read or a write came back.
    pub(crate) fn settings_answer(&mut self, answer: Answer) {
        match answer {
            Answer::Loaded(ticket, result) => self.settings.loaded(ticket, result),
        }
        self.again = true;
    }

    /// Escape on the page.
    pub(crate) fn settings_escape(&mut self) {
        self.close_settings();
    }

    /// Puts the page away: what showed under it shows again.
    pub(crate) fn close_settings(&mut self) {
        self.settings_open = false;
        self.again = true;
    }
}
