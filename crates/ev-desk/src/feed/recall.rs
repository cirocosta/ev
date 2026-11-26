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
pub(super) struct RecallControls {
    shown: Vec<Shown>,
    restore_focus: Option<u64>,
}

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
            if let Some(previous) = self.shown.get_mut(count) {
                changed |= *previous != shown;
                *previous = shown;
            } else {
                self.shown.push(shown);
                changed = true;
            }
            count += 1;
        }
        changed |= self.shown.len() != count;
        self.shown.truncate(count);
        changed
    }

    pub(super) fn declare(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        surface: &Surface<FeedList, FeedPrepare>,
        list: &FeedList,
    ) -> Option<usize> {
        let feed = Id::new("feed");
        if self.restore_focus.is_some() && ui.focused() != Some(ui.scoped(feed)) {
            self.restore_focus = None;
        }
        let area = ui.rect(feed)?;
        let mut activation = None;
        for shown in &self.shown {
            if surface.row_content_top(shown.id).is_none() {
                continue;
            }
            let Some((index, rect)) = surface.row_index(shown.id).zip(surface.row_rect(shown.id))
            else {
                continue;
            };
            let Some(owner_index) = list.rows().get(index).and_then(|row| match &*row.body {
                RowBody::MemoryFact(fact) => index.checked_sub(fact.disclosure_offset?),
                RowBody::MemoryMore(_) => Some(index),
                _ => None,
            }) else {
                continue;
            };
            let Some(row) = list.get(owner_index) else {
                continue;
            };
            let RowBody::MemoryMore(closed) = row.body() else {
                continue;
            };
            if row.open() != (owner_index != index) {
                continue;
            }
            let id = row.row_id();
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
                if !row.open() && self.restore_focus == Some(id) {
                    self.restore_focus = None;
                    ui.focus(control);
                }
                if button(
                    ui,
                    styles,
                    None,
                    control,
                    Button::new(Kind::Link, label).flush(true),
                ) && let Some(order) = ui.last_click_order(ui.scoped(control))
                    && activation.is_none_or(|(last, _, _, _)| order > last)
                    && surface.hit_is_current(&SurfaceHit {
                        index: shown.index,
                        id: shown.id,
                        present: true,
                        hit: Some(CONTROL_BOUNDS),
                        local: Point::default(),
                    })
                {
                    activation = Some((order, owner_index, id, row.open()));
                }
            });
        }
        let (_, index, id, was_open) = activation?;
        self.restore_focus = was_open.then_some(id);
        // Either destination can be offscreen. Keep focus in the feed until a
        // collapsed control is visible, and only restore while it still owns focus.
        ui.focus(feed);
        Some(index)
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
