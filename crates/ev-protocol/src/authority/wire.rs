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
    serde_json::from_value::<T>(value.clone())
        .map(|_| ())
        .map_err(|error| format!("invalid payload: {error}"))
}
// these structs validate wire shapes; state retention uses the original values.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Archive {
    keep_workspace: bool,
    complete: bool,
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

    /// Admission refuses a record with these messages.
    const PAYLOAD_ERRORS: &[(&str, &str, &str)] = &[
        (
            "archive",
            r#"{"keep_workspace":"yes"}"#,
            "invalid payload: invalid type: string \"yes\", expected a boolean",
        ),
        (
            "archive",
            r#"{"keep_workspace":true,"unknown":1}"#,
            "admitted",
        ),
        (
            "archive",
            r#""a""#,
            "invalid payload: invalid type: string \"a\", expected struct Archive",
        ),
        (
            "archive",
            "null",
            "invalid payload: invalid type: null, expected struct Archive",
        ),
        ("archive", "[]", "admitted"),
        (
            "archive",
            "[true,false,true]",
            "invalid payload: invalid length 3, expected fewer elements in array",
        ),
        (
            "archive.review",
            r#"{"summary":1}"#,
            "invalid payload: invalid type: number, expected a string",
        ),
        (
            "archive.review",
            r#"{"labels":"a"}"#,
            "invalid payload: invalid type: string \"a\", expected a sequence",
        ),
        (
            "archive.review",
            r#"{"labels":[1]}"#,
            "invalid payload: invalid type: number, expected a string",
        ),
        (
            "archive.review",
            r#"{"time":"soon"}"#,
            "invalid payload: input contains invalid characters",
        ),
        (
            "archive.review",
            r#"{"time":7}"#,
            "invalid payload: invalid type: number, expected an RFC 3339 formatted date and time string",
        ),
        (
            "delete",
            r#"{"workspace":1}"#,
            "invalid payload: invalid type: number, expected a boolean",
        ),
        (
            "compact.attempt",
            r#"{"attempt":"1"}"#,
            "invalid payload: invalid type: string \"1\", expected i64",
        ),
        (
            "compact.attempt",
            r#"{"attempt":1.5}"#,
            "invalid payload: invalid number",
        ),
        (
            "compact.attempt",
            r#"{"attempt":2.0}"#,
            "invalid payload: invalid number",
        ),
        (
            "compact.attempt",
            r#"{"attempt":1e3}"#,
            "invalid payload: invalid number",
        ),
        (
            "compact.attempt",
            r#"{"attempt":9223372036854775808}"#,
            "invalid payload: invalid number",
        ),
        (
            "compact.attempt",
            r#"{"call":{"usage":{"input_tokens":"x"}}}"#,
            "invalid payload: invalid type: string \"x\", expected i64",
        ),
        (
            "compact.attempt",
            r#"{"call":{"usage":{"cost_usd":"x"}}}"#,
            "invalid payload: invalid type: string \"x\", expected f64",
        ),
        ("compact.attempt", r#"{"started":null}"#, "admitted"),
        (
            "companion.boundary",
            r#"{"grounding":[]}"#,
            "invalid payload: invalid type: sequence, expected a string",
        ),
        (
            "companion.exchange",
            r#"{"reply":{"role":1}}"#,
            "invalid payload: invalid type: number, expected a string",
        ),
        (
            "companion.exchange",
            r#"{"reply":"text"}"#,
            "invalid payload: invalid type: string \"text\", expected struct Message",
        ),
        (
            "companion.exchange",
            r#"{"observation":{"label":1}}"#,
            "invalid payload: invalid type: number, expected struct Label",
        ),
        (
            "companion.exchange",
            r#"{"observation":{"label":"unknown"}}"#,
            "invalid payload: invalid type: string \"unknown\", expected struct Label",
        ),
        (
            "companion.exchange",
            r#"{"observation":{"base":-1}}"#,
            "invalid payload: invalid number",
        ),
        (
            "companion.exchange",
            r#"{"observation":{"milestones":[{"seq":"1"}]}}"#,
            "invalid payload: invalid type: string \"1\", expected u64",
        ),
        (
            "bug.report",
            r#"{"request":{"summary":1}}"#,
            "invalid payload: invalid type: number, expected a string",
        ),
        (
            "bug.report",
            r#"{"settings":1}"#,
            "invalid payload: invalid type: number, expected struct Settings",
        ),
        (
            "bug.report",
            r#"{"settings":{"model":1}}"#,
            "invalid payload: invalid type: number, expected a string",
        ),
        (
            "bug.report",
            r#"{"finding":{"evidence":[{"seq":-1}]}}"#,
            "invalid payload: invalid number",
        ),
        ("not.checked", r#"{"anything":1}"#, "admitted"),
    ];
    #[test]
    fn payload_errors_read_the_same() {
        for (kind, payload, expected) in PAYLOAD_ERRORS {
            let value = serde_json::from_str(payload).unwrap();
            let got = check(kind, &value).map_or_else(|error| error, |()| "admitted".into());
            assert_eq!(got, *expected, "{kind} {payload}");
        }
    }
}
