//! action context belongs to exact root rows, independently of their text.

use std::sync::Arc;

use ev_live::RowId;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    ReadOnly,
    Ready,
    Busy,
}

#[derive(Clone, Default)]
pub(crate) struct Waits {
    pub approval: Option<RowId>,
    pub question: Option<RowId>,
    pub busy: Option<RowId>,
    pub note: Option<Arc<str>>,
    /// What this window is doing about each nonblocking question card,
    /// by the card's row. Shared until a card's state changes.
    pub cards: Arc<Cards>,
    pub revision: u32,
}

/// The window's state of nonblocking question cards.
#[derive(Default)]
pub(crate) struct Cards {
    /// By card id: the painter of a card row reads its own.
    pub looks: rustc_hash::FxHashMap<Arc<str>, Card>,
    /// The rows whose looks this state may change from the one before:
    /// only those paint again.
    pub rows: Vec<u64>,
}

/// What this window is doing about one card. Where the card stands is the
/// journal's (its row's status); this is only what is on its way here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Card {
    /// Put away with Later: folded to a line, never answered or closed.
    pub later: bool,
    pub phase: Phase,
    /// Why the last attempt did not go through.
    pub notice: Option<Arc<str>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Idle,
    /// Reading the card, keeping the operation, or sending it.
    Busy,
    /// The answer was lost: Try again sends the same operation.
    Uncertain,
}

impl Waits {
    pub fn same(&self, other: &Self) -> bool {
        self.approval == other.approval
            && self.question == other.question
            && self.busy == other.busy
            && Arc::ptr_eq(&self.cards, &other.cards)
            && match (&self.note, &other.note) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
    }

    pub fn targets(&self) -> [Option<RowId>; 2] {
        [self.approval, self.question]
    }
}
