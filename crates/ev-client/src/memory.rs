//! Memory: the facts a server keeps for sessions, a machine, and
//! projects, and the proposals of its consolidation.

use std::io::BufRead;
use std::ops::ControlFlow;

use ev_protocol::{Fact, Time, Version};
use serde::{Deserialize, Serialize};

use crate::{Client, Error, decode, ended, escape};

/// Facts as a server lists them: those of a level and scope, or those a
/// session sees, with the store's sequence number and load to watch
/// from, the machine's name, and a session's project.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct MemoryList {
    pub facts: Vec<Fact>,
    pub seq: u64,
    pub epoch: String,
    pub machine: String,
    pub project: String,
    /// Consolidation's last change of a fact, by the fact it changed.
    pub tidied: std::collections::HashMap<String, Tidy>,
    /// For each forgotten fact listed that consolidation merged into
    /// another, that fact.
    pub replaced: std::collections::HashMap<String, String>,
}

/// Consolidation's last change of a fact: why, and the facts it merged
/// into this one, which an undo brings back.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Tidy {
    pub reason: String,
    pub merged: Vec<String>,
}

/// A new fact a person adds.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct FactDraft {
    pub level: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub scope: String,
    pub text: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
}

/// A change of a fact; `None` keeps a field. `session` names the session
/// of a session fact, or the one a fact moves into.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct FactChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forgotten: Option<bool>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub level: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub scope: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revert: Option<Time>,
}

/// A change consolidation suggests: promoting a fact to `level`, or
/// forgetting it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Proposal {
    pub id: String,
    pub kind: String,
    pub fact: String,
    pub session: String,
    pub level: String,
    pub scope: String,
    pub text: String,
    pub reason: String,
    pub created: Option<Time>,
}

impl Client {
    /// The facts a session sees: its own, its project's, and the
    /// machine's, forgotten ones too. A server with memory off refuses.
    pub fn session_memory(&self, session: &str) -> Result<MemoryList, Error> {
        self.get_json(&format!("/v1/memory/facts?session={session}&all=1"))
    }

    /// The facts of the machine, or of a project by key. A server with
    /// memory off refuses.
    pub fn memory(&self, level: &str, scope: &str) -> Result<MemoryList, Error> {
        let scope = escape(scope);
        self.get_json(&format!("/v1/memory/facts?level={level}&scope={scope}"))
    }

    /// Adds a fact as a person.
    pub fn add_fact(&self, draft: &FactDraft) -> Result<Fact, Error> {
        self.send("/v1/memory/facts", draft)
    }

    /// Changes a fact as a person and answers it as it is now.
    /// A change with `revert` returns the fact to that version instead,
    /// keeping only `session` and `reason`.
    pub fn change_fact(&self, id: &str, change: &FactChange) -> Result<Fact, Error> {
        #[derive(Serialize)]
        struct Revert<'a> {
            to: Time,
            #[serde(skip_serializing_if = "str::is_empty")]
            session: &'a str,
            #[serde(skip_serializing_if = "str::is_empty")]
            reason: &'a str,
        }
        let path = format!("/v1/memory/facts/{id}");
        if let Some(to) = change.revert {
            let revert = Revert {
                to,
                session: &change.session,
                reason: &change.reason,
            };
            return self.send(&format!("{path}/revert"), &revert);
        }
        decode(&path, &self.exchange("PATCH", &path, change)?)
    }

    /// Every version of a fact, oldest first; `session` adds those in
    /// that session's log.
    pub fn fact_history(&self, id: &str, session: &str) -> Result<Vec<Version>, Error> {
        #[derive(Deserialize)]
        struct History {
            #[serde(default)]
            versions: Vec<Version>,
        }
        let history: History =
            self.get_json(&format!("/v1/memory/facts/{id}/history?session={session}"))?;
        Ok(history.versions)
    }

    /// The open proposals of consolidation.
    pub fn proposals(&self) -> Result<Vec<Proposal>, Error> {
        #[derive(Deserialize)]
        struct Proposals {
            #[serde(default)]
            proposals: Vec<Proposal>,
        }
        let list: Proposals = self.get_json("/v1/memory/proposals")?;
        Ok(list.proposals)
    }

    /// Accepts or rejects a proposal.
    pub fn decide_proposal(&self, id: &str, accept: bool) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Body {
            accept: bool,
        }
        self.exchange(
            "PUT",
            &format!("/v1/memory/proposals/{id}/decision"),
            &Body { accept },
        )
        .map(drop)
    }

    /// Calls `handle` with each machine or project version the store
    /// writes after `after`, until `handle` breaks or the connection
    /// ends. The `ready` frame that ends the replay and the `ping`
    /// keep-alives carry no version and arrive as one with `seq` 0.
    pub fn watch_memory(
        &self,
        after: u64,
        mut handle: impl FnMut(Version) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        let body = self.stream(&format!("/v1/memory/watch?after={after}"), None)?;
        for line in body.lines() {
            let line = line?;
            let Ok(version) = serde_json::from_str::<Version>(&line) else {
                continue;
            };
            if handle(version).is_break() {
                return Ok(());
            }
        }
        Err(ended("memory watch"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_send_only_what_they_change() {
        let change = FactChange {
            pinned: Some(true),
            session: "s".into(),
            ..FactChange::default()
        };
        assert_eq!(
            serde_json::to_string(&change).unwrap(),
            r#"{"pinned":true,"session":"s"}"#
        );
    }
}
