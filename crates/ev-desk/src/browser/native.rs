//! Applies Desk's committed pane layout to the window's `WebKit` siblings.
use ev_host::{
    BrowserCommand, BrowserError, BrowserEvent, BrowserEventKind, BrowserFocusDirection, BrowserId,
    BrowserNotice, BrowserPlacement, BrowserShortcut, Event,
};
#[cfg(any(target_os = "macos", test))]
use ev_live::SessionKey;
use ev_ui::{EventCx, Id};

use super::{BrowserTab, Load, notebook::Notebook};

use crate::app::Desk;
use crate::panes::{PaneId, Resource};
use crate::views::Body;

fn show_private_notice(tab: &mut BrowserTab, notice: BrowserNotice) -> bool {
    if tab.notebook.is_some() || tab.load != Load::Ready {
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
    placements: Vec<BrowserPlacement>,
    notebooks: Vec<Notebook>,
    #[cfg(target_os = "macos")]
    next_notebook: u64,
}

impl NativeBrowsers {
    #[cfg(target_os = "macos")]
    pub(crate) fn next_notebook(&mut self) -> u64 {
        self.next_notebook += 1;
        self.next_notebook
    }

    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn add_notebook(&mut self, id: u64, owner: SessionKey, first: BrowserId) {
        self.notebooks.push(Notebook::new(id, owner, first));
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn active_tab(
        &self,
        views: &crate::views::Views,
        owner: &SessionKey,
    ) -> Option<u64> {
        self.notebooks
            .iter()
            .filter(|book| book.owner == *owner)
            .find_map(|book| book.live_view(views))
    }

    pub(crate) fn member_closing(&mut self, notebook: u64, id: BrowserId, pane: PaneId) {
        if let Some(book) = self.notebook_mut(notebook) {
            book.member_closing(id, pane);
        }
    }

    pub(super) fn notebook_mut(&mut self, id: u64) -> Option<&mut Notebook> {
        self.notebooks.iter_mut().find(|book| book.id == id)
    }
}

impl BrowserTab {
    pub(super) fn can_focus_page(&self, notebook: Option<&Notebook>) -> bool {
        self.load == Load::Ready
            && (self.notebook.is_none() || notebook.is_some_and(|book| book.grant.private()))
    }

    fn shortcut(&mut self, cx: &mut EventCx, id: BrowserId, key: BrowserShortcut, private: bool) {
        match key {
            BrowserShortcut::Address if self.notebook.is_none() => {
                let _ = cx.browser_command(id, BrowserCommand::FocusChrome);
                self.focus_address = true;
            }
            BrowserShortcut::Back if self.history.0 => {
                self.command = Some(BrowserCommand::Back);
            }
            BrowserShortcut::Forward if self.history.1 => {
                self.command = Some(BrowserCommand::Forward);
            }
            BrowserShortcut::Reload if private => {
                self.command = Some(BrowserCommand::Reload);
            }
            _ => (),
        }
    }

    pub(super) fn send_command(
        &mut self,
        cx: &mut EventCx,
        id: BrowserId,
    ) -> Result<(), BrowserError> {
        let Some(command) = self.command.take() else {
            return Ok(());
        };
        let opening = matches!(command, BrowserCommand::Open { .. });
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
        result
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
        #[cfg(all(target_os = "macos", feature = "native-measure"))]
        let covered = covered || crate::browser_run::hidden();
        covered
    }

    fn browser_focus_available(&self, id: BrowserId, tab: &BrowserTab) -> bool {
        let notebook = tab.notebook.and_then(|id| {
            self.native_browsers
                .notebooks
                .iter()
                .find(|book| book.id == id)
        });
        !self.browser_covered()
            && tab.can_focus_page(notebook)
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
            // a native cover or ownership change can invalidate the stop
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
        if tab.notebook.is_some() {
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
            #[cfg(all(target_os = "macos", feature = "native-measure"))]
            if crate::browser_run::placeholder() {
                tab.command = None;
                tab.status = "";
            }
            let _ = tab.send_command(cx, id);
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
        cx.place_browsers(&placements);

        // A command queued with a tab switch must see the committed clip.
        if !self.native_browsers.notebooks.is_empty() {
            let visible = cx.native_window().is_some_and(|window| window.is_visible());
            let mut notebooks = std::mem::take(&mut self.native_browsers.notebooks);
            notebooks.retain_mut(|book| book.advance(self, cx, &placements, visible));
            self.native_browsers.notebooks = notebooks;
        }
        self.native_browsers.placements = placements;
    }

    pub(crate) fn browser_event(&mut self, cx: &mut EventCx, event: &BrowserEvent) {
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
        let book = tab
            .notebook
            .and_then(|id| self.native_browsers.notebook_mut(id));
        tab.status = match event.kind {
            BrowserEventKind::Reply { .. } => {
                if let Some(book) = book {
                    book.grant.event(event.id, &event.kind);
                }
                cx.request_frame();
                return;
            }
            BrowserEventKind::Ready => {
                tab.load = Load::Ready;
                ""
            }
            BrowserEventKind::Notice(notice) => {
                if show_private_notice(tab, notice) {
                    cx.request_frame();
                }
                return;
            }
            BrowserEventKind::Focused | BrowserEventKind::FocusReturned(_) => tab.status,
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
                if nav.loading {
                    tab.load = Load::Loading;
                    "Loading page…"
                } else {
                    tab.status
                }
            }
            BrowserEventKind::Shortcut(key) => {
                tab.shortcut(
                    cx,
                    event.id,
                    key,
                    book.is_none_or(|book| book.grant.private()),
                );
                tab.status
            }
            BrowserEventKind::Failed => {
                tab.load = Load::Failed;
                if let Some(book) = book {
                    book.member_failed(event.id);
                }
                "Page could not load."
            }
            BrowserEventKind::ContentTerminated => {
                tab.load = Load::Failed;
                if let Some(book) = book {
                    book.member_failed(event.id);
                }
                "Web content stopped. Reload the page to continue."
            }
        };
        cx.request_frame();
    }
}
