//! The timeline panel over the transcript: its model, built while it
//! shows, laid out over a few frames, and dropped when the transcript or
//! a child changes.

use std::cell::RefCell;
use std::rc::Rc;

use ev_gui::{AnyElement, Context, Entity, Window};

use super::SessionView;
use crate::flame;
use crate::timeline;

type Cached = ((bool, bool, Option<flame::Range>), Rc<flame::Model>);

/// Whether the timeline panel shows, and what it draws.
#[derive(Default)]
pub(super) struct Strip {
    pub(super) open: bool,
    /// The model the panel draws, and whether it holds the graph rather
    /// than the chart.
    model: RefCell<Option<Cached>>,
    /// The finished turns the timeline laid out, kept across rebuilds.
    memo: RefCell<flame::Memo>,
}

impl Strip {
    /// Drops the model, so the next frame builds it again from what it
    /// can keep of this one.
    pub(super) fn drop_model(&self) {
        if let Some((_, model)) = self.model.take() {
            self.memo.borrow_mut().recycle(model);
        }
    }

    /// Forgets the turns laid out, for a log replayed from its start.
    pub(super) fn forget(&self) {
        self.memo.take();
    }

    /// Whether the model still has turns to lay out.
    pub(super) fn laying_out(&self) -> bool {
        self.model
            .borrow()
            .as_ref()
            .is_some_and(|(_, model)| model.pending > 0)
    }
}

impl SessionView {
    /// Closes the topmost of the timeline, Changes and the file pane, and
    /// reports whether one was open.
    pub fn close_overlay(&mut self, cx: &mut Context<Self>) -> bool {
        if self.folding_menu.take().is_some() {
            cx.notify();
            return true;
        }
        if self.close_draft(cx) {
            return true;
        }
        if self.strip.open {
            self.toggle_timeline(cx);
        } else if self.changing.open {
            self.changing.open = false;
            self.changing.forget();
            self.sync_children(cx);
            self.relayout_pane();
            cx.notify();
        } else if self.files.visible && !self.presentation.managed {
            self.files.visible = false;
            cx.notify();
        } else {
            return false;
        }
        true
    }

    pub(crate) fn show_timeline(&mut self, cx: &mut Context<Self>) {
        if !self.strip.open {
            self.toggle_timeline(cx);
        }
    }

    pub(crate) fn show_record(&mut self, cx: &mut Context<Self>) {
        if self.strip.open {
            self.toggle_timeline(cx);
        }
    }

    pub(super) fn toggle_timeline(&mut self, cx: &mut Context<Self>) {
        self.panel.cancel_gesture();
        self.strip.open = !self.strip.open;
        self.strip.drop_model();
        self.sync_children(cx);
        cx.notify();
    }

    /// What the timeline panel draws, while it shows.
    pub fn flame_model(&self) -> Option<Rc<flame::Model>> {
        if !self.strip.open {
            return None;
        }
        let mut cache = self.strip.model.borrow_mut();
        let graph = self.panel.graph;
        let key = (graph, self.panel.subagent_details, self.panel.range());
        if cache.as_ref().is_none_or(|(built, _)| *built != key) {
            if let Some((_, model)) = cache.take() {
                self.strip.memo.borrow_mut().recycle(model);
            }
            let children = self.flame_children();
            let now = chrono::Utc::now().fixed_offset();
            let _trace = crate::perf::span(c"flame build");
            let memo = &mut self.strip.memo.borrow_mut();
            let model = flame::build_presentation(
                &self.transcript,
                &children,
                now,
                memo,
                flame::Build {
                    graph,
                    budget: Some(LAY_BUDGET),
                    selected: self.panel.range(),
                    details: self.panel.subagent_details,
                },
            );
            *cache = Some((key, Rc::new(model)));
        }
        cache.as_ref().map(|(_, model)| Rc::clone(model))
    }

    /// The timeline panel, while it shows. A long session lays out over a
    /// few frames: each lays out what it has time for and asks for the
    /// next.
    pub(super) fn timeline(&self, view: &Entity<Self>, window: &mut Window) -> Option<AnyElement> {
        if self.goal_reader_open()
            || (self
                .transcript
                .state
                .goal
                .as_ref()
                .is_some_and(|goal| goal.status != ev_protocol::GOAL_CLEARED)
                && self.surface_size(window).height < ev_gui::px(600.))
        {
            return None;
        }
        if self.strip.laying_out() {
            self.strip.drop_model();
        }
        let model = self.flame_model()?;
        if self.strip.laying_out() {
            // the bar is the cheapest pane: notifying it draws the session
            // view again, but not the transcript, the inspector and the box.
            crate::perf::next_frame(window, self.panes.bar_id());
        }
        let detail = self.panel.detail(&model, |span| {
            span.detail(&self.transcript, &self.flame_children())
        });
        Some(timeline::render(&self.panel, &model, detail, view, window))
    }

    /// The children's transcripts, by the call that started each.
    fn flame_children(&self) -> flame::Children<'_> {
        self.children
            .iter()
            .map(|(call, child)| (*call, &child.transcript))
            .collect()
    }
}

/// How long a frame may spend laying out the turns of the timeline.
const LAY_BUDGET: std::time::Duration = std::time::Duration::from_micros(3200);
