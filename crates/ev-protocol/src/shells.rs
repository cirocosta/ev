use std::{borrow::Cow, collections::HashMap};

use serde::Deserialize;

use crate::{ToolCall, ToolResult};

pub type ShellLocation = (usize, usize);

/// Incremental, derived shell observations; original transcript evidence is untouched.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Shells {
    processes: HashMap<ShellLocation, ShellProcess>,
    locations: HashMap<ShellLocation, ShellLocation>,
    ids: HashMap<String, ShellLocation>,
    revision: u64,
    last_changed_entry: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShellProcess {
    pub origin: ShellLocation,
    pub id: String,
    pub observations: Vec<ShellObservation>,
    pub revision: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ShellObservation {
    pub at: ShellLocation,
    pub seq: u64,
    pub output: Option<String>,
    pub running: Option<bool>,
    pub exit_code: Option<i64>,
    pub truncated: bool,
}

// identity validation skips output without allocating it, even for rejected observations.
#[derive(Deserialize)]
struct Identity<'a> {
    #[serde(borrow)]
    id: Cow<'a, str>,
}

// required literal output prevents incomplete JSON objects from looking like observations.
#[derive(Deserialize)]
struct Observation {
    output: String,
    running: Option<bool>,
    exit_code: Option<i64>,
    #[serde(default)]
    truncated: bool,
}

impl Shells {
    pub fn process(&self, at: ShellLocation) -> Option<&ShellProcess> {
        self.processes.get(self.locations.get(&at)?)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn last_changed_entry(&self) -> Option<usize> {
        self.last_changed_entry
    }

    fn changed(&mut self, origin: ShellLocation) {
        self.revision += 1;
        self.last_changed_entry = Some(origin.0);
        if let Some(process) = self.processes.get_mut(&origin) {
            process.revision = self.revision;
        }
    }

    pub(crate) fn register(&mut self, at: ShellLocation, call: &ToolCall) {
        if call.name == "shell" && matches!(argument(call, "action"), "poll" | "stop") {
            if let Some(origin) = self.ids.get(argument(call, "id")).copied() {
                self.locations.insert(at, origin);
                self.changed(origin);
            }
            return;
        }
        let command = call.arguments.get("command").and_then(|v| v.as_str());
        let run = call.name == "experiment"
            || (call.name == "shell" && matches!(argument(call, "action"), "" | "run"));
        if !run || command.is_none_or(str::is_empty) {
            return;
        }
        self.processes.insert(
            at,
            ShellProcess {
                origin: at,
                id: String::new(),
                observations: Vec::new(),
                revision: 0,
            },
        );
        self.locations.insert(at, at);
        self.changed(at);
    }

    pub(crate) fn result(
        &mut self,
        at: ShellLocation,
        seq: u64,
        call: &ToolCall,
        result: &ToolResult,
    ) {
        let origin = if self.processes.contains_key(&at) {
            at
        } else {
            if call.name != "shell" || !matches!(argument(call, "action"), "poll" | "stop") {
                return;
            }
            let Some(origin) = self.ids.get(argument(call, "id")).copied() else {
                return;
            };
            origin
        };
        let observation = decode(at, seq, result, |id| {
            (origin == at || argument(call, "id") == id)
                && self.ids.get(id).is_none_or(|existing| *existing == origin)
        });
        let Some((id, observation)) = observation else {
            // rejected observations leave the original tool result visible as an ordinary row.
            if origin == at {
                self.processes.remove(&at);
            }
            if self.locations.remove(&at).is_some() {
                self.changed(origin);
            }
            return;
        };
        let process = self.processes.get_mut(&origin).unwrap();
        if process.id != id {
            process.id = id.to_string();
        }
        process.observations.push(observation);
        if !self.ids.contains_key(id.as_ref()) {
            self.ids.insert(id.into_owned(), origin);
        }
        self.locations.insert(at, origin);
        self.changed(origin);
    }
}

fn argument<'a>(call: &'a ToolCall, key: &str) -> &'a str {
    call.arguments
        .get(key)
        .and_then(|v| v.as_str())
        .unwrap_or_default()
}

fn decode(
    at: ShellLocation,
    seq: u64,
    result: &ToolResult,
    accepts: impl FnOnce(&str) -> bool,
) -> Option<(Cow<'_, str>, ShellObservation)> {
    if result.skipped {
        return None;
    }
    let identity = serde_json::from_str::<Identity<'_>>(&result.text).ok();
    let facts = result.facts.as_ref().and_then(|f| f.shell.as_ref());
    if let (Some(f), Some(j)) = (facts, identity.as_ref())
        && f.id != j.id
    {
        return None;
    }
    let complete_identity = identity.is_some();
    let id = match facts {
        Some(f) => Cow::Borrowed(f.id.as_str()),
        None => identity?.id,
    };
    if id.is_empty() || !accepts(&id) {
        return None;
    }
    let json = complete_identity
        .then(|| serde_json::from_str::<Observation>(&result.text).ok())
        .flatten();
    if json.is_none() && facts.is_none() {
        return None;
    }
    // facts remain authoritative even when the persisted JSON was capped.
    // background defaults to false in old or partial facts; only an exit code
    // makes that false value evidence of completion.
    let running = facts
        .and_then(|f| {
            if f.background {
                Some(true)
            } else {
                f.exit_code.map(|_| false)
            }
        })
        .or_else(|| json.as_ref().and_then(|j| j.running));
    let exit_code = facts.map_or_else(|| json.as_ref().and_then(|j| j.exit_code), |f| f.exit_code);
    let truncated = facts.is_some_and(|f| f.truncated) || json.as_ref().is_none_or(|j| j.truncated);
    Some((
        id,
        ShellObservation {
            at,
            seq,
            running,
            exit_code,
            truncated,
            output: json.map(|j| j.output),
        },
    ))
}
