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
    pub revision: u32,
}

impl Waits {
    pub fn same(&self, other: &Self) -> bool {
        self.approval == other.approval
            && self.question == other.question
            && self.busy == other.busy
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
