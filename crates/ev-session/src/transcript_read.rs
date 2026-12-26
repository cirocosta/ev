//! Read-only, incarnation-bound snapshots of the committed session journal.

use std::io::Read;

use ev_protocol::MAX_FILE_BYTES;

use crate::{AuthoritativeState, Journal, Manager, Result, SessionError, input, lock, validate_id};

/// The most bytes of whole lines that [`Manager::read_records`] returns, but
/// for a line that is longer by itself.
const RECORDS_PAGE: usize = 8 << 20;

impl Manager {
    /// The committed journal lines after sequence number `after`, exactly as
    /// stored. A page contains whole lines up to 8 MiB, or one longer line.
    /// Advance `after` to the last returned sequence number; an empty page
    /// means there are no later committed records in this read.
    ///
    /// This method never loads, repairs, or changes the session.
    ///
    /// # Errors
    ///
    /// Returns an error if the journal cannot be read or if `expected` does
    /// not match the session incarnation. A deleted session is not found.
    pub fn read_records(&self, id: &str, expected: &str, after: u64) -> Result<Vec<u8>> {
        validate_id(id)?;
        if expected.trim().is_empty() {
            return Err(SessionError::invalid(
                "expected incarnation must be nonempty",
            ));
        }
        let after = usize::try_from(after).unwrap_or(usize::MAX);
        if let Some(session) = self.loaded(id) {
            return loaded_records(&session, id, expected, after);
        }
        let reservation = self.operations.reserve(self.admit(id), id);
        let _running = reservation.run();
        if let Some(session) = self.loaded(id) {
            return loaded_records(&session, id, expected, after);
        }
        // a journal takes several pages: only the first reads all of it.
        let folded = self.folded(id)?;
        check_incarnation(folded.incarnation.as_deref(), expected)?;
        Ok(page(&folded.lines, after).concat())
    }

    /// Export the committed transcript as its original UTF-8 journal bytes.
    /// Unlike [`Self::read_records`], this returns the whole transcript in
    /// one response. It checks the recorded workspace binding when present,
    /// without loading or repairing a dormant session.
    ///
    /// # Errors
    ///
    /// Returns an error for an incarnation mismatch, an unreadable or
    /// incomplete transcript, a transcript over 2.5 MiB, or a workspace
    /// that cannot be verified.
    pub fn read_transcript(&self, id: &str, expected: &str) -> Result<Vec<u8>> {
        validate_id(id)?;
        if expected.trim().is_empty() {
            return Err(SessionError::invalid(
                "expected incarnation must be nonempty",
            ));
        }
        let bytes = if let Some(session) = self.loaded(id) {
            let (bytes, archived) = capture_loaded(&session, id, expected)?;
            if !archived {
                session.verify_workspace()?;
            }
            bytes
        } else {
            let reservation = self.operations.reserve(self.admit(id), id);
            let running = reservation.run();
            if let Some(session) = self.loaded(id) {
                let (bytes, archived) = capture_loaded(&session, id, expected)?;
                drop(running);
                drop(reservation);
                if !archived {
                    session.verify_workspace()?;
                }
                bytes
            } else {
                // This is the only pathname open; do not load, repair, or
                // use a separately read summary to authorize these bytes.
                let file = Journal::open_reader(&self.path(id))?;
                crate::files::check_metadata(&file.metadata()?)?;
                let mut bytes = Vec::new();
                file.take((MAX_FILE_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)?;
                check_text(&bytes)?;
                if !bytes.ends_with(b"\n") {
                    return Err(SessionError::invalid("session transcript is incomplete"));
                }
                let bytes = bytes::Bytes::from(bytes);
                let len = bytes.len() as u64;
                let mut state = AuthoritativeState::default();
                let mut covered = 0;
                let (_, end) = crate::journal::scan_captured(bytes.clone(), |text, line| {
                    state.apply_text(text, &line)?;
                    covered += line.len() as u64;
                    Ok(())
                })?;
                if end != len || covered != len {
                    return Err(SessionError::invalid("session transcript is incomplete"));
                }
                check_owner(&state, id, expected)?;
                drop(running);
                drop(reservation);
                if state.archive_volume_cleanup().is_none() {
                    self.verify_lifecycle_binding(&state.session, state.workspace.as_ref())?;
                }
                // release the retained line slices before taking back the buffer.
                drop(state);
                return Ok(Vec::from(bytes));
            }
        };
        check_text(&bytes)?;
        Ok(bytes)
    }
}

fn loaded_records(
    session: &crate::Session,
    id: &str,
    expected: &str,
    after: usize,
) -> Result<Vec<u8>> {
    let lines = {
        let owner = lock(&session.inner);
        check_identity(&owner.state, id, expected)?;
        // the lines in the list are committed. They are shared, so the lock
        // is not held while a page of them is copied.
        page(owner.journal.lines(), after).to_vec()
    };
    Ok(lines.concat())
}

/// The whole lines from index `after` on that fit a page, at least one.
fn page(lines: &[bytes::Bytes], after: usize) -> &[bytes::Bytes] {
    let lines = &lines[after.min(lines.len())..];
    let mut size = 0;
    let fit = lines.iter().take_while(|line| {
        let first = size == 0;
        size += line.len();
        first || size <= RECORDS_PAGE
    });
    &lines[..fit.count()]
}

fn capture_loaded(session: &crate::Session, id: &str, expected: &str) -> Result<(Vec<u8>, bool)> {
    let owner = lock(&session.inner);
    check_owner(&owner.state, id, expected)?;
    // The final record end advances only when its bytes are committed.
    let len = owner.journal.ends().last().copied().unwrap_or(0);
    let len = usize::try_from(len).map_err(|_| invalid_text())?;
    if len > MAX_FILE_BYTES {
        return Err(invalid_text());
    }
    let mut bytes = Vec::with_capacity(len);
    for line in owner.journal.lines() {
        bytes.extend_from_slice(line);
    }
    Ok((bytes, owner.state.archive_volume_cleanup().is_some()))
}

fn check_owner(state: &AuthoritativeState, id: &str, expected: &str) -> Result<()> {
    check_identity(state, id, expected)
}

fn check_identity(state: &AuthoritativeState, id: &str, expected: &str) -> Result<()> {
    if state.session["id"].as_str() != Some(id) || state.delete.is_some() {
        return Err(SessionError::not_found());
    }
    check_incarnation(state.session["incarnation"].as_str(), expected)
}

fn check_incarnation(actual: Option<&str>, expected: &str) -> Result<()> {
    input::check_expected_incarnation(actual, Some(expected), "session_incarnation_mismatch")
}

fn check_text(bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_FILE_BYTES || bytes.contains(&0) || std::str::from_utf8(bytes).is_err() {
        return Err(invalid_text());
    }
    Ok(())
}

fn invalid_text() -> SessionError {
    SessionError::invalid("session transcript must be UTF-8 text of at most 2.5 MiB")
}

#[cfg(test)]
mod tests {
    use super::{RECORDS_PAGE, page};
    use bytes::Bytes;

    #[test]
    fn pages_fit_whole_lines_unless_one_line_is_too_large() {
        let oversized = Bytes::from(vec![b'x'; RECORDS_PAGE + 1]);
        let half = oversized.slice(..RECORDS_PAGE / 2);
        let small = Bytes::from_static(b"\n");
        let lines = [small.clone(), half.clone(), half, small, oversized];
        // including both halves from the beginning would be one byte over.
        assert_eq!(page(&lines, 0), &lines[..2]);
        assert_eq!(page(&lines, 1), &lines[1..3]);
        // the oversized line fits only if it's the first line on its page.
        assert_eq!(page(&lines, 3), &lines[3..4]);
        assert_eq!(page(&lines, 4), &lines[4..]);
        assert_eq!(page(&lines, lines.len()), &[] as &[Bytes]);
        assert_eq!(page(&lines, usize::MAX), &[] as &[Bytes]);
    }
}
