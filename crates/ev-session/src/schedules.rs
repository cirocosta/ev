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
    /// Validate the schedule terms.
    fn check(&self, terms: &ScheduleTerms, now: i64) -> Result<()>;
    /// Store the schedule for `session` and start it.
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
                if self.answers_unattended_input() =>
            {
                Err(SessionError::new(
                    ErrorCode::Forbidden,
                    "a scheduled run or review notification cannot create or resume schedules; tell the user what you would schedule",
                ))
            }
            ScheduleRequest::Resume(id) => control(id, ScheduleControl::Resume, "active"),
            ScheduleRequest::Create(terms) => {
                schedules.check(&terms, now)?;
                if cancel.load(std::sync::atomic::Ordering::Acquire) {
                    return Err(SessionError::new(
                        ErrorCode::Cancelled,
                        "schedule creation interrupted",
                    ));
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

    /// Whether the last input came from a schedule or watch. Context that
    /// ev adds has the user's role too, but is no input.
    fn answers_unattended_input(&self) -> bool {
        lock(&self.inner)
            .state
            .message_records
            .iter()
            .rev()
            .map(ev_protocol::authority::MessageRecord::value)
            .find(|message| text(message, "role") == "user" && !text(message, "input").is_empty())
            .is_some_and(|message| {
                matches!(
                    text(&message, "from"),
                    ev_protocol::INPUT_FROM_SCHEDULE | ev_protocol::INPUT_FROM_GITHUB_REVIEW
                )
            })
    }
}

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
