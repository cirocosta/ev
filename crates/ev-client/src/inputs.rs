//! Validation and retry policy for input admission.
use crate::Error;
use ev_protocol::command::{self, Command, InputState};
use std::time::Duration;

impl crate::Info {
    /// Check the selected owner's API before sending guarded setup or input.
    /// Readers can still use older API-9 servers that lack this capability.
    pub fn require_session_inputs(&self) -> Result<(), Error> {
        if self.api != ev_protocol::API {
            let update = if self.api < ev_protocol::API {
                "server"
            } else {
                "client"
            };
            return Err(Error::Invalid(format!(
                "server API {} is incompatible with API {}, upgrade the {update} before sending",
                self.api,
                ev_protocol::API
            )));
        }
        if !self
            .capabilities
            .iter()
            .any(|cap| cap == ev_protocol::SESSION_INPUTS_CAPABILITY)
        {
            return Err(Error::Invalid(format!(
                "update the ev server to send input (requires {})",
                ev_protocol::SESSION_INPUTS_CAPABILITY
            )));
        }
        Ok(())
    }
}

/// Fences for an input submission.
#[derive(Debug, Clone, Copy, Default)]
pub struct SubmitOptions<'a> {
    /// The session selected by the user on a server with guarded input.
    pub expected_incarnation: Option<&'a str>,
    /// Submit only in Plan mode on the journal that accepted planning.set.
    pub plan_lineage: Option<&'a str>,
    /// Require the selected Plan mode for a queued input on that journal.
    pub expected_planning: Option<bool>,
}

impl SubmitOptions<'_> {
    /// A replacement journal must reject this submission.
    pub fn is_guarded(self) -> bool {
        self.expected_incarnation.is_some() || self.plan_lineage.is_some()
    }
}

impl<'a> From<Option<&'a str>> for SubmitOptions<'a> {
    fn from(expected_incarnation: Option<&'a str>) -> Self {
        Self {
            expected_incarnation,
            plan_lineage: None,
            expected_planning: None,
        }
    }
}

/// A submit that did not return acceptance.
#[derive(Debug)]
pub struct SubmitError {
    pub error: Error,
    /// An attempt may have been accepted. Reconcile before retrying without a guard.
    pub uncertain: bool,
}

impl SubmitError {
    pub(crate) fn rejected(error: Error) -> Self {
        Self {
            error,
            uncertain: false,
        }
    }
}

impl std::fmt::Display for SubmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.uncertain {
            f.write_str("input acceptance unknown: ")?;
        }
        self.error.fmt(f)
    }
}

impl std::error::Error for SubmitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

pub(crate) fn path(session: &str, input: &str) -> Result<String, Error> {
    if !ev_protocol::is_lower_hex(session, 32) || !ev_protocol::is_lower_hex(input, 32) {
        return Err(Error::Invalid(
            "session and input IDs need 32 lowercase hexadecimal characters".into(),
        ));
    }
    Ok(format!("/v1/sessions/{session}/inputs/{input}"))
}

pub(crate) fn status(
    value: command::InputStatus,
    input: &str,
) -> Result<command::InputStatus, Error> {
    let resolved = match value.state {
        InputState::Queued => None,
        InputState::Delivered { resolved_seq, .. }
        | InputState::Discarded { resolved_seq }
        | InputState::Consumed { resolved_seq } => Some(resolved_seq),
    };
    if value.id != input
        || value.seq == 0
        || value.lineage.trim().is_empty()
        || value
            .incarnation
            .as_ref()
            .is_some_and(|s| s.trim().is_empty())
        || resolved.is_some_and(|seq| seq <= value.seq)
    {
        return Err(Error::Decode("invalid input status".into()));
    }
    Ok(value)
}

pub(crate) fn accepted(
    body: &[u8],
    command: &Command,
    legacy_empty: bool,
) -> Result<command::Accepted, Error> {
    let (input, plan_lineage) = match command {
        Command::Input(input) => (input, None),
        Command::PlanInput(plan) => (&plan.input, Some(plan.lineage.as_str())),
        _ => return crate::decode("command acceptance", body),
    };
    if legacy_empty
        && body.is_empty()
        && input.expected_incarnation.is_none()
        && plan_lineage.is_none()
    {
        return Ok(command::Accepted::default());
    }
    let json: serde_json::Value = crate::decode("command acceptance", body)?;
    let Some(object) = json.as_object() else {
        return Err(Error::Decode("invalid command acceptance".into()));
    };
    if !object.is_empty()
        && !object
            .keys()
            .any(|key| matches!(key.as_str(), "seq" | "input" | "lineage"))
    {
        return Err(Error::Decode("unknown input acceptance".into()));
    }
    let null_receipt = object.get("input").is_some_and(serde_json::Value::is_null);
    let has_lineage = object.contains_key("lineage");
    let answer: command::Accepted = serde_json::from_value(json)
        .map_err(|e| Error::Decode(format!("command acceptance: {e}")))?;
    let blank = plan_lineage.is_none()
        && input.text.trim().is_empty()
        && input.attachments.is_empty()
        && !input.compact
        && input.implementation.is_none()
        && input.plan_revision.is_none()
        && input.review.is_none()
        && input.voice.is_none()
        && input.resume.is_none()
        && input.turn.is_none();
    if null_receipt
        || (!blank
            && answer.input.is_none()
            && (input.expected_incarnation.is_some() || has_lineage || plan_lineage.is_some()))
    {
        return Err(Error::Decode("missing input receipt".into()));
    }
    if let (Some(expected), Some(actual)) = (plan_lineage, answer.lineage.as_deref())
        && expected != actual
    {
        return Err(Error::Decode("invalid input receipt".into()));
    }
    if let Some(receipt) = &answer.input {
        let lineage = answer.lineage.as_deref().filter(|s| !s.trim().is_empty());
        if receipt.id != input.id
            || receipt.seq == 0
            || receipt.seq > answer.seq
            || lineage.is_none()
        {
            return Err(Error::Decode("invalid input receipt".into()));
        }
    }
    Ok(answer)
}

/// One input ID and request body across attempts. Once an answer is lost,
/// a later refusal cannot rule out earlier admission.
pub(crate) struct Retry {
    tries: u32,
    uncertain: bool,
    allow_replay: bool,
}
impl Retry {
    pub(crate) fn new(allow_replay: bool) -> Self {
        Self {
            tries: 0,
            uncertain: false,
            allow_replay,
        }
    }

    pub(crate) fn failure(&mut self, error: Error) -> Result<Option<Duration>, SubmitError> {
        self.uncertain |= error.write_may_have_succeeded() || error.code() == Some("unavailable");
        if self.tries < 2 && error.transient() && (self.allow_replay || !self.uncertain) {
            self.tries += 1;
            Ok(matches!(error, Error::Refused { .. })
                .then_some(Duration::from_millis(200) * self.tries))
        } else {
            Err(SubmitError {
                error,
                uncertain: self.uncertain,
            })
        }
    }
}

pub(crate) fn submit(
    input: &ev_protocol::Input,
    options: SubmitOptions<'_>,
) -> Result<Command, SubmitError> {
    if options
        .expected_incarnation
        .is_some_and(|s| s.trim().is_empty())
    {
        return Err(SubmitError::rejected(Error::Invalid(
            "empty expected incarnation".into(),
        )));
    }
    if options.expected_planning.is_some() {
        if options
            .plan_lineage
            .is_none_or(|lineage| lineage.trim().is_empty())
        {
            return Err(SubmitError::rejected(Error::Invalid(
                "expected planning needs a plan lineage".into(),
            )));
        }
        if input.mode != "queue" {
            return Err(SubmitError::rejected(Error::Invalid(
                "expected planning requires queued input".into(),
            )));
        }
    }
    let mut input = command::InputCommand::from(input);
    input.expected_incarnation = options.expected_incarnation.map(str::to_owned);
    match options.plan_lineage {
        None => Ok(Command::Input(input)),
        Some(lineage) if lineage.trim().is_empty() => Err(SubmitError::rejected(Error::Invalid(
            "empty plan lineage".into(),
        ))),
        Some(lineage) => Ok(Command::PlanInput(command::PlanInputCommand {
            lineage: lineage.to_owned(),
            expected_planning: options.expected_planning,
            input,
        })),
    }
}

#[cfg(test)]
mod uncertainty_tests {
    use super::*;

    #[test]
    fn coded_gateway_failure_keeps_unfenced_input_uncertain() {
        let error = Error::Refused {
            status: 504,
            code: "conflict".into(),
            text: "gateway timeout".into(),
            reason: None,
        };
        let failure = Retry::new(false).failure(error).unwrap_err();
        assert!(failure.uncertain);
    }

    #[test]
    fn definitive_conflict_is_not_uncertain() {
        let error = Error::Refused {
            status: 409,
            code: "conflict".into(),
            text: "conflict".into(),
            reason: None,
        };
        let failure = Retry::new(false).failure(error).unwrap_err();
        assert!(!failure.uncertain);
    }
}
