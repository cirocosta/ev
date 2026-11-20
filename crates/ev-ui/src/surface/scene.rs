//! Equality proof for the selectable mapping from one paint to the next.
//! Keep weak identities only: scene history must not retain row payloads.
use std::num::NonZeroU64;
use std::sync::{
    Arc, Weak,
    atomic::{AtomicU64, Ordering},
};

use ev_draw::geom::{Rect, Scale};

use super::{Prepare, RowList, Surface, state::Held};

const MAX_ROWS: usize = 128;
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub(crate) struct SelectionScene {
    token: Option<NonZeroU64>,
    key: Option<Key>,
    rows: Vec<Row>,
}

#[derive(PartialEq)]
struct Key {
    clip: Rect,
    scale: Scale,
    index: u64,
    atlas: u64,
}

struct Row {
    id: u64,
    rect: Rect,
    held: Weak<Held>,
}

impl SelectionScene {
    pub fn update<L: RowList, P: Prepare<Row = L::Row>>(
        &mut self,
        surface: &Surface<L, P>,
        clip: Rect,
        scale: Scale,
    ) -> Option<NonZeroU64> {
        let shown = &surface.shown;
        if clip.is_empty() || shown.is_empty() || shown.len() > MAX_ROWS {
            self.key = None;
            self.token = None;
            self.rows.clear();
            return None;
        }
        let atlas = surface.atlas_epoch();
        let key = Key {
            clip,
            scale,
            index: surface.external.index_revision(),
            atlas,
        };
        if self.key.as_ref() == Some(&key) && self.shown_matches(surface) {
            return self.token;
        }

        self.token = None;
        self.key = None;
        self.rows.clear();
        for row in shown {
            let Some(held) = &row.held else { return None };
            if held.chunk.atlas_epoch().is_some_and(|epoch| epoch != atlas)
                || !surface.index.find_cursor(row.id).is_some_and(|cursor| {
                    let current = surface.index.row(&cursor);
                    !current.hidden && current.data.rev == held.rev
                })
            {
                return None;
            }
            self.rows.push(Row {
                id: row.id,
                rect: row.rect,
                held: Arc::downgrade(held),
            });
        }
        self.key = Some(key);
        self.token = NEXT_TOKEN
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .ok()
            .and_then(NonZeroU64::new);
        self.token
    }

    fn shown_matches<L: RowList, P: Prepare<Row = L::Row>>(&self, surface: &Surface<L, P>) -> bool {
        self.rows.len() == surface.shown.len()
            && self.rows.iter().zip(&surface.shown).all(|(a, b)| {
                a.id == b.id
                    && a.rect == b.rect
                    && b.held
                        .as_ref()
                        .is_some_and(|held| Arc::as_ptr(held) == a.held.as_ptr())
            })
    }

    // App build can replace (or fold) rows before it consumes queued input.
    // The nearest-text fallback must not retarget that motion to another row.
    pub fn model_matches<L: RowList, P: Prepare<Row = L::Row>>(
        &self,
        token: NonZeroU64,
        surface: &Surface<L, P>,
    ) -> bool {
        self.token == Some(token)
            && self.shown_matches(surface)
            && self.key.as_ref().is_some_and(|key| {
                key.index == surface.external.index_revision() && key.atlas == surface.atlas_epoch()
            })
    }
}
