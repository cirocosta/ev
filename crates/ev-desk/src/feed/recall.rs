//! The focusable disclosures of recalled memories, declared from prepared
//! rows in view. The feed's body and folds still own the text and state.

use ev_draw::geom::{Point, Rect};
use ev_live::RowBody;
use ev_ui::surface::{RowList, Surface, SurfaceHit};
use ev_ui::{Align, Anchor, Id, Sizing, Style, Ui};

use super::{FeedList, FeedPrepare};
use crate::chrome::controls::{Button, Kind, button};
use crate::theme::Styles;

/// A geometry marker with no pointer action. The real button is above it.
pub(super) const CONTROL_BOUNDS: u64 = 2;

#[derive(Copy, Clone, PartialEq)]
struct Shown {
    id: u64,
    index: usize,
    local: Rect,
    placed: Rect,
}

#[derive(Default)]
pub(super) struct RecallControls(Vec<Shown>);

impl RecallControls {
    pub(super) fn track(&mut self, surface: &Surface<FeedList, FeedPrepare>) -> bool {
        let area = surface.shown_viewport();
        let mut count = 0;
        let mut changed = false;
        for row in surface.shown_rows() {
            let Some(local) = row.chunk.and_then(|chunk| chunk.hit_rect(CONTROL_BOUNDS)) else {
                continue;
            };
            let shown = Shown {
                id: row.id,
                index: row.index,
                local,
                placed: place(local, row.rect, area),
            };
            if let Some(previous) = self.0.get_mut(count) {
                changed |= *previous != shown;
                *previous = shown;
            } else {
                self.0.push(shown);
                changed = true;
            }
            count += 1;
        }
        changed |= self.0.len() != count;
        self.0.truncate(count);
        changed
    }

    pub(super) fn declare(
        &self,
        ui: &mut Ui,
        styles: &Styles,
        surface: &Surface<FeedList, FeedPrepare>,
        list: &FeedList,
    ) -> Option<usize> {
        let feed = Id::new("feed");
        let area = ui.rect(feed)?;
        let mut activation = None;
        for shown in &self.0 {
            let id = shown.id;
            if surface.row_content_top(id).is_none() {
                continue;
            }
            let Some((index, rect)) = surface.row_index(id).zip(surface.row_rect(id)) else {
                continue;
            };
            let Some(row) = list.get(index).filter(|row| row.row_id() == id) else {
                continue;
            };
            let RowBody::MemoryMore(closed) = row.body() else {
                continue;
            };
            let rect = place(shown.local, rect, area);
            // keep the whole button and its focus ring in the feed.
            if rect.y < 0.0 || rect.y + rect.h > area.h {
                continue;
            }
            let label = if row.open() { "View less" } else { closed };
            let anchor = Anchor::Inside {
                id: feed,
                x: Align::Start,
                y: Align::Start,
                offset: Point::new(rect.x, rect.y),
            };
            let style = Style::row().size(Sizing::Fixed(rect.w), Sizing::Fixed(rect.h));
            ui.floating_control(Id::new("recall").with(id), anchor, feed, &style, |ui| {
                let control = Id::new("disclosure");
                if button(
                    ui,
                    styles,
                    None,
                    control,
                    Button::new(Kind::Link, label).flush(true),
                ) && let Some(order) = ui.last_click_order(ui.scoped(control))
                    && activation.is_none_or(|(last, _)| order > last)
                    && surface.hit_is_current(&SurfaceHit {
                        index: shown.index,
                        id,
                        present: true,
                        hit: Some(CONTROL_BOUNDS),
                        local: Point::default(),
                    })
                {
                    activation = Some((order, index));
                }
            });
        }
        activation.map(|(_, index)| index)
    }
}

fn place(local: Rect, row: Rect, area: Rect) -> Rect {
    Rect::new(
        row.x + local.x - area.x,
        row.y + local.y - area.y,
        local.w,
        local.h,
    )
}
