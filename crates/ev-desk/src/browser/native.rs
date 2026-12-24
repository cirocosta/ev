//! Applies Desk's committed pane layout to the window's `WebKit` siblings.
use ev_host::{
    BrowserCommand, BrowserError, BrowserEvent, BrowserEventKind, BrowserFocusDirection, BrowserId,
    BrowserNotice, BrowserPlacement, BrowserShortcut, Event,
};
use ev_ui::{EventCx, Id};

use super::{BrowserTab, Load};

use crate::app::Desk;
use crate::panes::Resource;
use crate::views::Body;

fn show_private_notice(tab: &mut BrowserTab, notice: BrowserNotice) -> bool {
    if tab.load != Load::Ready {
        return false;
    }
    let status = match notice {
        BrowserNotice::NewWindow => "Open this link in your default browser.",
        BrowserNotice::Download => "Download this file in your default browser.",
        BrowserNotice::FilePicker => "Choose files in your default browser.",
    };
    let changed = tab.status != status;
    tab.status = status;
    changed
}

#[derive(Default)]
pub(crate) struct NativeBrowsers {
    pub(crate) open: Vec<BrowserId>,
    pub(super) html_pending: Option<u64>,
    placements: Vec<BrowserPlacement>,
}

impl BrowserTab {
    pub(super) fn load_settlement(&mut self, event: &BrowserEventKind) -> &'static str {
        let (load, status) = match event {
            BrowserEventKind::Ready => (Load::Ready, ""),
            BrowserEventKind::Failed => (Load::Failed, "Page could not load."),
            BrowserEventKind::ContentTerminated if self.source_file().is_some() => (
                Load::Failed,
                "HTML preview stopped. Return to source and reopen it.",
            ),
            BrowserEventKind::ContentTerminated => (
                Load::Failed,
                "Web content stopped. Reload the page to continue.",
            ),
            _ => unreachable!("expected a load settlement"),
        };
        self.load = load;
        status
    }

    /// Puts the page's `url` in the address field. An address that was
    /// selected whole, as Cmd-L does, stays so: typing replaces it.
    fn show_url(&mut self, url: &str) {
        let url = if url == ev_host::BROWSER_BLANK_URL {
            ""
        } else {
            url
        };
        let was = self.address.text();
        if was == url {
            return;
        }
        let selected = !was.is_empty() && self.address.selected_text() == was;
        self.address.set_text(url);
        if selected {
            self.address.select(0, url.len());
        }
    }

    fn shortcut(&mut self, cx: &mut EventCx, id: BrowserId, key: BrowserShortcut) {
        match key {
            BrowserShortcut::Address => {
                let _ = cx.browser_command(id, BrowserCommand::FocusChrome);
                self.focus_address = true;
            }
            BrowserShortcut::Back if self.history.0 => {
                self.command = Some(BrowserCommand::Back);
            }
            BrowserShortcut::Forward if self.history.1 => {
                self.command = Some(BrowserCommand::Forward);
            }
            BrowserShortcut::Reload => {
                self.command = Some(BrowserCommand::Reload);
            }
            _ => (),
        }
    }

    fn send_command(&mut self, cx: &mut EventCx, id: BrowserId) {
        let Some(command) = self.command.take() else {
            return;
        };
        let opening = matches!(
            command,
            BrowserCommand::Open { .. } | BrowserCommand::OpenStaticHtml { .. }
        );
        let result = cx.browser_command(id, command);
        if opening {
            self.load = if result.is_ok() {
                Load::Loading
            } else {
                Load::Failed
            };
        }
        self.status = match result {
            Ok(()) if opening => "Opening page…",
            Ok(()) => "",
            Err(BrowserError::OriginDenied) => "This address is unavailable.",
            Err(BrowserError::Limit) => "Close a browser tab to open another.",
            Err(_) => "Browser unavailable.",
        };
        cx.request_frame();
    }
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
    pub(super) fn browser_covered(&self) -> bool {
        let covered = self.covered()
            || self.tab_drag.is_some()
            || self.canvas.is_some()
            || self.expansion.blocked();
        #[cfg(all(target_os = "macos", feature = "perf"))]
        let covered = covered || crate::browser_run::hidden();
        covered
    }

    fn browser_focus_available(&self, id: BrowserId, tab: &BrowserTab) -> bool {
        !self.browser_covered()
            && tab.load == Load::Ready
            && self
                .native_browsers
                .placements
                .iter()
                .any(|placement| placement.id == id)
    }

    pub(crate) fn browser_tab_input(&mut self, cx: &mut EventCx, event: &Event) -> bool {
        let (Some(stop), Event::Key(key)) = (cx.tab_destination(), event) else {
            return false;
        };
        if self.native_browsers.open.is_empty() {
            return false;
        }
        let Some(Resource::View(serial)) = self.presented_resource(cx, Some(stop)) else {
            return false;
        };
        let Some(Body::Browser(tab)) = self.views.get(serial).map(|view| &view.body) else {
            return false;
        };
        if tab.viewport != Some(stop) {
            return false;
        }
        let forward = !key.modifiers.shift();
        let direction = if forward {
            BrowserFocusDirection::Forward
        } else {
            BrowserFocusDirection::Backward
        };
        let id = BrowserId(serial);
        if self.browser_focus_available(id, tab)
            && cx
                .browser_command(id, BrowserCommand::Focus(direction))
                .is_ok()
        {
            self.set_browser_tab_focus(cx, stop);
        } else if let Some(next) = cx.geometry().focus_step(stop, forward) {
            // a native cover can invalidate the stop
            // between the last layout and this key.
            self.set_browser_tab_focus(cx, next);
        }
        cx.handled();
        true
    }

    fn set_browser_tab_focus(&mut self, cx: &mut EventCx, stop: Id) {
        self.follow_focus(cx.geometry(), Some(stop));
        cx.focus_presented(stop);
    }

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
        if tab.source_file().is_some() {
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
        let covered = self.browser_covered();
        let preview_key = self.keys.preview_key();
        let mut placements = std::mem::take(&mut self.native_browsers.placements);
        placements.clear();
        self.native_browsers.open.retain(|&id| {
            let Some(view) = self.views.list.iter_mut().find(|v| v.serial == id.0) else {
                let _ = cx.browser_command(id, BrowserCommand::Close);
                return false;
            };
            let Body::Browser(tab) = &mut view.body else {
                return false;
            };
            #[cfg(all(target_os = "macos", feature = "perf"))]
            if crate::browser_run::placeholder() {
                tab.command = None;
                tab.status = "";
            }
            tab.send_command(cx, id);
            let node = tab.viewport.and_then(|node| cx.geometry().get(node));
            // a hidden tab no longer declares the field that observes blur
            if node.is_none() {
                tab.editing_address = false;
            }
            if !covered && let Some(node) = node {
                let rect = node.rect();
                let clip = node.clip().intersect(rect);
                if let Some(clip) = cx.geometry().native_browser_clip(clip) {
                    placements.push(BrowserPlacement {
                        id,
                        return_to_source: tab.source_file().and(preview_key),
                        rect: host_rect(rect),
                        clip: host_rect(clip),
                    });
                }
            }
            true
        });
        cx.place_browsers(&placements);

        self.native_browsers.placements = placements;
    }

    pub(crate) fn browser_event(&mut self, cx: &mut EventCx, event: &BrowserEvent) {
        if let BrowserEventKind::ReturnToSource(key) = event.kind {
            let serial = event.id.0;
            if self.keys.preview_key() == Some(key)
                && self.command_resource() == Some(Resource::View(serial))
                && self.html_preview_source(serial).is_some()
                && !self.browser_covered()
            {
                self.close_view(serial);
                cx.request_frame();
            }
            return;
        }
        if let BrowserEventKind::FocusReturned(direction) = event.kind {
            let Some(Body::Browser(tab)) = self.views.get(event.id.0).map(|view| &view.body) else {
                return;
            };
            if let Some(stop) = tab.viewport
                && self.presented_resource(cx, Some(stop)) == Some(Resource::View(event.id.0))
                && self.browser_focus_available(event.id, tab)
                && cx.geometry().get(stop).is_some_and(|node| node.focusable())
                && let Some(next) = cx
                    .geometry()
                    .focus_step(stop, direction == BrowserFocusDirection::Forward)
            {
                self.set_browser_tab_focus(cx, next);
            }
            return;
        }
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
            BrowserEventKind::Ready
            | BrowserEventKind::Failed
            | BrowserEventKind::ContentTerminated => tab.load_settlement(&event.kind),
            BrowserEventKind::Notice(notice) => {
                if show_private_notice(tab, notice) {
                    cx.request_frame();
                }
                return;
            }
            BrowserEventKind::Focused
            | BrowserEventKind::FocusReturned(_)
            | BrowserEventKind::ReturnToSource(_) => tab.status,
            BrowserEventKind::Navigation(ref nav) => {
                if tab.source_file().is_some() {
                    return;
                }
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
                    tab.show_url(&nav.url);
                }
                if nav.loading {
                    tab.load = Load::Loading;
                    "Loading page…"
                } else {
                    tab.status
                }
            }
            BrowserEventKind::Shortcut(key) => {
                if tab.source_file().is_none() {
                    tab.shortcut(cx, event.id, key);
                }
                tab.status
            }
        };
        cx.request_frame();
    }
}
