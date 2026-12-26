//! Replay an existing journal into authoritative session state.

use crate::{AuthoritativeState, Journal, Result, journal, refuse_disabled_reclaim};
use std::path::Path;

/// The authority `journal`'s durable records fold into, as a load builds
/// it: a failed group write leaves state ahead of them.
pub(super) fn durable_state(journal: &Journal) -> Result<AuthoritativeState> {
    let mut state = AuthoritativeState::default();
    for line in journal.lines() {
        state.apply_line(&journal::decode(line), line)?;
    }
    Ok(state)
}

/// Open the journal at `path` and fold its records into a new authority,
/// which keeps message records as the journal's lines. Each record folds
/// from its line's text, which most records need not decode as a value.
pub(super) fn open_journal(
    path: &Path,
    on_trim: impl FnOnce(),
) -> Result<(Journal, AuthoritativeState)> {
    let mut state = AuthoritativeState::default();
    let journal = Journal::open_with_lines(
        path,
        |text, line| {
            state.apply_text(text, line)?;
            // Runs under the writer lock, before tail repair or sync.
            refuse_disabled_reclaim(&state)
        },
        on_trim,
    )?;
    Ok((journal, state))
}
