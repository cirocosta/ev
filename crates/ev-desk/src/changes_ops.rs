//! What the window does with a Changes view: opening it (Cmd-Shift-C,
//! `/changes`, the palette, the view menu), declaring and painting it, and
//! taking the answers of its net diffs and steps. The view's state is in
//! [`changes`](crate::changes); the page in [`chrome::changes`](
//! crate::chrome::changes).
//!
//! A Changes view belongs to its session: one per session, closed with
//! its conversation. Opening it again shows the open one and never closes
//! it. A hidden view's watch keeps running but wakes nothing; what it
//! answers meanwhile is taken, and shows when the view does.

use std::sync::Arc;

use ev_draw::color::Paint;
use ev_draw::geom::Point;
use ev_draw::instance::Instance;
use ev_live::SessionKey;
use ev_ui::{Id, PaintCx, Ui};

use crate::app::Desk;
use crate::changes::ChangesView;
use crate::chrome::changes;
use crate::views::Body;
use crate::wiring::Mail;

impl Desk {
    /// A new Changes view of `session`: its watch starts at once.
    pub(crate) fn new_changes(&self, session: &SessionKey) -> Body {
        Body::Changes(Box::new(ChangesView::new(
            self.wiring.hub(),
            &self.cx,
            self.styles,
            session,
        )))
    }

    /// Toggle Changes, `/changes`: the active session's Changes view
    /// opens, or shows with the keyboard when it is open. It never closes.
    pub fn open_changes_view(&mut self) {
        let Some(session) = self.active_key().cloned() else {
            return;
        };
        let serial = if let Some(serial) = self.views.find_changes(&session) {
            serial
        } else {
            let body = self.new_changes(&session);
            self.push_view(&session, body)
        };
        if let Some(view) = self.views.changes_mut(serial) {
            view.grab = true;
        }
        self.show_view(serial);
    }

    /// Declares the Changes view `serial`, which is on screen.
    pub(crate) fn changes_page(&mut self, ui: &mut Ui, serial: u64) {
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let (inbox2, waker2) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let side = if self.sidebar_open {
            self.sidebar_width
        } else {
            0.0
        };
        let fallback = ui.input().size.w - side;
        let grab = self.command_resource() == Some(crate::panes::Resource::View(serial))
            && std::mem::take(&mut self.focus_view);
        let styles = self.styles;
        let Some(view) = self.views.changes_mut(serial) else {
            return;
        };
        view.sync(ui);
        view.counts();
        view.fetch(
            move |answer| inbox.push(Mail::ChangesNet(serial, answer), &waker),
            move |answer| inbox2.push(Mail::ChangesSteps(serial, answer), &waker2),
            ui,
        );
        let grab = grab || std::mem::take(&mut view.grab);
        let owner = view.session.clone();
        let mut out = changes::Out::default();
        let marks = &mut self.marks;
        ui.scope(Id::new("view").with(serial), |ui| {
            let width = ui.rect(Id::new("changes-page")).map_or(fallback, |r| r.w);
            out = changes::show(ui, &styles, marks, view, width, grab);
        });
        if let Some((from, area)) = out.marks {
            self.mark_clips.push((from, usize::MAX, area));
        }
        if let Some(row) = out.jump {
            // the conversation shows first and the feed jumps in the frame
            // that declares it; the Changes view stays open
            self.pending_jump = Some((owner.clone(), row.0));
            self.show_owner(Some(&owner));
        } else if out.leave {
            self.show_owner(Some(&owner));
        }
        if let Some((session, path)) = out.edit
            && let Some(origin) = self.panes.placement(crate::panes::Resource::View(serial))
        {
            let root = self.session_root(&session);
            self.open_workspace_file_as_in(origin, &session, &root, &path, 1, false);
        }
    }

    /// Whether the Changes view on screen has a newer list to take.
    pub(crate) fn changes_want_frame(&self) -> bool {
        self.views.iter().any(|view| {
            self.resource_visible(crate::panes::Resource::View(view.serial))
                && matches!(&view.body, Body::Changes(changes) if changes.stale())
        })
    }

    /// Whether the Changes view on screen has rows in view that wait for
    /// the prepare pool.
    pub(crate) fn changes_rows_wait(&mut self) -> bool {
        if self.covered() {
            return false;
        }
        let panes = &self.panes;
        self.views.list.iter_mut().any(|view| {
            panes
                .selected()
                .any(|resource| resource == crate::panes::Resource::View(view.serial))
                && match &mut view.body {
                    Body::Changes(changes) => {
                        changes
                            .list
                            .layout()
                            .is_some_and(|layout| layout.needs_frame)
                            || changes
                                .diff
                                .view
                                .layout()
                                .is_some_and(|layout| layout.needs_frame)
                    }
                    _ => false,
                }
        })
    }

    /// Paints the surfaces of the Changes view on screen and the fill of
    /// its picked file; returns whether one is.
    pub(crate) fn paint_changes(&mut self, cx: &mut PaintCx, serial: u64) -> bool {
        let Some(view) = self.views.changes_mut(serial) else {
            return false;
        };
        view.list.paint(cx);
        paint_pick(view, cx);
        view.diff.view.paint(cx);
        true
    }

    /// Takes the net diff a Changes view asked for.
    pub(crate) fn changes_net(&mut self, serial: u64, answer: ev_live::NetAnswer, ui: &mut Ui) {
        if let Some(view) = self.views.changes_mut(serial) {
            view.net_answer(answer, ui);
        }
        self.changes_consumed += 1;
    }

    /// Takes the steps a Changes view asked for.
    pub(crate) fn changes_steps(&mut self, serial: u64, answer: ev_live::StepsAnswer, ui: &mut Ui) {
        if let Some(view) = self.views.changes_mut(serial) {
            view.steps_answer(answer, ui);
        }
        self.changes_consumed += 1;
    }

    /// How many answers of Changes views the window took: a barrier for a
    /// test that asserts what an answer did not change.
    pub fn changes_consumed(&self) -> u64 {
        self.changes_consumed
    }

    /// Opens the active session's Changes view: a screenshot's pose and a
    /// test's step.
    pub fn show_changes(&mut self) {
        self.open_changes_view();
    }

    /// Poses the Changes view for a screenshot.
    #[cfg(target_os = "macos")]
    pub fn pose_changes(&mut self, pose: crate::auto::ChangesPose) {
        use crate::auto::ChangesPose;
        self.open_changes_view();
        let Some(view) = self.shown_changes_mut() else {
            return;
        };
        match pose {
            ChangesPose::Steps => view.mode = crate::changes::Mode::Steps,
            ChangesPose::NarrowDiff => view.detail = true,
            ChangesPose::Last => view.pick_last = true,
            ChangesPose::Net | ChangesPose::List | ChangesPose::Loading => {}
        }
        self.again = true;
    }

    /// Whether the Changes view on screen shows what `pose` asks for, with
    /// its rows prepared: a screenshot waits for it.
    #[cfg(target_os = "macos")]
    pub fn changes_posed(&mut self, pose: crate::auto::ChangesPose) -> bool {
        use crate::auto::ChangesPose;
        use crate::changes::{Fetch, Mode};
        let Some(view) = self.shown_changes_mut() else {
            return false;
        };
        // a narrow diff shows in the list's place: the list is not laid out
        let drawn = (view.detail
            || view
                .list
                .layout()
                .is_some_and(|l| !l.needs_frame && l.placeholders == 0))
            && view
                .diff
                .view
                .layout()
                .is_none_or(|l| !l.needs_frame && l.placeholders == 0);
        let snap = view.snapshot();
        if !snap.ready {
            return false;
        }
        if snap.files.is_empty() {
            return true;
        }
        if pose == ChangesPose::List {
            return drawn;
        }
        if pose == ChangesPose::Last && view.pick_last {
            return false;
        }
        let answered = match view.mode {
            Mode::Net => match &view.net {
                Fetch::Ready(..) | Fetch::Failed(..) => pose != ChangesPose::Loading,
                Fetch::Asking(..) => pose == ChangesPose::Loading,
                Fetch::None => false,
            },
            Mode::Steps => matches!(view.steps, Fetch::Ready(..) | Fetch::Failed(..)),
        };
        answered && drawn
    }

    /// The Changes view on screen, for a test or a pose to change.
    pub fn shown_changes_mut(&mut self) -> Option<&mut ChangesView> {
        let serial = self.views.shown?;
        self.views.changes_mut(serial)
    }
}

/// The picked file's row as a `fill_2` card one chrome bleed in from the
/// list's edges, drawn over the row's chunk so a pick prepares nothing.
fn paint_pick(view: &mut ChangesView, cx: &mut PaintCx) {
    let Some(file) = view.cursor else { return };
    let Some(row) = view.snapshot().row_of(file) else {
        return;
    };
    let Some(list) = view.list.rect(cx) else {
        return;
    };
    let Some(id) = view.row_id(row) else { return };
    let Some(rect) = view.list.surface().row_rect(id) else {
        return;
    };
    let clip = rect.intersect(list);
    if clip.w <= 0.0 || clip.h <= 0.0 {
        return;
    }
    let inset = crate::theme::space::S8;
    let card = ev_draw::geom::Rect::new(
        rect.x + inset,
        rect.y,
        (rect.w - 2.0 * inset).max(0.0),
        rect.h,
    );
    let slot = cx
        .frame()
        .slot(ev_draw::frame::Slot::new(Point::default(), clip, 1.0));
    cx.frame().mid(
        Instance::quad(card, Paint::indexed(crate::theme::role::FILL_2))
            .radius(crate::theme::radius::CONTROL),
        slot,
    );
}
