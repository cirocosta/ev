//! Application ownership stays in the registries; panes own all selection.

use ev_live::SessionKey;

use crate::app::Desk;
use crate::panes::{Arrangement, Pane, PaneId, Resource};
use crate::views::Body;

impl Desk {
    pub fn panes(&self) -> &Arrangement {
        &self.panes
    }

    pub(crate) fn command_resource(&self) -> Option<Resource> {
        self.panes
            .pane(self.panes.command())
            .and_then(Pane::selected)
    }

    pub(crate) fn resource_owner(&self, resource: Resource) -> Option<&SessionKey> {
        match resource {
            Resource::Session(serial) => self
                .tabs
                .find_serial(serial)
                .and_then(|at| self.tabs.get(at))
                .map(|tab| &tab.key),
            Resource::View(serial) => self.views.get(serial).map(|view| &view.owner),
        }
    }

    /// Projects only the command selection for legacy command/API readers.
    pub(crate) fn derive_selection(&mut self) {
        let selected = self.command_resource();
        let owner = selected
            .and_then(|resource| self.resource_owner(resource))
            .and_then(|owner| self.tabs.find(owner));
        self.tabs.derive_active(owner);
        self.views.shown = match selected {
            Some(Resource::View(serial)) => Some(serial),
            _ => None,
        };
    }

    /// Registers a new view after its owner's last tab in the originating pane.
    pub(crate) fn register_view(&mut self, serial: u64) {
        let resource = Resource::View(serial);
        if self.panes.placement(resource).is_some() {
            return;
        }
        let Some(view) = self.views.get(serial) else {
            return;
        };
        let pane = self.panes.command();
        let after = self.panes.pane(pane).and_then(|pane| {
            pane.tabs()
                .iter()
                .rev()
                .copied()
                .find(|resource| self.resource_owner(*resource) == Some(&view.owner))
        });
        self.panes.insert_after(pane, resource, after);
    }

    /// Registry removals have already passed their close guards.
    pub(crate) fn reconcile_panes(&mut self) {
        let removed: Vec<Resource> = self
            .panes
            .panes()
            .iter()
            .flat_map(|pane| pane.tabs().iter().copied())
            .filter(|resource| self.resource_owner(*resource).is_none())
            .collect();
        for resource in removed {
            self.panes.remove(resource);
        }
        let unplaced: Vec<u64> = self
            .views
            .iter()
            .filter(|view| self.panes.placement(Resource::View(view.serial)).is_none())
            .map(|view| view.serial)
            .collect();
        for serial in unplaced {
            self.register_view(serial);
        }
        self.derive_selection();
    }

    pub(crate) fn select_resource(&mut self, resource: Resource) -> bool {
        if self.resource_owner(resource).is_none() {
            return false;
        }
        if let Resource::View(serial) = resource {
            self.register_view(serial);
        }
        if !self.panes.select(resource) {
            return false;
        }
        self.derive_selection();
        true
    }

    pub(crate) fn show_resource(&mut self, resource: Resource) {
        match resource {
            Resource::Session(serial) => {
                if let Some(at) = self.tabs.find_serial(serial) {
                    self.activate_tab(at);
                }
            }
            Resource::View(serial) => self.show_view(serial),
        }
    }

    pub(crate) fn forget_view(&mut self, serial: u64, owner: Option<&SessionKey>) {
        let resource = Resource::View(serial);
        let pane = self.panes.placement(resource);
        let selected = pane
            .and_then(|pane| self.panes.pane(pane))
            .is_some_and(|pane| pane.selected() == Some(resource));
        let command = self.command_resource() == Some(resource);
        self.panes.remove(resource);
        if selected
            && let (Some(pane), Some(owner)) = (pane, owner)
            && let Some(tab) = self.tabs.find(owner).and_then(|at| self.tabs.get(at))
        {
            self.panes.select_in(pane, Resource::Session(tab.serial));
        }
        self.derive_selection();
        if command {
            self.focus_selected();
        }
    }

    pub(crate) fn focus_selected(&mut self) {
        match self.command_resource() {
            Some(Resource::Session(serial)) => {
                if let Some(tab) = self
                    .tabs
                    .find_serial(serial)
                    .and_then(|at| self.tabs.get_mut(at))
                    && tab.data.composer.draft.is_none()
                {
                    tab.data.composer.focus();
                }
            }
            Some(Resource::View(serial)) => match self.views.get(serial).map(|view| &view.body) {
                Some(Body::File(_)) => {
                    if let Some(tab) = self.views.file_mut(serial) {
                        tab.focus = true;
                    }
                }
                Some(Body::Terminal(_)) => {
                    if let Some(tab) = self.views.term_mut(serial) {
                        tab.request_focus();
                    }
                }
                Some(_) => self.focus_view = true,
                None => {}
            },
            None => {}
        }
    }

    /// An explicit placement action keeps its captured origin even if focus moved.
    pub fn open_session_beside(&mut self, origin: PaneId, key: &SessionKey) {
        if self.panes.pane(origin).is_none() || self.covered() {
            return;
        }
        let resource = self.ensure_tab(key);
        self.panes.beside(origin, resource);
        self.tabs_changed();
        self.focus_selected();
    }
}
