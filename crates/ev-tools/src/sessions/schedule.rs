//! Timers and tickers of the calling session.
use crate::{Result, ToolError};
use ev_protocol::{model::ToolSpec, peer::valid_session};
use serde::Deserialize;
use serde_json::{Value, json};

pub const SCHEDULE: &str = "session_schedule";
/// The person approves the whole instruction, so it must fit the approval.
const MAX_INSTRUCTION: usize = 4 << 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleRequest {
    List,
    Create(ScheduleTerms),
    Cancel(String),
    Pause(String),
    Resume(String),
}

/// What a person approves. Times are UTC epoch seconds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleTerms {
    pub instruction: String,
    pub first_due: i64,
    /// Seconds between runs; zero for a timer.
    pub interval: i64,
    pub expires: i64,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Args {
    action: String,
    id: Option<String>,
    instruction: Option<String>,
    at: Option<String>,
    in_seconds: Option<u32>,
    every_seconds: Option<u32>,
    until: Option<String>,
    for_seconds: Option<u32>,
}

/// Reads a call made at `now`.
pub fn parse_schedule(value: &Value, now: i64) -> Result<ScheduleRequest> {
    let args: Args = crate::decode(value)?;
    if args.action == "create" {
        return if args.id.is_some() {
            Err(ToolError(
                "a new schedule gets its id from the server".into(),
            ))
        } else {
            terms(args, now).map(ScheduleRequest::Create)
        };
    }
    let extra = args.instruction.is_some()
        || args.at.is_some()
        || args.in_seconds.is_some()
        || args.every_seconds.is_some()
        || args.until.is_some()
        || args.for_seconds.is_some();
    if extra {
        return Err(ToolError(
            "only create takes an instruction and times; cancel the schedule and create another to change it".into(),
        ));
    }
    if args.action == "list" && args.id.is_none() {
        return Ok(ScheduleRequest::List);
    }
    let id = args.id.filter(|id| valid_session(id));
    match (args.action.as_str(), id) {
        ("cancel", Some(id)) => Ok(ScheduleRequest::Cancel(id)),
        ("pause", Some(id)) => Ok(ScheduleRequest::Pause(id)),
        ("resume", Some(id)) => Ok(ScheduleRequest::Resume(id)),
        ("cancel" | "pause" | "resume", None) => {
            Err(ToolError("give the id that list or create returned".into()))
        }
        _ => Err(ToolError(
            "action must be create, list, cancel, pause, or resume".into(),
        )),
    }
}

fn terms(args: Args, now: i64) -> Result<ScheduleTerms> {
    let instruction = args.instruction.unwrap_or_default().trim().to_owned();
    if instruction.is_empty() || instruction.len() > MAX_INSTRUCTION {
        return Err(ToolError(format!(
            "instruction must have 1 to {MAX_INSTRUCTION} bytes"
        )));
    }
    let interval = args.every_seconds.map(i64::from);
    if interval == Some(0) {
        return Err(ToolError(
            "omit every_seconds for a run that happens once".into(),
        ));
    }
    let start = moment("at", args.at, "in_seconds", args.in_seconds, now)?;
    let first_due = match (start, interval) {
        (Some(start), _) => start,
        (None, Some(interval)) => now + interval,
        (None, None) => return Err(ToolError("a single run needs at or in_seconds".into())),
    };
    if first_due < now {
        return Err(ToolError(format!(
            "the first run would be {} seconds in the past; the time now is {}",
            now - first_due,
            describe_time(now)
        )));
    }
    let end = moment("until", args.until, "for_seconds", args.for_seconds, now)?;
    let expires = match (end, interval) {
        (Some(end), _) => end,
        (None, None) => first_due + ev_protocol::TIMER_WAIT,
        (None, Some(_)) => {
            return Err(ToolError(
                "a repeating run needs until or for_seconds".into(),
            ));
        }
    };
    if expires <= first_due {
        return Err(ToolError("the end must be after the first run".into()));
    }
    Ok(ScheduleTerms {
        instruction,
        first_due,
        interval: interval.unwrap_or(0),
        expires,
    })
}

/// One time, given as a date or as seconds from `now`.
fn moment(
    date_name: &str,
    date: Option<String>,
    seconds_name: &str,
    seconds: Option<u32>,
    now: i64,
) -> Result<Option<i64>> {
    match (date, seconds) {
        (Some(_), Some(_)) => Err(ToolError(format!(
            "give {date_name} or {seconds_name}, not both"
        ))),
        (None, seconds) => Ok(seconds.map(|seconds| now + i64::from(seconds))),
        (Some(date), None) => chrono::DateTime::parse_from_rfc3339(&date)
            .map(|date| Some(date.timestamp()))
            .map_err(|_| {
                ToolError(format!(
                    "{date_name} must be RFC 3339 with a UTC offset, such as {}",
                    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
                ))
            }),
    }
}

/// A time as the server's clock and zone show it.
pub fn describe_time(at: i64) -> String {
    use chrono::TimeZone as _;
    chrono::Local.timestamp_opt(at, 0).single().map_or_else(
        || format!("{at} seconds after 1970"),
        |time| time.format("%a %b %-d %Y, %H:%M:%S (UTC%:z)").to_string(),
    )
}

pub(super) fn definition() -> ToolSpec {
    super::spec(
        SCHEDULE,
        "Run an instruction later in this same session: once (a timer), or repeatedly (with every_seconds) until an end. The server starts each run when this session is idle, also with no client connected; missed repeats become one run. Create only when the user asks for it. A person approves the exact instruction and times every time, so write an instruction that makes sense on its own. Runs that need another approval wait for the person. list shows this session's schedules with their next run and last outcomes. A timer can be cancelled, not paused.",
        json!({
            "action":{"type":"string","enum":["create","list","cancel","pause","resume"]},
            "instruction":{"type":"string","description":"create: what each run is asked to do"},
            "at":{"type":"string","description":"create: first run, RFC 3339 with a UTC offset"},
            "in_seconds":{"type":"integer","minimum":0,"description":"create: first run, from now, in place of at"},
            "every_seconds":{"type":"integer","minimum":60,"description":"create: repeat at this interval; without at or in_seconds the first run is one interval from now. Omit for one run."},
            "until":{"type":"string","description":"create: exclusive end in RFC 3339 with a UTC offset. Repeats need until or for_seconds. The end must be after the first run."},
            "for_seconds":{"type":"integer","minimum":1,"description":"create: end in seconds from now, in place of until"},
            "id":{"type":"string","pattern":"^[0-9a-f]{32}$","description":"cancel, pause, resume"}
        }),
        &["action"],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn create(value: &Value) -> Result<ScheduleTerms> {
        let mut call = json!({"action":"create","instruction":"check the rollout"});
        for (key, field) in value.as_object().unwrap() {
            call[key] = field.clone();
        }
        match parse_schedule(&call, NOW)? {
            ScheduleRequest::Create(terms) => Ok(terms),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn times_resolve_against_the_call() {
        let ticker = create(&json!({"every_seconds":180,"for_seconds":1800})).unwrap();
        assert_eq!(
            (ticker.first_due, ticker.interval, ticker.expires),
            (NOW + 180, 180, NOW + 1800)
        );
        let timer = create(&json!({"at":"2027-01-15T10:30:00-08:00"})).unwrap();
        assert_eq!(timer.first_due, 1_800_037_800);
        assert_eq!(timer.interval, 0);
        assert_eq!(timer.expires, timer.first_due + ev_protocol::TIMER_WAIT);
        let dated = create(&json!({
            "at":"2027-01-15T10:30:00-08:00",
            "every_seconds":3600,
            "until":"2027-01-15T20:30:00Z"
        }))
        .unwrap();
        assert_eq!(
            (dated.first_due, dated.interval, dated.expires),
            (1_800_037_800, 3600, 1_800_045_000)
        );
        assert_eq!(
            create(&json!({"in_seconds":0,"for_seconds":60}))
                .unwrap()
                .first_due,
            NOW
        );
    }

    #[test]
    fn incomplete_or_contradictory_terms_are_refused() {
        for bad in [
            json!({}),
            json!({"every_seconds":60}),
            json!({"every_seconds":0,"for_seconds":60}),
            json!({"at":"2027-01-15T10:30:00"}),
            json!({"at":"2020-01-15T10:30:00Z"}),
            json!({"at":"2027-01-15T10:30:00Z","in_seconds":5}),
            json!({"in_seconds":600,"for_seconds":600}),
            json!({"in_seconds":60,"instruction":" "}),
            json!({"in_seconds":60,"instruction":"x".repeat(MAX_INSTRUCTION + 1)}),
            json!({"in_seconds":60,"id":"a".repeat(32)}),
            json!({"in_seconds":60,"session":"a".repeat(32)}),
        ] {
            assert!(create(&bad).is_err(), "accepted {bad}");
        }
    }

    #[test]
    fn the_other_actions_take_only_an_id() {
        let id = "a".repeat(32);
        let parse = |value: &Value| parse_schedule(value, NOW);
        assert_eq!(
            parse(&json!({"action":"list"})).unwrap(),
            ScheduleRequest::List
        );
        assert_eq!(
            parse(&json!({"action":"cancel","id":id})).unwrap(),
            ScheduleRequest::Cancel(id.clone())
        );
        for bad in [
            json!({"action":"cancel"}),
            json!({"action":"cancel","id":"last"}),
            json!({"action":"pause","id":id,"until":"2027-01-15T10:30:00Z"}),
            json!({"action":"list","id":id}),
            json!({"action":"run","id":id}),
            json!({}),
        ] {
            assert!(parse(&bad).is_err(), "accepted {bad}");
        }
    }
}
