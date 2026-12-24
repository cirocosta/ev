//! A session's own timers and tickers, as its model asks for them. The
//! server stores and runs them.
use crate::assistant::{is_assistant, is_standing, owner};
pub use crate::error::dirty_as_conflict as store_error;
use crate::{
    Arc, AtomicBool, ErrorCode, Manager, Result, Session, SessionError, Value, json, lock, text,
};
use ev_protocol::model::ToolCall;
pub use ev_tools::sessions::ScheduleTerms;
use ev_tools::sessions::{ScheduleRequest, describe_time, parse_schedule};
use sha2::{Digest as _, Sha256};

/// A change to a schedule that needs no new consent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleControl {
    Cancel,
    Pause,
    Resume,
}

/// Where the server keeps schedules and runs them. An `id` that belongs to
/// another session is not found.
pub trait Schedules: Send + Sync {
    /// Whether `create` would take these terms, before a person is asked.
    fn check(&self, terms: &ScheduleTerms, now: i64) -> Result<()>;
    /// Store what a person approved for `session` and start it.
    fn create(
        &self,
        manager: &Manager,
        session: &str,
        id: &str,
        terms: ScheduleTerms,
    ) -> Result<()>;
    /// The schedules of `session`, with their runs.
    fn list(&self, manager: &Manager, session: &str) -> Result<Vec<Value>>;
    fn control(
        &self,
        manager: &Manager,
        session: &str,
        id: &str,
        control: ScheduleControl,
    ) -> Result<()>;
}

impl Manager {
    /// Whether two sessions have their schedules in common: a session with
    /// itself, and the assistant's chapters with each other.
    pub fn shares_schedules(&self, one: &str, other: &str) -> bool {
        let identity = |id| self.listed(id).ok().and_then(|row| owner(&row));
        one == other || identity(one).is_some_and(|owner| Some(owner) == identity(other))
    }
}

pub(crate) fn check_manual_only(description: &Value) -> Result<()> {
    if (is_assistant(description) && !is_standing(description))
        || description.get("assistant_discovery_unknown").is_some()
    {
        return Err(SessionError::new(
            ErrorCode::Forbidden,
            "named assistants are manual-only and cannot run schedules",
        ));
    }
    Ok(())
}

impl Manager {
    pub fn check_schedule_target(&self, id: &str) -> Result<()> {
        check_manual_only(&*self.listed(id)?)
    }
}

impl Session {
    pub(crate) fn schedule_tool(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        check_manual_only(&lock(&self.inner).state.session)?;
        let schedules = self
            .config
            .schedules
            .as_ref()
            .ok_or_else(|| SessionError::unavailable("this server does not run schedules"))?;
        let now = chrono::Utc::now().timestamp();
        let request = parse_schedule(&call.arguments, now)
            .map_err(|error| SessionError::invalid(error.to_string()))?;
        let control = |id: String, control, state: &str| {
            schedules.control(&self.manager()?, &self.id(), &id, control)?;
            Ok(json!({"id":id,"state":state}))
        };
        match request {
            ScheduleRequest::List => {
                let mut rows = schedules.list(&self.manager()?, &self.id())?;
                rows.iter_mut().for_each(brief);
                Ok(json!({"now":describe_time(now),"schedules":rows}))
            }
            ScheduleRequest::Cancel(id) => control(id, ScheduleControl::Cancel, "cancelled"),
            ScheduleRequest::Pause(id) => control(id, ScheduleControl::Pause, "paused"),
            // a run nobody watches must not arrange the next ones.
            ScheduleRequest::Resume(_) | ScheduleRequest::Create(_)
                if self.answers_a_schedule() =>
            {
                Err(SessionError::new(
                    ErrorCode::Forbidden,
                    "a scheduled run cannot create or resume schedules; tell the user what you would schedule",
                ))
            }
            ScheduleRequest::Resume(id) => control(id, ScheduleControl::Resume, "active"),
            ScheduleRequest::Create(terms) => {
                schedules.check(&terms, now)?;
                match self.approve_with(call, &effect(&terms), true, cancel)? {
                    Ok(()) => {}
                    Err(reason @ crate::runtime::INTERRUPTED) => {
                        return Err(SessionError::new(ErrorCode::Cancelled, reason));
                    }
                    Err(reason) => return Err(SessionError::new(ErrorCode::Forbidden, reason)),
                }
                let id = format!(
                    "{:x}",
                    Sha256::digest(format!("session_schedule/{}/{}", self.id(), call.id))
                )[..32]
                    .to_owned();
                let created = json!({
                    "id":id,
                    "first_run":describe_time(terms.first_due),
                    "every_seconds":(terms.interval > 0).then_some(terms.interval),
                    "ends":describe_time(terms.expires),
                });
                schedules.create(&self.manager()?, &self.id(), &id, terms)?;
                Ok(created)
            }
        }
    }

    /// Whether the last input is a schedule's, not a person's. Context that
    /// ev adds has the user's role too, but is no input.
    fn answers_a_schedule(&self) -> bool {
        lock(&self.inner)
            .state
            .message_records
            .iter()
            .rev()
            .map(ev_protocol::authority::MessageRecord::value)
            .find(|message| text(message, "role") == "user" && !text(message, "input").is_empty())
            .is_some_and(|message| text(&message, "from") == ev_protocol::INPUT_FROM_SCHEDULE)
    }
}

/// What the person approves, in full.
fn effect(terms: &ScheduleTerms) -> String {
    let first = describe_time(terms.first_due);
    let end = describe_time(terms.expires);
    let when = if terms.interval == 0 {
        format!(
            "Run this once at {first} without you. If the session is busy then, it runs when the session is next idle, but not after {end}."
        )
    } else {
        format!(
            "Run this every {} from {first} until {end} without you, whenever the session is idle.",
            ev_protocol::schedule_period(terms.interval)
        )
    };
    format!("{when}\n\n{}", terms.instruction)
}

/// Keeps the latest runs, and names the times: a model that talks to a
/// person can do little with epoch seconds.
fn brief(row: &mut Value) {
    const RUNS: usize = 3;
    for key in ["next_run", "expires"] {
        if let Some(at) = row[key].as_i64() {
            row[key] = json!(describe_time(at));
        }
    }
    if let Some(runs) = row["history"].as_array_mut() {
        runs.drain(..runs.len().saturating_sub(RUNS));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_approval_shows_when_and_the_whole_instruction() {
        let mut terms = ScheduleTerms {
            instruction: "check the rollout\nand report".into(),
            first_due: 1_800_000_000,
            interval: 0,
            expires: 1_800_604_800,
        };
        let once = effect(&terms);
        assert!(once.contains("once at"), "{once}");
        assert!(once.contains(&describe_time(terms.expires)), "{once}");
        assert!(once.ends_with("check the rollout\nand report"), "{once}");
        terms.interval = 180;
        assert!(effect(&terms).contains("every 3 minutes from"));
    }
}
