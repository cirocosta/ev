//! The machine page in the window: it opens in place of the session
//! area, watches the machine's memory while it shows, and closes with
//! "Back to app" or when another page takes the window.

use std::sync::Arc;

use ev_live::MemoryScope;
use ev_ui::Ui;

use crate::app::Desk;
use crate::chrome::machine::{self, MachinePage};
use crate::memory_ops::Owner;

impl Desk {
    /// Opens the page of `machine` in place of the session area. Another
    /// machine's page is replaced; the Archives page closes.
    pub fn open_machine_page(&mut self, machine: &str) {
        if self
            .machine_page
            .as_ref()
            .is_some_and(|p| *p.machine == *machine)
        {
            return;
        }
        self.close_archives();
        self.close_project_page();
        self.settings_open = false;
        self.machine_page = Some(MachinePage {
            machine: machine.into(),
            memory: crate::chrome::memory::Panel::default(),
            scrolled: false,
        });
        self.again = true;
    }

    /// Closes the machine page: its watch ends.
    pub fn close_machine_page(&mut self) {
        if self.machine_page.take().is_some() {
            self.again = true;
        }
    }

    /// The machine whose page shows.
    pub fn machine_page(&self) -> Option<&str> {
        self.machine_page.as_ref().map(|p| &*p.machine)
    }

    /// Keeps the page's memory up to date while it shows; another page
    /// that took the window closes it.
    pub(crate) fn sync_machine_page(&mut self) {
        if self.machine_page.is_none() {
            return;
        }
        if self.settings_open || self.start.is_some() || self.archives.is_some() {
            self.close_machine_page();
            return;
        }
        let hub = self.wiring.hub();
        if let Some(page) = self.machine_page.as_mut() {
            let scope = MemoryScope::Machine(Arc::clone(&page.machine));
            page.memory.show_scope(hub, &scope);
            page.memory.sync();
        }
    }

    /// Whether the page's memory has rows it has not shown.
    pub(crate) fn machine_page_wants_frame(&self) -> bool {
        self.machine_page.as_ref().is_some_and(|p| p.memory.stale())
    }

    /// Declares the page in the main column.
    pub(crate) fn declare_machine_page(&mut self, ui: &mut Ui) {
        let width = self.page_width(ui);
        let Some(page) = self.machine_page.as_mut() else {
            return;
        };
        let mut out = machine::declare(ui, &self.styles, &mut self.marks, page, width);
        // the strip was declared with the last frame's answer
        if out.scrolled != page.scrolled {
            page.scrolled = out.scrolled;
            self.again = true;
        }
        if let Some((from, area)) = out.marks {
            self.mark_clips.push((from, usize::MAX, area));
        }
        let owner = Owner::Machine(Arc::clone(&page.machine));
        if let Some(send) = out.memory.take() {
            self.memory_send(&owner, send);
        }
        if out.back {
            self.close_machine_page();
        }
    }
}
