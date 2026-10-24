//! What a session asks of the reader, as the sidebar's dots show it: an
//! approval or a question waits, or a turn finished since this viewer
//! last showed the session. The viewer keeps what it showed in a small
//! file beside the local server's state, so unread survives a restart.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use ev_client::{
    LABEL_BLOCKED, SESSION_APPROVAL, SESSION_CLOSED, SESSION_QUESTION, SESSION_RUNNING, SessionInfo,
};
use ev_protocol::{TURN_INTERRUPTED, Time};
use gpui::{
    Bounds, Context, Div, IntoElement, Pixels, Render, Rgba, Styled, Window, div, prelude::*, px,
};
use serde::{Deserialize, Serialize};

use crate::theme;

/// How a session is, as its dot shows it, most pressing first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mark {
    /// An approval waits: blue, breathing.
    Approval,
    /// A question waits: blue, breathing.
    Question,
    /// A turn finished since the reader last looked: blue.
    Unread,
    /// The last turn failed, or its label says it is blocked: red.
    Failed,
    /// A turn runs: a still, muted dot.
    Running,
    /// Idle and seen, or closed: no dot.
    Quiet,
}

impl Mark {
    /// Whether the session needs the reader: the blue marks.
    pub fn needs_you(self) -> bool {
        matches!(self, Mark::Approval | Mark::Question | Mark::Unread)
    }

    /// the status palette is shared by standalone dots and ancestry nodes.
    pub fn color(self) -> Option<gpui::Hsla> {
        Some(match self {
            Self::Quiet => return None,
            Self::Unread | Self::Approval | Self::Question => theme::attention().into(),
            Self::Failed => theme::danger().into(),
            Self::Running => gpui::Hsla::from(theme::muted()).opacity(0.6),
        })
    }

    /// Whether the dot moves.
    pub fn moves(self) -> bool {
        matches!(self, Mark::Approval | Mark::Question)
    }
}

/// The mark of session `s` on `machine`; without `seen`, nothing is
/// unread.
pub fn mark(machine: &str, s: &SessionInfo, seen: Option<&Seen>) -> Mark {
    let blocked = s.label.as_ref().is_some_and(|l| l.state == LABEL_BLOCKED);
    match s.status.as_str() {
        SESSION_CLOSED => Mark::Quiet,
        SESSION_APPROVAL => Mark::Approval,
        SESSION_QUESTION => Mark::Question,
        SESSION_RUNNING => Mark::Running,
        _ if s.failed() || blocked => Mark::Failed,
        // subagent results belong to their parent, not the reader's queue.
        _ if s.parent.is_none() && seen.is_some_and(|seen| seen.unread(machine, s)) => Mark::Unread,
        _ => Mark::Quiet,
    }
}

/// How fast the dots must redraw for `marks`: `None` when none moves,
/// so that an idle window draws nothing.
pub fn frame_interval(marks: impl IntoIterator<Item = Mark>) -> Option<Duration> {
    marks.into_iter().any(Mark::moves).then_some(HALO_FRAME)
}

// a slow breath reads as smooth at a low rate, and each frame costs.
const HALO_FRAME: Duration = Duration::from_millis(50);
/// One breath of the halo, in and out.
const BREATH: Duration = Duration::from_millis(2400);

/// Where the breath is at `now`, from 0 to 1 and back, eased.
pub fn breath(start: Instant, now: Instant) -> f32 {
    let t = now.duration_since(start).as_secs_f32() / BREATH.as_secs_f32();
    (1. - (t * std::f32::consts::TAU).cos()) / 2.
}

/// The size of the slot a dot sits in, so rows line up with or without
/// one.
const SLOT: f32 = 14.;
const DOT: f32 = 7.;
const HALO: f32 = 14.;

/// Where a moving dot was last drawn, and the area that clipped it.
#[derive(Debug, Clone, Copy)]
pub struct Spot {
    pub bounds: Bounds<Pixels>,
    pub clip: Bounds<Pixels>,
}

/// The moving dots of the last frame that drew the sidebar.
pub type Spots = Rc<RefCell<Vec<Spot>>>;

/// A still dot for `mark`, centered in its slot. A moving dot records
/// where it is in `spots`, so that `Halos` can animate it without
/// drawing the sidebar again.
pub fn dot(mark: Mark, spots: Option<&Spots>) -> Dot {
    Dot {
        mark,
        spots: spots.filter(|_| mark.moves()).cloned(),
    }
}

/// A status dot in its slot, as one element: a slot div holding a dot div
/// cost every marked row two layout nodes.
pub struct Dot {
    mark: Mark,
    spots: Option<Spots>,
}

impl IntoElement for Dot {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for Dot {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (gpui::LayoutId, ()) {
        let mut style = gpui::Style::default();
        style.size.width = px(SLOT).into();
        style.size.height = px(20.).into();
        style.flex_shrink = 0.;
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        _: &mut gpui::App,
    ) {
        if let Some(spots) = &self.spots {
            let clip = window.content_mask().bounds;
            spots.borrow_mut().push(Spot {
                bounds: dot_bounds(bounds, window.scale_factor()),
                clip,
            });
        }
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        _: &mut gpui::App,
    ) {
        let Some(color) = self.mark.color() else {
            return;
        };
        window.paint_quad(node_quad(dot_bounds(bounds, window.scale_factor()), color));
    }
}

// both paints use the same snapped geometry that the halo records.
fn dot_bounds(bounds: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    let at = |origin: Pixels, room: f32| {
        px(((f32::from(origin) + (room - DOT) / 2.) * scale).round() / scale)
    };
    Bounds::new(
        gpui::point(at(bounds.origin.x, SLOT), at(bounds.origin.y, 20.)),
        gpui::size(px(DOT), px(DOT)),
    )
}

/// shared circular paint for standalone dots and attention leaves.
pub fn node_quad(bounds: Bounds<Pixels>, color: gpui::Hsla) -> gpui::PaintQuad {
    gpui::fill(bounds, color).corner_radii(bounds.size.width / 2.)
}

impl Spot {
    fn halo_quad(self, phase: f32) -> gpui::PaintQuad {
        let color = theme::attention();
        let diameter = f32::from(self.bounds.size.width);
        let size = diameter + (HALO - diameter) * phase;
        let radius = px(size / 2.);
        let halo = Bounds::new(
            self.bounds.center() - gpui::point(radius, radius),
            gpui::size(radius * 2., radius * 2.),
        );
        // the underlying glyph stays visible; never paint a solid center over a chevron.
        node_quad(halo, theme::fade(color, 0.32 * (1. - phase) + 0.1).into())
    }
}

/// Draws the moving part of each dot over the window: a breathing halo
/// for what waits. Only this view redraws on each frame of the breath.
pub struct Halos {
    pub spots: Spots,
    start: Instant,
    /// How many times it drew, for tests and traces.
    pub frames: usize,
    /// When it last drew, by the executor's clock: any frame of the
    /// window draws it, so the breath needs no frame of its own while
    /// others come often enough, such as those of a streamed answer.
    pub drawn: Option<Instant>,
}

impl Halos {
    pub fn new(spots: Spots) -> Self {
        Self {
            spots,
            start: Instant::now(),
            frames: 0,
            drawn: None,
        }
    }

    /// How long to wait before the next breath, at `now`, for a breath
    /// every `every`; zero when it is due.
    pub fn due(&self, now: Instant, every: Duration) -> Duration {
        // a frame asked for a moment ago may not have drawn yet.
        let since = self
            .drawn
            .map_or(every, |at| now.saturating_duration_since(at));
        if since + every / 4 >= every {
            Duration::ZERO
        } else {
            every.saturating_sub(since)
        }
    }
}

impl Render for Halos {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _trace = crate::perf::span(c"halos");
        self.frames += 1;
        self.drawn = Some(cx.background_executor().now());
        let phase = breath(self.start, Instant::now());
        let spots = self.spots.clone();
        gpui::canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                for spot in spots
                    .borrow()
                    .iter()
                    .filter(|s| s.clip.contains(&s.bounds.center()))
                {
                    window.with_content_mask(
                        Some(gpui::ContentMask { bounds: spot.clip }),
                        |window| {
                            window.paint_quad(spot.halo_quad(phase));
                        },
                    );
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full()
    }
}

/// A quiet count of sessions that need the reader: blue figures on a
/// faint blue tint, for a folded group whose dots are hidden.
pub fn badge(count: usize) -> Div {
    let tint = theme::fade(theme::attention(), 0.14);
    div()
        .flex_none()
        .h(px(15.))
        .min_w(px(15.))
        .px(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(tint)
        .text_color(theme::attention())
        .text_size(px(10.5))
        .font_weight(gpui::FontWeight::MEDIUM)
        .child(count.to_string())
}

/// How a session is, in words that agree with its dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// A turn runs: a muted dot.
    Running,
    /// An approval or a question waits: blue.
    Waiting,
    /// Nothing runs: no dot.
    Idle,
    /// Nothing runs and the label says the work cannot go on: a red dot,
    /// muted words.
    Blocked,
    /// The last turn failed: red.
    Failed,
    /// Archived: faint.
    Closed,
}

/// A session's state as one line: the dot's tone, a word, and what
/// follows it, such as `Running` and `responding, 12s`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub tone: Tone,
    pub word: &'static str,
    pub detail: String,
}

/// What `status` reads: a listing or the open session's log.
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts<'a> {
    /// The listing's status: `running`, `approval`, `question`, `closed`,
    /// or `idle`.
    pub status: &'a str,
    /// What the running turn does, such as `responding`.
    pub activity: &'a str,
    pub started: Option<Time>,
    /// How the last turn ended: its time, status, and error.
    pub ended: Option<(Time, &'a str, &'a str)>,
    /// The waiting approval's call, or the waiting question.
    pub waiting: &'a str,
    /// What the label says is left, when it says the session is blocked.
    pub blocked: Option<&'a str>,
}

impl<'a> Facts<'a> {
    pub fn of(s: &'a SessionInfo) -> Self {
        let waiting = match (&s.approval, &s.question) {
            (Some(a), _) if !a.hint.is_empty() => a.hint.as_str(),
            (Some(a), _) => a.tool.as_str(),
            (None, Some(q)) => q.questions.first().map_or("", |q| q.question.as_str()),
            (None, None) => "",
        };
        Facts {
            status: &s.status,
            activity: &s.activity,
            started: s.started,
            ended: s
                .ended
                .as_ref()
                .map(|e| (e.time, e.status.as_str(), e.error.as_str())),
            waiting,
            blocked: s
                .label
                .as_ref()
                .filter(|l| l.state == LABEL_BLOCKED)
                .map(|l| l.next.as_str()),
        }
    }
}

/// The state line of a session at `now`.
pub fn status(f: &Facts, now: Time) -> Status {
    let first = |text: &str| text.lines().next().unwrap_or_default().trim().to_string();
    let line = |tone, word, detail| Status { tone, word, detail };
    match f.status {
        SESSION_APPROVAL => {
            return line(Tone::Waiting, "Waiting for your approval", first(f.waiting));
        }
        SESSION_QUESTION => {
            return line(Tone::Waiting, "Waiting for your answer", first(f.waiting));
        }
        SESSION_CLOSED => return line(Tone::Closed, "Archived", String::new()),
        SESSION_RUNNING => {
            let what = if f.activity.is_empty() {
                "working".into()
            } else {
                crate::tools::activity(f.activity, None)
            };
            let detail = match f.started {
                Some(started) => format!("{what}, {}", elapsed(started, now)),
                None => what.to_string(),
            };
            return line(Tone::Running, "Running", detail);
        }
        _ => {}
    }
    if let Some((_, status, error)) = f.ended
        && ev_protocol::turn_failed(status)
    {
        return line(Tone::Failed, "Failed", first(error));
    }
    if let Some(reason) = f.blocked {
        let detail = match first(reason) {
            reason if reason.is_empty() => "blocked".to_string(),
            reason => format!("blocked: {reason}"),
        };
        return line(Tone::Blocked, "Idle", detail);
    }
    let detail = match f.ended {
        Some((time, TURN_INTERRUPTED, _)) => format!("stopped {}", since(time, now)),
        Some((time, _, _)) => format!("since {}", since(time, now)),
        None => "no turns yet".to_string(),
    };
    line(Tone::Idle, "Idle", detail)
}

/// A past time as a state line names it: `14:02` today, `Oct 18` before.
fn since(time: Time, now: Time) -> String {
    let local = |t: Time| t.with_timezone(&chrono::Local).date_naive();
    if local(time) == local(now) {
        theme::local(time, "%H:%M")
    } else {
        theme::local(time, "%b %-d")
    }
}

/// The dot and the colors of a state line: the dot's color, if any, then
/// the word's.
pub fn tone_colors(tone: Tone) -> (Option<Rgba>, Rgba) {
    match tone {
        Tone::Running => (Some(theme::muted()), theme::text()),
        Tone::Waiting => (Some(theme::attention()), theme::attention()),
        Tone::Idle => (None, theme::muted()),
        Tone::Blocked => (Some(theme::danger()), theme::muted()),
        Tone::Failed => (Some(theme::danger()), theme::danger()),
        Tone::Closed => (None, theme::faint()),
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
        let path = crate::record::path("view-seen.json");
        let mut seen = crate::record::load::<Seen>(path.as_deref())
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
        // turns that ended before the record started count as read.
        if ended.time <= self.since {
            return false;
        }
        let last = self
            .last(machine, &s.id)
            .map_or(self.since, |t| t.max(self.since));
        ended.time > last
    }

    /// When this viewer last showed the session.
    fn last(&self, machine: &str, id: &str) -> Option<Time> {
        last_seen(&self.sessions, machine, id)
    }

    /// Records that the reader saw `s` as listed; true when that changed
    /// the record.
    pub fn mark(&mut self, machine: &str, s: &SessionInfo) -> bool {
        let at = s
            .ended
            .as_ref()
            .map_or(s.updated, |e| e.time.max(s.updated));
        if self.last(machine, &s.id).is_some_and(|t| t >= at) {
            return false;
        }
        self.sessions.insert(Self::key(machine, &s.id), at);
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

/// The time `sessions` holds for a session, looked up without a new key:
/// the sidebar asks for every session on each frame it draws.
fn last_seen(sessions: &HashMap<String, Time>, machine: &str, id: &str) -> Option<Time> {
    thread_local! {
        static KEY: RefCell<String> = const { RefCell::new(String::new()) };
    }
    KEY.with_borrow_mut(|key| {
        key.clear();
        key.push_str(machine);
        key.push('/');
        key.push_str(id);
        sessions.get(key.as_str()).copied()
    })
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
    }

    #[test]
    fn subagent_completions_are_quiet_but_requests_still_need_you() {
        let seen = Seen::new(at(0));
        let mut child = session("child", "idle");
        child.parent = Some(
            serde_json::from_value(serde_json::json!({"session": "parent", "call": "c"})).unwrap(),
        );
        ended(&mut child, 7, "done");
        assert!(seen.unread("m", &child), "the child has not been opened");
        assert_eq!(mark("m", &child, Some(&seen)), Mark::Quiet);
        assert!(next(&[(mark("m", &child, Some(&seen)), "m", &child)], None).is_none());

        for (status, expected) in [
            ("approval", Mark::Approval),
            ("question", Mark::Question),
            ("running", Mark::Running),
            ("closed", Mark::Quiet),
        ] {
            child.status = status.into();
            assert_eq!(mark("m", &child, Some(&seen)), expected);
        }
        child.status = "idle".into();
        ended(&mut child, 8, "failed");
        assert_eq!(mark("m", &child, Some(&seen)), Mark::Failed);
        ended(&mut child, 9, "done");
        child.label = Some(ev_client::Label {
            state: LABEL_BLOCKED.into(),
            ..ev_client::Label::default()
        });
        assert_eq!(mark("m", &child, Some(&seen)), Mark::Failed);
    }

    #[test]
    fn a_state_line_agrees_with_its_dot() {
        let line = |s: &SessionInfo| {
            let st = status(&Facts::of(s), at(10));
            (st.tone, st.word, st.detail)
        };
        let mut failed = session("f", "idle");
        ended(&mut failed, 9, "error");
        assert_eq!(line(&failed), (Tone::Failed, "Failed", "boom".into()));
        let mut done = session("d", "idle");
        ended(&mut done, 5, "done");
        let (tone, word, detail) = line(&done);
        assert_eq!((tone, word), (Tone::Idle, "Idle"));
        assert!(detail.starts_with("since "), "{detail}");
        let mut running = session("r", "running");
        running.started = Some(at(9));
        assert_eq!(
            line(&running),
            (Tone::Running, "Running", "working, 1m".into())
        );
        running.activity = "running mcp__fake__sleep".into();
        assert_eq!(
            line(&running),
            (Tone::Running, "Running", "running sleep on fake, 1m".into())
        );
        assert_eq!(
            line(&session("n", "idle")),
            (Tone::Idle, "Idle", "no turns yet".into())
        );
        // a blocked label reads as idle with a red dot, not a red "Idle".
        let mut blocked = session("b", "idle");
        blocked.label = Some(ev_client::Label {
            state: "blocked".into(),
            next: "Provide the details.".into(),
            ..ev_client::Label::default()
        });
        assert_eq!(
            line(&blocked),
            (
                Tone::Blocked,
                "Idle",
                "blocked: Provide the details.".into()
            )
        );
        assert_eq!(tone_colors(Tone::Blocked).1, theme::muted());
        let mut asking = session("a", "approval");
        asking.approval = Some(ev_client::PendingApproval {
            tool: "shell".into(),
            hint: "make test".into(),
            ..ev_client::PendingApproval::default()
        });
        assert_eq!(
            line(&asking),
            (
                Tone::Waiting,
                "Waiting for your approval",
                "make test".into()
            )
        );
    }

    #[test]
    fn only_moving_marks_ask_for_frames() {
        assert_eq!(
            frame_interval([Mark::Quiet, Mark::Unread, Mark::Failed]),
            None
        );
        assert_eq!(
            frame_interval([Mark::Running]),
            None,
            "a running dot is still"
        );
        assert_eq!(
            frame_interval([Mark::Running, Mark::Question]),
            Some(HALO_FRAME)
        );
        let start = Instant::now();
        assert!(breath(start, start) < 0.01);
        assert!(breath(start, start + BREATH / 2) > 0.99);
    }

    #[test]
    fn a_breath_rides_frames_drawn_for_other_reasons() {
        let every = HALO_FRAME;
        let mut halos = Halos::new(Spots::default());
        let now = Instant::now();
        assert_eq!(halos.due(now, every), Duration::ZERO, "never drawn");
        halos.drawn = Some(now);
        assert_eq!(halos.due(now, every), every, "just drawn");
        assert_eq!(halos.due(now + every / 2, every), every / 2);
        assert_eq!(halos.due(now + every * 4 / 5, every), Duration::ZERO);
        assert_eq!(halos.due(now + every * 3, every), Duration::ZERO);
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

#[cfg(test)]
mod node_tests {
    use super::*;
    use gpui::{point, size};

    #[test]
    fn halo_keeps_the_glyph_center_and_never_covers_it_opaquely() {
        let bounds = Bounds::new(point(px(20.), px(30.)), size(px(7.), px(7.)));
        let spot = Spot {
            bounds,
            clip: bounds.dilate(px(20.)),
        };
        for phase in [0., 0.5, 1.] {
            let halo = spot.halo_quad(phase);
            assert_eq!(halo.bounds.center(), bounds.center());
            assert!(halo.bounds.size.width >= bounds.size.width);
            assert!(halo.bounds.size.width <= px(HALO));
            assert_ne!(
                halo.background,
                gpui::Background::from(theme::attention()),
                "the halo must not cover a branch chevron opaquely"
            );
            assert_eq!(halo.border_widths.max(), px(0.));
        }
    }
}
