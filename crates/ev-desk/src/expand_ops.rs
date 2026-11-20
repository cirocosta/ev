//! Early modal ownership and its primary-release fence are window-owned:
//! neither disappearing tabs nor an opening/dismissal batch can leak input.

use std::sync::Arc;

use ev_draw::geom::Point;
use ev_host::{Button, Event, Key, KeyState, PointerKind};
use ev_ui::{EventCx, Id, PaintCx, Ui};

use crate::app::Desk;
use crate::md_preview::expanded::Expanded;

#[derive(Default)]
pub(crate) struct Input {
    owner: Option<u64>,
    release: bool,
    barrier: bool,
    restore: Option<u64>,
    events_owned: bool,
    scroll_tail: bool,
    pinch_tail: bool,
    scroll_cancelled: bool,
    pinch_cancelled: bool,
}

impl Input {
    pub(crate) fn accepted_close(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn owns_queued_events(&self) -> bool {
        self.blocked() || self.events_owned
    }

    pub(crate) fn begin_build(&mut self) -> bool {
        self.events_owned = self.blocked();
        self.events_owned
    }

    pub(crate) fn blocked(&self) -> bool {
        self.owner.is_some() || self.release || self.barrier
    }
}

impl Desk {
    pub(crate) fn expansion_owns_event(&self, event: &Event) -> bool {
        self.expansion.owns_queued_events()
            && matches!(
                event,
                Event::Pointer(_)
                    | Event::Scroll(_)
                    | Event::Magnify(_)
                    | Event::Key(_)
                    | Event::Text(..)
                    | Event::FilesDropped { .. }
            )
    }

    pub(crate) fn dismiss_expansion(&mut self, restore: bool) {
        let Some(serial) = self.expansion.owner.take() else {
            return;
        };
        if let Some(view) = self
            .views
            .file_mut(serial)
            .and_then(|tab| tab.preview.as_mut())
            .and_then(|preview| preview.expanded.take())
        {
            self.md_retirement.expanded(self.wiring.hub(), view);
        }
        self.expansion.scroll_cancelled |= self.expansion.scroll_tail;
        self.expansion.pinch_cancelled |= self.expansion.pinch_tail;
        self.expansion.barrier = true;
        self.expansion.restore = restore.then_some(serial);
        self.again = true;
    }

    pub(crate) fn reconcile_expansion(&mut self) {
        if let Some(owner) = self.expansion.owner
            && (self.covered()
                || !self.resource_visible(crate::panes::Resource::View(owner))
                || !self.views.file(owner).is_some_and(|tab| {
                    tab.serial == owner
                        && tab.mode.shows_preview()
                        && tab.preview.as_ref().is_some_and(|p| p.expanded.is_some())
                }))
        {
            self.dismiss_expansion(false);
        }
    }

    pub(crate) fn expansion_input(&mut self, cx: &mut EventCx, target: Option<Id>, event: &Event) {
        if matches!(event, Event::Focus(false)) {
            self.expansion.release = false;
            return; // lifecycle still reaches driver cancellation and ordinary App::event
        }
        self.reconcile_expansion();
        if self.gesture_tail(event) {
            self.expansion.events_owned = true;
            cx.handled();
            return;
        }
        if self.expansion.blocked() {
            self.owned_expansion_input(cx, event);
            return;
        }
        let Event::Pointer(pointer) = event else {
            return;
        };
        if pointer.kind != PointerKind::Down || !primary(pointer.button) || self.covered() {
            return;
        }
        let serial = self.views.iter().find_map(|view| {
            self.resource_visible(crate::panes::Resource::View(view.serial))
                .then_some(view.serial)
                .filter(|serial| {
                    self.views.file(*serial).is_some_and(|tab| {
                        tab.mode.shows_preview()
                            && tab.preview.as_ref().is_some_and(|preview| {
                                target.is_some() && target == preview.presented_node
                            })
                    })
                })
        });
        let Some(tab) = serial.and_then(|serial| self.views.file_mut(serial)) else {
            return;
        };
        let Some(preview) = tab.preview.as_mut() else {
            return;
        };
        if target != preview.presented_node || target.is_none() {
            return;
        }
        let surface = preview.view.surface();
        let Some(hit) = surface.hit(Point::new(pointer.position.0, pointer.position.1)) else {
            return;
        };
        if !surface.hit_is_current(&hit)
            || !hit.present
            || hit.hit != Some(crate::feed::hit::EXPAND)
            || preview.list().feed().sources().contains(&hit.id)
        {
            return;
        }
        let serial = tab.serial;
        if self.open_ready_expansion(serial, hit.id) {
            self.expansion.release = true;
            cx.handled();
            cx.request_frame();
        }
    }

    // input validates the presented hit first; synthetic poses share only
    // the accepted row's ready scene construction, never release capture.
    pub(crate) fn open_ready_expansion(&mut self, serial: u64, row: u64) -> bool {
        let Some(preview) = self
            .views
            .file_mut(serial)
            .filter(|tab| tab.mode.shows_preview())
            .and_then(|tab| tab.preview.as_mut())
        else {
            return false;
        };
        if preview.expanded.is_some() || preview.list().feed().sources().contains(&row) {
            return false;
        }
        let Some(key) = preview.expansion_key(row) else {
            return false;
        };
        let Some(diagram) = self.pictures.ready_layout(key) else {
            return false;
        };
        let (width, height) = diagram.size();
        if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
            return false;
        }
        preview.expanded = Some(Box::new(Expanded::new(
            &self.cx,
            &self.styles,
            &self.pictures,
            serial,
            key,
            diagram,
            Arc::clone(preview.document()),
        )));
        self.expansion.owner = Some(serial);
        self.expansion.barrier = true;
        true
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn reset_expansion_pose(&mut self) {
        // close and retire the old owner while its hub is still alive.
        self.dismiss_expansion(false);
        self.expansion = Input::default();
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn expansion_pose_owned(&self, serial: u64) -> bool {
        self.expansion.owner == Some(serial) && !self.expansion.release
    }

    fn gesture_tail(&mut self, event: &Event) -> bool {
        use ev_host::ScrollPhase as Phase;
        let (tail, cancelled, phase, fresh, end) = match event {
            Event::Scroll(s) => (
                &mut self.expansion.scroll_tail,
                &mut self.expansion.scroll_cancelled,
                s.phase,
                matches!(s.phase, Phase::None | Phase::Began | Phase::MayBegin),
                matches!(s.phase, Phase::Cancelled | Phase::MomentumEnded),
            ),
            Event::Magnify(m) => (
                &mut self.expansion.pinch_tail,
                &mut self.expansion.pinch_cancelled,
                m.phase,
                m.phase == Phase::Began,
                matches!(m.phase, Phase::Ended | Phase::Cancelled),
            ),
            _ => return false,
        };
        let suppress = *cancelled && !fresh;
        if fresh || end {
            *cancelled = false;
            *tail = fresh && self.expansion.owner.is_some() && phase != Phase::None;
        } else if self.expansion.owner.is_some() && phase != Phase::None {
            *tail = true;
        }
        suppress
    }

    fn owned_expansion_input(&mut self, cx: &mut EventCx, event: &Event) {
        if let Some(view) = self
            .expansion
            .owner
            .and_then(|serial| self.views.file_mut(serial))
            .and_then(|tab| tab.preview.as_mut())
            .and_then(|preview| preview.expanded.as_mut())
        {
            view.input(event);
        }
        if matches!(event, Event::Scroll(_) | Event::Magnify(_)) {
            cx.request_frame();
        }
        match event {
            Event::Key(key) if key.key == Key::Escape && key.state == KeyState::Down => {
                self.dismiss_expansion(true);
                cx.request_frame();
            }
            Event::Pointer(pointer) if primary(pointer.button) => match pointer.kind {
                PointerKind::Down => {
                    self.expansion.release = true;
                    let inside = self
                        .expansion
                        .owner
                        .and_then(|serial| self.views.file(serial))
                        .and_then(|tab| tab.preview.as_ref())
                        .and_then(|p| p.expanded.as_ref())
                        .and_then(|view| view.drawn)
                        .is_some_and(|panel| {
                            panel.contains(Point::new(pointer.position.0, pointer.position.1))
                        });
                    if !inside {
                        self.dismiss_expansion(true);
                    }
                    cx.request_frame();
                }
                PointerKind::Up => {
                    self.expansion.release = false;
                    // commit the transition barrier even when its owner vanished.
                    cx.request_frame();
                }
                _ => {}
            },
            _ => {}
        }
        if matches!(
            event,
            Event::Pointer(_)
                | Event::Scroll(_)
                | Event::Magnify(_)
                | Event::Key(_)
                | Event::Text(..)
        ) {
            self.expansion.barrier = true;
            cx.handled();
        }
    }

    pub(crate) fn declare_expansion(&mut self, ui: &mut Ui) {
        self.reconcile_expansion();
        if let Some(serial) = self.expansion.owner
            && let Some(preview) = self
                .views
                .file_mut(serial)
                .and_then(|tab| tab.preview.as_mut())
        {
            preview.declare_expansion(ui, self.wiring.hub(), &self.md_retirement);
        } else if let Some(serial) = self.expansion.restore.take()
            && let Some(preview) = self
                .views
                .file(serial)
                .filter(|tab| tab.mode.shows_preview())
                .and_then(|tab| tab.preview.as_ref())
            && let Some(id) = preview.presented_node
        {
            // this declaration omits the old modal, so pending focus wins
            // over the toolkit's ordinary modal-close fallback.
            ui.focus(id);
        }
        self.expansion.barrier = false;
    }

    pub(crate) fn observe_expansion(&mut self) -> bool {
        if self.expansion.owner.is_none() {
            return false;
        }
        let Some(serial) = self.pictures.sample_expanded(&self.cx.waker) else {
            return false;
        };
        if self.expansion.owner != Some(serial) {
            return false;
        }
        if let Some(view) = self
            .views
            .file_mut(serial)
            .and_then(|tab| tab.preview.as_mut())
            .and_then(|preview| preview.expanded.as_mut())
        {
            view.changed();
            return true;
        }
        false
    }

    pub(crate) fn paint_expansion(&mut self, cx: &mut PaintCx, float: Id) {
        let Some(serial) = self.expansion.owner else {
            return;
        };
        let Some(preview) = self
            .views
            .file_mut(serial)
            .and_then(|tab| tab.preview.as_mut())
        else {
            return;
        };
        if !preview
            .expanded
            .as_mut()
            .is_some_and(|view| view.paint(cx, float))
        {
            return;
        }
        self.finalize_expansion_file(cx, serial);
        if self
            .views
            .file_mut(serial)
            .and_then(|tab| tab.preview.as_ref())
            .is_none_or(|p| p.expanded.is_none())
        {
            self.expansion.owner = None;
            self.expansion.restore = Some(serial);
            self.expansion.barrier = true;
        }
    }

    pub(crate) fn expansion_waiting(&self) -> bool {
        self.expansion
            .owner
            .and_then(|serial| self.views.file(serial))
            .and_then(|tab| tab.preview.as_ref())
            .and_then(|p| p.expanded.as_ref())
            .is_some_and(|v| v.waiting())
    }
}

fn primary(button: Option<Button>) -> bool {
    button.is_none_or(|button| button == Button::Left)
}
