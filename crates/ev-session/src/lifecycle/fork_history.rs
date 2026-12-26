//! Derive a fork's independent journal history without opening or writing a journal.
//!
//! The lifecycle caller owns staging, source revalidation and publication.

use std::collections::{BTreeSet, HashMap};

use crate::{AuthoritativeState, Result, SessionError, Value, json, text};

use super::validate_history;

/// Copy through the message at the inclusive, one-based source sequence.
/// Settle open activity without transferring its authority to the fork.
/// Return the original state at that boundary, not the rewritten branch state.
pub(super) fn fork_events(
    source: &[Value],
    target: &str,
    seq: u64,
) -> Result<(Vec<Value>, AuthoritativeState)> {
    let boundary =
        usize::try_from(seq).map_err(|_| SessionError::invalid("fork boundary too large"))?;
    if boundary == 0
        || boundary > source.len()
        || source[boundary - 1]["seq"].as_u64() != Some(seq)
        || text(&source[boundary - 1], "type") != "message"
    {
        return Err(SessionError::invalid(
            "pick a recorded message of this session to fork from",
        ));
    }
    let original = validate_history(&source[..boundary])?;
    let source_id = text(&original.session, "id").to_owned();
    let mut events = Vec::new();
    let mut removed = std::collections::HashSet::new();
    let mut references = HashMap::new();
    for raw in &source[..boundary] {
        let mut event = raw.clone();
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
        if kind == "approval" && !text(&event["approval"], "delegation").is_empty() {
            removed.insert(text(&event["approval"], "id").to_owned());
            continue;
        }
        if kind == "decision" && removed.contains(text(&event["decision"], "approval")) {
            continue;
        }
        if kind == "discard"
            && original
                .view
                .async_attempt(text(&event["discard"], "input"))
                .is_some()
        {
            continue;
        }
        if kind == "message" && event["message"]["async_answer"].is_object() {
            // Keep delivered history without the source's answer or queue authority.
            let message = event["message"].as_object_mut().expect("validated message");
            message.remove("input");
            message.remove("async_answer");
        }
        if kind == "session" {
            rewrite_fork_header(&mut event, &original, &source_id, target, seq)?;
        }
        references.insert(raw["seq"].as_u64().unwrap_or(0), events.len() as u64 + 1);
        if text(&event, "type") == "diagram.repair" {
            for field in ["message_seq", "replacement_seq"] {
                if let Some(old) = event["diagram_repair"][field].as_u64() {
                    event["diagram_repair"][field] =
                        json!(references.get(&old).copied().unwrap_or(0));
                }
            }
        }
        event["seq"] = json!(events.len() + 1);
        events.push(event);
    }
    finish_fork(&mut events, &source[boundary - 1]["time"])?;
    Ok((events, original))
}
/// Borrow the distinct attachment references carried by the retained events.
pub(super) fn branch_blob_references(events: &[Value]) -> BTreeSet<&str> {
    let mut references = BTreeSet::new();
    for event in events {
        for field in ["input", "message", "codemode_result"] {
            for attachment in event[field]["attachments"].as_array().into_iter().flatten() {
                references.insert(text(attachment, "ref"));
            }
        }
    }
    references
}

fn finish_fork(events: &mut Vec<Value>, time: &Value) -> Result<()> {
    let mut state = validate_history(events)?;
    for (call, parent) in state.open_nested_calls() {
        branch_event(
            events,
            &mut state,
            time,
            "codemode.result",
            "codemode_result",
            json!({"parent":parent,"call":call.id,"text":"Historical call interrupted at fork; its outcome is unknown. Source side effects are not owned by this session.","failed":true,"interrupted":true}),
        )?;
    }
    for call in state.open_calls() {
        branch_event(
            events,
            &mut state,
            time,
            "message",
            "message",
            json!({"role":"tool","tool_call_id":call.id,"text":"Historical call interrupted at fork; its outcome is unknown. Source side effects are not owned by this session.","failed":true}),
        )?;
    }
    if let Some(turn) = state.turn.clone() {
        branch_event(
            events,
            &mut state,
            time,
            "turn.end",
            "turn_end",
            json!({"id":turn,"status":"interrupted"}),
        )?;
    }
    for input in state.queue().to_vec() {
        branch_event(
            events,
            &mut state,
            time,
            "discard",
            "discard",
            json!({"input":input.id,"reason":"discarded at fork"}),
        )?;
    }
    Ok(())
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
    if original.session["workspace"].is_object() {
        object.insert("discovery".into(),json!({"owner":source_id,"root":original.session["workspace"]["path"],"repository":original.session["workspace"]["repository"]}));
    }
    // a fork shares the source's directory, as with any other fork; the
    // volume stays owned by the source. a workflow session recorded before
    // workflows were removed keeps its routine, which a fork must not run.
    for field in [
        "parent",
        "routine",
        "workspace",
        "volume",
        "pod",
        "assistant",
    ] {
        object.remove(field);
    }
    Ok(())
}
/// Apply a synthetic record before adding it to the branch under construction.
pub(super) fn branch_event(
    events: &mut Vec<Value>,
    state: &mut AuthoritativeState,
    time: &Value,
    kind: &str,
    key: &str,
    payload: Value,
) -> Result<()> {
    let mut event = json!({"seq":events.len()+1,"time":time,"type":kind});
    event[key] = payload;
    state.apply(&event)?;
    events.push(event);
    Ok(())
}
