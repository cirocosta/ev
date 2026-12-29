//! Derive a fork's independent journal history without opening or writing a journal.
//!
//! The lifecycle caller owns staging, source revalidation and publication.

use std::collections::{BTreeSet, HashMap};

use bytes::Bytes;
use ev_protocol::session_labels::Label;
use serde::ser::{Serialize, SerializeMap as _, Serializer};

use crate::{AuthoritativeState, Result, SessionError, Value, json, text};

/// A fork's journal under construction: each record is encoded once, and
/// its state is folded from the lines that are written.
#[derive(Default)]
pub(super) struct Branch<'a> {
    pub(super) lines: Vec<Bytes>,
    state: AuthoritativeState,
    /// The distinct attachments that the records copied from the source name.
    pub(super) references: BTreeSet<&'a str>,
}

impl Branch<'_> {
    fn push(&mut self, event: &impl Serialize) -> Result<()> {
        let line = crate::journal::encode(event)?;
        let text = std::str::from_utf8(&line).expect("JSON is UTF-8");
        self.state.apply_text(text, &line)?;
        self.lines.push(line);
        Ok(())
    }

    /// Add a record that the source doesn't have.
    pub(super) fn record(
        &mut self,
        time: &Value,
        kind: &str,
        key: &str,
        payload: Value,
    ) -> Result<()> {
        let mut event = json!({"seq":self.lines.len()+1,"time":time,"type":kind});
        event[key] = payload;
        self.push(&event)
    }
}

/// A source record under its sequence in the fork, written without a copy.
struct Renumbered<'a>(&'a Value, usize);
impl Serialize for Renumbered<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let fields = self.0.as_object().expect("validated record");
        let mut map = serializer.serialize_map(Some(fields.len()))?;
        for (key, value) in fields {
            if key == "seq" {
                map.serialize_entry(key, &self.1)?;
            } else {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

/// Fold the source once. Return its latest state, and the state at `seq`
/// if the source reaches it.
pub(super) fn fold_source(
    source: &[Value],
    lines: &[Bytes],
    seq: u64,
) -> Result<(AuthoritativeState, Option<AuthoritativeState>)> {
    let mut state = AuthoritativeState::default();
    let mut original = None;
    for (event, line) in source.iter().zip(lines) {
        let prepared = state.prepare_text(event, line)?;
        state.apply_prepared(prepared)?;
        if state.last_seq == seq {
            original = Some(state.clone());
        }
    }
    Ok((state, original))
}

/// Copy through the message at the inclusive, one-based source sequence,
/// where the source's state was `original`. Settle open activity without
/// transferring its authority to the fork. Return the branch and the source
/// prefix used to build it, including any copied completion.
pub(super) fn fork_events<'a>(
    source: &'a [Value],
    original: Option<&AuthoritativeState>,
    target: &str,
    seq: u64,
    labels: Option<&[Label]>,
) -> Result<(Branch<'a>, usize)> {
    let boundary =
        usize::try_from(seq).map_err(|_| SessionError::invalid("fork boundary too large"))?;
    let Some(original) = original.filter(|_| {
        source[boundary - 1]["seq"].as_u64() == Some(seq)
            && text(&source[boundary - 1], "type") == "message"
    }) else {
        return Err(SessionError::invalid(
            "pick a recorded message of this session to fork from",
        ));
    };
    let source_id = text(&original.session, "id").to_owned();
    let mut branch = Branch::default();
    let mut removed = std::collections::HashSet::new();
    let mut references = HashMap::new();
    for raw in &source[..boundary] {
        let kind = text(raw, "type");
        if matches!(
            kind,
            "project.association"
                | ev_protocol::session_labels::EVENT
                | ev_protocol::TYPE_FORK_CREATED
                | ev_protocol::TYPE_FORK_ORIGIN
                | "bug.report"
                | "observation"
                | "companion.exchange"
                | "companion.boundary"
                | "planning"
                | "goal"
                | "voice"
                | "delegation.budget"
                | "delegation"
                | ev_protocol::TYPE_MAIL
                | ev_protocol::TYPE_MAIL_SENT
                | ev_protocol::async_question::EVENT
                | "workspace_base"
                | "workspace_ready"
                | "workspace_error"
                | ev_protocol::TYPE_WORKSPACE_SOURCES
                | ev_protocol::TYPE_WORKSPACE_RETRY
                | ev_protocol::TYPE_POD_RESTART
                | "close"
                | "delete"
        ) {
            continue;
        }
        if kind == "approval" && !text(&raw["approval"], "delegation").is_empty() {
            removed.insert(text(&raw["approval"], "id"));
            continue;
        }
        if kind == "decision" && removed.contains(text(&raw["decision"], "approval")) {
            continue;
        }
        if kind == "discard"
            && original
                .view
                .async_attempt(text(&raw["discard"], "input"))
                .is_some()
        {
            continue;
        }
        let position = branch.lines.len() + 1;
        references.insert(raw["seq"].as_u64().unwrap_or(0), position as u64);
        add_references(&mut branch.references, raw);
        let answers = kind == "message" && raw["message"]["async_answer"].is_object();
        if !answers && !matches!(kind, "session" | "diagram.repair") {
            branch.push(&Renumbered(raw, position))?;
            continue;
        }
        let mut event = raw.clone();
        if answers {
            // Keep delivered history without the source's answer or queue authority.
            let message = event["message"].as_object_mut().expect("validated message");
            message.remove("input");
            message.remove("async_answer");
        }
        if kind == "session" {
            rewrite_fork_header(&mut event, original, &source_id, target, seq)?;
            organize_fork(&mut event["session"], original, labels);
        }
        if kind == "diagram.repair" {
            for field in ["message_seq", "replacement_seq"] {
                if let Some(old) = event["diagram_repair"][field].as_u64() {
                    event["diagram_repair"][field] =
                        json!(references.get(&old).copied().unwrap_or(0));
                }
            }
        }
        event["seq"] = json!(position);
        branch.push(&event)?;
    }
    let consumed = finish_fork(&mut branch, source, boundary)?;
    Ok((branch, consumed))
}
/// Borrow the attachment references that a retained event carries.
fn add_references<'a>(references: &mut BTreeSet<&'a str>, event: &'a Value) {
    for field in ["input", "message", "codemode_result"] {
        for attachment in event[field]["attachments"].as_array().into_iter().flatten() {
            references.insert(text(attachment, "ref"));
        }
    }
}

// The last reply precedes its turn.end. Keep that result only if the
// source finished this very turn without another message or tool result.
// Never import intervening inputs, settings or other session state.
fn reply_completion(source: &[Value], boundary: usize, turn: &str) -> Option<usize> {
    let reply = &source[boundary - 1]["message"];
    if reply["role"] != "assistant"
        || reply["phase"] == "commentary"
        || reply["interrupted"] == true
    {
        return None;
    }
    for (index, event) in source.iter().enumerate().skip(boundary) {
        match text(event, "type") {
            "message" | "codemode.result" | "turn.start" => return None,
            "turn.end" => {
                let end = &event["turn_end"];
                return (end["id"] == turn && end["status"] == "done").then_some(index);
            }
            _ => {}
        }
    }
    None
}

fn finish_fork(branch: &mut Branch<'_>, source: &[Value], boundary: usize) -> Result<usize> {
    let copied = branch.lines.len();
    let mut consumed = boundary;
    let mut time = &source[boundary - 1]["time"];
    for (call, parent) in branch.state.open_nested_calls() {
        branch.record(
            time,
            "codemode.result",
            "codemode_result",
            json!({"parent":parent,"call":call.id,"text":"Historical call interrupted at fork; its outcome is unknown. Source side effects are not owned by this session.","failed":true,"interrupted":true}),
        )?;
    }
    for call in branch.state.open_calls() {
        branch.record(
            time,
            "message",
            "message",
            json!({"role":"tool","tool_call_id":call.id,"text":"Historical call interrupted at fork; its outcome is unknown. Source side effects are not owned by this session.","failed":true}),
        )?;
    }
    if let Some(turn) = branch.state.turn.clone() {
        let end = if branch.lines.len() == copied
            && let Some(index) = reply_completion(source, boundary, &turn)
        {
            consumed = index + 1;
            time = &source[index]["time"];
            source[index]["turn_end"].clone()
        } else {
            json!({"id":turn,"status":"interrupted"})
        };
        branch.record(time, "turn.end", "turn_end", end)?;
    }
    for input in branch.state.queue().to_vec() {
        branch.record(
            time,
            "discard",
            "discard",
            json!({"input":input.id,"reason":"discarded at fork"}),
        )?;
    }
    Ok(consumed)
}

/// Name the origin from the latest source state, not the selected message prefix.
pub(super) fn fork_origin(
    source_state: &AuthoritativeState,
    source: &str,
    seq: u64,
) -> ev_protocol::ForkOrigin {
    let origin_title = source_state
        .view
        .meta
        .title
        .as_ref()
        .map(|title| title.text.as_str())
        .or_else(|| {
            source_state
                .view
                .label
                .as_ref()
                .map(|label| label.title.as_str())
        })
        .filter(|title| !title.trim().is_empty())
        .unwrap_or(&source_state.view.title)
        .lines()
        .next()
        .unwrap_or_default()
        .trim();
    let origin_title = if origin_title.is_empty() {
        "Untitled session"
    } else {
        origin_title
    };
    let origin_title: String = origin_title.chars().take(200).collect();
    ev_protocol::ForkOrigin {
        session: source.into(),
        seq,
        fork_title: format!("Fork of {origin_title}")
            .chars()
            .take(200)
            .collect(),
        title: origin_title,
    }
}

fn rewrite_fork_header(
    event: &mut Value,
    original: &AuthoritativeState,
    source_id: &str,
    target: &str,
    seq: u64,
) -> Result<()> {
    let header = &mut event["session"];
    let object = header
        .as_object_mut()
        .ok_or_else(|| SessionError::invalid("fork source has no header"))?;
    object.insert("id".into(), json!(target));
    object.insert("incarnation".into(), json!(crate::new_id()));
    object.insert(
        "cache_key".into(),
        json!(if text(&original.session, "cache_key").is_empty() {
            source_id
        } else {
            text(&original.session, "cache_key")
        }),
    );
    object.insert("fork".into(), json!({"session":source_id,"seq":seq}));
    object.remove("fork_source_incarnation");
    object.remove("fork_labels_override");
    object.remove("labels_inherited");
    if let Some(labels) = original.view.explicit_labels() {
        object.insert("labels".into(), json!(labels));
    }
    if let Some(incarnation) = original.session["incarnation"]
        .as_str()
        .filter(|value| !value.is_empty())
    {
        object.insert("fork_source_incarnation".into(), json!(incarnation));
    }
    for field in ["instructions", "instruction_sources", "skills"] {
        if let Some(value) = original.session.get(field) {
            object.insert(field.into(), value.clone());
        }
    }
    // A fork shares its source's directory but does not own its volume.
    for field in ["parent", "routine", "volume", "assistant"] {
        object.remove(field);
    }
    Ok(())
}

/// Give a fork's header the labels asked for, or those of the source at
/// the selected message. a source without labels of its own keeps the
/// project it was recorded with, which its labels derive from.
fn organize_fork(header: &mut Value, original: &AuthoritativeState, labels: Option<&[Label]>) {
    if let Some(labels) = labels {
        header["labels"] = json!(labels);
        header["fork_labels_override"] = json!(labels);
    }
    if let Some(id) = original.view.effective_project_id() {
        header["project_id"] = json!(id);
    } else if let Some(header) = header.as_object_mut() {
        header.remove("project_id");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_renumbered_record_is_written_as_its_changed_copy_would_be() {
        let mut event = json!({
            "message":{"facts":null,"seq":7,"text":"a \"quote\"\n\u{1f600}","usage":{"cost":0.25}},
            "seq":7,
            "time":"2026-12-28T00:00:00Z",
            "type":"message",
        });
        let line = crate::journal::encode(&Renumbered(&event, 3)).unwrap();
        event["seq"] = json!(3);
        assert_eq!(line, crate::journal::encode(&event).unwrap());
    }
}
