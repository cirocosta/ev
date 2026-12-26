//! Strict payload decoding for server records the viewer does not project.
#![allow(
    dead_code,
    reason = "payload types validate JSON; the fold retains original records"
)]
use serde::Deserialize;
use serde_json::Value;

use crate::{Settings, Time, Usage, model};

pub(super) fn check(kind: &str, value: &Value) -> Result<(), String> {
    match kind {
        "close" if value.get("archive").is_some() => decode::<ArchiveClose>(&value["archive"]),
        "archive" => decode::<Archive>(value),
        "archive.review" => decode::<Review>(value),
        "delete" => decode::<Delete>(value),
        "compact.attempt" => decode::<CompactAttempt>(value),
        "companion.exchange" => decode::<CompanionExchange>(value),
        "companion.boundary" => decode::<CompanionBoundary>(value),
        "bug.report" => decode::<BugChange>(value),
        _ => Ok(()),
    }
}
fn decode<T: serde::de::DeserializeOwned>(value: &Value) -> Result<(), String> {
    T::deserialize(value)
        .map(|_| ())
        .map_err(|error| format!("invalid payload: {error}"))
}
// these structs validate wire shapes; state retention uses the original values.
#[derive(Deserialize)]
struct ArchiveClose {
    expected_turn: String,
    keep_workspace: ArchiveChoice,
    #[serde(default)]
    discard_owned_volume: bool,
}
#[derive(Deserialize)]
#[serde(untagged)]
enum ArchiveChoice {
    Legacy(bool),
    Reclaim(ReclaimReceipt),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReclaimReceipt {
    version: u8,
    binding: Binding,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    version: u8,
    generation: String,
    session_id: String,
    incarnation: String,
    handle: String,
    path: String,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Archive {
    keep_workspace: bool,
    complete: bool,
    volume_cleanup: Option<String>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Delete {
    workspace: bool,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Review {
    summary: String,
    draft: String,
    labels: Vec<String>,
    client: String,
    time: Option<Time>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Call {
    start: Option<Time>,
    duration_ms: i64,
    first_output_ms: i64,
    retries: i64,
    retry_wait_ms: i64,
    usage: Usage,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct CompactAttempt {
    turn: String,
    started: Option<Time>,
    attempt: i64,
    phase: String,
    timeout_ms: i64,
    call: Call,
    error: String,
    retry_at: Option<Time>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct CompanionBoundary {
    grounding: String,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct CompanionExchange {
    model: String,
    input: String,
    reply: model::Message,
    usage: Usage,
    observation: Observation,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Observation {
    companion: String,
    exchange: String,
    base: u64,
    through: u64,
    label: crate::Label,
    milestones: Vec<Milestone>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct Milestone {
    id: String,
    seq: u64,
    time: Option<Time>,
    title: String,
    detail: String,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct BugChange {
    build: String,
    action: String,
    id: String,
    request: Option<BugRequest>,
    settings: Option<Settings>,
    turn: String,
    call: String,
    through: u64,
    finding: Option<BugFinding>,
    url: String,
    error: String,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct BugRequest {
    summary: String,
    expected: String,
    actual: String,
    details: String,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct BugFinding {
    duplicate: i64,
    disposition: String,
    title: String,
    summary: String,
    expected: String,
    actual: String,
    notes: String,
    evidence: Vec<BugEvidence>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct BugEvidence {
    seq: u64,
    quote: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Admission refuses a malformed known kind, and leaves room for new
    /// fields and kinds so that older readers still replay a newer journal.
    #[test]
    fn admission_refuses_only_malformed_known_kinds() {
        let check = |kind, payload| check(kind, &serde_json::from_str(payload).unwrap());
        let refusal = check("archive", r#"{"keep_workspace":"yes"}"#).unwrap_err();
        assert!(refusal.starts_with("invalid payload: "), "{refusal}");
        assert!(check("archive", r#"{"keep_workspace":true,"unknown":1}"#).is_ok());
        assert!(check("not.checked", r#"{"anything":1}"#).is_ok());
    }
}
