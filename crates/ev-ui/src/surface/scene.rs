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
    index: u64,
    rows: Vec<Row>,
}

#[derive(PartialEq)]
struct Key {
    clip: Rect,
    scale: Scale,
    atlas: u64,
}

struct Row {
    id: u64,
    index: usize,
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
        let key = Key { clip, scale, atlas };
        let index = surface.external.index_revision();
        let unchanged = self.key.as_ref() == Some(&key) && self.shown_matches(surface);
        if unchanged && self.index == index {
            return self.token;
        }
        if !Self::current_rows(surface, atlas) {
            self.key = None;
            self.token = None;
            self.rows.clear();
            return None;
        }
        self.index = index;
        if unchanged {
            return self.token;
        }

        self.rows.clear();
        self.rows.extend(shown.iter().filter_map(|row| {
            Some(Row {
                id: row.id,
                index: row.index,
                rect: row.rect,
                held: Arc::downgrade(row.held.as_ref()?),
            })
        }));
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
                    && a.index == b.index
                    && a.rect == b.rect
                    && b.held
                        .as_ref()
                        .is_some_and(|held| Arc::as_ptr(held) == a.held.as_ptr())
            })
    }

    // Check only laid-out rows after an index change, never the whole
    // transcript. A tail append need not change any selectable row.
    fn current_rows<L: RowList, P: Prepare<Row = L::Row>>(
        surface: &Surface<L, P>,
        atlas: u64,
    ) -> bool {
        surface.shown.iter().all(|row| {
            let Some(held) = &row.held else { return false };
            held.chunk.atlas_epoch().is_none_or(|epoch| epoch == atlas)
                && surface.index.find_cursor(row.id).is_some_and(|cursor| {
                    let current = surface.index.row(&cursor);
                    cursor.index() == row.index && !current.hidden && current.data.rev == held.rev
                })
        })
    }

    // App build can replace, fold or move rows before consuming input.
    // Do not let the nearest-caret search silently pick a different row.
    pub fn model_matches<L: RowList, P: Prepare<Row = L::Row>>(
        &mut self,
        token: NonZeroU64,
        surface: &Surface<L, P>,
    ) -> bool {
        if self.token != Some(token) || !self.shown_matches(surface) {
            return false;
        }
        let atlas = surface.atlas_epoch();
        if !self.key.as_ref().is_some_and(|key| key.atlas == atlas) {
            return false;
        }
        let index = surface.external.index_revision();
        if self.index != index {
            if !Self::current_rows(surface, atlas) {
                return false;
            }
            self.index = index;
        }
        true
    }
}
