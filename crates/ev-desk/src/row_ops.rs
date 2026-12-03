//! What the sidebar row's context menu does (`chrome/rowmenu.rs`).

use ev_ui::Ui;

use crate::app::Desk;
use crate::chrome::rowmenu::{Pick, Toggle, menu};

impl Desk {
    /// Opens the menu of the row at `secondary` (a right click on it this
    /// frame), declares the open menu and applies the pick. A press
    /// outside, or a pick, closes it.
    pub(crate) fn declare_row_menu(&mut self, ui: &mut Ui, secondary: Option<usize>) {
        if let (Some(index), Some(at)) = (secondary, ui.input().pointer) {
            self.row_menu = self
                .sidebar
                .row(index)
                .and_then(|row| crate::chrome::rowmenu::RowMenu::of(&row, at));
            let origin = (self.panes.command(), self.command_resource());
            if let Some(menu) = self.row_menu.as_mut() {
                menu.origin = Some(origin);
                menu.open = self.tabs.find(&menu.key).is_some();
            }
            self.again = true;
            // a focused message box would take the Escape that closes it
            if self.row_menu.is_some() && !self.covered() {
                self.focus_feed = true;
            }
        }
        let Some(state) = self.row_menu.take() else {
            return;
        };
        let window = ui.input().size;
        let out = menu(ui, &self.styles, &state, (window.w, window.h));
        let Some(pick) = out.pick else {
            if !out.dismissed {
                self.row_menu = Some(state);
            }
            return;
        };
        self.again = true;
        match pick {
            Pick::Open => {
                if let Some(origin) = state.origin {
                    self.open_session_in(origin, &state.key);
                }
            }
            Pick::Beside => {
                if let Some((origin, resource)) = state.origin
                    && self.origin_live((origin, resource))
                {
                    self.open_session_beside(origin, &state.key);
                }
            }
            Pick::Rename => {
                if let Some(origin) = state.origin {
                    self.begin_rename(origin, &state.key, None);
                }
            }
            Pick::CopyId(order) => {
                ui.clipboard_set_at(&state.key.id, order);
            }
            Pick::CopyDirectory(order) => {
                ui.clipboard_set_at(&state.cwd, order);
            }
            Pick::Archive => self.archive(&state.key),
            Pick::ArchiveKeepWorkspace => self.archive_with_workspace_choice(&state.key, true),
            Pick::Toggle(Toggle::Read) => {
                let index = self.sidebar.seen_index().with(&state.key, state.updated_ms);
                self.sidebar.set_seen(index);
                if let (Some(persist), Some(time)) = (
                    &self.persist,
                    chrono::DateTime::from_timestamp_millis(state.updated_ms),
                ) {
                    persist.see(&state.key, time.fixed_offset());
                }
            }
            Pick::Toggle(Toggle::Unread) => {
                let index = self
                    .sidebar
                    .seen_index()
                    .unseen(&state.key, state.updated_ms);
                self.sidebar.set_seen(index);
                if let (Some(persist), Some(time)) = (
                    &self.persist,
                    chrono::DateTime::from_timestamp_millis(state.updated_ms),
                ) {
                    persist.unsee(&state.key, time.fixed_offset());
                }
            }
        }
    }
}
