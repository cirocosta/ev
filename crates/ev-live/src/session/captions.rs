//! Bounded live lines at the session's tail. A single snapshot transfers
//! a preview to its journal row, even when a tab skipped earlier snapshots.

use std::sync::Arc;

use ev_client::VoiceLine;
use ev_protocol::{Transcript, voice_room::LineKey};

use crate::row::{Fold, Kind, Row, RowBody, RowId, mix, text_key, voice_line};
use crate::tree::Tree;

// Same bound as the server's snapshot. Older finals remain in the journal.
const WINDOW: usize = 64;

type Window = (String, u64, Vec<VoiceLine>);

/// One outstanding wake per room even when a long replay delays the folder.
#[derive(Default)]
pub(crate) struct Inbox(parking_lot::Mutex<Option<Window>>);

impl Inbox {
    pub(crate) fn offer(&self, room: &str, generation: u64, lines: &[VoiceLine]) -> bool {
        let mut pending = self.0.lock();
        let notify = pending.is_none();
        let window = pending.get_or_insert_with(|| (room.to_owned(), generation, Vec::new()));
        if window.0 != room || window.1 != generation {
            *window = (room.to_owned(), generation, Vec::new());
        }
        let kept = &mut window.2;
        kept.retain(|line| line.done || lines.iter().any(|incoming| incoming.id == line.id));
        for line in lines {
            if let Some(old) = kept.iter_mut().find(|old| old.id == line.id) {
                if line.done || !old.done {
                    old.clone_from(line);
                }
            } else {
                kept.push(line.clone());
            }
        }
        kept.drain(..kept.len().saturating_sub(WINDOW));
        notify
    }

    pub(super) fn take(&self) -> Option<Window> {
        self.0.lock().take()
    }
}

struct Caption {
    key: LineKey,
    done: bool,
    row: Row,
}

#[derive(Default)]
pub(super) struct Captions {
    lines: Vec<Caption>,
    revision: u32,
    projected: usize,
}

impl Captions {
    pub(super) fn reset(&mut self) {
        self.lines.clear();
    }

    /// A reset keeps the prior journal visible until replay catches up.
    /// Drop just the transient tail from that retained snapshot.
    pub(super) fn remove_previous(&mut self, rows: &mut Tree<Row>) -> Option<crate::Change> {
        let count = std::mem::take(&mut self.projected);
        if count == 0 {
            return None;
        }
        let end = rows.len();
        let start = end - count;
        rows.truncate(start);
        Some(crate::Change {
            old: start..end,
            new: start..start,
        })
    }

    pub(super) fn update(
        &mut self,
        transcript: &Transcript,
        room: &str,
        generation: u64,
        lines: &[VoiceLine],
    ) -> bool {
        let before = self.lines.len();
        self.lines.retain(|previous| {
            previous.done
                || (previous.key.room == room
                    && previous.key.generation == generation
                    && lines.iter().any(|line| line.id == previous.key.id))
        });
        let mut changed = self.lines.len() != before;
        for line in lines {
            let Some(key) = LineKey::new(room, generation, &line.id) else {
                continue;
            };
            if transcript.has_voice_line(&key) || line.text.trim().is_empty() {
                continue;
            }
            let previous = self.lines.iter_mut().find(|c| c.key == key);
            if previous.as_ref().is_some_and(|p| p.done && !line.done) {
                continue;
            }
            let body = RowBody::Note(voice_line(&line.role, &line.text));
            if let Some(p) = previous {
                p.done |= line.done;
                if *p.row.body == body {
                    continue;
                }
                self.revision = self.revision.wrapping_add(1);
                p.row.body = Arc::new(body);
                p.row.rev = self.revision;
            } else {
                let id = RowId::of(
                    Kind::Caption,
                    mix(mix(text_key(room), generation), text_key(&line.id)),
                );
                self.revision = self.revision.wrapping_add(1);
                self.lines.push(Caption {
                    key,
                    done: line.done,
                    row: Row {
                        id,
                        rev: self.revision,
                        depth: 0,
                        fold: Fold::None,
                        body: Arc::new(body),
                    },
                });
            }
            changed = true;
        }
        // A disconnected journal can lag indefinitely. Its replay recovers
        // older finals beyond the live preview window.
        let discard = self.lines.len().saturating_sub(WINDOW);
        self.lines.drain(..discard);
        changed
    }

    /// Whether the caller must compute changes including this or the previous tail.
    pub(super) fn project(&mut self, transcript: &Transcript, rows: &mut Tree<Row>) -> bool {
        self.lines.retain(|p| !transcript.has_voice_line(&p.key));
        let had = self.projected;
        self.projected = self.lines.len();
        for p in &self.lines {
            rows.push(p.row.clone());
        }
        had != 0 || self.projected != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Folder, Local};
    use crate::source::Signal;
    use std::time::Duration;

    fn line(id: &str, text: &str, done: bool) -> VoiceLine {
        VoiceLine {
            id: id.into(),
            role: "user".into(),
            text: text.into(),
            done,
        }
    }

    fn captions(folder: &mut Folder, lines: &[VoiceLine]) {
        let inbox = Arc::new(Inbox::default());
        inbox.offer("room-a", 1, lines);
        folder.local(Local::Captions {
            epoch: folder.reset_epoch,
            inbox,
            owner: None,
            valid: tokio_util::sync::CancellationToken::new(),
        });
    }

    fn said(folder: &mut Folder) -> Vec<(String, String)> {
        folder
            .snapshot(Duration::ZERO)
            .rows
            .iter()
            .filter_map(|r| match r.body.as_ref() {
                RowBody::Note(n) if n.kind == crate::row::NoteKind::Voice => {
                    Some((n.text.to_string(), n.detail.to_string()))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn ending_before_the_folder_runs_keeps_finals_and_drops_partials() {
        let inbox = Inbox::default();
        let done = line("1", "yes", true);
        assert!(inbox.offer("r", 1, &[done.clone(), line("2", "still talking", false)]));
        assert!(!inbox.offer("r", 1, &[]));
        assert_eq!(inbox.take().unwrap().2, [done]);
    }

    #[test]
    fn a_reset_drops_the_previous_rooms_previews_while_waiting_for_replay() {
        let mut folder = Folder::new("s".into());
        captions(&mut folder, &[line("1", "old room", false)]);
        assert_eq!(said(&mut folder).len(), 1);
        let old_epoch = folder.reset_epoch;
        folder.apply([Signal::Reset]);
        let old = Arc::new(Inbox::default());
        old.offer("room-a", 1, &[line("1", "old room again", true)]);
        folder.local(Local::Captions {
            epoch: old_epoch,
            inbox: old,
            owner: None,
            valid: tokio_util::sync::CancellationToken::new(),
        });
        let empty: [(String, String); 0] = [];
        assert_eq!(said(&mut folder), empty, "first snapshot after reset");
        assert_eq!(said(&mut folder), empty, "next snapshot during replay");
    }

    #[test]
    fn recorded_lines_and_previews_trade_places_in_one_snapshot() {
        let mut folder = Folder::new("s".into());
        let first = line("1", "yes", true);
        let second = line("2", "yes", true);
        let partial = line("3", "later", false);
        captions(&mut folder, &[first.clone(), second.clone(), partial]);
        assert_eq!(said(&mut folder).len(), 3);
        captions(&mut folder, &[]);
        assert_eq!(said(&mut folder).len(), 2, "end removes only the partial");
        let events = [
            serde_json::json!({"type":"session","session":{"id":"s","cwd":"/w"}}),
            serde_json::json!({"type":"voice","voice":{"action":"utterance","room":"room-a","generation":1,"utterance_id":"1","role":"user","text":"yeah"}}),
        ];
        for (i, mut e) in events.into_iter().enumerate() {
            e["seq"] = (i + 1).into();
            e["time"] = "2026-11-01T12:00:00Z".into();
            folder.apply([Signal::Event(Box::new(serde_json::from_value(e).unwrap()))]);
        }
        let expected = [
            ("You · Voice".into(), "yeah".into()),
            ("You · Voice".into(), "yes".into()),
        ];
        assert_eq!(said(&mut folder), expected);
        captions(&mut folder, &[first, second]);
        assert_eq!(
            said(&mut folder),
            expected,
            "a stale final cannot replace recorded speech"
        );
    }
}
