//! The user's routines: prompts that run on a schedule, as sessions, on
//! the machine that keeps them.

use ev_protocol::Time;
use serde::{Deserialize, Serialize};

use crate::{Client, Error, optional};

/// When a routine runs: a five-field cron expression in the server's
/// time zone, or an interval such as `6h`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Schedule {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cron: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub every: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<Time>,
}

/// One workflow trigger. Empty kind retains scheduled workflow compatibility.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Trigger {
    pub kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repository: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub jql: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<String>,
    pub learning_only: bool,
}

impl Trigger {
    pub fn is_schedule(&self) -> bool {
        self.kind.is_empty() || self.kind == "schedule"
    }
}

/// A routine as the server keeps it, with what a client shows of it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Routine {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub schedule: Schedule,
    pub trigger: Trigger,
    pub cwd: String,
    pub repo: String,
    pub model: String,
    pub effort: String,
    pub enabled: bool,
    /// The schedule in words, such as `every weekday at 9:00`.
    pub describe: String,
    pub next: Option<Time>,
    pub last: Option<LastRun>,
    pub error: String,
}

/// How a routine last ran.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LastRun {
    pub time: Time,
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub error: String,
}

/// A routine to save: the server fills the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RoutineSpec {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub schedule: Schedule,
    pub trigger: Trigger,
    pub cwd: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub effort: String,
    pub enabled: bool,
}

/// How a schedule reads and when it runs next, or why it is invalid.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Preview {
    pub describe: String,
    pub next: Vec<Time>,
    pub error: String,
}

/// The routine a session ran for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct RoutineRun {
    pub id: String,
    pub name: String,
    pub source: Option<WorkflowSource>,
}

/// Source data is provenance, not instructions or a promise of published work.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct WorkflowSource {
    pub kind: String,
    pub id: String,
    pub version: String,
    pub title: String,
    pub url: String,
    pub summary: String,
    pub labels: Vec<String>,
    pub time: Option<Time>,
    pub record: String,
}

impl Client {
    /// The routines of the server; `None` from a server without them.
    pub fn routines(&self) -> Result<Option<Vec<Routine>>, Error> {
        #[derive(Deserialize)]
        struct List {
            #[serde(default)]
            routines: Vec<Routine>,
        }
        let list: Option<List> = optional(self.get_json("/v1/routines"))?;
        Ok(list.map(|l| l.routines))
    }

    /// Adds or replaces a routine and returns it as the server keeps it.
    pub fn put_routine(&self, spec: &RoutineSpec) -> Result<Routine, Error> {
        self.send("/v1/routines", spec)
    }

    /// Removes a routine; its sessions stay.
    pub fn delete_routine(&self, id: &str) -> Result<(), Error> {
        self.post("/v1/routines/delete", &Id { id })
    }

    /// Runs a routine now, whatever its schedule.
    pub fn run_routine(&self, id: &str) -> Result<(), Error> {
        self.post("/v1/routines/run", &Id { id })
    }

    /// How a schedule reads and its next runs.
    pub fn preview(&self, schedule: &Schedule) -> Result<Preview, Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            schedule: &'a Schedule,
        }
        self.send("/v1/routines/preview", &Body { schedule })
    }
}

#[derive(Serialize)]
struct Id<'a> {
    id: &'a str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_triggers_round_trip() {
        for value in [
            serde_json::json!({"kind": "schedule"}),
            serde_json::json!({"kind": "archive", "labels": ["rust", "reviewed"], "learning_only": true}),
            serde_json::json!({"kind": "github", "repository": "cirocosta/ev"}),
            serde_json::json!({"kind": "jira", "jql": "project = TEAM"}),
        ] {
            let trigger: Trigger = serde_json::from_value(value).unwrap();
            let encoded = serde_json::to_value(&trigger).unwrap();
            assert_eq!(serde_json::from_value::<Trigger>(encoded).unwrap(), trigger);
        }
    }

    #[test]
    fn one_shot_and_run_source_deserialize_without_losing_provenance() {
        let schedule: Schedule = serde_json::from_value(serde_json::json!({
            "at": "2027-01-30T09:00:00+01:00"
        }))
        .unwrap();
        assert!(schedule.at.is_some());
        assert_eq!(
            serde_json::from_value::<Schedule>(serde_json::to_value(&schedule).unwrap()).unwrap(),
            schedule
        );
        let run: RoutineRun = serde_json::from_value(serde_json::json!({
            "id": "workflow", "name": "Review",
            "source": {"kind": "github", "id": "owner/repo#1", "version": "sha", "title": "A PR", "url": "https://github.com/owner/repo/pull/1", "summary": "Changes", "labels": ["review"], "time": "2027-01-01T00:00:00Z", "record": "record-id"}
        })).unwrap();
        let source = run.source.unwrap();
        assert_eq!(source.id, "owner/repo#1");
        assert_eq!(source.version, "sha");
        assert_eq!(source.record, "record-id");
        assert_eq!(source.labels, ["review"]);
        assert!(source.time.is_some());
        let legacy: RoutineRun =
            serde_json::from_str(r#"{"id":"workflow","name":"Review"}"#).unwrap();
        assert!(legacy.source.is_none());
    }
}
