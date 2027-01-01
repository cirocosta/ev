//! The companion's reading of a session: the batch of records it is given,
//! the request it answers, and the label and milestones its answer becomes.
use crate::{
    Arc, AuthoritativeState, Inner, Result, Session, SessionError, Value, clip,
    journal::AppendClass, json, lock, new_id, text,
};
use chrono::Utc;
use ev_protocol::{Label, Time, model};
use ev_provider::Request;
use serde::{Deserialize, Serialize};

pub(super) const BATCH_BYTES: usize = 24_000;

pub(super) const CONTEXT_BYTES: usize = 64_000;

pub(super) const COMPANION_INSTRUCTIONS: &str = include_str!("../../prompts/companion.md");

/// The briefing of a label whose batch ends before a finished turn's
/// answer: the two facts the host holds, in place of the model's reading.
pub(super) const CATCHING_UP: &str =
    "A turn finished after the activity summarized here. The summary is catching up.";

#[derive(Clone, Serialize)]
pub(super) struct Source {
    pub(super) seq: u64,
    pub(super) time: Time,
    #[serde(rename = "type")]
    pub(super) kind: String,
    pub(super) content: String,
    /// The event's size when `content` shows only its start: the recorded
    /// event is complete, and only this view of it is shortened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) excerpt_of_bytes: Option<usize>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) exit_code: Option<i64>,
    pub(super) running: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) calls: String,
}

/// What the session's fold held when the batch was read, which can be
/// later than the batch's last source: the companion reads the oldest
/// unseen events. These steer the model; `publish_observation` is the guard.
#[derive(Clone, Serialize)]
pub(super) struct Lifecycle {
    /// `open`, `ended`, or `none` before the first turn.
    pub(super) turn: &'static str,
    /// The seq of the last final answer of an ended turn; zero before one.
    pub(super) final_answer_seq: u64,
    /// The id of the question that waits for the person.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) open_question: String,
    /// How far the batch's `through` is behind the newest source event.
    pub(super) behind: u64,
}

#[derive(Clone, Serialize)]
pub(super) struct Batch {
    pub(super) base: u64,
    pub(super) through: u64,
    pub(super) live: Lifecycle,
    pub(super) sources: Vec<Source>,
    pub(super) milestones: Vec<Value>,
}

/// The lifecycle facts of `owner`, with `behind` counted from the label's
/// cursor: where a batch starts.
pub(super) fn lifecycle(owner: &Inner) -> Lifecycle {
    let state = &owner.state;
    let base = state.view.label.as_ref().map_or(0, |l| l.through);
    Lifecycle {
        turn: if state.turn.is_some() {
            "open"
        } else if state.ended.is_some() {
            "ended"
        } else {
            "none"
        },
        final_answer_seq: state.final_answer,
        open_question: state
            .view
            .question
            .as_ref()
            .map_or_else(String::new, |q| q.id.clone()),
        behind: state.view.source_seq().saturating_sub(base),
    }
}

pub(super) fn observation_eligible(owner: &Inner) -> Result<()> {
    let s = &owner.state;
    if owner.stopping || s.closed {
        return Err(SessionError::closed());
    }
    if let Some(error) = &owner.broken {
        return Err(error.clone());
    }
    // only roots own observation companions.
    let header = &s.view.session;
    if header.companion.is_some() || header.parent.is_some() {
        return Err(SessionError::conflict(
            "AI title and summary refresh is supported only for root sessions",
        ));
    }
    Ok(())
}

/// Whether a listed session can have a label newer than the one it has.
pub(super) fn wants_label(info: &Value) -> bool {
    // only roots own observation companions.
    let root = !info["parent"].is_object();
    let open = !info["archive"].is_object() && text(info, "status") != "closed";
    let labelled = info["label"]["through"].as_u64().unwrap_or_default();
    root && open
        && info["source_seq"]
            .as_u64()
            .is_none_or(|source| source > labelled)
}

/// The assistant is not about one thing: a title drawn from its latest turns
/// would rename it every day.
pub(super) fn label_eligible(owner: &Inner) -> Result<()> {
    observation_eligible(owner)?;
    if owner.state.view.session.assistant.is_some() {
        return Err(SessionError::conflict("the assistant keeps its name"));
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn companion_batch(owner: &Inner) -> Result<Batch> {
    let label = owner.state.view.label.as_ref();
    let base = usize::try_from(label.map_or(0, |l| l.through)).unwrap_or(usize::MAX);
    companion_batch_from_records(label, lifecycle(owner), owner.journal.records(base))
}

pub(super) fn companion_batch_from_records(
    label: Option<&Label>,
    live: Lifecycle,
    records: impl Iterator<Item = Value>,
) -> Result<Batch> {
    let mut batch = Batch {
        base: label.map_or(0, |l| l.through),
        through: 0,
        // `behind` is at its widest while the sources are packed, so the
        // final value cannot push the batch over its size.
        live,
        sources: Vec::new(),
        milestones: acknowledgements(label),
    };
    for event in records {
        let event = &event;
        if event["seq"].as_u64().unwrap_or(0) <= batch.base
            || !source_kind(text(event, "type"))
            || human_shell_event(event)
        {
            continue;
        }
        let bytes = companion_source_text(event)?;
        let message = &event["message"];
        let calls = if message.is_object() {
            serde_json::to_string(&message["tool_calls"])?
        } else {
            String::new()
        };
        let source = Source {
            seq: event["seq"].as_u64().unwrap_or(0),
            time: serde_json::from_value(event["time"].clone())?,
            kind: text(event, "type").into(),
            content: if bytes.len() > 4096 {
                format!(
                    "{}\n[excerpt for the companion; the recorded event is complete]",
                    clip(&bytes, 4096)
                )
            } else {
                bytes.clone()
            },
            excerpt_of_bytes: (bytes.len() > 4096).then_some(bytes.len()),
            outcome: if text(message, "role") == "tool" {
                format!(
                    "recorded tool {}",
                    if message["skipped"].as_bool() == Some(true) {
                        "skipped"
                    } else if message["interrupted"].as_bool() == Some(true) {
                        "interrupted"
                    } else if message["failed"].as_bool() == Some(true) {
                        "failure"
                    } else {
                        "success"
                    }
                )
            } else {
                String::new()
            },
            exit_code: message["facts"]["shell"]["exit_code"].as_i64(),
            running: message["facts"]["shell"]["background"]
                .as_bool()
                .unwrap_or(false),
            calls: if calls.len() > 1024 {
                format!(
                    "{} [excerpt of the recorded tool calls]",
                    clip(&calls, 1024)
                )
            } else {
                calls
            },
        };
        batch.sources.push(source);
        let size = serde_json::to_vec(&batch)?.len();
        if size > BATCH_BYTES || batch.sources.len() > 32 {
            batch.sources.pop();
            break;
        }
        batch.through = event["seq"].as_u64().unwrap_or(0);
    }
    // the cursor moved from `base` to `through`; an empty batch left it.
    let read = batch.through.saturating_sub(batch.base);
    batch.live.behind = batch.live.behind.saturating_sub(read);
    Ok(batch)
}

pub(super) fn companion_source_text(event: &Value) -> Result<String> {
    let message = &event["message"];
    let replay = &message["replay"];
    let Some(items) = replay["items"].as_array().filter(|_| {
        text(event, "type") == "message"
            && text(message, "role") == "assistant"
            && matches!(
                replay["provider"].as_str(),
                Some("" | "codex" | "codex-output")
            )
    }) else {
        return Ok(serde_json::to_string(event)?);
    };
    let mut projected = Value::Array(
        items
            .iter()
            .map(|item| {
                if matches!(
                    text(item, "type"),
                    "reasoning" | "compaction" | "compaction_summary"
                ) && item["encrypted_content"].is_string()
                {
                    Value::Object(
                        item.as_object()
                            .expect("native replay item")
                            .iter()
                            .filter(|(key, _)| key.as_str() != "encrypted_content")
                            .map(|(key, value)| (key.clone(), value.clone()))
                            .collect(),
                    )
                } else {
                    item.clone()
                }
            })
            .collect(),
    );
    // rebuild only the source projection, without copying opaque native fields
    for (parent, field) in [(replay, "items"), (message, "replay"), (event, "message")] {
        let mut object: serde_json::Map<String, Value> = parent
            .as_object()
            .expect("native replay source")
            .iter()
            .filter(|(key, _)| key.as_str() != field)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        object.insert(field.into(), projected);
        projected = Value::Object(object);
    }
    Ok(serde_json::to_string(&projected)?)
}

pub(crate) fn human_shell_event(event: &Value) -> bool {
    match text(event, "type") {
        "input" => text(&event["input"], "from") == ev_protocol::INPUT_FROM_HUMAN_SHELL,
        "message" => event["message"]["human_shell"] == true,
        "turn.start" => event["turn_start"]["human_shell"] == true,
        "turn.end" => event["turn_end"]["human_shell"] == true,
        "discard" => matches!(
            text(&event["discard"], "reason"),
            ev_protocol::HUMAN_SHELL_CONSUMED | ev_protocol::HUMAN_SHELL_UNSTARTED
        ),
        "shell.lifecycle" => text(&event["shell_lifecycle"], "call_id").starts_with("human-shell-"),
        _ => false,
    }
}

pub(super) fn source_kind(kind: &str) -> bool {
    matches!(
        kind,
        "input"
            | "message"
            | "turn.start"
            | "turn.end"
            | "question"
            | "answer"
            | "approval"
            | "decision"
            | "discard"
    )
}

pub(super) fn acknowledgements(label: Option<&Label>) -> Vec<Value> {
    label.map_or_else(Vec::new, |l| {
        l.timeline
            .iter()
            .rev()
            .take(8)
            .rev()
            .map(|m| {
                let mut m = json!(m);
                m["title"] = json!(clip(text(&m, "title"), 80));
                m["detail"] = json!(clip(text(&m, "detail"), 80));
                m
            })
            .collect()
    })
}

pub(super) fn grounding(label: Option<&Label>) -> String {
    let Some(label) = label else {
        return "No accepted observation yet.".into();
    };
    let mut value = json!(label);
    for (field, limit) in [
        ("summary", 1024),
        ("briefing", 512),
        ("description", 256),
        ("next", 256),
    ] {
        value[field] = json!(clip(text(&value, field), limit));
    }
    let milestones = acknowledgements(Some(label));
    value["timeline"] = json!(&milestones[milestones.len().saturating_sub(4)..]);
    format!("Accepted sidebar state at durable context boundary:\n{value}")
}

pub(super) fn companion_request(state: &AuthoritativeState, input: &str) -> Request {
    let id = text(&state.session, "id").to_owned();
    let mut request = Request {
        session: id.clone(),
        cache_key: id,
        instructions: COMPANION_INSTRUCTIONS.into(),
        single_attempt: true,
        ..Request::default()
    };
    if !state.companion_grounding.is_empty() {
        request.messages.push(Arc::new(model::Message {
            role: "user".into(),
            text: state.companion_grounding.clone(),
            ..Default::default()
        }));
    }
    for x in &state.companion_exchanges[state.companion_context..] {
        request.messages.push(Arc::new(model::Message {
            role: "user".into(),
            text: text(x, "input").into(),
            ..Default::default()
        }));
        request.messages.push(Arc::new(
            serde_json::from_value(x["reply"].clone()).expect("validated companion reply"),
        ));
    }
    if !input.is_empty() {
        request.messages.push(Arc::new(model::Message {
            role: "user".into(),
            text: input.into(),
            ..Default::default()
        }));
    }
    request
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Proposal {
    pub(super) label: Label,
    #[serde(default)]
    pub(super) milestones: Vec<ProposedMilestone>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProposedMilestone {
    #[serde(default)]
    pub(super) id: String,
    pub(super) seq: u64,
    pub(super) title: String,
    pub(super) detail: String,
}

pub(super) fn proposal(root: &Session, batch: &Batch, text_value: &str) -> Result<Value> {
    let proposal: Proposal = serde_json::from_str(text_value)
        .map_err(|e| SessionError::invalid(format!("invalid companion JSON: {e}")))?;
    let exchange = new_id();
    let mut milestones = Vec::new();
    for (index, m) in proposal.milestones.into_iter().enumerate() {
        let source = batch
            .sources
            .iter()
            .find(|source| source.seq == m.seq)
            .ok_or_else(|| SessionError::invalid("milestone must cite a source in this batch"))?;
        milestones.push(json!({"id":if m.id.is_empty(){format!("{exchange}:{index}")}else{m.id},"seq":m.seq,"time":source.time,"title":m.title,"detail":m.detail}));
    }
    let owner = lock(&root.inner);
    let id = text(&owner.state.session, "id");
    let observation = json!({"companion":ev_protocol::companion_id(id),"exchange":exchange,"base":batch.base,"through":batch.through,"label":proposal.label,"milestones":milestones});
    let event = json!({"seq":owner.state.last_seq+1,"time":Utc::now().fixed_offset(),"type":"observation","observation":observation});
    owner.state.validate_event(&event)?;
    Ok(observation)
}

/// The observation of `exchange` as the root's journal records it: with the
/// call that produced it. The root keeps what its companion used there,
/// since the companion's journal, the call's other record, can be removed.
pub(super) fn publication(exchange: &Value) -> Value {
    let mut observation = exchange["observation"].clone();
    // an exchange written without a usage says nothing of its call.
    if exchange["usage"].is_object() {
        observation["call"] = json!({"model":text(exchange, "model"),"usage":exchange["usage"]});
    }
    observation
}

/// The label's state, with `waiting` decided by the session rather than by
/// the companion's reading of a batch that may lag it: a session waits only
/// on an open question. A question asked in prose alone does
/// not count; the ask tool records the ones that do. A batch `behind` a
/// finished turn's answer read that turn as running, so the session
/// decides its whole state.
pub(super) fn grounded_state(proposed: String, pending: bool, turn: bool, behind: bool) -> String {
    if pending {
        "waiting".into()
    } else if behind || proposed == "waiting" {
        if turn { "working" } else { "done" }.into()
    } else {
        proposed
    }
}

/// Publishes a proposed or saved observation; its state is grounded here,
/// under the lock the append takes, so a retry cannot replay a stale one.
/// A narrative written from a batch that ends before a finished turn's
/// answer calls finished work pending, and is not published: the label
/// says that it is catching up instead. The cursor still advances, so no
/// batch is read twice.
pub(super) fn publish_observation(root: &Session, mut observation: Value) -> Result<Value> {
    let mut owner = lock(&root.inner);
    observation_eligible(&owner)?;
    let behind = observation["through"].as_u64().unwrap_or_default() < owner.state.final_answer;
    let proposed = text(&observation["label"], "state").to_owned();
    observation["label"]["state"] = json!(grounded_state(
        proposed,
        owner.state.question.is_some(),
        owner.state.turn.is_some(),
        behind,
    ));
    if behind {
        observation["label"]["briefing"] = json!(CATCHING_UP);
        observation["label"]["next"] = json!("");
    }
    if owner
        .state
        .view
        .observation
        .as_ref()
        .is_some_and(|o| o.exchange == text(&observation, "exchange"))
    {
        return Ok(owner
            .state
            .view
            .label
            .as_ref()
            .map_or(Value::Null, |label| json!(label)));
    }
    root.append(
        &mut owner,
        "observation",
        "observation",
        observation,
        AppendClass::Normal,
    )?;
    Ok(owner
        .state
        .view
        .label
        .as_ref()
        .map_or(Value::Null, |label| json!(label)))
}
