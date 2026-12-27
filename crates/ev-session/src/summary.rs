//! Build live and durable session summary rows.

use crate::{AuthoritativeState, Inner, bugs, catalog, goals, unload};
use serde_json::{Value, json};
use std::fs;

pub(super) fn catalog_visible(state: &AuthoritativeState) -> bool {
    state.delete.is_none() && !state.session["companion"].is_object()
}

pub(super) fn durable_catalog_row(
    owner: &Inner,
    metadata: &fs::Metadata,
) -> Option<(catalog::FileKey, Option<Value>)> {
    // A failed sync can leave a complete record on disk that the owner
    // has not applied. Never pair that file key with its previous state.
    if owner.broken.is_some() || owner.journal.pending() {
        return None;
    }
    let row = catalog_visible(&owner.state).then(|| summarize_durable(&owner.state));
    Some((catalog::FileKey::of(metadata), row))
}

/// The summary from durable state alone, without a live owner's fields.
pub(super) fn summarize_durable(state: &AuthoritativeState) -> Value {
    summarize(state, "", 0, "")
}

/// Lists the presented plan, which waits for review only while no turn
/// runs.
fn list_proposal(state: &AuthoritativeState, object: &mut serde_json::Map<String, Value>) {
    if let Some(planning) = &state.view.planning
        && let Some(proposal) = &planning.proposal
        && planning.enabled
        && state.turn.is_none()
    {
        object.insert("proposal".into(), json!(proposal));
    }
}

/// Copies what the listing takes from the header as it is.
fn list_header(state: &AuthoritativeState, object: &mut serde_json::Map<String, Value>) {
    for field in [
        "general",
        "assistant",
        "fork",
        "volume",
        "parent",
        "incarnation",
    ] {
        if let Some(value) = state.session.get(field)
            && !value.is_null()
        {
            object.insert(field.into(), value.clone());
        }
    }
}

/// Lists the labels, and marks a migrated one for the listing to name.
fn list_labels(state: &AuthoritativeState, object: &mut serde_json::Map<String, Value>) {
    object.insert("labels".into(), json!(state.view.effective_labels()));
    object.insert("label_revision".into(), json!(state.view.label_revision()));
    if state.view.explicit_labels().is_none()
        && let Some(project) = state.view.effective_project_id()
    {
        object.insert("legacy_label_project".into(), json!(project));
    }
}

pub(super) fn summarize(
    state: &AuthoritativeState,
    controller: &str,
    watchers: usize,
    activity: &str,
) -> Value {
    let mut result = json!({"id":state.session["id"],"cwd":state.session["cwd"]});
    let object = result.as_object_mut().expect("session description");
    list_labels(state, object);
    list_header(state, object);
    let status = if state.closed {
        "closed"
    } else if state.workspace_pending() {
        // preparing, or failed to prepare: provisioning.error says which.
        "provisioning"
    } else if state.approval.is_some() {
        "approval"
    } else if state.question.is_some() {
        "question"
    } else if state.turn.is_some() {
        "running"
    } else {
        "idle"
    };
    object.insert("status".into(), json!(status));
    if let Some(repository) = state.session.get("repository") {
        object.insert("repo".into(), repository.clone());
    }
    object.insert("title".into(), json!(state.view.title));
    object.insert("meta".into(), state.meta());
    object.insert("updated".into(), json!(state.updated));
    object.insert("created".into(), json!(state.created));
    object.insert("controller".into(), json!(controller));
    object.insert("watchers".into(), json!(watchers));
    // only a loaded session runs shells; `info` counts its own.
    object.insert("shells".into(), json!(0));
    object.insert("source_seq".into(), json!(state.view.source_seq()));
    object.insert("last_seq".into(), json!(state.last_seq));
    object.insert("turn".into(), json!(state.turn.as_deref().unwrap_or("")));
    object.insert("queued".into(), json!(state.queue().len()));
    object.insert("pending_bug_reports".into(), json!(bugs::pending(state)));
    object.insert("settled".into(), json!(unload::settled(state)));
    object.insert("activity".into(), json!(activity));
    // an omitted provider selects the codex connection.
    let provider = state.session["settings"]["provider"]
        .as_str()
        .filter(|p| !p.is_empty())
        .unwrap_or("codex");
    object.insert("provider".into(), json!(provider));
    for field in ["model", "effort"] {
        object.insert(field.into(), state.session["settings"][field].clone());
    }
    object.insert("permissions".into(), json!("full-access"));
    if let Some(ended) = &state.ended {
        let mut summary = ended.clone();
        summary["turn"] = ended["id"].clone();
        summary["time"] = json!(state.ended_time);
        if let Some(object) = summary.as_object_mut() {
            object.remove("id");
        }
        object.insert("ended".into(), summary);
    }
    if let Some(approval) = &state.approval {
        object.insert("approval".into(), approval.clone());
    }
    if let Some(question) = &state.question {
        object.insert("question".into(), question.clone());
    }
    let waiting = state.view.waiting_questions();
    if !state.closed
        && let Some(first) = waiting.first().and_then(|card| card.post.questions.first())
    {
        object.insert(
            "waiting_question".into(),
            json!({"count": waiting.len(), "text": first.question}),
        );
    }
    if let Some(plan) = state.plan() {
        object.insert("plan".into(), plan);
    }
    list_proposal(state, object);
    if let Some(workspace) = &state.workspace {
        object.insert("provisioning".into(), workspace.clone());
    }
    if let Some(archive) = &state.archive {
        object.insert("archive".into(), archive.clone());
    } else if state.archive_volume_cleanup() == Some("pending") {
        object.insert(
            "archive".into(),
            json!({"keep_workspace":false,"complete":false,"volume_cleanup":"pending"}),
        );
    }
    if let Some(goal) = &state.view.goal {
        object.insert("goal".into(), json!(goal));
        if let Some(state) = goals::notification_state(state) {
            object.insert("goal_notification_state".into(), json!(state));
        }
    }
    if let Some(label) = &state.view.label {
        object.insert("label".into(), json!(label));
    }
    // apart from the session's usage, and absent until a label records
    // its call.
    if !state.view.companion_usage.is_empty() {
        object.insert("companion_usage".into(), json!(state.view.companion_usage));
    }
    if let Some(review) = &state.review {
        object.insert("review".into(), review.clone());
    }
    result
}
