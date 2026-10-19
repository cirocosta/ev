//! The user's routines: prompts that run on a schedule, as sessions, on
//! the machine that keeps them.

use ev_protocol::Time;
use serde::{Deserialize, Serialize};

use crate::{Client, Error, encode, is_404};

/// When a routine runs: a five-field cron expression in the server's
/// time zone, or an interval such as `6h`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Schedule {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cron: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub every: String,
}

/// A routine as the server keeps it, with what a client shows of it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Routine {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub schedule: Schedule,
    pub cwd: String,
    pub repo: String,
    pub model: String,
    pub effort: String,
    pub enabled: bool,
    /// The schedule in words, such as `every weekday at 9:00`.
    pub describe: String,
    pub next: Option<Time>,
    pub last: Option<LastRun>,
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
}

impl Client {
    /// The routines of the server; `None` from a server without them.
    pub fn routines(&self) -> Result<Option<Vec<Routine>>, Error> {
        #[derive(Deserialize)]
        struct List {
            #[serde(default)]
            routines: Vec<Routine>,
        }
        match self.get_json::<List>("/v1/routines") {
            Ok(list) => Ok(Some(list.routines)),
            Err(err) if is_404(&err) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Adds or replaces a routine and returns it as the server keeps it.
    pub fn put_routine(&self, spec: &RoutineSpec) -> Result<Routine, Error> {
        let answer = self.send("/v1/routines", &encode(spec)?)?;
        serde_json::from_slice(&answer).map_err(|err| Error::Decode(err.to_string()))
    }

    /// Removes a routine; its sessions stay.
    pub fn delete_routine(&self, id: &str) -> Result<(), Error> {
        self.post("/v1/routines/delete", &encode(&Id { id })?)
    }

    /// Runs a routine now, whatever its schedule.
    pub fn run_routine(&self, id: &str) -> Result<(), Error> {
        self.post("/v1/routines/run", &encode(&Id { id })?)
    }

    /// How a schedule reads and its next runs.
    pub fn preview(&self, schedule: &Schedule) -> Result<Preview, Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            schedule: &'a Schedule,
        }
        let answer = self.send("/v1/routines/preview", &encode(&Body { schedule })?)?;
        serde_json::from_slice(&answer).map_err(|err| Error::Decode(err.to_string()))
    }
}

#[derive(Serialize)]
struct Id<'a> {
    id: &'a str,
}
