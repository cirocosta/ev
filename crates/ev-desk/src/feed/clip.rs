//! A long message is cut: the reader sees a preview and a control that
//! shows the rest ("Show more (N lines)" for a prompt, "View more" for an
//! answer). The model gives a message as many rows, so the cut is made of
//! the surface's own folds: the *cut row* ends the preview and folds, and
//! the rows after it (the *tail*) are one level deeper, which hides them
//! while the cut row is closed. The reader's choice is keyed by the
//! message's first row (its *head*), which stays the same when the cut
//! moves (an answer's cut depends on the width).
//!
//! These types are plain facts about rows. Which rows are cut, and where,
//! is decided in [`paint::message`](super::paint::message), the one
//! module that knows what a row holds.

use std::sync::Arc;

use rustc_hash::FxHashMap;

/// What a row is in a cut message.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ClipKind {
    /// The preview ends in this row. A prompt shows `lines` lines of it
    /// (`u32::MAX`: all) and says `hidden` more lines follow; an answer
    /// shows the whole row and says `hidden` is 0.
    Cut { lines: u32, hidden: u32 },
    /// After the cut: hidden while the cut row is closed.
    Tail,
}

/// A row's place in a cut message.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Clip {
    pub kind: ClipKind,
    /// The message's first row: the reader's choice is keyed by it.
    pub head: u64,
    /// The row is the message's last, so it carries "Show less" when the
    /// message is open.
    pub last: bool,
    /// The message starts open: an answer that was the latest keeps what
    /// the reader was reading.
    pub open_by_default: bool,
}

impl Clip {
    /// What the message folds to when the reader has not chosen.
    pub fn default(&self) -> ev_live::Fold {
        if self.open_by_default {
            ev_live::Fold::Open
        } else {
            ev_live::Fold::Closed
        }
    }
}

/// The cut rows of a feed, by row id.
#[derive(Clone, Debug, Default)]
pub struct Clips {
    rows: FxHashMap<u64, Clip>,
}

impl Clips {
    /// The row's place in a cut message, if it is in one.
    pub fn get(&self, id: u64) -> Option<&Clip> {
        self.rows.get(&id)
    }

    /// Whether no message is cut.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Makes `id` part of a cut message, or no longer one.
    pub fn set(&mut self, id: u64, clip: Option<Clip>) {
        match clip {
            Some(clip) => {
                self.rows.insert(id, clip);
            }
            None => {
                self.rows.remove(&id);
            }
        }
    }
}

/// The shared handle a list keeps.
pub type SharedClips = Arc<Clips>;
