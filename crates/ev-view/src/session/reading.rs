//! preserve a visible streaming block when its rows become one committed answer.
use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, Bounds, IntoElement, ParentElement, Pixels, Styled, canvas, div, point, px,
};

use super::{Key, SessionView, rows::Row};

#[derive(Clone, Copy)]
pub(super) struct Anchor {
    pub(super) key: Key,
    pub(super) block: usize,
    pub(super) top: Pixels,
    pub(super) viewport: Bounds<Pixels>,
}

impl SessionView {
    pub(super) fn reading_before_batch(&self, batch: &[crate::feed::Followed]) -> Option<Anchor> {
        batch
            .iter()
            .any(|followed| {
                matches!(followed,
            crate::feed::Followed::Signal(ev_client::Signal::Event(event))
                if event.message.as_ref().is_some_and(|message|
                    message.role == ev_protocol::ROLE_ASSISTANT))
            })
            .then(|| self.stream_reading_anchor())
            .flatten()
    }

    pub(super) fn reading_after_batch(&self, reading: Option<Anchor>, reset: bool) {
        if let Some(reading) = reading.filter(|reading| {
            !reset && self.folds.text_full(reading.key)
                && matches!(self.transcript.entries.get(reading.key.entry), Some(ev_protocol::Entry::Turn(turn))
                    if matches!(turn.items.get(reading.key.item), Some(ev_protocol::Item::Assistant { .. })))
        }) {
            self.stream_anchor.set(Some(reading));
        }
    }

    pub(super) fn answer_reading_anchor(
        &self,
        key: Key,
        count: usize,
        commented: bool,
    ) -> Option<Anchor> {
        let reading = self
            .stream_anchor
            .get()
            .filter(|anchor| anchor.key == key)?;
        if reading.block >= count || commented || !self.folds.text_full(key) {
            self.stream_anchor.set(None);
            return None;
        }
        Some(reading)
    }

    pub(super) fn stream_reading_anchor(&self) -> Option<Anchor> {
        if self.at_tail.get() || self.search_follow.get() {
            return None;
        }
        let top = self.list.logical_scroll_top();
        let key = super::rows::stream_key(&self.transcript)?;
        let viewport = self.list.viewport_bounds();
        let mut best = None;
        let mut visible = px(0.);
        // prefer a substantial visible block over a clipped leading line.
        for (ix, (row, _)) in self.rows.iter().enumerate().skip(top.item_ix) {
            let Row::Stream(entry, block) = *row else {
                break;
            };
            if entry != key.entry || block == usize::MAX {
                break;
            }
            let Some(bounds) = self.list.bounds_for_item(ix) else {
                break;
            };
            if bounds.top() >= viewport.bottom() {
                break;
            }
            let previous_activity = ix
                .checked_sub(1)
                .is_some_and(|previous| self.activity_row(self.rows[previous].0));
            let gap = super::drawing::row_spacing(*row, false, previous_activity);
            let start = bounds.top() + px(gap);
            let height =
                (bounds.bottom().min(viewport.bottom()) - start.max(viewport.top())).max(px(0.));
            if height > visible {
                visible = height;
                best = Some(Anchor {
                    key,
                    block,
                    top: start,
                    viewport,
                });
            }
        }
        best
    }
}

pub(super) fn preserve(child: AnyElement, pending: Rc<Cell<Option<Anchor>>>) -> AnyElement {
    div()
        .relative()
        .child(child)
        .child(
            canvas(
                move |bounds, window, _| {
                    let Some(anchor) = pending.get() else {
                        return;
                    };
                    let moved = bounds.top() - anchor.top;
                    if moved.abs() <= px(0.5) {
                        pending.set(None);
                        return;
                    }
                    // reveal the viewport around this block at its old screen position.
                    // the list honors this during prepaint and repeats layout before painting.
                    let mut wanted = anchor.viewport;
                    wanted.origin += point(px(0.), moved);
                    wanted.size.height -= px(super::TRANSCRIPT_BOTTOM_PADDING);
                    window.request_autoscroll(wanted);
                },
                |_, (), _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .into_any_element()
}
