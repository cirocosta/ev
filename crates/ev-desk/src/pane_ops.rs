//! Application ownership stays in the registries; panes own all selection.

use ev_live::SessionKey;

use crate::app::Desk;
use crate::panes::{Arrangement, Axis, Pane, PaneId, Resource};
use crate::views::Body;
use ev_ui::{EventCx, Geometry, Id};

pub(crate) type Origin = (PaneId, Option<Resource>);

pub(crate) fn pane_scope(pane: PaneId) -> Id {
    Id::new("pane").with(pane.serial())
}
pub(crate) fn pane_node(pane: PaneId) -> Id {
    Id::within(pane_scope(pane), Id::new("pane-root"))
}
pub(crate) fn resource_node(resource: Resource) -> Id {
    Id::within(resource_scope(resource), Id::new("resource-root"))
}
pub(crate) fn resource_scope(resource: Resource) -> Id {
    match resource {
        Resource::Session(serial) => Id::new("tab").with(serial),
        Resource::View(serial) => Id::new("view").with(serial),
        Resource::Page(serial) => Id::new("page").with(serial),
    }
}

pub(crate) fn details_visible(workbench: &crate::workbench::Workbench, owner: &SessionKey) -> bool {
    workbench.details.contains(owner)
}

pub(crate) fn facts_visible(workbench: &crate::workbench::Workbench, owner: &SessionKey) -> bool {
    workbench.facts.contains(owner)
}

impl Desk {
    pub fn panes(&self) -> &Arrangement {
        &self.panes
    }

    pub(crate) fn command_resource(&self) -> Option<Resource> {
        self.panes
            .pane(self.panes.command())
            .and_then(Pane::selected)
    }

    pub(crate) fn origin_live(&self, (pane, resource): Origin) -> bool {
        self.panes
            .pane(pane)
            .is_some_and(|pane| pane.selected() == resource)
    }

    pub(crate) fn resource_origin(&self, resource: Resource) -> Option<Origin> {
        let pane = self.panes.placement(resource)?;
        self.origin_live((pane, Some(resource)))
            .then_some((pane, Some(resource)))
    }

    pub(crate) fn resource_owner(&self, resource: Resource) -> Option<&SessionKey> {
        match resource {
            Resource::Session(serial) => self
                .tabs
                .find_serial(serial)
                .and_then(|at| self.tabs.get(at))
                .map(|tab| &tab.key),
            Resource::View(serial) => self
                .views
                .get(serial)
                .filter(|view| !matches!(view.body, crate::views::Body::Review(_)))
                .map(|view| &view.owner),
            Resource::Page(_) => None,
        }
    }

    pub(crate) fn resource_exists(&self, resource: Resource) -> bool {
        match resource {
            Resource::Session(serial) => self.tabs.find_serial(serial).is_some(),
            Resource::View(serial) => self.views.get(serial).is_some(),
            Resource::Page(serial) => self.pages.kind(serial).is_some(),
        }
    }

    /// Projects only the command selection for legacy command/API readers.
    pub(crate) fn derive_selection(&mut self) {
        let selected = self.command_resource();
        self.named_assistants
            .selection((self.panes.command(), selected));
        if let Some(request) = self.preview_return
            && (request.pane != self.panes.command()
                || selected != Some(Resource::View(request.preview))
                || self.covered())
        {
            self.preview_return = None;
        }
        // a page (Home, Settings) leaves the last conversation active, as
        // it was when pages covered the column: commands and the menus
        // still name it, though it does not show
        if !matches!(selected, Some(Resource::Page(serial)) if self.pages.kind(serial) != Some(crate::pages::Page::Pending))
        {
            let owner = selected
                .and_then(|resource| self.resource_owner(resource))
                .and_then(|owner| self.tabs.find(owner));
            self.tabs.derive_active(owner);
        }
        self.views.shown = match selected.filter(|_| !self.covered()) {
            Some(Resource::View(serial)) => Some(serial),
            _ => None,
        };
        let page = match selected {
            Some(Resource::Page(serial)) => self.pages.kind(serial),
            _ => None,
        };
        let settings_open = page == Some(crate::pages::Page::Settings);
        if self.settings_open && !settings_open {
            self.settings.providers.cancel_recovery();
        }
        self.settings_open = settings_open;
        self.home_shown = page == Some(crate::pages::Page::Home);
    }

    /// Registers a new view after its owner's last tab in the originating pane.
    pub(crate) fn register_view(&mut self, serial: u64) {
        self.register_view_in(self.panes.command(), serial);
    }

    pub(crate) fn register_view_in(&mut self, pane: PaneId, serial: u64) {
        let resource = Resource::View(serial);
        if self.panes.placement(resource).is_some() {
            return;
        }
        let Some(view) = self.views.get(serial) else {
            return;
        };
        let after = self.panes.pane(pane).and_then(|pane| {
            pane.tabs()
                .iter()
                .rev()
                .copied()
                .find(|resource| self.resource_owner(*resource) == Some(&view.owner))
        });
        self.panes.insert_after(pane, resource, after);
        self.claim_resource(resource);
    }

    /// Places a new companion beside its conversation, or beside the origin
    /// when the conversation has no tab.
    pub(crate) fn place_new_companion(&mut self, origin: PaneId, serial: u64) {
        let resource = Resource::View(serial);
        let conversation = self
            .resource_owner(resource)
            .and_then(|owner| self.tabs.find(owner))
            .and_then(|at| self.tabs.get(at))
            .and_then(|tab| self.panes.placement(Resource::Session(tab.serial)))
            .unwrap_or(origin);
        if self.panes.beside(conversation, resource).is_some() {
            self.claim_resource(resource);
        }
    }

    /// Registry removals have already passed their close guards.
    pub(crate) fn reconcile_panes(&mut self) {
        let removed: Vec<Resource> = self
            .panes
            .panes()
            .iter()
            .flat_map(|pane| pane.tabs().iter().copied())
            .filter(|resource| !self.resource_exists(*resource))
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
        let (tabs, views, pages) = (&self.tabs, &self.views, &self.pages);
        self.content_focus.retain(|(resource, _)| match resource {
            Resource::Session(serial) => tabs.find_serial(*serial).is_some(),
            Resource::View(serial) => views.get(*serial).is_some(),
            Resource::Page(serial) => pages.kind(*serial).is_some(),
        });
        self.derive_selection();
    }

    pub(crate) fn select_resource(&mut self, resource: Resource) -> bool {
        if !self.resource_exists(resource) {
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
            Resource::Page(serial)
                if self.pages.kind(serial) == Some(crate::pages::Page::Settings) =>
            {
                self.set_settings_open(true);
            }
            Resource::Page(_) => {
                self.panes.select(resource);
                self.derive_selection();
            }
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

    pub(crate) fn run_pane(&mut self, action: crate::keys::PaneAction) {
        use crate::keys::PaneAction;
        use crate::panes::Direction;
        if self.covered()
            || self.preview.is_some()
            || self.palette.is_some()
            || self.expansion.blocked()
        {
            return;
        }
        let origin = self.panes.command();
        let selected = self.command_resource();
        match action {
            PaneAction::Beside => {
                if let Some(resource) = selected {
                    self.panes.beside(origin, resource);
                }
            }
            PaneAction::Next => self.panes.focus_step(Direction::Next),
            PaneAction::Previous => self.panes.focus_step(Direction::Previous),
            PaneAction::MoveNext => {
                if let Some(resource) = selected {
                    self.panes.move_tab(resource, Direction::Next);
                }
            }
            PaneAction::MovePrevious => {
                if let Some(resource) = selected {
                    self.panes.move_tab(resource, Direction::Previous);
                }
            }
            PaneAction::ReorderPrevious | PaneAction::ReorderNext => {
                if let Some(resource) = selected {
                    self.panes.reorder(
                        resource,
                        if action == PaneAction::ReorderPrevious {
                            Direction::Previous
                        } else {
                            Direction::Next
                        },
                    );
                }
            }
            PaneAction::Merge => {
                self.panes.merge(origin);
            }
            PaneAction::Swap => {
                self.panes.swap(origin, Direction::Next);
            }
            PaneAction::Widen | PaneAction::Narrow => {
                let step = if action == PaneAction::Widen {
                    40.0
                } else {
                    -40.0
                };
                let layout = &self.workbench.layout;
                if let Some(rect) = layout.pane(origin) {
                    let horizontal = || {
                        layout.dividers.iter().filter(|divider| {
                            divider.key.axis == Axis::Horizontal
                                && divider.line.y < rect.y + rect.h
                                && divider.line.y + divider.line.h > rect.y
                        })
                    };
                    let adjacent = horizontal()
                        .find(|divider| (divider.line.x - (rect.x + rect.w)).abs() < 0.01)
                        .map(|divider| (*divider, step))
                        .or_else(|| {
                            horizontal()
                                .find(|divider| (divider.line.x - rect.x).abs() < 0.01)
                                .map(|divider| (*divider, -step))
                        });
                    if let Some((split, delta)) = adjacent
                        && self.panes.freeze(layout)
                    {
                        self.panes.resize(split, delta);
                    }
                }
            }
        }
        self.workbench.reveal_command(self.panes.command());
        self.tabs_changed();
        self.restore_selected_focus();
    }

    pub(crate) fn close_resource(&mut self, resource: Resource) {
        match resource {
            Resource::Session(serial) => {
                if let Some(at) = self.tabs.find_serial(serial) {
                    self.close_tab(at);
                }
            }
            Resource::View(serial) => self.close_view(serial),
            Resource::Page(serial) => match self.pages.kind(serial) {
                Some(crate::pages::Page::Home) => self.close_start(),
                Some(crate::pages::Page::Pending) => self.close_pending_start(serial),
                Some(crate::pages::Page::Settings) => {
                    if self.settings.blocks_close() {
                        // show the confirmation even when Settings is hidden
                        self.set_settings_open(true);
                    }
                    self.request_close_settings();
                }
                None => {}
            },
        }
    }

    pub(crate) fn session_wake(
        &self,
        tab: &crate::tabs::Tab<crate::feed::FeedTab>,
    ) -> Option<&'static str> {
        if self.resource_visible(Resource::Session(tab.serial)) {
            if tab.data.stale() {
                return Some("feed");
            }
            if tab.data.search_ready() {
                return Some("search");
            }
        } else if tab.data.composer.waits_to_send() && tab.data.unseen() {
            // first: the facts on screen can be the same while the session
            // became ready to take the message
            return Some("held");
        } else if !self.covered() && facts_visible(&self.workbench, &tab.key) {
            if tab
                .data
                .facts_stale(details_visible(&self.workbench, &tab.key))
            {
                return Some("facts");
            }
        } else if tab.data.watched() && tab.data.glance_stale() {
            return Some("glance");
        }
        None
    }

    pub(crate) fn resource_visible(&self, resource: Resource) -> bool {
        !self.covered()
            && self
                .panel
                .as_ref()
                .is_none_or(crate::panel::Panel::on_screen)
            && self.workbench.is_visible(resource)
    }

    pub(crate) fn presented_pane(&self, cx: &EventCx, target: Option<Id>) -> Option<PaneId> {
        self.pane_in(cx.geometry(), target)
    }

    pub(crate) fn pane_in(&self, geometry: Geometry<'_>, target: Option<Id>) -> Option<PaneId> {
        let mut node = geometry.get(target?)?;
        loop {
            if let Some(pane) = self
                .panes
                .panes()
                .iter()
                .find(|pane| pane_node(pane.id()) == node.id())
            {
                return Some(pane.id());
            }
            node = geometry.node(node.parent()?)?;
        }
    }

    pub(crate) fn pane_input(
        &mut self,
        cx: &mut EventCx,
        target: Option<Id>,
        event: &ev_host::Event,
    ) {
        if self.covered() || self.expansion.blocked() {
            return;
        }
        let pointer = matches!(event, ev_host::Event::Pointer(pointer)
            if pointer.kind == ev_host::PointerKind::Down
                && pointer.button.is_none_or(|button| button == ev_host::Button::Left));
        let keyboard = matches!(event, ev_host::Event::Key(_) | ev_host::Event::Text(..));
        if !(pointer || keyboard) {
            return;
        }
        let Some(pane) = self.presented_pane(cx, target) else {
            return;
        };
        let remember = keyboard
            || matches!(event, ev_host::Event::Pointer(pointer)
                if pointer.kind == ev_host::PointerKind::Down
                    && pointer.button.is_none_or(|button| button == ev_host::Button::Left)
                    && target.and_then(|id| cx.geometry().get(id)).is_some_and(|node| node.focusable()));
        if remember
            && let (Some(resource), Some(target)) = (self.presented_resource(cx, target), target)
        {
            if let Some((_, node)) = self
                .content_focus
                .iter_mut()
                .find(|(id, _)| *id == resource)
            {
                *node = target;
            } else {
                self.content_focus.push((resource, target));
            }
        }
        if pointer
            && target == Some(pane_node(pane))
            && let ev_host::Event::Pointer(pointer) = event
            && pointer.position.1 < crate::theme::height::STRIP
            && pointer
                .button
                .is_none_or(|button| button == ev_host::Button::Left)
        {
            Self::press_on_bar(cx, pointer);
            cx.handled();
            return;
        }
        if pointer && self.panes.command() != pane {
            self.panes.focus(pane);
            self.tabs_changed();
            cx.request_frame();
        }
        if pointer {
            self.workbench
                .acknowledge_pointer(self.panes.command(), self.command_resource());
        }
        if keyboard && target != self.focused.at && self.follow_focus(cx.geometry(), target) {
            cx.request_frame();
        }
    }

    pub(crate) fn presented_resource(&self, cx: &EventCx, target: Option<Id>) -> Option<Resource> {
        self.resource_in(cx.geometry(), target)
    }

    #[cfg(feature = "probe")]
    pub fn probe_presented_resource_at(
        &self,
        geometry: Geometry<'_>,
        point: ev_draw::geom::Point,
    ) -> Option<Resource> {
        self.presented_resource_at(geometry, point)
    }

    pub(crate) fn presented_resource_at(
        &self,
        geometry: Geometry<'_>,
        point: ev_draw::geom::Point,
    ) -> Option<Resource> {
        if geometry.hit(point).is_some_and(|node| node.in_float()) {
            return None;
        }
        self.panes.selected().find(|&resource| {
            geometry
                .get(resource_node(resource))
                .is_some_and(|node| node.rect().intersect(node.clip()).contains(point))
        })
    }

    pub(crate) fn resource_in(
        &self,
        geometry: Geometry<'_>,
        target: Option<Id>,
    ) -> Option<Resource> {
        let mut node = geometry.get(target?)?;
        loop {
            let resource = self
                .panes
                .selected()
                .find(|resource| resource_node(*resource) == node.id());
            if resource.is_some() {
                return resource;
            }
            node = geometry.node(node.parent()?)?;
        }
    }

    /// Follows an actual focus transition; explicit navigation requests stay separate.
    pub(crate) fn follow_focus(&mut self, geometry: Geometry<'_>, target: Option<Id>) -> bool {
        let Some(pane) = self.pane_in(geometry, target) else {
            return false;
        };
        if let Some(resource) = self.resource_in(geometry, target)
            && self.panes.placement(resource) != Some(pane)
        {
            return false;
        }
        if self.panes.command() == pane || self.covered() || self.expansion.blocked() {
            return false;
        }
        self.panes.focus(pane);
        self.tabs_changed();
        true
    }

    pub(crate) fn restore_selected_focus(&mut self) {
        if let Some(resource) = self.command_resource()
            && let Some((_, node)) = self.content_focus.iter().find(|(id, _)| *id == resource)
        {
            self.restore_to = Some(*node);
            self.restore_focus = true;
        } else {
            self.focus_selected();
        }
    }

    /// A remembered control may have disappeared while Find or another
    /// pane held the keyboard. Fall back to the expanded composer if it
    /// is declared in this build, without changing ordinary tab selection.
    pub(crate) fn restore_selected_draft(&self, ui: &mut ev_ui::Ui) -> bool {
        let Some(Resource::Session(serial)) = self.command_resource() else {
            return false;
        };
        self.tabs
            .find_serial(serial)
            .and_then(|at| self.tabs.get(at))
            .and_then(|tab| tab.data.composer.draft.as_ref())
            .is_some_and(|draft| ui.restore_control(draft.host.editor().node(), None))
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
            Some(Resource::Page(_)) => {
                if self.home_shown
                    && let Some(start) = &mut self.start
                {
                    start.focus = true;
                }
            }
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
