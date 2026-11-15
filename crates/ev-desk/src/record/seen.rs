//! `view-seen.json`: what the reader has already seen, for unread marks.
//!
//! Format (the old viewer's, unchanged):
//!
//! ```json
//! {"since":"2026-11-01T10:00:00+00:00",
//!  "sessions":{"mac/0123...":"2026-11-02T09:30:00+00:00"}}
//! ```
//!
//! `since` is when the record started: turns that ended earlier count as
//! read, so a first run does not mark every session unread. Each entry
//! maps `MACHINE/SESSION` to the update time of the session when the
//! reader last saw it. Times are RFC 3339. A session not shown for
//! [`KEEP_DAYS`] days is dropped on [`Seen::prune`]. Unknown fields are
//! kept in `extra`.

use std::collections::BTreeMap;
use std::path::Path;

use chrono::{DateTime, Duration, FixedOffset, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How long the record keeps a session it has not shown again.
pub const KEEP_DAYS: i64 = 60;

/// A point in time as the files hold it.
pub type Time = DateTime<FixedOffset>;

/// The record of what the reader saw.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    since: Time,
    sessions: BTreeMap<String, Time>,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

fn key(machine: &str, session: &str) -> String {
    format!("{machine}/{session}")
}

impl Seen {
    /// A record that starts at `since`.
    pub fn new(since: Time) -> Self {
        Self {
            since,
            sessions: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }

    /// The record at `path`, or a new one that starts now.
    pub fn load(path: &Path) -> Self {
        super::atomic::read_json(path).unwrap_or_else(|| Self::new(Utc::now().fixed_offset()))
    }

    /// When the record started.
    pub fn since(&self) -> Time {
        self.since
    }

    /// When the reader last saw the session, if ever.
    pub fn last(&self, machine: &str, session: &str) -> Option<Time> {
        self.sessions.get(&key(machine, session)).copied()
    }

    /// Whether a turn that ended at `ended` is unread: it ended after the
    /// record started and after the reader last saw the session.
    pub fn unread(&self, machine: &str, session: &str, ended: Option<Time>) -> bool {
        let Some(ended) = ended else {
            return false;
        };
        if ended <= self.since {
            return false;
        }
        let last = self
            .last(machine, session)
            .map_or(self.since, |t| t.max(self.since));
        ended > last
    }

    /// Records that the reader saw the session as of `at` (its update or
    /// last turn end, whichever is later); true when that changed the
    /// record.
    pub fn mark(&mut self, machine: &str, session: &str, at: Time) -> bool {
        if self.last(machine, session).is_some_and(|t| t >= at) {
            return false;
        }
        self.sessions.insert(key(machine, session), at);
        true
    }

    /// Makes the turn that ended at `ended` unread again.
    pub fn forget(&mut self, machine: &str, session: &str, ended: Option<Time>) {
        let name = key(machine, session);
        match ended.map(|time| time - Duration::seconds(1)) {
            Some(before) => {
                self.sessions.insert(name, before);
                self.since = self.since.min(before);
            }
            None => {
                self.sessions.remove(&name);
            }
        }
    }

    /// Drops sessions not shown since `now - KEEP_DAYS`; true when any went.
    pub fn prune(&mut self, now: Time) -> bool {
        let cutoff = now - Duration::days(KEEP_DAYS);
        let before = self.sessions.len();
        self.sessions.retain(|_, seen| *seen > cutoff);
        self.sessions.len() != before
    }

    /// How many sessions the record holds.
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// Each session of the record, by `machine/session`, with when the
    /// reader last saw it.
    pub fn entries(&self) -> impl Iterator<Item = (&str, Time)> {
        self.sessions
            .iter()
            .map(|(name, time)| (name.as_str(), *time))
    }

    /// Whether the record holds no session.
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Time {
        DateTime::parse_from_rfc3339(text).unwrap()
    }

    #[test]
    fn the_old_viewers_file_reads_and_round_trips() {
        let text = r#"{"since":"2026-11-01T10:00:00+00:00","sessions":{"mac/abc":"2026-11-02T09:30:00+01:00"},"later":1}"#;
        let seen: Seen = serde_json::from_str(text).unwrap();
        assert_eq!(seen.since(), at("2026-11-01T10:00:00Z"));
        assert_eq!(seen.last("mac", "abc"), Some(at("2026-11-02T08:30:00Z")));
        let again: Seen = serde_json::from_slice(&serde_json::to_vec(&seen).unwrap()).unwrap();
        assert_eq!(again, seen);
        assert_eq!(serde_json::to_value(&seen).unwrap()["later"], 1);
    }

    #[test]
    fn unread_follows_since_and_the_last_sight() {
        let mut seen = Seen::new(at("2026-11-01T00:00:00Z"));
        let old = Some(at("2026-10-31T00:00:00Z"));
        let new = Some(at("2026-11-02T00:00:00Z"));
        assert!(!seen.unread("m", "s", None));
        assert!(!seen.unread("m", "s", old), "before the record began");
        assert!(seen.unread("m", "s", new));
        assert!(seen.mark("m", "s", at("2026-11-02T00:00:00Z")));
        assert!(!seen.unread("m", "s", new));
        assert!(
            !seen.mark("m", "s", at("2026-11-01T12:00:00Z")),
            "older sight"
        );
        assert!(
            !seen.mark("m", "s", at("2026-11-02T00:00:00Z")),
            "same sight"
        );
        assert!(seen.unread("m", "s", Some(at("2026-11-03T00:00:00Z"))));
        assert!(seen.unread("other", "s", new), "keyed by machine");
    }

    #[test]
    fn forget_makes_the_last_turn_unread_again() {
        let mut seen = Seen::new(at("2026-11-01T00:00:00Z"));
        let ended = Some(at("2026-11-02T00:00:00Z"));
        seen.mark("m", "s", at("2026-11-02T00:00:00Z"));
        assert!(!seen.unread("m", "s", ended));
        seen.forget("m", "s", ended);
        assert!(seen.unread("m", "s", ended));
        seen.forget("m", "s", None);
        assert!(seen.is_empty());
        // a turn from before the record began becomes unread too.
        let mut seen = Seen::new(at("2026-11-01T00:00:00Z"));
        seen.forget("m", "s", Some(at("2026-10-01T00:00:00Z")));
        assert!(seen.since() < at("2026-10-01T00:00:00Z"));
    }

    #[test]
    fn prune_drops_sessions_not_shown_for_sixty_days() {
        let mut seen = Seen::new(at("2026-01-01T00:00:00Z"));
        seen.mark("m", "old", at("2026-01-10T00:00:00Z"));
        seen.mark("m", "new", at("2026-11-10T00:00:00Z"));
        assert!(seen.prune(at("2026-11-14T00:00:00Z")));
        assert_eq!(seen.len(), 1);
        assert!(seen.last("m", "new").is_some());
        assert!(!seen.prune(at("2026-11-14T00:00:00Z")));
    }

    #[test]
    fn load_starts_now_when_there_is_no_record() {
        let dir = tempfile::tempdir().unwrap();
        let before = Utc::now().fixed_offset();
        let seen = Seen::load(&dir.path().join("view-seen.json"));
        assert!(seen.since() >= before && seen.is_empty());
        std::fs::write(dir.path().join("bad.json"), "{").unwrap();
        assert!(Seen::load(&dir.path().join("bad.json")).is_empty());
    }
}
