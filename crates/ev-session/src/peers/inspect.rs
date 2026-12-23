//! The management view is an observation, never an admission fence.
use super::PassiveProjection;
use crate::{Manager, Result, Value, json, text};
use ev_protocol::authority::AuthoritativeState;

const WAIT_LIMIT: usize = 8;
const CHILD_LIMIT: usize = 20;
const TEXT_LIMIT: usize = 1024;

impl Manager {
    pub(super) fn inspect_peer(&self, id: &str) -> Result<Value> {
        let mut result = self.passive_project(id, |view| match view {
            PassiveProjection::Folded(folded) => folded.inspection.clone(),
            PassiveProjection::Loaded(owner) => {
                let mut result = durable(&owner.state);
                result["live"] = json!({
                    "activity": clip(&owner.activity),
                    "controller_attached": !owner.controller.is_empty(),
                    "closing": owner.closing,
                    "stopping": owner.stopping,
                    "saving": owner.saving,
                    "storage_uncertain": owner.broken.is_some(),
                    "turn_worker_observed": owner.cancel.is_some(),
                });
                result
            }
        })?;
        let cards = &mut result["async_questions"];
        let lineage = cards
            .as_object_mut()
            .and_then(|cards| cards.remove("lineage"));
        if let (Some(owner), Some(lineage), Some(rows)) = (
            &self.config.owner_domain,
            lineage.as_ref().and_then(Value::as_str),
            cards["cards"].as_array_mut(),
        ) {
            for row in rows {
                row["target"] =
                    json!({"owner":owner,"session":id,"lineage":lineage,"question":row["id"]});
            }
        }
        Ok(result)
    }
}

fn clip(value: &str) -> String {
    ev_tools::cap_at(value, TEXT_LIMIT)
}

// A partial identity is not usable as a guard. Report it as unavailable.
fn identity(value: &str) -> Option<&str> {
    (!value.is_empty() && value.len() <= 255).then_some(value)
}

fn metadata(edit: &ev_protocol::Edited) -> Value {
    let preview = clip(&edit.text);
    json!({"truncated":preview != edit.text,"text":preview,"time":edit.time})
}

pub(super) fn durable(state: &AuthoritativeState) -> Value {
    let session = &state.view.session;
    let meta = &state.view.meta;
    let delegations = state.view.delegations();
    let children: Vec<_> = delegations
        .iter()
        .rev()
        .take(CHILD_LIMIT)
        .map(|child| {
            json!({"session":identity(&child.child), "machine":identity(&child.machine),
            "terminal_recorded":child.terminal()})
        })
        .collect();
    let async_count = state.view.outstanding_questions().count();
    let mut cards: Vec<_> = state
        .view
        .outstanding_questions()
        .take(WAIT_LIMIT)
        .collect();
    cards.sort_unstable_by_key(|card| card.seq);
    let cards: Vec<_> = cards.into_iter().map(|card| {
        json!({"id":card.post.id,"status":card.status,"posted_in_turn":identity(&card.post.turn),"posted_seq":card.seq})
    }).collect();
    let workspace = if state.session["pod"].is_object() {
        "pod"
    } else if state.session["volume"].is_object() {
        "volume"
    } else if state.session["workspace"].is_object() {
        "managed_checkout"
    } else {
        "directory"
    };
    let mut blockers = Vec::new();
    if state.closed {
        blockers.push("closed");
    }
    if session.assistant.is_some() {
        blockers.push("standing_assistant");
    }
    if state.turn.is_some() {
        blockers.push("recorded_turn_open");
    }
    if !state.queue().is_empty() {
        blockers.push("queued_input");
    }
    if state.approval.is_some() {
        blockers.push("pending_approval");
    }
    if state.question.is_some() || async_count > 0 {
        blockers.push("unresolved_question");
    }
    if !children.is_empty() {
        blockers.push("descendants_not_verified");
    }
    if state.workspace_pending() {
        blockers.push("workspace_not_ready");
    }
    if workspace == "pod" {
        blockers.push("pod_workspace_disposition_not_verified");
    }
    json!({
        "session":session.id,
        "incarnation":session.incarnation.as_deref().and_then(identity),
        "project":state.view.effective_project_id().and_then(identity),
        "parent":session.parent.as_ref().map(|p| json!({
            "session":identity(&p.session),"machine":identity(&p.machine),"call":identity(&p.call),
        })),
        "last_seq":state.last_seq,
        "updated":state.updated,
        "live":null,
        "closed":state.closed,
        "recorded_turn":state.turn.as_deref().and_then(identity),
        "last_turn_outcome":state.ended.as_ref().map(|ended| json!({
            "turn":identity(text(ended,"id")),"status":identity(text(ended,"status")),"time":state.ended_time,
        })),
        "last_final_answer_seq":(state.final_answer != 0).then_some(state.final_answer),
        "queue_count":state.queue().len(),
        "pending_approval":state.approval.is_some(),
        "blocking_question":state.question.as_ref().map(|q| json!({"id":identity(text(q,"id"))})),
        "async_questions":{"count":async_count,"lineage":state.view.async_lineage(),"cards":cards},
        "metadata":{
            "title":meta.title.as_ref().map(metadata),"summary":meta.description.as_ref().map(metadata),
            "title_revision":state.view.meta.title_revision,"summary_revision":state.view.meta.description_revision,
            "title_session_authored":meta.title_session_authored,
            "title_delegated":meta.title_delegated,
            "summary_delegated":meta.summary_delegated,
            "effective_title":clip(&state.view.title),
        },
        "children":{"recorded":children,"truncated":delegations.len()>CHILD_LIMIT,"verified":false},
        "workspace":{"kind":workspace,"pending":state.workspace_pending()},
        "archive":{"recorded":state.archive.is_some(),"observed_blockers":blockers,"eligibility":null},
    })
}
