//! The Schedules section of the Details tab: the timers and tickers of the
//! session, when each runs next and what came of its last run.

use std::fmt::Display;
use std::sync::Arc;

use chrono::{DateTime, TimeZone};
use ev_host::Waker;
use ev_live::{Hub, ScheduleAct, ScheduleControl, ScheduleStatus, SessionKey, SessionSnap};
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui, slot};

use super::controls::segmented;
use super::details::Look;
use super::sections::{Shelf, action};
use crate::theme::{Styles, ink, slots, space};

/// The ended schedules listed; the rest are counted.
const ENDED_SHOWN: usize = 3;

type Answer = Result<Arc<Vec<ScheduleStatus>>, String>;

#[derive(Default)]
pub(super) struct State {
    shelf: Arc<Shelf<Answer>>,
    /// An ask is out: one at a time, so answers come in order.
    asked: bool,
    /// The turns and whether one ran when the rows were last asked for.
    read_at: Option<(u32, bool)>,
    act: Option<ScheduleAct>,
    error: Option<String>,
    kind: Kind,
    rows: Vec<Row>,
    /// How many can still run.
    count: String,
    hidden: String,
    both_kinds: bool,
    moves: u64,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Kind {
    #[default]
    All,
    Timers,
    Tickers,
}

struct Row {
    id: String,
    revision: u64,
    timer: bool,
    paused: bool,
    /// It can still run.
    live: bool,
    instruction: String,
    when: String,
    last: Option<(String, u8)>,
}

impl State {
    pub(super) fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.error.is_none()
    }

    pub(super) fn count(&self) -> &str {
        &self.count
    }

    pub(super) fn moves(&self) -> u64 {
        self.moves
    }

    pub(super) fn answer_waiting(&self) -> bool {
        self.shelf.waiting()
    }

    /// The tab is not shown: the next showing reads the schedules again.
    /// An answer that waits is taken in, for the reason a change failed.
    pub(super) fn leave(&mut self) {
        self.accept();
        self.read_at = None;
    }

    fn accept(&mut self) {
        if let Some(answer) = self.shelf.take() {
            self.asked = false;
            self.take(answer);
        }
    }

    pub(super) fn poll(&mut self, hub: &Hub, key: &SessionKey, snap: &SessionSnap, wake: &Waker) {
        self.accept();
        let at = (snap.totals.turns, snap.running);
        if self.asked || (self.act.is_none() && self.read_at == Some(at)) {
            return;
        }
        self.asked = true;
        self.read_at = Some(at);
        let act = self.act.take();
        let acts = act.is_some();
        if acts {
            self.error = None;
        }
        let (answers, waker) = (Arc::clone(&self.shelf), wake.clone());
        hub.schedules(key.clone(), act, move |answer| {
            let answer = match answer {
                Ok(rows) => Ok(rows),
                Err(error) if acts => Err(error.to_string()),
                // a machine that is away or has no schedules: what is
                // listed stays, and the next turn asks again.
                Err(_) => Err(String::new()),
            };
            answers.put(answer, &waker);
        });
    }

    fn take(&mut self, answer: Answer) {
        self.moves += 1;
        match answer {
            Ok(rows) => {
                self.error = None;
                self.list(&rows, &chrono::Local::now());
            }
            Err(error) if error.is_empty() => {}
            Err(error) => {
                self.error = Some(error);
                // what the change met may not be what is listed.
                self.read_at = None;
            }
        }
    }

    /// Lists what can still run, the next first, then what ended last.
    fn list<Z: TimeZone<Offset: Display>>(
        &mut self,
        statuses: &[ScheduleStatus],
        now: &DateTime<Z>,
    ) {
        let live = |s: &ScheduleStatus| matches!(s.state.as_str(), "active" | "paused");
        let (mut current, mut ended): (Vec<_>, Vec<_>) =
            statuses.iter().partition(|status| live(status));
        current.sort_by_key(|s| (s.next_run.is_none(), s.next_run));
        ended.sort_by_key(|s| std::cmp::Reverse(last_due(s).or(s.expires)));
        self.count = if current.is_empty() {
            String::new()
        } else {
            current.len().to_string()
        };
        self.hidden = match ended.len().saturating_sub(ENDED_SHOWN) {
            0 => String::new(),
            1 => "1 earlier schedule has ended".into(),
            n => format!("{n} earlier schedules have ended"),
        };
        ended.truncate(ENDED_SHOWN);
        self.rows = current
            .iter()
            .map(|status| row(status, true, now))
            .chain(ended.iter().map(|status| row(status, false, now)))
            .collect();
        self.both_kinds = self.rows.iter().any(|r| r.timer) && self.rows.iter().any(|r| !r.timer);
        if !self.both_kinds {
            self.kind = Kind::All;
        }
    }
}

fn row<Z: TimeZone<Offset: Display>>(
    status: &ScheduleStatus,
    live: bool,
    now: &DateTime<Z>,
) -> Row {
    Row {
        id: status.id.clone(),
        revision: status.interval.as_ref().map_or(0, |i| i.revision),
        timer: status.kind == "timer",
        paused: status.state == "paused",
        live,
        instruction: status.instruction.clone().unwrap_or_default(),
        when: when(status, now),
        last: last_run(status, now),
    }
}

/// A moment as short as the reader needs it: the time alone today, the
/// weekday within a week, else the date. The clock may change between now
/// and then, so the zone gives the offset, not `now`.
fn moment<Z: TimeZone<Offset: Display>>(at: i64, now: &DateTime<Z>) -> String {
    let Some(time) = DateTime::from_timestamp(at, 0) else {
        return at.to_string();
    };
    let time = time.with_timezone(&now.timezone());
    let days = (time.date_naive() - now.date_naive()).num_days();
    let format = match days {
        0 => "%H:%M",
        -6..=6 => "%a %H:%M",
        _ => "%b %-d, %H:%M",
    };
    time.format(format).to_string()
}

fn when<Z: TimeZone<Offset: Display>>(status: &ScheduleStatus, now: &DateTime<Z>) -> String {
    let at = |time: Option<i64>| time.map(|time| moment(time, now)).unwrap_or_default();
    let timer = status.kind == "timer";
    let every = status
        .interval
        .as_ref()
        .map(|i| ev_protocol::schedule_period(i.interval))
        .unwrap_or_default();
    match status.state.as_str() {
        "active" => {
            let overdue = status
                .next_run
                .is_some_and(|due| due < now.timestamp() && status.put_off.is_some());
            let next = at(status.next_run);
            match (timer, overdue) {
                (true, true) => format!("Due since {next}, waits until the session is idle"),
                (true, false) => format!("Once at {next}"),
                (false, true) => format!(
                    "Every {every} until {} \u{b7} waits until the session is idle",
                    at(status.expires)
                ),
                (false, false) => format!(
                    "Every {every} until {} \u{b7} next at {next}",
                    at(status.expires)
                ),
            }
        }
        "paused" => format!("Every {every} until {} \u{b7} paused", at(status.expires)),
        "done" => "Timer, done".into(),
        "exhausted" => format!("Every {every}, ended after its last allowed run"),
        "expired" if timer => format!("Did not run before {}", at(status.expires)),
        "expired" => format!("Every {every}, ended at {}", at(status.expires)),
        _ => match &status.error {
            Some(reason) => format!("Ended: {reason}"),
            None => "Cancelled".into(),
        },
    }
}

fn last_due(status: &ScheduleStatus) -> Option<i64> {
    status.history.as_ref()?.last()?["run"]["occurrence"]["due"].as_i64()
}

/// What came of the latest run, and its ink.
fn last_run<Z: TimeZone<Offset: Display>>(
    status: &ScheduleStatus,
    now: &DateTime<Z>,
) -> Option<(String, u8)> {
    let seen = &status.history.as_ref()?.last()?["observation"];
    let at = moment(last_due(status)?, now);
    let dim = slot::TEXT_DIM;
    Some(match seen["outcome"]["status"].as_str() {
        Some("done") => (format!("Last run {at}, finished"), dim),
        Some("failed") => (format!("Last run {at}, failed"), slots::FAILED),
        Some(_) => (format!("Last run {at}, stopped"), dim),
        None if seen["needs_attention"] == true => {
            (format!("Run of {at} waits for you"), slots::WAITING)
        }
        None if matches!(seen["delivery"].as_str(), Some("queued" | "delivered")) => {
            (format!("Run of {at} is in progress"), dim)
        }
        None => return None,
    })
}

pub(super) fn show(ui: &mut Ui, styles: &Styles, look: &Look, state: &mut State) {
    if state.both_kinds {
        let labels = ["All", "Timers", "Tickers"];
        let on = state.kind as usize;
        if let Some(at) = segmented(ui, styles, Id::new("kind"), &labels, on) {
            state.kind = [Kind::All, Kind::Timers, Kind::Tickers][at];
            state.moves += 1;
        }
    }
    if let Some(error) = &state.error {
        let style = ink(&look.note, slots::FAILED);
        ui.label(Id::new("schedule-error"), error, &style, true);
    }
    let free = !state.asked && state.act.is_none();
    let mut chosen = None;
    for (at, row) in state.rows.iter().enumerate() {
        let hidden = match state.kind {
            Kind::All => false,
            Kind::Timers => !row.timer,
            Kind::Tickers => row.timer,
        };
        if hidden {
            continue;
        }
        let column = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges {
                bottom: space::S8,
                ..Edges::default()
            })
            .gap(space::S2);
        ui.container(Id::new("schedule").with(at as u64), &column, |ui| {
            let text = if row.live { &look.text } else { &look.muted };
            ui.label(Id::new("instruction"), &row.instruction, text, true);
            ui.label(Id::new("when"), &row.when, &look.small, true);
            if let Some((last, paint)) = &row.last {
                ui.label(Id::new("last"), last, &ink(&look.small, *paint), true);
            }
            if !row.live {
                return;
            }
            let controls = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(space::S4)
                .align(Align::Start, Align::Center);
            ui.container(Id::new("controls"), &controls, |ui| {
                if !row.timer {
                    let (label, control) = if row.paused {
                        ("Resume", ScheduleControl::Resume)
                    } else {
                        ("Pause", ScheduleControl::Pause)
                    };
                    if action(ui, look, "pause", label, free, true) {
                        chosen = Some((at, control));
                    }
                }
                if action(ui, look, "cancel", "Cancel", free, row.timer) {
                    chosen = Some((at, ScheduleControl::Cancel));
                }
            });
        });
    }
    if !state.hidden.is_empty() && state.kind == Kind::All {
        ui.label(Id::new("ended"), &state.hidden, &look.note, true);
    }
    if let Some((at, control)) = chosen {
        let row = &state.rows[at];
        state.act = Some(ScheduleAct {
            id: row.id.clone(),
            revision: row.revision,
            control,
        });
        state.moves += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn now() -> DateTime<chrono::FixedOffset> {
        DateTime::parse_from_rfc3339("2026-12-22T10:00:00-08:00").unwrap()
    }

    fn status(over: &Value) -> ScheduleStatus {
        let mut row = json!({"id":"a","kind":"ticker","state":"active","instruction":"check",
            "expires":now().timestamp() + 7200,"next_run":now().timestamp() + 60,
            "interval":{"interval":180,"next_due":null,"pending":null,"revision":1,"paused":false}});
        for (key, value) in over.as_object().unwrap() {
            row[key] = value.clone();
        }
        serde_json::from_value(row).unwrap()
    }

    #[test]
    fn a_row_says_when_it_runs_or_why_it_does_not() {
        let at = |seconds: i64| now().timestamp() + seconds;
        let busy = json!({"at":0,"reason":"the session is not idle"});
        for (over, expected) in [
            (
                json!({}),
                "Every 3 minutes until 12:00 \u{b7} next at 10:01",
            ),
            (
                json!({"state":"paused","next_run":null}),
                "Every 3 minutes until 12:00 \u{b7} paused",
            ),
            (
                json!({"kind":"timer","next_run":at(172_800)}),
                "Once at Thu 10:00",
            ),
            (
                json!({"kind":"timer","next_run":at(-60),"put_off":busy}),
                "Due since 09:59, waits until the session is idle",
            ),
            (json!({"state":"cancelled"}), "Cancelled"),
            (
                json!({"state":"cancelled","error":"its session was archived"}),
                "Ended: its session was archived",
            ),
            (
                json!({"kind":"timer","state":"expired","expires":at(-864_000)}),
                "Did not run before Dec 12, 10:00",
            ),
        ] {
            assert_eq!(when(&status(&over), &now()), expected);
        }
    }

    /// A zone eight hours behind UTC until 2026-12-24, and seven after.
    #[derive(Clone)]
    struct Changing;

    impl TimeZone for Changing {
        type Offset = chrono::FixedOffset;
        fn from_offset(_: &Self::Offset) -> Self {
            Self
        }
        fn offset_from_local_date(
            &self,
            day: &chrono::NaiveDate,
        ) -> chrono::MappedLocalTime<Self::Offset> {
            self.offset_from_local_datetime(&day.and_time(chrono::NaiveTime::MIN))
        }
        fn offset_from_local_datetime(
            &self,
            time: &chrono::NaiveDateTime,
        ) -> chrono::MappedLocalTime<Self::Offset> {
            chrono::MappedLocalTime::Single(self.offset_from_utc_datetime(time))
        }
        fn offset_from_utc_date(&self, day: &chrono::NaiveDate) -> Self::Offset {
            self.offset_from_utc_datetime(&day.and_time(chrono::NaiveTime::MIN))
        }
        fn offset_from_utc_datetime(&self, time: &chrono::NaiveDateTime) -> Self::Offset {
            let after = time.date() >= chrono::NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
            chrono::FixedOffset::west_opt(if after { 7 } else { 8 } * 3600).unwrap()
        }
    }

    #[test]
    fn a_time_past_a_clock_change_reads_as_that_day_will() {
        let now = now().with_timezone(&Changing);
        assert_eq!(now.format("%H:%M").to_string(), "10:00");
        let timer = |days: i64| {
            let due = now.timestamp() + days * 86_400;
            status(&json!({"kind":"timer","next_run":due}))
        };
        assert_eq!(when(&timer(1), &now), "Once at Wed 10:00");
        assert_eq!(when(&timer(3), &now), "Once at Fri 11:00");
    }

    #[test]
    fn a_failed_change_is_still_told_when_the_tab_was_hidden_meanwhile() {
        let mut state = State {
            asked: true,
            ..State::default()
        };
        let waker = Waker::new(Arc::default(), Arc::new(|| {}));
        state.shelf.put(Err("the schedule changed".into()), &waker);
        state.leave();
        assert_eq!(state.error.as_deref(), Some("the schedule changed"));
        assert!(!state.asked && state.read_at.is_none(), "it reads again");
        assert!(!state.answer_waiting(), "a hidden tab asks for no frames");
    }

    #[test]
    fn a_successful_read_clears_the_change_error() {
        let mut state = State::default();
        state.take(Err("the schedule changed".into()));
        state.take(Err(String::new()));
        assert_eq!(state.error.as_deref(), Some("the schedule changed"));

        state.take(Ok(Arc::new(vec![status(&json!({}))])));
        assert_eq!(state.rows.len(), 1);
        assert_eq!(state.error, None);
    }

    #[test]
    fn what_can_run_comes_first_and_old_ones_are_counted() {
        let run = |seconds: i64, seen: Value| json!([{"run":{"occurrence":{"due":now().timestamp() + seconds}},"observation":seen}]);
        let mut rows = vec![
            status(&json!({"id":"later","next_run":now().timestamp() + 600})),
            status(
                &json!({"id":"soon","history":run(-60, json!({"delivery":"delivered","needs_attention":true}))}),
            ),
        ];
        for n in 0..5 {
            rows.push(status(
                &json!({"id":format!("old{n}"),"kind":"timer","state":"done",
                "history":run(-100 * (n + 1), json!({"outcome":{"status":"done"}}))}),
            ));
        }
        let mut state = State::default();
        state.list(&rows, &now());
        let ids: Vec<_> = state.rows.iter().map(|row| row.id.as_str()).collect();
        assert_eq!(ids, ["soon", "later", "old0", "old1", "old2"]);
        assert_eq!((state.count.as_str(), state.both_kinds), ("2", true));
        assert_eq!(state.hidden, "2 earlier schedules have ended");
        let last = state.rows[0].last.as_ref().unwrap();
        assert_eq!(
            (last.0.as_str(), last.1),
            ("Run of 09:59 waits for you", slots::WAITING)
        );
        assert_eq!(
            state.rows[2].last.as_ref().unwrap().0,
            "Last run 09:58, finished"
        );
    }
}
