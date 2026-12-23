use crate::{Client, Error};
use serde::{Deserialize, Serialize};

const SCHEDULES: &str = "/v1/schedules";

/// Exact creation request; keep the same fields when retrying a lost reply.
#[derive(Debug, Clone, Serialize)]
pub struct ScheduleCreate {
    pub id: String,
    pub session: String,
    pub incarnation: String,
    pub first_due: i64,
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
    /// `active`, `paused`, `cancelled`, `expired`, `exhausted` or `unreadable`.
    #[serde(default)]
    pub state: String,
    /// What each run tells the assistant.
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Present on detail responses. Each row separates admission from delivery and turn outcome.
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

#[derive(Debug, Clone, Copy)]
pub enum ScheduleControl {
    Pause,
    Resume,
    Cancel,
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

    pub fn schedule_page(&self, after: Option<&str>) -> Result<SchedulePage, Error> {
        match after {
            None => self.get_json(SCHEDULES),
            Some(id) => {
                check_id(id)?;
                self.get_json(&format!("{SCHEDULES}?after={id}"))
            }
        }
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
        let action = match control {
            ScheduleControl::Pause => "pause",
            ScheduleControl::Resume => "resume",
            ScheduleControl::Cancel => "cancel",
        };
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
