//! Pure, read-only share-v1 projection. This is not authorization, an
//! owner API adapter, or a reconnect implementation.
use std::{fmt, io};

use serde::{Serialize, Serializer};

use crate::{Item, Transcript};

// Guest browser/iOS decoder limits. Only success bytes can be sent.
const MAX_ID: usize = 96;
const MAX_ROWS: usize = 128;
const MAX_ROW_TEXT: usize = 32 << 10;
const MAX_FRAME: usize = 256 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectionError {
    InvalidGeneration,
    PrivateSession,
    TooLarge,
    Encoding,
}

/// A point-in-time guest frame. The order, revision and cursor fields
/// are decimal strings, never owner log sequence numbers. IDs, order,
/// and cursor in this starter are snapshot-local; callers must not use
/// them to resume across snapshots. Transport and generation ownership
/// must be implemented before exposing this to guest callers.
#[derive(Debug, Serialize)]
struct Snapshot<'a> {
    v: u8,
    #[serde(rename = "type")]
    frame: &'static str,
    generation: &'a str,
    cursor: Number,
    rows: Vec<Row<'a>>,
    before: Option<()>,
}

#[derive(Debug, Serialize)]
struct Row<'a> {
    id: Id<'m'>,
    order: Number,
    rev: Number,
    turn: Id<'t'>,
    kind: &'static str,
    role: Role,
    text: &'a str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "lowercase")]
enum Role {
    Human,
    Assistant,
}

#[derive(Debug)]
struct Number(usize);

impl Serialize for Number {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(&self.0)
    }
}

#[derive(Debug)]
struct Id<const PREFIX: char>(usize);

impl<const PREFIX: char> fmt::Display for Id<PREFIX> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{PREFIX}_{}", self.0)
    }
}

impl<const PREFIX: char> Serialize for Id<PREFIX> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

#[derive(Default)]
struct BoundedFrame {
    bytes: Vec<u8>,
    exceeded: bool,
}

impl io::Write for BoundedFrame {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_FRAME - self.bytes.len() {
            self.exceeded = true;
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Project text from a trusted owner's one selected session. The caller
/// supplies exact, provenance-checked human input text by owner input ID,
/// never a callback driven by a guest. Transcript labels alone do not
/// distinguish people from generated inputs. No approval means no human
/// row and no subsequent assistant rows until another approved input.
/// Visible assistant text can still contain sensitive information or
/// links as text; the host must disclose this before sharing and guests
/// must treat text as inert, never auto-fetch its links or attachments.
/// Returns exactly one bounded UTF-8 JSON frame. No output is returned
/// if the decoded rows or the complete JSON including escapes exceed
/// the browser's limits.
pub fn snapshot_v1<'a>(
    transcript: &'a Transcript,
    generation: &str,
    approved_human_text: impl Fn(&str) -> Option<&'a str>,
) -> Result<Vec<u8>, ProjectionError> {
    if !generation
        .as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        || generation.len() > MAX_ID
        || !generation
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(ProjectionError::InvalidGeneration);
    }
    if transcript.state.session.parent.is_some() || transcript.state.session.companion.is_some() {
        return Err(ProjectionError::PrivateSession);
    }
    let mut rows = Vec::new();
    let mut text_bytes = 0;
    let mut turn = 0;
    for owner_turn in transcript.turns() {
        let mut human_segment = false;
        let before = rows.len();
        for item in &owner_turn.items {
            let (role, text) = match item {
                Item::User { input, .. } => {
                    let human = (!input.is_empty())
                        .then(|| approved_human_text(input))
                        .flatten()
                        .filter(|text| !text.trim().is_empty());
                    human_segment = human.is_some();
                    let Some(text) = human else { continue };
                    (Role::Human, text)
                }
                Item::Assistant {
                    text,
                    interrupted: false,
                    ..
                } if human_segment && !text.trim().is_empty() => (Role::Assistant, text.as_str()),
                _ => continue,
            };
            if rows.len() == MAX_ROWS
                || text.len() > MAX_ROW_TEXT
                || text_bytes + text.len() > MAX_FRAME
            {
                return Err(ProjectionError::TooLarge);
            }
            if rows.len() == before {
                turn += 1;
            }
            text_bytes += text.len();
            let order = rows.len() + 1;
            rows.push(Row {
                id: Id(order),
                order: Number(order),
                rev: Number(1),
                turn: Id(turn),
                kind: "message",
                role,
                text,
            });
        }
    }
    let snapshot = Snapshot {
        v: 1,
        frame: "snapshot",
        generation,
        cursor: Number(rows.len()),
        rows,
        before: None,
    };
    let mut encoded = BoundedFrame::default();
    serde_json::to_writer(&mut encoded, &snapshot).map_err(|_| {
        if encoded.exceeded {
            ProjectionError::TooLarge
        } else {
            ProjectionError::Encoding
        }
    })?;
    Ok(encoded.bytes)
}

#[cfg(test)]
mod tests;
