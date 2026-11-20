//! Applies Desk's committed pane layout to the window's WebKit siblings.
use ev_host::{
    BrowserCommand, BrowserError, BrowserEvent, BrowserEventKind, BrowserId, BrowserNotice,
    BrowserPlacement,
};
#[cfg(any(target_os = "macos", test))]
use ev_live::SessionKey;
use ev_ui::EventCx;

use super::{BrowserTab, Load, notebook::Notebook};

use crate::app::Desk;
use crate::panes::PaneId;
use crate::views::Body;

fn show_private_notice(tab: &mut BrowserTab, notice: BrowserNotice) -> bool {
    if tab.notebook.is_some() || tab.load != Load::Ready {
        return false;
    }
    let status = match notice {
        BrowserNotice::NewWindow => {
            "New windows are blocked. Follow the link in your default browser."
        }
        BrowserNotice::Download => "Downloads are blocked. Use your default browser to save files.",
        BrowserNotice::FilePicker => {
            "File selection is blocked. Use your default browser to upload files."
        }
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
        let covered = self.covered()
            || self.tab_drag.is_some()
            || self.canvas.is_some()
            || self.expansion.blocked();
        #[cfg(all(target_os = "macos", feature = "native-measure"))]
        let covered = covered || crate::browser_run::hidden();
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
            BrowserEventKind::Focused => tab.status,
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
                use ev_host::BrowserShortcut;
                match key {
                    BrowserShortcut::Address if tab.notebook.is_none() => {
                        let _ = cx.browser_command(event.id, BrowserCommand::FocusChrome);
                        tab.focus_address = true;
                    }
                    BrowserShortcut::Back if tab.history.0 => {
                        tab.command = Some(BrowserCommand::Back)
                    }
                    BrowserShortcut::Forward if tab.history.1 => {
                        tab.command = Some(BrowserCommand::Forward)
                    }
                    BrowserShortcut::Reload if book.is_none_or(|book| book.grant.private()) => {
                        tab.command = Some(BrowserCommand::Reload)
                    }
                    _ => (),
                }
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
