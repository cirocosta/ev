//! One viewer connection owns only this notebook's live Desk resources.

use std::time::Duration;

use ev_host::{BrowserCommand, BrowserError, BrowserId, BrowserPlacement, Time};
use ev_live::SessionKey;
use ev_protocol::viewer_browser as wire;
use ev_ui::EventCx;

use super::{BrowserTab, Load, grant::Grant};
use crate::app::Desk;
use crate::pane_ops::pane_node;
use crate::panes::{Arrangement, Pane, PaneId, Resource};
use crate::views::{Body, Views};

pub(super) struct Notebook {
    pub(super) id: u64,
    pub(super) owner: SessionKey,
    pub(super) active: BrowserId,
    pub(super) grant: Grant,
    members: Vec<BrowserId>,
    selecting: Option<Switch>,
    closed_member: Option<(BrowserId, PaneId)>,
}

#[derive(Clone, Copy)]
struct Switch {
    request: u64,
    destination: BrowserId,
    previous: (PaneId, Resource),
    deadline: Time,
}

impl Switch {
    fn ready(self, load: Option<Load>, now: Time) -> Result<bool, wire::Outcome> {
        match load {
            Some(Load::Ready) => Ok(true),
            Some(Load::Loading) if now < self.deadline => Ok(false),
            Some(Load::Loading) => Err(wire::Outcome::TimedOut),
            Some(Load::Failed) | None => Err(wire::Outcome::Unknown),
        }
    }

    fn restore_selection(self, desk: &mut Desk) -> bool {
        let (pane, previous) = self.previous;
        let destination = Resource::View(self.destination.0);
        previous != destination
            && desk.panes.pane(pane).and_then(Pane::selected) == Some(destination)
            && desk.select_browser_tab(pane, previous)
    }
}

impl Notebook {
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn new(id: u64, owner: SessionKey, first: BrowserId) -> Self {
        Self {
            id,
            owner,
            active: first,
            grant: Grant::default(),
            members: vec![first],
            selecting: None,
            closed_member: None,
        }
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn live_view(&self, views: &Views) -> Option<u64> {
        std::iter::once(self.active)
            .chain(self.members.iter().copied())
            .find(|&id| tab(views, id, self.id, &self.owner).is_some())
            .map(|id| id.0)
    }

    pub(super) fn member_closing(&mut self, id: BrowserId, pane: PaneId) {
        if self.active == id {
            self.closed_member = Some((id, pane));
        }
    }

    pub(super) fn member_failed(&mut self, id: BrowserId) {
        if id == self.active && self.selecting.is_none_or(|switch| switch.destination != id) {
            self.grant.content_stopped();
        }
    }

    pub(super) fn advance(
        &mut self,
        desk: &mut Desk,
        cx: &mut EventCx,
        placements: &[BrowserPlacement],
        window_visible: bool,
    ) -> bool {
        // Desk reconciled the bounded native ID list before placement.
        self.members
            .retain(|id| desk.native_browsers.open.contains(id));
        if self.members.is_empty() {
            return false;
        }
        let visible = |id| window_visible && placements.iter().any(|p| p.id == id);
        self.grant.suppress_hidden(visible);

        let selection = self.selecting.take();
        // A tool switch resolves its exact destination after placement.
        if selection.is_none()
            && !visible(self.active)
            && let Some(next) = self.replacement(&desk.panes, |id| {
                visible(id)
                    && tab(&desk.views, id, self.id, &self.owner)
                        .is_some_and(|tab| tab.load == Load::Ready)
            })
        {
            // Even a hidden survivor needs a new lease before its reveal.
            self.activate(cx, next);
        }
        let ready = || {
            visible(self.active)
                && tab(&desk.views, self.active, self.id, &self.owner)
                    .is_some_and(|tab| tab.load == Load::Ready)
        };
        let dispatch = self.grant.advance(
            cx,
            &self.members,
            ready,
            (desk.wiring.hub(), &desk.inbox, &desk.cx.waker),
            &self.owner,
        );
        if let Some(switch) = selection
            && self.grant.commands_allowed()
        {
            let id = switch.destination;
            let load = tab(&desk.views, id, self.id, &self.owner)
                .filter(|_| visible(id))
                .map(|tab| tab.load);
            match switch.ready(load, cx.now()) {
                Ok(true) if self.activate(cx, id) => {
                    self.grant
                        .respond(switch.request, wire::Reply::TabSelected { tab: handle(id) });
                }
                Ok(false) => {
                    self.selecting = Some(switch);
                    cx.request_frame_at(switch.deadline);
                }
                failure => {
                    if switch.restore_selection(desk) {
                        desk.tabs_changed();
                        cx.request_frame();
                    }
                    self.grant.refuse(
                        switch.request,
                        failure.err().unwrap_or(wire::Outcome::Unknown),
                    );
                }
            }
        }
        if let Some(dispatch) = dispatch {
            if selection.is_none()
                && !self.grant.has_pending_reply()
                && self.visible_target(&dispatch.command, visible)
                && self.grant.commands_allowed()
            {
                self.dispatch(desk, cx, dispatch);
            } else {
                self.grant
                    .refuse(dispatch.ticket, wire::Outcome::NotDispatched);
            }
        }
        true
    }

    fn replacement(
        &self,
        panes: &Arrangement,
        eligible: impl Fn(BrowserId) -> bool,
    ) -> Option<BrowserId> {
        let old_pane = self
            .closed_member
            .filter(|(id, _)| *id == self.active)
            .map(|(_, pane)| pane);
        let selected = panes
            .placement(Resource::View(self.active.0))
            .or(old_pane)
            .and_then(|pane| panes.pane(pane))
            .and_then(Pane::selected);
        if let Some(Resource::View(id)) = selected {
            let id = BrowserId(id);
            if self.members.contains(&id) {
                // A deliberate selection owns the target even before its
                // document is ready. It must never route a read to another pane.
                return (id != self.active).then_some(id);
            }
        }
        self.members
            .iter()
            .copied()
            .find(|&id| eligible(id))
            .or_else(|| {
                if self.members.contains(&self.active) {
                    None
                } else {
                    self.members.first().copied()
                }
            })
    }

    fn activate(&mut self, cx: &mut EventCx, next: BrowserId) -> bool {
        if next == self.active {
            return true;
        }
        if self.grant.commands_allowed()
            && (cx
                .browser_command(next, BrowserCommand::TakeControl)
                .is_err()
                || cx
                    .browser_command(next, BrowserCommand::ReturnToAgent)
                    .is_err())
        {
            self.grant.content_stopped();
            cx.request_frame();
            return false;
        }
        self.active = next;
        self.closed_member = None;
        cx.request_frame();
        true
    }

    fn dispatch(&mut self, desk: &mut Desk, cx: &mut EventCx, dispatch: wire::Dispatch) {
        let result = match &dispatch.command {
            wire::Command::Tabs => Some(wire::Reply::Tabs {
                tabs: self
                    .members
                    .iter()
                    .filter_map(|&id| {
                        let tab = tab(&desk.views, id, self.id, &self.owner)?;
                        Some(wire::Tab {
                            tab: handle(id),
                            title: tab.title.clone(),
                            active: id == self.active,
                        })
                    })
                    .collect(),
            }),
            wire::Command::TabNew => self
                .open_tab(desk, cx)
                .map(|id| wire::Reply::TabAdded { tab: handle(id) }),
            wire::Command::TabSwitch { tab } => {
                if let Some(id) = self.member(tab)
                    && let Some(previous) = select(desk, cx, id)
                {
                    self.selecting = Some(Switch {
                        request: dispatch.ticket,
                        destination: id,
                        previous,
                        deadline: cx.now() + Duration::from_secs(3),
                    });
                    desk.tabs_changed();
                    cx.request_frame();
                    return;
                }
                None
            }
            wire::Command::TabClose { tab } => self.close_tab(desk, cx, tab),
            _ => {
                self.grant.dispatch(cx, self.active, dispatch);
                return;
            }
        };
        match result {
            Some(reply) => self.grant.respond(dispatch.ticket, reply),
            None => self
                .grant
                .refuse(dispatch.ticket, wire::Outcome::NotDispatched),
        }
    }

    fn visible_target(&self, command: &wire::Command, visible: impl Fn(BrowserId) -> bool) -> bool {
        visible(self.active)
            || matches!(command, wire::Command::TabSwitch { tab } if self.member(tab).is_some_and(visible))
    }

    fn member(&self, handle: &str) -> Option<BrowserId> {
        let id = BrowserId(wire::tab_id(handle)?);
        self.members.contains(&id).then_some(id)
    }

    fn open_tab(&mut self, desk: &mut Desk, cx: &mut EventCx) -> Option<BrowserId> {
        if desk.native_browsers.open.len() >= ev_host::MAX_BROWSER_TABS.min(wire::MAX_TABS) {
            return None;
        }
        let pane = desk.panes.placement(Resource::View(self.active.0))?;
        let browser = BrowserTab::at(ev_host::BROWSER_REVIEW_URL, Some(self.id));
        let id = BrowserId(desk.add_view(&self.owner, Body::Browser(Box::new(browser))));
        let view = desk.views.list.last_mut().expect("just added browser view");
        let Body::Browser(tab) = &mut view.body else {
            unreachable!("new view is the browser we added");
        };
        if tab.send_command(cx, id).is_err()
            || cx
                .browser_command(id, BrowserCommand::ReturnToAgent)
                .is_err()
        {
            let _ = cx.browser_command(id, BrowserCommand::Close);
            desk.views.remove(id.0);
            return None;
        }
        desk.native_browsers.open.push(id);
        desk.register_view_in(pane, id.0);
        self.members.push(id);
        desk.tabs_changed();
        cx.request_frame();
        Some(id)
    }

    fn close_tab(
        &mut self,
        desk: &mut Desk,
        cx: &mut EventCx,
        handle: &str,
    ) -> Option<wire::Reply> {
        let id = self.member(handle)?;
        if self.members.len() == 1 {
            return Some(wire::Reply::Failed {
                outcome: wire::Outcome::LastTab,
            });
        }
        match cx.browser_command(id, BrowserCommand::Close) {
            Ok(()) | Err(BrowserError::Missing) => (),
            Err(_) => return None,
        }
        desk.native_browsers.open.retain(|&other| other != id);
        let pane = desk.panes.placement(Resource::View(id.0));
        desk.views.remove(id.0);
        desk.panes.remove(Resource::View(id.0));
        self.members.retain(|&other| other != id);
        if self.active == id {
            let next = self
                .members
                .iter()
                .copied()
                .find(|next| desk.panes.placement(Resource::View(next.0)) == pane)
                .unwrap_or(self.members[0]);
            let _ = select(desk, cx, next);
            self.activate(cx, next);
        }
        desk.tabs_changed();
        cx.request_frame();
        Some(wire::Reply::TabClosed {
            tab: handle.to_owned(),
        })
    }
}

fn handle(id: BrowserId) -> String {
    format!("{:016x}", id.0)
}

fn tab<'a>(
    views: &'a Views,
    id: BrowserId,
    notebook: u64,
    owner: &SessionKey,
) -> Option<&'a BrowserTab> {
    let view = views.get(id.0)?;
    match &view.body {
        Body::Browser(tab) if tab.notebook == Some(notebook) && view.owner == *owner => Some(tab),
        _ => None,
    }
}

fn select(desk: &mut Desk, cx: &EventCx, id: BrowserId) -> Option<(PaneId, Resource)> {
    let resource = Resource::View(id.0);
    let pane = desk.panes.placement(resource)?;
    let previous = desk.panes.pane(pane)?.selected()?;
    let shown = cx
        .geometry()
        .get(pane_node(pane))
        .is_some_and(|node| !node.rect().intersect(node.clip()).is_empty());
    (shown && desk.select_browser_tab(pane, resource)).then_some((pane, previous))
}

impl Desk {
    fn select_browser_tab(&mut self, pane: PaneId, resource: Resource) -> bool {
        if !self.panes.select_in(pane, resource) {
            return false;
        }
        self.derive_selection();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::View;

    #[test]
    fn offscreen_active_tab_allows_only_a_switch_to_a_visible_member() {
        let [a, b, outsider] = [BrowserId(1), BrowserId(2), BrowserId(3)];
        let mut book = Notebook::new(5, SessionKey::new("local", "one"), a);
        book.members.push(b);
        let visible = |id| id == b || id == outsider;
        let switch = |id| wire::Command::TabSwitch { tab: handle(id) };

        assert!(book.visible_target(&switch(b), visible));
        assert!(!book.visible_target(&switch(b), |_| false));
        for command in [
            wire::Command::Snapshot,
            wire::Command::Tabs,
            wire::Command::TabNew,
            wire::Command::TabClose { tab: handle(b) },
            switch(a),
            switch(outsider),
        ] {
            assert!(!book.visible_target(&command, visible), "{command:?}");
        }
    }

    #[test]
    fn switching_defers_reply_until_the_visible_page_is_ready() {
        let deadline = Time::from_nanos(300);
        let switch = Switch {
            request: 1,
            destination: BrowserId(2),
            previous: (
                crate::panes::Arrangement::default().command(),
                Resource::View(1),
            ),
            deadline,
        };
        let early = Time::from_nanos(8);
        assert_eq!(switch.ready(Some(Load::Loading), early), Ok(false));
        assert_eq!(switch.ready(Some(Load::Ready), early), Ok(true));
        assert_eq!(
            switch.ready(Some(Load::Failed), early),
            Err(wire::Outcome::Unknown)
        );
        assert_eq!(switch.ready(None, early), Err(wire::Outcome::Unknown));
        assert_eq!(
            switch.ready(Some(Load::Loading), deadline),
            Err(wire::Outcome::TimedOut)
        );
    }

    fn desk_with_session() -> (Desk, SessionKey) {
        use std::sync::{Arc, atomic::AtomicBool};

        use ev_draw::arena::{Arena, HeapBlocks};
        use ev_draw::atlas::Atlas;
        use ev_draw::text::{FixedShaper, ShapeCache, Shaper};
        use ev_host::{Appearance, Waker};
        use ev_ui::{Context, surface::Pool};

        let params = ev_live::Params {
            sessions: 1,
            replay_events: 8,
            ..ev_live::Params::default()
        };
        let (mut setup, firehose) = crate::showcase::setup(params, 1);
        firehose.pause_live();
        setup.images = Some(ev_draw::image::ImageStore::new());
        let owner = setup.open[0].clone();
        let shaper: Arc<dyn Shaper> = Arc::new(FixedShaper);
        let atlas = Atlas::default();
        let arena = Arena::new(Arc::new(HeapBlocks::new()), 1 << 16);
        let context = Context {
            shapes: Arc::new(ShapeCache::new(1 << 16)),
            pool: Arc::new(Pool::inline(
                Arc::clone(&shaper),
                atlas.clone(),
                arena.clone(),
            )),
            shaper,
            atlas,
            arena,
            scale: 1.0,
            waker: Waker::new(Arc::new(AtomicBool::new(false)), Arc::new(|| {})),
            appearance: Appearance::Dark,
        };
        (Desk::new(&context, setup), owner)
    }

    #[test]
    fn close_tab_targets_the_tool_selected_browser() {
        let (mut desk, owner) = desk_with_session();
        let pane = desk.panes.command();
        let session = desk
            .tabs
            .get(desk.tabs.find(&owner).unwrap())
            .unwrap()
            .serial;
        let open = |desk: &mut Desk| {
            let body = Body::Browser(Box::new(BrowserTab::at(
                ev_host::BROWSER_REVIEW_URL,
                Some(5),
            )));
            desk.push_view_in(pane, &owner, body)
        };
        let first = open(&mut desk);
        let second = open(&mut desk);
        desk.show_view(first);
        assert_eq!(desk.views.shown, Some(first));
        let switch = Switch {
            request: 1,
            destination: BrowserId(second),
            previous: (pane, Resource::View(first)),
            deadline: Time::default(),
        };
        assert!(desk.select_browser_tab(pane, Resource::View(second)));
        assert!(switch.restore_selection(&mut desk));
        assert_eq!(desk.views.shown, Some(first));
        assert!(!switch.restore_selection(&mut desk));
        assert!(desk.select_browser_tab(pane, Resource::View(second)));
        assert_eq!(desk.panes.command(), pane);
        desk.run(crate::keys::Action::CloseTab);
        assert!(desk.views.get(first).is_some());
        assert!(desk.views.get(second).is_none());
        assert_eq!(desk.command_resource(), Some(Resource::Session(session)));
    }

    #[test]
    fn human_close_prefers_the_survivor_in_the_same_browser_split() {
        let (mut desk, owner) = desk_with_session();
        let conversation = desk.panes.command();
        let open = |desk: &mut Desk| {
            let tab = BrowserTab::at(ev_host::BROWSER_REVIEW_URL, Some(5));
            BrowserId(desk.add_view(&owner, Body::Browser(Box::new(tab))))
        };
        let a = open(&mut desk);
        let b = open(&mut desk);
        let c = open(&mut desk);
        let origin = desk
            .panes
            .beside(conversation, Resource::View(a.0))
            .unwrap();
        assert!(desk.panes.beside(origin, Resource::View(b.0)).is_some());
        desk.register_view_in(origin, c.0);
        desk.native_browsers.add_notebook(5, owner, a);
        desk.native_browsers
            .notebook_mut(5)
            .unwrap()
            .members
            .extend([b, c]);

        desk.show_view(a.0);
        desk.run(crate::keys::Action::CloseTab);
        assert_eq!(desk.panes.placement(Resource::View(a.0)), None);
        assert_eq!(
            desk.panes.pane(origin).and_then(Pane::selected),
            Some(Resource::View(c.0))
        );
        let book = desk.native_browsers.notebook_mut(5).unwrap();
        book.members.retain(|&id| id != a);
        assert_eq!(
            book.replacement(&desk.panes, |id| id == b || id == c),
            Some(c)
        );
    }

    #[test]
    fn prefers_the_member_selected_in_the_previous_active_pane() {
        let owner = SessionKey::new("local", "one");
        let [a, b, c] = [BrowserId(1), BrowserId(2), BrowserId(3)];
        let mut book = Notebook::new(5, owner, a);
        book.members.extend([b, c]);

        let mut panes = Arrangement::default();
        let origin = panes.command();
        let a_resource = Resource::View(a.0);
        let c_resource = Resource::View(c.0);
        assert!(panes.insert_after(origin, a_resource, None));
        assert!(panes.beside(origin, Resource::View(b.0)).is_some());
        assert!(panes.insert_after(origin, c_resource, Some(a_resource)));
        assert!(panes.select_in(origin, c_resource));

        assert_eq!(book.replacement(&panes, |id| id == b || id == c), Some(c));
        assert_eq!(book.replacement(&panes, |id| id == b), Some(c));
        assert!(panes.select_in(origin, a_resource));
        assert_eq!(book.replacement(&panes, |id| id == b), None);
    }

    #[test]
    fn closing_the_active_member_returns_a_hidden_replacement() {
        let owner = SessionKey::new("local", "one");
        let [a, b] = [BrowserId(1), BrowserId(2)];
        let mut book = Notebook::new(5, owner, a);
        book.members.push(b);
        book.active = b;

        let mut panes = Arrangement::default();
        let pane = panes.command();
        assert!(panes.insert_after(pane, Resource::Session(1), None));
        assert!(panes.insert_after(pane, Resource::View(a.0), None));
        assert!(panes.insert_after(pane, Resource::View(b.0), None));
        assert!(panes.select_in(pane, Resource::View(b.0)));
        assert!(panes.select_in(pane, Resource::Session(1)));
        assert!(panes.remove(Resource::View(b.0)));
        book.members.retain(|&id| id != b);

        // A hidden tab isn't eligible for dispatch, but it still needs an
        // activation (and a new lease) before a later reveal.
        assert_eq!(book.replacement(&panes, |_| false), Some(a));
        assert_eq!(book.active, b);
    }

    #[test]
    fn closing_the_active_tab_keeps_the_existing_context() {
        let owner = SessionKey::new("local", "one");
        let same_id_elsewhere = SessionKey::new("remote", "one");
        let mut book = Notebook::new(5, owner.clone(), BrowserId(1));
        book.members.push(BrowserId(2));
        book.members.push(BrowserId(3));
        let mut views = Views::default();
        for (serial, owner) in [(2, same_id_elsewhere), (3, owner)] {
            views.list.push(View {
                serial,
                owner,
                body: Body::Browser(Box::new(BrowserTab::at(
                    ev_host::BROWSER_REVIEW_URL,
                    Some(5),
                ))),
            });
        }
        assert_eq!(book.live_view(&views), Some(3));
        views.remove(3);
        assert_eq!(book.live_view(&views), None);
    }
}
