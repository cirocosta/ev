//! Memory: the facts a server keeps for sessions, a machine, and
//! projects, and the proposals of its consolidation.

use std::io::{BufRead, Read};
use std::ops::ControlFlow;

use ev_protocol::{Fact, Time, Version};
use serde::{Deserialize, Serialize};

use crate::raw_follow::{network_error, timeout_error};
use crate::{
    Client, Error, HEAD_TIMEOUT, MAX_STREAM_LINE, SILENCE, Transport, decode, ended, escape,
    refusal, split_lines,
};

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
    /// An unreadable complete line ends the watch with a decode error,
    /// before any later version or control can be delivered. A line
    /// over 16 MiB fails the watch; an unfinished line at EOF is dropped.
    pub fn watch_memory(
        &self,
        after: u64,
        mut handle: impl FnMut(Version) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        let mut body = self
            .stream(&format!("/v1/memory/watch?after={after}"), None)?
            .body;
        let mut line = Vec::new();
        loop {
            line.clear();
            (&mut body)
                .take((MAX_STREAM_LINE + 1) as u64)
                .read_until(b'\n', &mut line)?;
            let Some(content) = line.strip_suffix(b"\n") else {
                if line.len() > MAX_STREAM_LINE {
                    return Err(Error::Decode("memory line too large".into()));
                }
                return Err(ended("memory watch"));
            };
            if let Some(version) = memory_watch_frame(content)?
                && handle(version).is_break()
            {
                return Ok(());
            }
        }
    }
}

/// Only the watch requires an explicit sequence; other uses of `Version`
/// still accept the protocol's defaults. Zero is reserved for controls.
fn memory_watch_frame(line: &[u8]) -> Result<Option<Version>, Error> {
    #[derive(Deserialize)]
    struct Head {
        #[serde(rename = "type")]
        kind: Option<serde::de::IgnoredAny>,
        seq: Option<u64>,
    }

    #[derive(Deserialize)]
    #[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
    enum Control {
        Ready {},
        Ping {
            #[serde(rename = "time")]
            _time: Option<Time>,
        },
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct LegacyControl {
        seq: u64,
    }

    if line.strip_suffix(b"\n").unwrap_or(line) == b"\"memory_replay_failed\"" {
        return Err(Error::Decode("memory replay failed on the server".into()));
    }
    let unreadable = || Error::Decode("unreadable memory watch record".into());
    match line
        .iter()
        .find(|&&b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
    {
        None => return Ok(None),
        Some(b'{') => {}
        Some(_) => return Err(unreadable()),
    }
    let head: Head = serde_json::from_slice(line).map_err(|_| unreadable())?;
    if head.kind.is_some() {
        serde_json::from_slice::<Control>(line).map_err(|_| unreadable())?;
    } else if head.seq == Some(0) {
        let control: LegacyControl = serde_json::from_slice(line).map_err(|_| unreadable())?;
        debug_assert_eq!(control.seq, 0);
    } else if head.seq.is_some() {
        let version: Version = serde_json::from_slice(line).map_err(|_| unreadable())?;
        if version.fact.id.is_empty() {
            return Err(unreadable());
        }
        return Ok(Some(version));
    } else {
        return Err(unreadable());
    }
    Ok(Some(Version::default()))
}

impl Transport {
    /// Calls `handle` with each machine or project version the store
    /// writes after `after`, until `handle` breaks or the connection
    /// ends, as [`Client::watch_memory`] does: the same route, and a
    /// version with `seq` 0 for the `ready` frame that ends the replay
    /// and for the keep-alives. Unreadable records end the watch as in
    /// the blocking client. The head must come within the usual
    /// timeout and a line within the stream's silence limit (45 s); a
    /// line over 16 MiB fails the watch.
    pub async fn watch_memory(
        &self,
        after: u64,
        mut handle: impl FnMut(Version) -> ControlFlow<()> + Send,
    ) -> Result<(), Error> {
        let path = format!("/v1/memory/watch?after={after}");
        let request = self.request(reqwest::Method::GET, &path);
        let mut response = tokio::time::timeout(HEAD_TIMEOUT, request.send())
            .await
            .map_err(|_| timeout_error())?
            .map_err(network_error)?;
        if response.status().as_u16() != 200 {
            let status = response.status().as_u16();
            let body = response.bytes().await.map_err(network_error)?;
            return Err(refusal(status, &body[..body.len().min(64 << 10)]));
        }
        let mut pending: Vec<u8> = Vec::new();
        loop {
            let chunk = tokio::time::timeout(SILENCE, response.chunk())
                .await
                .map_err(|_| timeout_error())?
                .map_err(network_error)?;
            let Some(chunk) = chunk else {
                return Err(ended("memory watch"));
            };
            let flow = split_lines(
                &mut pending,
                &chunk,
                "memory",
                |line| match memory_watch_frame(line) {
                    Ok(Some(version)) => handle(version).map_break(Ok),
                    Ok(None) => ControlFlow::Continue(()),
                    Err(error) => ControlFlow::Break(Err(error)),
                },
            )?;
            if let ControlFlow::Break(result) = flow {
                return result;
            }
        }
    }

    /// The facts a session sees, as [`Client::session_memory`] lists
    /// them.
    pub async fn session_memory(&self, session: &str) -> Result<MemoryList, Error> {
        self.get_json(&format!("/v1/memory/facts?session={session}&all=1"))
            .await
    }

    /// The facts of the machine, or of a project by key, as
    /// [`Client::memory`] lists them.
    pub async fn memory(&self, level: &str, scope: &str) -> Result<MemoryList, Error> {
        let scope = escape(scope);
        self.get_json(&format!("/v1/memory/facts?level={level}&scope={scope}"))
            .await
    }

    /// Adds a fact as a person, once, as [`Client::add_fact`] does.
    pub async fn add_fact(&self, draft: &FactDraft) -> Result<Fact, Error> {
        self.send_json(reqwest::Method::POST, "/v1/memory/facts", draft)
            .await
    }

    /// Changes a fact as a person and answers it as it is now, once, as
    /// [`Client::change_fact`] does: a change with `revert` returns the
    /// fact to that version instead, keeping only `session` and `reason`.
    pub async fn change_fact(&self, id: &str, change: &FactChange) -> Result<Fact, Error> {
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
            return self
                .send_json(reqwest::Method::POST, &format!("{path}/revert"), &revert)
                .await;
        }
        self.send_json(reqwest::Method::PATCH, &path, change).await
    }

    /// Every version of a fact, oldest first, as [`Client::fact_history`]
    /// lists them.
    pub async fn fact_history(&self, id: &str, session: &str) -> Result<Vec<Version>, Error> {
        #[derive(Deserialize)]
        struct History {
            #[serde(default)]
            versions: Vec<Version>,
        }
        let history: History = self
            .get_json(&format!("/v1/memory/facts/{id}/history?session={session}"))
            .await?;
        Ok(history.versions)
    }

    /// The open proposals of consolidation.
    pub async fn proposals(&self) -> Result<Vec<Proposal>, Error> {
        #[derive(Deserialize)]
        struct Proposals {
            #[serde(default)]
            proposals: Vec<Proposal>,
        }
        let list: Proposals = self.get_json("/v1/memory/proposals").await?;
        Ok(list.proposals)
    }

    /// Accepts or rejects a proposal, once, as
    /// [`Client::decide_proposal`] does.
    pub async fn decide_proposal(&self, id: &str, accept: bool) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Body {
            accept: bool,
        }
        self.send_unit(
            reqwest::Method::PUT,
            &format!("/v1/memory/proposals/{id}/decision"),
            &Body { accept },
        )
        .await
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

    #[tokio::test]
    async fn the_watch_decodes_whole_lines_however_the_reads_split_them() {
        use crate::scripted::{chunked, serve};
        let parts = [
            // several lines, including a blank, in one read
            "{\"id\":\"m1\",\"seq\":1}\n \t\r\n{\"id\":\"m2\",\"seq\":2}\n",
            // one version over three reads, the middle without a newline
            "{\"id\":\"m3\",",
            "\"seq\":3",
            "}\n{\"seq\":0}\n{\"id\":\"m4\",",
            // a partial line the stream ends on
            "\"seq\":4}",
        ];
        let (transport, _seen, server) = serve(vec![chunked(&parts)]).await;
        let mut got = Vec::new();
        let ended = transport
            .watch_memory(0, |v| {
                got.push((v.seq, v.fact.id));
                ControlFlow::Continue(())
            })
            .await
            .unwrap_err();
        // the partial m4 at the end is not delivered
        let want = [(1, "m1"), (2, "m2"), (3, "m3"), (0, "")];
        assert_eq!(got, want.map(|(seq, id)| (seq, id.to_string())));
        assert_eq!(ended.to_string(), "the memory watch ended");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_line_over_the_cap_fails_the_watch() {
        use crate::scripted::{chunked, serve};
        // 16 MiB and one byte with no newline, in 1 MiB chunks.
        let piece = "x".repeat(1 << 20);
        let mut parts = vec![piece.as_str(); 16];
        parts.push("x");
        let (transport, _seen, server) = serve(vec![chunked(&parts)]).await;
        let error = transport
            .watch_memory(0, |_| ControlFlow::Continue(()))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, Error::Decode(m) if m == "memory line too large"),
            "{error}"
        );
        // the client hangs up mid-body, which the server may see as an error.
        server.abort();
    }
}
