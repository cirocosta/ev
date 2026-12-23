//! Owner-authorized interval controls. These commands do not claim a session.
use std::io::Write as _;

use ev_client::{Client, ScheduleControl, ScheduleCreate, ScheduleRevision};
use ev_protocol::peer::valid_session;

use crate::{Error, Result, args::Args};

pub(crate) enum Command {
    Target,
    List(Option<String>),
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
    let (values, flags): (&[&str], &[&str]) = match verb.as_str() {
        "target" | "show" | "delete" => (&["remote"], &[]),
        "list" => (&["remote", "after"], &[]),
        "create" => (
            &[
                "remote",
                "id",
                "session",
                "incarnation",
                "first-due",
                "every",
                "expires",
                "instruction",
            ],
            &["approve"],
        ),
        "revise" => (
            &[
                "remote",
                "revision",
                "first-due",
                "every",
                "expires",
                "instruction",
            ],
            &["approve"],
        ),
        "pause" | "resume" | "cancel" => (&["remote", "revision"], &[]),
        _ if crate::args::help_flag(verb) => return Err(Error::Help),
        _ => {
            return Err(Error::Usage(
                "schedules expects target, list, show, create, revise, pause, resume, cancel or delete"
                    .into(),
            ));
        }
    };
    let args = Args::plain(input, values, flags)?;
    let required = |name: &str| {
        let value = args.get(name);
        if value.trim().is_empty() {
            Err(Error::Usage(format!("schedules {verb} requires --{name}")))
        } else {
            Ok(value)
        }
    };
    let command = match (verb.as_str(), args.words.as_slice()) {
        ("target", []) => Command::Target,
        ("list", []) => Command::List(
            args.has("after")
                .then(|| id(args.get("after")))
                .transpose()?,
        ),
        ("show", [schedule]) => Command::Show(id(schedule)?),
        ("delete", [schedule]) => Command::Delete(id(schedule)?),
        ("create", []) => {
            let terms = approved_terms(verb, &args, required, 1)?;
            Command::Create(ScheduleCreate {
                id: id(required("id")?)?,
                session: id(required("session")?)?,
                incarnation: id(required("incarnation")?)?,
                first_due: terms.first_due,
                interval: terms.interval,
                revision: terms.revision,
                instruction: terms.instruction,
                expires: terms.expires,
            })
        }
        ("revise", [schedule]) => Command::Revise(
            id(schedule)?,
            approved_terms(verb, &args, required, revision(required("revision")?)?)?,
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

fn approved_terms<'a>(
    verb: &str,
    args: &Args,
    required: impl Fn(&str) -> Result<&'a str>,
    revision: u64,
) -> Result<ScheduleRevision> {
    if !args.flag("approve") {
        return Err(Error::Usage(format!(
            "schedules {verb} requires --approve to grant unattended runs of this exact instruction until expiry"
        )));
    }
    let first_due = timestamp("first-due", required("first-due")?)?;
    let expires = timestamp("expires", required("expires")?)?;
    if first_due >= expires {
        return Err(Error::Usage("--first-due must be before --expires".into()));
    }
    let interval = required("every")?
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| Error::Usage("--every requires positive integer seconds".into()))?;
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
            Self::Target => {
                let mut rows = client.list()?.into_iter().filter(|row| {
                    row.assistant.is_some() && row.status != ev_client::SESSION_CLOSED
                });
                let row = rows.next().filter(|_| rows.next().is_none()).ok_or_else(|| {
                    Error::Message("no single open standing-assistant chapter; open the assistant before scheduling".into())
                })?;
                let observed = client.session(&row.id)?;
                let incarnation = observed
                    .incarnation
                    .filter(|_| {
                        observed.assistant.is_some() && observed.status != ev_client::SESSION_CLOSED
                    })
                    .ok_or_else(|| {
                        Error::Message("assistant chapter changed; observe the target again".into())
                    })?;
                serde_json::json!({"session":observed.id,"incarnation":incarnation})
            }
            Self::List(after) => serde_json::to_value(client.schedule_page(after.as_deref())?)?,
            Self::Show(id) => serde_json::to_value(client.schedule(&id)?)?,
            Self::Delete(id) => {
                client.delete_schedule(&id)?;
                serde_json::json!({"id":id})
            }
            Self::Create(request) => serde_json::to_value(client.create_schedule(&request)?)?,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_requires_explicit_consent_and_freezes_exact_times() {
        let id = "a".repeat(32);
        let mut words: Vec<String> = [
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
        assert!(matches!(parse(&words), Err(Error::Usage(error)) if error.contains("--approve")));
        words.push("--approve".into());
        let (_, Command::Create(request)) = parse(&words).unwrap() else {
            panic!("create");
        };
        assert_eq!(request.interval, 600);
        assert_eq!(request.expires - request.first_due, 3600);
        assert_eq!(request.revision, 1);
        assert_eq!(request.instruction, "check progress");
    }

    #[test]
    fn revise_requires_consent_and_observed_revision() {
        let id = "a".repeat(32);
        let mut words: Vec<_> = [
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
        assert!(matches!(parse(&words), Err(Error::Usage(error)) if error.contains("--approve")));
        words.push("--approve".into());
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
