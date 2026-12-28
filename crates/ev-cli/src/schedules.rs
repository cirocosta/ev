//! Owner-authorized timers and tickers. These commands do not claim a session.
use std::io::Write as _;

use ev_client::{Client, ScheduleControl, ScheduleCreate, ScheduleRevision};
use ev_protocol::peer::valid_session;

use crate::{Error, Result, args::Args};

pub(crate) enum Command {
    Target(Option<String>),
    List {
        after: Option<String>,
        session: Option<String>,
        kind: String,
    },
    Show(String),
    Delete(String),
    Create(ScheduleCreate),
    Revise(String, ScheduleRevision),
    Control(String, u64, ScheduleControl),
}

pub(crate) fn parse(input: &[String]) -> Result<(String, Command)> {
    let Some((verb, input)) = input.split_first() else {
        return Err(Error::Help);
    };
    let values: &[&str] = match verb.as_str() {
        "target" | "show" | "delete" => &["remote"],
        "list" => &["remote", "after", "session", "kind"],
        "create" => &[
            "remote",
            "id",
            "session",
            "incarnation",
            "first-due",
            "every",
            "expires",
            "instruction",
        ],
        "revise" => &[
            "remote",
            "revision",
            "first-due",
            "every",
            "expires",
            "instruction",
        ],
        "pause" | "resume" | "cancel" => &["remote", "revision"],
        _ if crate::args::help_flag(verb) => return Err(Error::Help),
        _ => {
            return Err(Error::Usage(
                "schedules expects target, list, show, create, revise, pause, resume, cancel or delete"
                    .into(),
            ));
        }
    };
    let args = Args::plain(input, values, &[])?;
    let required = |name: &str| {
        let value = args.get(name);
        if value.trim().is_empty() {
            Err(Error::Usage(format!("schedules {verb} requires --{name}")))
        } else {
            Ok(value)
        }
    };
    let command = match (verb.as_str(), args.words.as_slice()) {
        ("target", []) => Command::Target(None),
        ("target", [session]) => Command::Target(Some(id(session)?)),
        ("list", []) => {
            let kind = args.get("kind");
            if !matches!(kind, "" | "timer" | "ticker") {
                return Err(Error::Usage("--kind takes timer or ticker".into()));
            }
            Command::List {
                after: optional_id(&args, "after")?,
                session: optional_id(&args, "session")?,
                kind: kind.into(),
            }
        }
        ("show", [schedule]) => Command::Show(id(schedule)?),
        ("delete", [schedule]) => Command::Delete(id(schedule)?),
        ("create", []) => {
            let terms = schedule_terms(verb, &args, required, 1)?;
            Command::Create(ScheduleCreate {
                id: optional_id(&args, "id")?.unwrap_or_else(ev_client::new_input_id),
                session: id(required("session")?)?,
                // observed just before the request when not given.
                incarnation: optional_id(&args, "incarnation")?.unwrap_or_default(),
                first_due: terms.first_due,
                interval: terms.interval,
                revision: terms.revision,
                instruction: terms.instruction,
                expires: terms.expires,
            })
        }
        ("revise", [schedule]) => Command::Revise(
            id(schedule)?,
            schedule_terms(verb, &args, required, revision(required("revision")?)?)?,
        ),
        ("pause" | "resume" | "cancel", [schedule]) => {
            let control = match verb.as_str() {
                "pause" => ScheduleControl::Pause,
                "resume" => ScheduleControl::Resume,
                _ => ScheduleControl::Cancel,
            };
            Command::Control(id(schedule)?, revision(required("revision")?)?, control)
        }
        _ => {
            return Err(Error::Usage(format!(
                "invalid arguments to schedules {verb}; see ev --help"
            )));
        }
    };
    Ok((args.get("remote").into(), command))
}

fn schedule_terms<'a>(
    verb: &str,
    args: &Args,
    required: impl Fn(&str) -> Result<&'a str>,
    revision: u64,
) -> Result<ScheduleRevision> {
    let first_due = timestamp("first-due", required("first-due")?)?;
    // a revision of a timer must not move its end unasked.
    let expires = if args.has("every") || args.has("expires") || verb == "revise" {
        timestamp("expires", required("expires")?)?
    } else {
        first_due
            .checked_add(ev_protocol::TIMER_WAIT)
            .ok_or_else(|| {
                Error::Usage("--first-due is too late for the default one-week wait".into())
            })?
    };
    if first_due >= expires {
        return Err(Error::Usage("--first-due must be before --expires".into()));
    }
    // without it, the schedule is a timer.
    let interval = if args.has("every") {
        required("every")?
            .parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| Error::Usage("--every requires positive integer seconds".into()))?
    } else {
        0
    };
    Ok(ScheduleRevision {
        first_due,
        expires,
        interval,
        revision,
        instruction: required("instruction")?.into(),
    })
}

fn revision(value: &str) -> Result<u64> {
    value
        .parse()
        .map_err(|_| Error::Usage("--revision needs the observed integer revision".into()))
}

fn optional_id(args: &Args, name: &str) -> Result<Option<String>> {
    args.has(name).then(|| id(args.get(name))).transpose()
}

fn id(value: &str) -> Result<String> {
    if !valid_session(value) {
        return Err(Error::Usage(
            "schedule, session and incarnation IDs need 32 lowercase hexadecimal characters".into(),
        ));
    }
    Ok(value.into())
}

fn timestamp(name: &str, value: &str) -> Result<i64> {
    value.parse::<i64>().ok().or_else(|| {
        chrono::DateTime::parse_from_rfc3339(value).ok()
            .filter(|date| date.timestamp_subsec_nanos() == 0)
            .map(|date| date.timestamp())
    }).filter(|seconds| *seconds > 0).ok_or_else(|| {
        Error::Usage(format!("--{name} requires a positive UTC epoch second or RFC 3339 timestamp at whole-second precision"))
    })
}

impl Command {
    pub(crate) fn run(self, client: &Client) -> Result<()> {
        let output = match self {
            Self::Target(Some(session)) => {
                serde_json::json!({"incarnation":incarnation(client, &session)?,"session":session})
            }
            Self::Target(None) => {
                let mut rows = client.list()?.into_iter().filter(|row| {
                    row.assistant.is_some() && row.status != ev_client::SESSION_CLOSED
                });
                let row = rows.next().filter(|_| rows.next().is_none()).ok_or_else(|| {
                    Error::Message("no single open standing-assistant chapter; open the assistant before scheduling".into())
                })?;
                serde_json::json!({"session":row.id,"incarnation":incarnation(client, &row.id)?})
            }
            Self::List {
                after,
                session,
                kind,
            } => {
                let mut page = client.schedule_page(after.as_deref(), session.as_deref())?;
                page.schedules
                    .retain(|row| kind.is_empty() || row.kind == kind);
                serde_json::to_value(page)?
            }
            Self::Show(id) => serde_json::to_value(client.schedule(&id)?)?,
            Self::Delete(id) => {
                client.delete_schedule(&id)?;
                serde_json::json!({"id":id})
            }
            Self::Create(mut request) => {
                if request.incarnation.is_empty() {
                    request.incarnation = incarnation(client, &request.session)?;
                }
                serde_json::to_value(client.create_schedule(&request)?)?
            }
            Self::Revise(id, edit) => serde_json::to_value(client.revise_schedule(&id, &edit)?)?,
            Self::Control(id, revision, control) => {
                serde_json::to_value(client.control_schedule(&id, revision, control)?)?
            }
        };
        let mut out = std::io::stdout().lock();
        serde_json::to_writer_pretty(&mut out, &output)?;
        writeln!(out)?;
        Ok(())
    }
}

/// The incarnation of an open session, which a schedule is granted to.
fn incarnation(client: &Client, session: &str) -> Result<String> {
    let observed = client.session(session)?;
    observed
        .incarnation
        .filter(|_| observed.status != ev_client::SESSION_CLOSED)
        .ok_or_else(|| Error::Message(format!("session {session} is not open")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_freezes_exact_times() {
        let id = "a".repeat(32);
        let words: Vec<String> = [
            "create",
            "--id",
            &id,
            "--session",
            &id,
            "--incarnation",
            &id,
            "--instruction",
            "check progress",
            "--every",
            "600",
            "--first-due",
            "2030-01-01T12:00:00-05:00",
            "--expires",
            "2030-01-01T18:00:00Z",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let (_, Command::Create(request)) = parse(&words).unwrap() else {
            panic!("create");
        };
        assert_eq!(request.interval, 600);
        assert_eq!(request.expires - request.first_due, 3600);
        assert_eq!(request.revision, 1);
        assert_eq!(request.instruction, "check progress");
    }

    #[test]
    fn a_timer_needs_only_a_session_an_instruction_and_a_time() {
        let id = "a".repeat(32);
        let mut words: Vec<String> = [
            "create",
            "--session",
            &id,
            "--instruction",
            "check progress",
            "--first-due",
            "2030-01-01T12:00:00-05:00",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let (_, Command::Create(request)) = parse(&words).unwrap() else {
            panic!("create");
        };
        assert_eq!(request.interval, 0);
        assert_eq!(request.expires - request.first_due, ev_protocol::TIMER_WAIT);
        assert!(valid_session(&request.id));
        // a ticker has no end of its own.
        words.extend(["--every".into(), "60".into()]);
        assert!(matches!(parse(&words), Err(Error::Usage(error)) if error.contains("--expires")));
    }

    #[test]
    fn a_timer_start_must_leave_room_for_the_default_wait() {
        let at = |start: i64| {
            let words = [
                "create",
                "--session",
                "1234567890abcdef1234567890abcdef",
                "--instruction",
                "check progress",
                "--first-due",
                &start.to_string(),
            ]
            .map(str::to_owned);
            parse(&words)
        };
        let (_, Command::Create(request)) = at(i64::MAX - ev_protocol::TIMER_WAIT).unwrap() else {
            panic!("create");
        };
        assert_eq!(request.expires, i64::MAX);
        assert!(matches!(at(i64::MAX), Err(Error::Usage(error)) if error.contains("--first-due")));
    }

    #[test]
    fn revise_uses_observed_revision() {
        let id = "a".repeat(32);
        let words: Vec<_> = [
            "revise",
            &id,
            "--revision",
            "7",
            "--first-due",
            "100",
            "--expires",
            "200",
            "--every",
            "15",
            "--instruction",
            "new instruction",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let (_, Command::Revise(observed, edit)) = parse(&words).unwrap() else {
            panic!("revise");
        };
        assert_eq!(observed, id);
        assert_eq!(
            (edit.revision, edit.first_due, edit.interval, edit.expires),
            (7, 100, 15, 200)
        );
        assert_eq!(edit.instruction, "new instruction");
    }

    #[test]
    fn delete_names_one_schedule() {
        let id = "a".repeat(32);
        let words = vec!["delete".into(), id.clone()];
        assert!(matches!(parse(&words), Ok((_, Command::Delete(named))) if named == id));
        assert!(parse(&["delete".into()]).is_err());
    }

    #[test]
    fn mutation_requires_observed_revision_and_exact_id() {
        let id = "a".repeat(32);
        let mut words = vec!["pause".into(), id.clone()];
        assert!(parse(&words).is_err());
        words.extend(["--revision".into(), "7".into()]);
        assert!(
            matches!(parse(&words), Ok((_, Command::Control(observed, 7, ScheduleControl::Pause))) if observed == id)
        );
        words[1].truncate(6);
        assert!(parse(&words).is_err());
    }
}
