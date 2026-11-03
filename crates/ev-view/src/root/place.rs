//! Refresh advisory placement facts for empty-state creation suggestions.

use super::Root;
use crate::placement;

impl Root {
    /// Places every project again from the last listing and the
    /// reader's choices.
    pub(super) fn replace_projects(&mut self) {
        // the sidebar may be hidden when the empty pane next needs these facts.
        self.facts.borrow_mut().take();
        if let Ok(machines) = &self.machines {
            self.placements = placement::all(machines, &self.prefs.projects);
        }
    }
}
