//! Typed arguments for one exact delegated text submission.
use crate::{Result, ToolError, spec};
use ev_protocol::{model::ToolSpec, peer::valid_session};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const SUBMIT: &str = "session_submit";
const MAX_TEXT: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubmitMode {
    Queue,
    Steer,
}

impl SubmitMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::Steer => "steer",
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Submit {
    pub session: String,
    pub incarnation: String,
    pub operation_id: String,
    pub text: String,
    pub mode: SubmitMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<String>,
}

pub fn parse_submit(value: &Value) -> Result<Submit> {
    if !value.is_object() {
        return Err(ToolError(
            "session_submit arguments must be an object".into(),
        ));
    }
    // Check the borrowed text before deserializing an owned copy.
    if !value
        .get("text")
        .and_then(Value::as_str)
        .is_some_and(|text| !text.trim().is_empty() && text.len() <= MAX_TEXT)
    {
        return Err(ToolError(format!(
            "text must be nonblank and at most {MAX_TEXT} UTF-8 bytes"
        )));
    }
    let request: Submit = crate::decode(value)?;
    if ![
        &request.session,
        &request.incarnation,
        &request.operation_id,
    ]
    .into_iter()
    .all(|id| valid_session(id))
    {
        return Err(ToolError(
            "session, incarnation and operation_id require 32 lowercase hex characters".into(),
        ));
    }
    match request.mode {
        SubmitMode::Queue if value.get("turn").is_none() => Ok(request),
        SubmitMode::Steer if request.turn.as_deref().is_some_and(valid_session) => Ok(request),
        SubmitMode::Queue => Err(ToolError("queue does not take a turn".into())),
        SubmitMode::Steer => Err(ToolError(
            "steer requires the exact running turn ID (32 lowercase hex characters)".into(),
        )),
    }
}

pub(super) fn definition() -> ToolSpec {
    let id = json!({"type":"string","pattern":"^[0-9a-f]{32}$"});
    spec(
        SUBMIT,
        "Propose one ordinary text input to a loaded local session (standing assistant only). Queue can start an idle target; steer requires the exact observed running turn and never becomes queued work for a later turn. The controller must approve the exact request. Acceptance is not delivery or completion. After an uncertain outcome keep the same target, incarnation, operation ID, mode, turn and text; never issue a new ID to compensate. This does not answer questions or approvals, interrupt a turn or take control.",
        json!({"session":id,"incarnation":id,"operation_id":id,"text":{"type":"string","minLength":1,"maxLength":MAX_TEXT},"mode":{"type":"string","enum":["queue","steer"]},"turn":id}),
        &["session", "incarnation", "operation_id", "text", "mode"],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(mode: &str) -> Value {
        json!({"session":"a".repeat(32),"incarnation":"b".repeat(32),"operation_id":"c".repeat(32),"text":"follow up","mode":mode})
    }

    #[test]
    fn queue_and_steer_have_disjoint_target_shapes() {
        let mut queue = request("queue");
        assert_eq!(parse_submit(&queue).unwrap().mode, SubmitMode::Queue);
        queue["turn"] = Value::Null;
        assert!(parse_submit(&queue).is_err());
        let mut steer = request("steer");
        assert!(parse_submit(&steer).is_err());
        steer["turn"] = json!("d".repeat(32));
        assert_eq!(parse_submit(&steer).unwrap().mode, SubmitMode::Steer);
        steer["turn"] = json!("d".repeat(31));
        assert!(parse_submit(&steer).is_err());
    }

    #[test]
    fn submit_refuses_extra_control_fields_and_bounds_identity_and_text() {
        assert!(parse_submit(&request("interrupt")).is_err());
        for field in [
            "machine",
            "take_control",
            "from",
            "attachments",
            "approval",
            "resume",
            "compact",
        ] {
            let mut args = request("queue");
            args[field] = Value::Null;
            assert!(parse_submit(&args).is_err(), "accepted {field}");
        }
        for field in ["session", "incarnation", "operation_id"] {
            let mut args = request("queue");
            args[field] = json!("A".repeat(32));
            assert!(parse_submit(&args).is_err(), "accepted {field}");
        }
        for bad in ["  ".into(), "é".repeat(MAX_TEXT / 2 + 1)] {
            let mut args = request("queue");
            args["text"] = json!(bad);
            assert!(parse_submit(&args).is_err());
        }
    }

    #[test]
    fn schema_offers_only_ordinary_text_arguments() {
        let spec = definition();
        assert_eq!(spec.name, SUBMIT);
        assert_eq!(spec.parameters["additionalProperties"], false);
        assert_eq!(
            spec.parameters["required"],
            json!(["session", "incarnation", "operation_id", "text", "mode"])
        );
    }
}
