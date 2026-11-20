//! Applies Desk's committed pane layout to the window's WebKit siblings.
use ev_host::{
    BrowserCommand, BrowserError, BrowserEvent, BrowserEventKind, BrowserId, BrowserPlacement,
};
use ev_ui::EventCx;

use crate::app::Desk;
use crate::views::Body;

#[derive(Default)]
pub(crate) struct NativeBrowsers {
    pub(crate) open: Vec<BrowserId>,
    placements: Vec<BrowserPlacement>,
}

fn host_rect(rect: ev_draw::geom::Rect) -> ev_host::Rect {
    ev_host::Rect {
        x: rect.x,
        y: rect.y,
        width: rect.w,
        height: rect.h,
    }
}

impl Desk {
    pub(crate) fn place_browser_views(&mut self, cx: &mut EventCx) {
        if self.native_browsers.open.is_empty() {
            return;
        }
        let covered = self.covered()
            || self.tab_drag.is_some()
            || self.canvas.is_some()
            || self.expansion.blocked();
        let placements = &mut self.native_browsers.placements;
        placements.clear();
        self.native_browsers.open.retain(|&id| {
            let Some(view) = self.views.list.iter_mut().find(|v| v.serial == id.0) else {
                let _ = cx.browser_command(id, BrowserCommand::Close);
                return false;
            };
            let Body::Browser(tab) = &mut view.body else {
                return false;
            };
            if std::mem::take(&mut tab.navigate) {
                tab.status = match cx.browser_command(
                    id,
                    BrowserCommand::Open {
                        url: tab.address.text().to_owned(),
                    },
                ) {
                    Ok(()) => "Loading page…",
                    Err(BrowserError::OriginDenied) => "This address is unavailable.",
                    Err(BrowserError::Limit) => "Close a browser tab to open another.",
                    Err(_) => "Browser unavailable.",
                };
            }
            if !covered && let Some(node) = tab.viewport.and_then(|node| cx.geometry().get(node)) {
                let rect = node.rect();
                let clip = node.clip().intersect(rect);
                if let Some(clip) = cx.geometry().native_browser_clip(clip) {
                    placements.push(BrowserPlacement {
                        id,
                        rect: host_rect(rect),
                        clip: host_rect(clip),
                    });
                }
            }
            true
        });
        cx.place_browsers(placements);
        // A dispatch queued with a tab switch must see the new clip and focus.
        for view in &mut self.views.list {
            if let Body::Browser(tab) = &mut view.body {
                let id = BrowserId(view.serial);
                if !placements.iter().any(|p| p.id == id) {
                    tab.grant.hidden();
                }
                tab.grant.advance(
                    cx,
                    id,
                    &view.owner,
                    self.wiring.hub(),
                    &self.inbox,
                    &self.cx.waker,
                );
            }
        }
    }

    pub(crate) fn browser_event(&mut self, cx: &mut EventCx, event: &BrowserEvent) {
        let Some(view) = self
            .views
            .list
            .iter_mut()
            .find(|view| view.serial == event.id.0)
        else {
            return;
        };
        let Body::Browser(tab) = &mut view.body else {
            return;
        };
        tab.status = match event.kind {
            BrowserEventKind::Reply { .. } => {
                tab.grant.event(&event.kind);
                cx.request_frame();
                return;
            }
            BrowserEventKind::Ready => "",
            BrowserEventKind::Failed => "Page could not load.",
            BrowserEventKind::ContentTerminated => {
                tab.grant.content_stopped();
                "Web content stopped. Reload the page to continue."
            }
        };
        cx.request_frame();
    }
}
