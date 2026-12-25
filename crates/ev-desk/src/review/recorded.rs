//! A completed turn's recorded file edits. This view has no Git route.

use ev_live::{RowId, SessionKey, row::RecordedFile};
use ev_ui::{Context, Edges, Id, PaintCx, Sizing, Style, Ui, surface::Anchor};

use super::diff;
use crate::app::Desk;
use crate::feed::copy::{FeedClipboard, FeedCopy};
use crate::panes::{PaneId, Resource};
use crate::theme::{Type, role, space};
use crate::views::Body;

pub struct Recorded {
    end: RowId,
    diff: diff::Diff,
}

impl Recorded {
    fn new(cx: &Context, end: RowId, files: &[RecordedFile]) -> Self {
        let mut diff = diff::Diff::new(cx);
        diff.show_recorded(files);
        Self { end, diff }
    }

    fn select(&mut self, file: usize) {
        if let Some(id) = self.diff.heading_id(file) {
            self.diff
                .view
                .surface_mut()
                .scroll_to(Anchor::Row { id, offset: 0.0 });
        }
    }

    #[cfg(feature = "probe")]
    pub fn rows(&self) -> impl Iterator<Item = ev_ui::surface::ShownRow<'_>> {
        self.diff.view.surface().shown_rows()
    }
}

impl Desk {
    fn recorded_review_mut(&mut self, serial: u64) -> Option<&mut Recorded> {
        let view = self
            .views
            .list
            .iter_mut()
            .find(|view| view.serial == serial)?;
        match &mut view.body {
            Body::Recorded(review) => Some(review),
            _ => None,
        }
    }

    pub(crate) fn open_recorded_review(
        &mut self,
        origin: PaneId,
        key: &SessionKey,
        end: RowId,
        files: Vec<RecordedFile>,
        file: usize,
    ) {
        let existing = self
            .views
            .list
            .iter_mut()
            .find_map(|view| match &mut view.body {
                Body::Recorded(review) if view.owner == *key && review.end == end => {
                    // A later replay may fill in details that were not available
                    // when the tab was first opened.
                    review.diff.show_recorded(&files);
                    review.select(file);
                    Some(view.serial)
                }
                _ => None,
            });
        let serial = existing.unwrap_or_else(|| {
            let mut review = Recorded::new(&self.cx, end, &files);
            review.select(file);
            self.push_view_in(origin, key, Body::Recorded(Box::new(review)))
        });
        self.show_view(serial);
    }

    pub(crate) fn recorded_page(
        &mut self,
        ui: &mut Ui,
        serial: u64,
        clipboard: &mut FeedClipboard,
    ) {
        let grab = self.command_resource() == Some(Resource::View(serial))
            && std::mem::take(&mut self.focus_view);
        let style = Type::CAPTION.style(self.cx.shaper.as_ref(), role::TEXT_2);
        let Some(review) = self.recorded_review_mut(serial) else {
            return;
        };
        ui.container(Id::new("recorded-description"), &Style::row().size(Sizing::GROW, Sizing::FIT).padding(Edges::all(space::S12)), |ui| {
            ui.label(
                Id::new("recorded-explanation"),
                "File tool patches from this turn, in edit order. Counts describe the turn, not each patch.",
                &style,
                true,
            );
        });
        if grab {
            ui.focus(diff::VIEW);
        }
        let response = review.diff.view.declare(ui);
        if let Some((order, text)) = response.selection_copy {
            clipboard.offer(order, FeedCopy::Text(text));
        }
    }

    pub(crate) fn paint_recorded_review(&mut self, cx: &mut PaintCx, serial: u64) -> bool {
        let Some(review) = self.recorded_review_mut(serial) else {
            return false;
        };
        review.diff.view.paint(cx);
        true
    }
}
