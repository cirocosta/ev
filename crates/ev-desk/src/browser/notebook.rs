//! One viewer connection owns only this notebook's live Desk resources.

use ev_host::{BrowserCommand, BrowserId, BrowserPlacement};
use ev_live::SessionKey;
use ev_protocol::viewer_browser as wire;
use ev_ui::EventCx;

use super::{BrowserTab, grant::Grant};
use crate::app::Desk;
use crate::views::{Body, Views};

pub(super) struct Notebook {
    pub(super) id: u64,
    pub(super) owner: SessionKey,
    pub(super) active: BrowserId,
    pub(super) grant: Grant,
    members: Vec<BrowserId>,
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
        }
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn live_view(&self, views: &Views) -> Option<u64> {
        std::iter::once(self.active)
            .chain(self.members.iter().copied())
            .find(|&id| tab(views, id, self.id, &self.owner).is_some())
            .map(|id| id.0)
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
        let Some(&first) = self.members.first() else {
            return false;
        };
        let visible = |id| window_visible && placements.iter().any(|p| p.id == id);
        self.grant.suppress_hidden(visible);

        if !visible(self.active) {
            let next = self.members.iter().copied().find(|&id| visible(id));
            if let Some(next) = next {
                self.activate(cx, next);
            } else if !self.members.contains(&self.active) {
                self.active = first;
            }
        }
        let ready = || {
            visible(self.active)
                && tab(&desk.views, self.active, self.id, &self.owner)
                    .is_some_and(|tab| tab.status.is_empty())
        };
        let dispatch = self.grant.advance(
            cx,
            &self.members,
            ready,
            (desk.wiring.hub(), &desk.inbox, &desk.cx.waker),
            &self.owner,
        );
        if let Some(dispatch) = dispatch {
            if visible(self.active) && self.grant.commands_allowed() {
                self.grant.dispatch(cx, self.active, dispatch);
            } else {
                self.grant
                    .refuse(dispatch.ticket, wire::Outcome::NotDispatched);
            }
        }
        true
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
        cx.request_frame();
        true
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::View;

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
