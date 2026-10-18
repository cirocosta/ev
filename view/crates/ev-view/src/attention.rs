//! What a session asks of the reader, as the sidebar's dots show it: an
//! approval or a question waits, or a turn finished since this viewer
//! last showed the session. The viewer keeps what it showed in a small
//! file beside the local server's state, so unread survives a restart.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ev_client::SessionInfo;
use ev_protocol::Time;
use gpui::{Div, Rgba, Styled, div, prelude::*, px};
use serde::{Deserialize, Serialize};

use crate::theme;

/// How a session is, as its dot shows it, most pressing first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mark {
    /// An approval waits: blue, breathing.
    Approval,
    /// A question waits: blue, breathing.
    Question,
    /// A turn finished since the reader last looked: blue.
    Unread,
    /// The last turn failed, or its label says it is blocked: red.
    Failed,
    /// A turn runs: a quiet neutral pulse.
    Running,
    /// Idle and seen, or closed: no dot.
    Quiet,
}

impl Mark {
    /// Whether the session needs the reader: the blue marks.
    pub fn needs_you(self) -> bool {
        matches!(self, Mark::Approval | Mark::Question | Mark::Unread)
    }

    /// Whether the dot moves.
    pub fn moves(self) -> bool {
        matches!(self, Mark::Approval | Mark::Question | Mark::Running)
    }
}

/// The mark of session `s` on `machine`; without `seen`, nothing is
/// unread.
pub fn mark(machine: &str, s: &SessionInfo, seen: Option<&Seen>) -> Mark {
    let blocked = s.label.as_ref().is_some_and(|l| l.state == "blocked");
    match s.status.as_str() {
        "closed" => Mark::Quiet,
        "approval" => Mark::Approval,
        "question" => Mark::Question,
        "running" => Mark::Running,
        _ if s.failed() || blocked => Mark::Failed,
        _ if seen.is_some_and(|seen| seen.unread(machine, s)) => Mark::Unread,
        _ => Mark::Quiet,
    }
}

/// How fast the dots must redraw for `marks`: `None` when none moves,
/// so that an idle window draws nothing.
pub fn frame_interval(marks: impl IntoIterator<Item = Mark>) -> Option<Duration> {
    let fastest = marks.into_iter().filter(|m| m.moves()).min()?;
    Some(if fastest == Mark::Running {
        // a slow fade reads as smooth at a low rate.
        RUNNING_FRAME
    } else {
        HALO_FRAME
    })
}

const HALO_FRAME: Duration = Duration::from_millis(33);
const RUNNING_FRAME: Duration = Duration::from_millis(83);
/// One breath of the halo, in and out.
const BREATH: Duration = Duration::from_millis(2400);

/// Where the breath is at `now`, from 0 to 1 and back, eased.
pub fn breath(start: Instant, now: Instant) -> f32 {
    let t = now.duration_since(start).as_secs_f32() / BREATH.as_secs_f32();
    (1. - (t * std::f32::consts::TAU).cos()) / 2.
}

/// The size of the slot a dot sits in, so rows line up with or without
/// one.
pub const SLOT: f32 = 14.;
const DOT: f32 = 7.;
const HALO: f32 = 13.;

/// A dot for `mark`, centered in its slot; `phase` is the breath.
pub fn dot(mark: Mark, phase: f32) -> Div {
    let slot = div()
        .relative()
        .w(px(SLOT))
        .h(px(20.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center();
    let solid = |color: Rgba| div().size(px(DOT)).rounded_full().bg(color);
    match mark {
        Mark::Quiet => slot,
        Mark::Unread => slot.child(solid(theme::attention())),
        Mark::Failed => slot.child(solid(theme::danger())),
        Mark::Running => slot.child(solid(theme::muted()).opacity(0.35 + 0.5 * phase)),
        Mark::Approval | Mark::Question => {
            let size = DOT + (HALO - DOT) * phase;
            let mut halo = theme::attention();
            halo.a = 0.35 * (1. - phase) + 0.08;
            slot.child(div().absolute().size(px(size)).rounded_full().bg(halo))
                .child(solid(theme::attention()))
        }
    }
}

/// A small blue count of sessions that need the reader.
pub fn badge(count: usize) -> Div {
    div()
        .flex_none()
        .h(px(16.))
        .min_w(px(16.))
        .px(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(theme::attention())
        .text_color(theme::on_attention())
        .text_size(px(10.5))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(count.to_string())
}

/// What a session is doing, in words, for its hover card.
pub fn doing(s: &SessionInfo, now: Time) -> String {
    let first = |text: &str| text.lines().next().unwrap_or_default().trim().to_string();
    if let Some(q) = s.question.as_ref().and_then(|q| q.questions.first()) {
        return format!("Asking: {}", first(&q.question));
    }
    match s.status.as_str() {
        "approval" => return "Waiting for your approval".into(),
        "question" => return "Asking a question".into(),
        "closed" => return "Archived".into(),
        "running" => {
            let what = if s.activity.is_empty() {
                "working"
            } else {
                &s.activity
            };
            return match s.started {
                Some(started) => format!("Running: {what}, {}", elapsed(started, now)),
                None => format!("Running: {what}"),
            };
        }
        _ => {}
    }
    match &s.ended {
        Some(e) if e.status == "failed" => format!("Failed: {}", first(&e.error)),
        Some(e) if e.status == "interrupted" => format!("Stopped {}", ago(e.time, now)),
        Some(e) => format!("Finished {}", ago(e.time, now)),
        None => "Idle".into(),
    }
}

fn ago(time: Time, now: Time) -> String {
    match theme::ago(time, now).as_str() {
        "now" => "just now".into(),
        short => format!("{short} ago"),
    }
}

/// How long a turn has run: `12s`, `4m`, `2h`.
fn elapsed(start: Time, now: Time) -> String {
    let seconds = (now - start).num_seconds().max(0);
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        theme::ago(start, now)
    }
}

/// What this viewer last showed of each session: the session's update
/// time then, by machine and id. A turn that ended later is unread.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Seen {
    /// When the record started; earlier turns count as read, so a first
    /// run does not mark every session unread.
    since: Time,
    sessions: HashMap<String, Time>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

/// How long the record keeps a session it has not shown again.
const KEEP_DAYS: i64 = 60;

impl Seen {
    /// The record in `$EV_STATE`, or a new one that starts now.
    pub fn load() -> Self {
        let path = ev_client::default_socket()
            .parent()
            .map(|dir| dir.join("view-seen.json"));
        let mut seen = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice::<Seen>(&bytes).ok())
            .unwrap_or_else(|| Self::new(chrono::Utc::now().fixed_offset()));
        seen.path = path;
        seen
    }

    pub fn new(since: Time) -> Self {
        Self {
            since,
            sessions: HashMap::new(),
            path: None,
        }
    }

    fn key(machine: &str, id: &str) -> String {
        format!("{machine}/{id}")
    }

    /// Whether a turn of `s` ended after this viewer last showed it.
    pub fn unread(&self, machine: &str, s: &SessionInfo) -> bool {
        let Some(ended) = &s.ended else {
            return false;
        };
        let last = self
            .sessions
            .get(&Self::key(machine, &s.id))
            .map_or(self.since, |t| (*t).max(self.since));
        ended.time > last
    }

    /// Records that the reader saw `s` as listed; true when that changed
    /// the record.
    pub fn mark(&mut self, machine: &str, s: &SessionInfo) -> bool {
        let at = s
            .ended
            .as_ref()
            .map_or(s.updated, |e| e.time.max(s.updated));
        let key = Self::key(machine, &s.id);
        if self.sessions.get(&key).is_some_and(|t| *t >= at) {
            return false;
        }
        self.sessions.insert(key, at);
        true
    }

    /// Makes the last turn of `s` unread again.
    pub fn forget(&mut self, machine: &str, s: &SessionInfo) {
        let before = s
            .ended
            .as_ref()
            .map(|e| e.time - chrono::Duration::seconds(1));
        let key = Self::key(machine, &s.id);
        match before {
            Some(at) => {
                self.sessions.insert(key, at);
                self.since = self.since.min(at);
            }
            None => {
                self.sessions.remove(&key);
            }
        }
    }

    /// The record as its file holds it, and where, dropping sessions not
    /// shown for a long time.
    pub fn snapshot(&mut self) -> Option<(PathBuf, Vec<u8>)> {
        let cutoff = chrono::Utc::now().fixed_offset() - chrono::Duration::days(KEEP_DAYS);
        self.sessions.retain(|_, t| *t > cutoff);
        let bytes = serde_json::to_vec(self).ok()?;
        Some((self.path.clone()?, bytes))
    }
}

/// Writes a snapshot of the record; a failure only costs unread marks.
pub fn save((path, bytes): (PathBuf, Vec<u8>)) {
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// The session after `current` among those that need the reader, most
/// pressing first and then most recent, wrapping around.
pub fn next<'a>(
    marked: &[(Mark, &'a str, &'a SessionInfo)],
    current: Option<(&str, &str)>,
) -> Option<(&'a str, &'a SessionInfo)> {
    let mut waiting: Vec<_> = marked.iter().filter(|(m, _, _)| m.needs_you()).collect();
    waiting.sort_by_key(|(m, _, s)| (*m, std::cmp::Reverse(s.updated)));
    let at = current.and_then(|(machine, id)| {
        waiting
            .iter()
            .position(|(_, m, s)| *m == machine && s.id == id)
    });
    let pick = match at {
        Some(i) => waiting.get(i + 1).or_else(|| waiting.first()),
        None => waiting.first(),
    }?;
    Some((pick.1, pick.2))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: u32) -> Time {
        chrono::DateTime::parse_from_rfc3339(&format!("2026-10-18T10:{minute:02}:00Z")).unwrap()
    }

    fn session(id: &str, status: &str) -> SessionInfo {
        serde_json::from_value(serde_json::json!({
            "id": id, "cwd": "/w", "status": status, "updated": "2026-10-18T10:00:00Z",
        }))
        .unwrap()
    }

    fn ended(s: &mut SessionInfo, minute: u32, status: &str) {
        s.ended = serde_json::from_value(serde_json::json!({
            "time": at(minute), "status": status, "error": "boom\nmore",
        }))
        .unwrap();
        s.updated = at(minute);
    }

    #[test]
    fn turns_that_end_after_a_look_are_unread() {
        let mut seen = Seen::new(at(5));
        let mut s = session("a", "idle");
        ended(&mut s, 3, "done");
        assert_eq!(mark("m", &s, Some(&seen)), Mark::Quiet, "before the record");
        ended(&mut s, 7, "done");
        assert_eq!(mark("m", &s, Some(&seen)), Mark::Unread);
        assert_eq!(mark("other", &s, None), Mark::Quiet);
        assert!(seen.mark("m", &s));
        assert!(!seen.mark("m", &s), "a second look changes nothing");
        assert_eq!(mark("m", &s, Some(&seen)), Mark::Quiet);
        seen.forget("m", &s);
        assert_eq!(mark("m", &s, Some(&seen)), Mark::Unread);
        let bytes = serde_json::to_vec(&seen).unwrap();
        let back: Seen = serde_json::from_slice(&bytes).unwrap();
        assert!(back.unread("m", &s));
    }

    #[test]
    fn marks_rank_what_needs_the_reader() {
        let seen = Seen::new(at(0));
        let mut failed = session("f", "idle");
        ended(&mut failed, 9, "failed");
        assert_eq!(mark("m", &failed, Some(&seen)), Mark::Failed);
        assert_eq!(mark("m", &session("a", "approval"), None), Mark::Approval);
        assert_eq!(mark("m", &session("c", "closed"), None), Mark::Quiet);
        assert_eq!(doing(&failed, at(10)), "Failed: boom");
        let mut done = session("d", "idle");
        ended(&mut done, 5, "done");
        assert_eq!(doing(&done, at(10)), "Finished 5m ago");
        let mut running = session("r", "running");
        running.started = Some(at(9));
        assert_eq!(doing(&running, at(10)), "Running: working, 1m");
    }

    #[test]
    fn only_moving_marks_ask_for_frames() {
        assert_eq!(
            frame_interval([Mark::Quiet, Mark::Unread, Mark::Failed]),
            None
        );
        assert_eq!(frame_interval([Mark::Running]), Some(RUNNING_FRAME));
        assert_eq!(
            frame_interval([Mark::Running, Mark::Question]),
            Some(HALO_FRAME)
        );
        let start = Instant::now();
        assert!(breath(start, start) < 0.01);
        assert!(breath(start, start + BREATH / 2) > 0.99);
    }

    #[test]
    fn next_cycles_through_what_needs_the_reader() {
        let (a, b, c) = (
            session("a", "approval"),
            session("b", "running"),
            session("c", "question"),
        );
        let marked = [
            (Mark::Approval, "m", &a),
            (Mark::Running, "m", &b),
            (Mark::Question, "m", &c),
        ];
        assert_eq!(next(&marked, None).unwrap().1.id, "a");
        assert_eq!(next(&marked, Some(("m", "a"))).unwrap().1.id, "c");
        assert_eq!(next(&marked, Some(("m", "c"))).unwrap().1.id, "a");
        assert_eq!(next(&marked, Some(("m", "b"))).unwrap().1.id, "a");
        assert!(next(&marked[1..2], None).is_none());
    }
}
