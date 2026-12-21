//! Read-only, incarnation-bound snapshots of the committed session journal.

use std::io::Read;

use ev_protocol::MAX_FILE_BYTES;

use crate::{AuthoritativeState, Journal, Manager, Result, SessionError, input, lock, validate_id};

/// The most bytes of whole lines that [`Manager::read_records`] returns, but
/// for a line that is longer by itself.
const RECORDS_PAGE: usize = 8 << 20;

impl Manager {
    /// The committed journal lines after sequence number `after`, exactly as
    /// stored: a page of whole lines, and nothing at the end of the journal.
    /// It never loads, repairs or changes the session.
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
        let mut file = Journal::open_reader(&self.path(id))?;
        if !file.metadata()?.is_file() {
            return Err(SessionError::invalid("the journal is not a regular file"));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let mut state = AuthoritativeState::default();
        let mut lines = Vec::new();
        crate::journal::scan_captured(bytes, |text, line| {
            state.apply_text(text, &line)?;
            lines.push(line);
            Ok(())
        })?;
        check_identity(&state, id, expected)?;
        Ok(page(&lines, after))
    }

    pub fn read_transcript(&self, id: &str, expected: &str) -> Result<Vec<u8>> {
        validate_id(id)?;
        if expected.trim().is_empty() {
            return Err(SessionError::invalid(
                "expected incarnation must be nonempty",
            ));
        }
        let bytes = if let Some(session) = self.loaded(id) {
            let bytes = capture_loaded(&session, id, expected)?;
            session.verify_workspace()?;
            bytes
        } else {
            let reservation = self.operations.reserve(self.admit(id), id);
            let running = reservation.run();
            if let Some(session) = self.loaded(id) {
                let bytes = capture_loaded(&session, id, expected)?;
                drop(running);
                drop(reservation);
                session.verify_workspace()?;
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
                let mut state = AuthoritativeState::default();
                let mut captured = Vec::with_capacity(bytes.len());
                let len = bytes.len() as u64;
                let (_, end) = crate::journal::scan_captured(bytes, |text, line| {
                    state.apply_text(text, &line)?;
                    captured.extend_from_slice(&line);
                    Ok(())
                })?;
                if end != len || captured.len() as u64 != len {
                    return Err(SessionError::invalid("session transcript is incomplete"));
                }
                check_owner(&state, id, expected)?;
                drop(running);
                drop(reservation);
                self.verify_lifecycle_binding(&state.session, state.workspace.as_ref())?;
                captured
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
    let owner = lock(&session.inner);
    check_identity(&owner.state, id, expected)?;
    // the lines in the list are committed.
    Ok(page(owner.journal.lines(), after))
}

/// The whole lines from index `after` on that fit a page, at least one.
fn page(lines: &[bytes::Bytes], after: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for line in &lines[after.min(lines.len())..] {
        if !out.is_empty() && out.len() + line.len() > RECORDS_PAGE {
            break;
        }
        out.extend_from_slice(line);
    }
    out
}

fn capture_loaded(session: &crate::Session, id: &str, expected: &str) -> Result<Vec<u8>> {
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
    Ok(bytes)
}

fn check_owner(state: &AuthoritativeState, id: &str, expected: &str) -> Result<()> {
    check_identity(state, id, expected)?;
    if state.has_pod() {
        return Err(SessionError::invalid(
            "Open Transcript requires native file access",
        ));
    }
    Ok(())
}

fn check_identity(state: &AuthoritativeState, id: &str, expected: &str) -> Result<()> {
    if state.session["id"].as_str() != Some(id) || state.delete.is_some() {
        return Err(SessionError::not_found());
    }
    input::check_expected_incarnation(
        state.session["incarnation"].as_str(),
        Some(expected),
        "session_incarnation_mismatch",
    )?;
    Ok(())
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
