use crate::{Client, Error, shared::Transport};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

const SCHEDULES: &str = "/v1/schedules";

/// Exact creation request; keep the same fields when retrying a lost reply.
#[derive(Debug, Clone, Serialize)]
pub struct ScheduleCreate {
    pub id: String,
    pub session: String,
    pub incarnation: String,
    pub first_due: i64,
    /// Seconds between runs; zero for a timer, which runs once.
    pub interval: i64,
    pub revision: u64,
    pub instruction: String,
    pub expires: i64,
}

/// Guarded edit of an existing schedule's future instruction and timing.
#[derive(Debug, Clone, Serialize)]
pub struct ScheduleRevision {
    pub revision: u64,
    pub first_due: i64,
    pub interval: i64,
    pub expires: i64,
    pub instruction: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ScheduleReceipt {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ScheduleOccurrence {
    pub due: i64,
    pub expires: Option<i64>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ScheduleCursor {
    pub interval: i64,
    pub next_due: Option<i64>,
    pub pending: Option<ScheduleOccurrence>,
    pub revision: u64,
    pub paused: bool,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ScheduleBudget {
    pub limit: u32,
    pub admitted: u32,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ScheduleStatus {
    pub id: String,
    /// `timer` or `ticker`; empty from a server that has only tickers.
    #[serde(default)]
    pub kind: String,
    /// `active`, `paused`, `cancelled`, `expired`, `exhausted`, `done` or
    /// `unreadable`.
    #[serde(default)]
    pub state: String,
    /// What each run asks the session to do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    /// The session the next run goes to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires: Option<i64>,
    /// Absent, with the fields below, from a record that cannot be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<ScheduleCursor>,
    #[serde(default)]
    pub bound: bool,
    #[serde(default)]
    pub budget: Option<ScheduleBudget>,
    #[serde(default)]
    pub next_run: Option<i64>,
    /// Why the last attempt did not run, if none has run since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub put_off: Option<SchedulePutOff>,
    /// Why it cannot be read, or why the server ended it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Present on detail responses and lists of one session. Each row separates admission from delivery and turn outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<Vec<serde_json::Value>>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct SchedulePutOff {
    pub at: i64,
    pub reason: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct SchedulePage {
    pub schedules: Vec<ScheduleStatus>,
    pub next_after: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleControl {
    Pause,
    Resume,
    Cancel,
}

impl ScheduleControl {
    fn verb(self) -> &'static str {
        match self {
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Cancel => "cancel",
        }
    }
}

fn check_id(id: &str) -> Result<(), Error> {
    if ev_protocol::peer::valid_session(id) {
        Ok(())
    } else {
        Err(Error::Invalid(
            "schedule IDs need 32 lowercase hexadecimal characters".into(),
        ))
    }
}

impl Transport {
    /// One session's schedules, with recent runs. Servers that support the
    /// session filter return all matches in one response. Older servers
    /// ignore the filter; their rows lack a kind and are left out.
    pub async fn session_schedules(&self, session: &str) -> Result<Vec<ScheduleStatus>, Error> {
        check_id(session)?;
        let page: SchedulePage = self
            .get_json(&format!("{SCHEDULES}?session={session}"))
            .await?;
        let mut rows = page.schedules;
        rows.retain(|row| !row.kind.is_empty());
        Ok(rows)
    }

    pub async fn control_schedule(
        &self,
        id: &str,
        revision: u64,
        control: ScheduleControl,
    ) -> Result<(), Error> {
        check_id(id)?;
        let path = format!("{SCHEDULES}/{id}/{}", control.verb());
        let _: ScheduleReceipt = self
            .send_json(
                reqwest::Method::POST,
                &path,
                &serde_json::json!({"revision":revision}),
            )
            .await?;
        Ok(())
    }
}

impl Client {
    pub fn create_schedule(&self, request: &ScheduleCreate) -> Result<ScheduleReceipt, Error> {
        check_id(&request.id)?;
        let receipt = self.send(SCHEDULES, request)?;
        checked_receipt(&request.id, receipt)
    }

    pub fn revise_schedule(
        &self,
        id: &str,
        edit: &ScheduleRevision,
    ) -> Result<ScheduleReceipt, Error> {
        check_id(id)?;
        let receipt = self.send(&format!("{SCHEDULES}/{id}/revise"), edit)?;
        let receipt = checked_receipt(id, receipt)?;
        if receipt.revision.is_none() || receipt.revision != edit.revision.checked_add(1) {
            return Err(Error::Decode(
                "schedule edit receipt has an unexpected revision".into(),
            ));
        }
        Ok(receipt)
    }

    /// One page after `after`, of one session's schedules if it is named.
    pub fn schedule_page(
        &self,
        after: Option<&str>,
        session: Option<&str>,
    ) -> Result<SchedulePage, Error> {
        let mut query = String::new();
        for (key, id) in [("after", after), ("session", session)] {
            if let Some(id) = id {
                check_id(id)?;
                let mark = if query.is_empty() { '?' } else { '&' };
                let _ = write!(query, "{mark}{key}={id}");
            }
        }
        self.get_json(&format!("{SCHEDULES}{query}"))
    }

    pub fn schedule(&self, id: &str) -> Result<ScheduleStatus, Error> {
        check_id(id)?;
        let result: ScheduleStatus = self.get_json(&format!("{SCHEDULES}/{id}"))?;
        if result.id != id {
            return Err(Error::Decode(
                "schedule response refers to a different schedule".into(),
            ));
        }
        Ok(result)
    }

    /// Remove a schedule that was cancelled or has finished.
    pub fn delete_schedule(&self, id: &str) -> Result<(), Error> {
        check_id(id)?;
        self.delete(&format!("{SCHEDULES}/{id}"))
    }

    pub fn control_schedule(
        &self,
        id: &str,
        revision: u64,
        control: ScheduleControl,
    ) -> Result<ScheduleReceipt, Error> {
        check_id(id)?;
        let action = control.verb();
        let receipt = self.send(
            &format!("{SCHEDULES}/{id}/{action}"),
            &serde_json::json!({"revision":revision}),
        )?;
        checked_receipt(id, receipt)
    }
}

fn checked_receipt(id: &str, receipt: ScheduleReceipt) -> Result<ScheduleReceipt, Error> {
    if receipt.id != id {
        return Err(Error::Decode(
            "schedule receipt refers to a different schedule".into(),
        ));
    }
    Ok(receipt)
}
