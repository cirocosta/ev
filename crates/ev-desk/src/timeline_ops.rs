//! What the window does with a Timeline view: opening it (`/timeline`,
//! the palette, the view menu, Toggle Timeline), declaring and painting
//! it, and taking its labels. The view's state is in [`timeline`](
//! crate::timeline); the page in [`chrome::timeline`](crate::chrome::timeline).
//!
//! A Timeline view belongs to its session: one per session, closed with
//! its conversation. Hidden views release their runtime and glyph demand.
//! A shown running chart admits its next clock only after its current
//! glyph set painted ready, then asks for a frame four times a second.

use std::sync::Arc;

use ev_live::SessionKey;
use ev_ui::{Id, PaintCx, Ui};

use crate::app::Desk;
use crate::chrome::timeline;
use crate::timeline::TimelineView;
use crate::views::Body;

/// How often a running turn's open spans are drawn again: four frames a
/// second, in nanoseconds of the host's clock.
pub const TICK_NANOS: u64 = 250_000_000;

impl Desk {
    #[cfg(feature = "probe")]
    pub fn labels_mail_pumps(&self) -> crate::timeline::labels::probe::Pumps {
        self.labels_mail_pumps
    }

    /// A bounded fixture of already-dead owners and observable ordered mail.
    #[cfg(feature = "probe")]
    pub fn pose_labels_mail(&self, before: Option<&str>, hints: usize, after: Option<&str>) {
        assert!(hints <= 129, "bounded Labels pump fixture");
        if let Some(text) = before {
            self.inbox
                .push(crate::wiring::Mail::ProbeCopy(text.into()), &self.cx.waker);
        }
        for _ in 0..hints {
            self.inbox.push(
                crate::wiring::Mail::TimelineLabels(crate::timeline::labels::Hint::dead()),
                &self.cx.waker,
            );
        }
        if let Some(text) = after {
            self.inbox
                .push(crate::wiring::Mail::ProbeCopy(text.into()), &self.cx.waker);
        }
    }

    /// A new Timeline view of `session`: its watch starts at once.
    pub(crate) fn new_timeline(&self, session: &SessionKey) -> Body {
        Body::Timeline(Box::new(TimelineView::new(
            self.wiring.hub(),
            &self.cx,
            &self.styles,
            session,
            Arc::clone(&self.inbox),
        )))
    }

    /// Opens the active session's Timeline view, or shows it with the
    /// keyboard when it is open.
    pub fn open_timeline_view(&mut self) {
        let Some(session) = self.active_key().cloned() else {
            return;
        };
        let serial = if let Some(serial) = self.views.find_timeline(&session) {
            serial
        } else {
            let body = self.new_timeline(&session);
            self.push_view(&session, body)
        };
        if let Some(view) = self.views.timeline_mut(serial) {
            view.grab = true;
        }
        self.show_view(serial);
    }

    /// Toggle Timeline, `/timeline`: the active session's Timeline view
    /// opens or shows; with it on screen, the conversation does.
    pub fn toggle_timeline(&mut self) {
        let on_screen = self
            .views
            .shown
            .and_then(|serial| self.views.get(serial))
            .is_some_and(|view| {
                matches!(view.body, Body::Timeline(_))
                    && self.active_key().is_some_and(|key| view.owner == *key)
            });
        if on_screen {
            self.show_conversation();
        } else {
            self.open_timeline_view();
        }
    }

    /// Declares the Timeline view `serial`, which is on screen.
    pub(crate) fn timeline_page(&mut self, ui: &mut Ui, serial: u64) {
        let side = if self.sidebar_open {
            self.sidebar_width
        } else {
            0.0
        };
        let fallback = ui.input().size.w - side;
        let grab = self.command_resource() == Some(crate::panes::Resource::View(serial))
            && std::mem::take(&mut self.focus_view);
        let styles = self.styles;
        let now = (self.clock)();
        let Some(view) = self.views.timeline_mut(serial) else {
            return;
        };
        view.sync(ui);
        view.sync_label_visibility();
        view.labels.set_scale(ui.input().scale.0);
        let (from, to) = view.window();
        let basis = crate::timeline::labels::ChartBasis {
            generation: view.snapshot().generation,
            from: from.to_bits(),
            to: to.to_bits(),
            scroll: view.scroll.to_bits(),
            width: fallback.to_bits(),
            height: ui.input().size.h.to_bits(),
        };
        view.now =
            view.labels
                .prepare_clock(basis, now, view.snapshot().running && view.snapshot().ready);
        let (from, to) = view.window();
        view.labels.set_basis(crate::timeline::labels::ChartBasis {
            from: from.to_bits(),
            to: to.to_bits(),
            ..basis
        });
        let grab = grab || std::mem::take(&mut view.grab);
        let owner = view.session.clone();
        let mut out = timeline::Out::default();
        let marks = &mut self.marks;
        ui.scope(Id::new("view").with(serial), |ui| {
            let width = ui.rect(Id::new("timeline-page")).map_or(fallback, |r| r.w);
            out = timeline::show(ui, &styles, marks, view, width, grab);
        });
        view.sync_label_visibility();
        if let Some((from, area)) = out.marks {
            self.mark_clips.push((from, self.marks.len(), area));
        }
        if let Some(row) = out.jump {
            // the conversation shows first and the feed jumps in the frame
            // that declares it; the Timeline view stays open
            self.pending_jump = Some((owner.clone(), row.0));
            self.show_owner(Some(&owner));
        } else if out.leave {
            self.show_owner(Some(&owner));
        }
    }

    /// Whether the Timeline view on screen has a newer layout to take.
    pub(crate) fn timeline_wants_frame(&self) -> bool {
        self.views.iter().any(|view| {
            self.resource_visible(crate::panes::Resource::View(view.serial))
                && matches!(&view.body, Body::Timeline(timeline) if timeline.stale())
        })
    }

    /// Paints the Timeline view on screen; returns whether one is.
    pub(crate) fn paint_timeline(&mut self, cx: &mut PaintCx, serial: u64) -> bool {
        let Some(view) = self.views.timeline_mut(serial) else {
            return false;
        };
        if view.mode == crate::timeline::Mode::Chart {
            crate::timeline::paint::paint(view, cx);
        }
        true
    }

    /// The Timeline view on screen, for a test or a pose to change.
    pub fn shown_timeline_mut(&mut self) -> Option<&mut TimelineView> {
        let serial = self.views.shown?;
        self.views.timeline_mut(serial)
    }

    /// Poses the Timeline view for a screenshot.
    #[cfg(target_os = "macos")]
    pub fn pose_timeline(&mut self, pose: crate::auto::TimelinePose) {
        self.open_timeline_view();
        if let Some(view) = self.shown_timeline_mut() {
            view.posing = Some(pose);
            if pose == crate::auto::TimelinePose::Details {
                view.set_details(true);
            }
        }
        self.again = true;
    }

    /// Whether the Timeline view on screen shows its layout with every
    /// label it asked for: a screenshot waits for it.
    pub fn timeline_drawn(&mut self) -> bool {
        self.shown_timeline_mut().is_some_and(|view| {
            #[cfg(feature = "probe")]
            assert!(!view.labels.failed(), "the current glyph batch failed");
            #[cfg(target_os = "macos")]
            if view.posing.is_some() && view.snapshot().spans > 0 {
                return false;
            }
            view.snapshot().ready && !view.stale() && view.labels.settled()
        })
    }
}
