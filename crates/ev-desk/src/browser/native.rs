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
    pub(crate) fn browser_address_shortcut(
        &mut self,
        cx: &mut EventCx,
        target: Option<ev_ui::Id>,
        event: &ev_host::Event,
    ) -> bool {
        let ev_host::Event::Key(key) = event else {
            return false;
        };
        if key.state != ev_host::KeyState::Down
            || key.modifiers != ev_host::Modifiers::META
            || !matches!(
                key.key,
                ev_host::Key::Char {
                    base: 'l' | 'L',
                    ..
                }
            )
            || self.covered()
        {
            return false;
        }
        let Some(crate::panes::Resource::View(id)) = self.presented_resource(cx, target) else {
            return false;
        };
        let Some(view) = self.views.list.iter_mut().find(|v| v.serial == id) else {
            return false;
        };
        let Body::Browser(tab) = &mut view.body else {
            return false;
        };
        if tab.notebook {
            return false;
        }
        tab.focus_address = true;
        cx.handled();
        cx.request_frame();
        true
    }

    pub(crate) fn place_browser_views(&mut self, cx: &mut EventCx) {
        if self.native_browsers.open.is_empty() {
            return;
        }
        let covered = self.covered()
            || self.tab_drag.is_some()
            || self.canvas.is_some()
            || self.expansion.blocked();
        #[cfg(all(target_os = "macos", feature = "native-measure"))]
        let covered = covered || crate::browser_run::hidden();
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
            #[cfg(all(target_os = "macos", feature = "native-measure"))]
            if crate::browser_run::placeholder() {
                tab.command = None;
                tab.status = "";
            }
            if let Some(command) = tab.command.take() {
                let opening = matches!(command, BrowserCommand::Open { .. });
                tab.status = match cx.browser_command(id, command) {
                    Ok(()) if opening => "Opening page…",
                    Ok(()) => "",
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
        if matches!(event.kind, BrowserEventKind::Focused) {
            let resource = crate::panes::Resource::View(event.id.0);
            if let Some(pane) = self.panes.placement(resource) {
                self.panes.focus(pane);
            }
            cx.request_frame();
            return;
        }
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
            BrowserEventKind::Ready | BrowserEventKind::Focused => "",
            BrowserEventKind::Navigation(ref nav) => {
                tab.history = (nav.can_go_back, nav.can_go_forward);
                let title = if nav.title.trim().is_empty() {
                    "Browser"
                } else {
                    &nav.title
                };
                if tab.title != title {
                    title.clone_into(&mut tab.title);
                    self.tabs_dirty = true;
                }
                if !tab.editing_address {
                    let url = if nav.url == ev_host::BROWSER_BLANK_URL {
                        ""
                    } else {
                        &nav.url
                    };
                    if tab.address.text() != url {
                        tab.address.set_text(url);
                    }
                }
                if nav.loading { "Loading page…" } else { "" }
            }
            BrowserEventKind::Shortcut(key) => {
                use ev_host::BrowserShortcut;
                match key {
                    BrowserShortcut::Address if !tab.notebook => {
                        let _ = cx.browser_command(event.id, BrowserCommand::FocusChrome);
                        tab.focus_address = true;
                    }
                    BrowserShortcut::Back if tab.history.0 => {
                        tab.command = Some(BrowserCommand::Back)
                    }
                    BrowserShortcut::Forward if tab.history.1 => {
                        tab.command = Some(BrowserCommand::Forward)
                    }
                    BrowserShortcut::Reload if tab.grant.private() => {
                        tab.command = Some(BrowserCommand::Reload)
                    }
                    _ => (),
                }
                tab.status
            }
            BrowserEventKind::Failed => {
                tab.grant.content_stopped();
                "Page could not load."
            }
            BrowserEventKind::ContentTerminated => {
                tab.grant.content_stopped();
                "Web content stopped. Reload the page to continue."
            }
        };
        cx.request_frame();
    }
}
