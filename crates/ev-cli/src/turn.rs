//! What an unattended turn came to, for a script: the object
//! `ev ask --json` prints and `ev show` prints again, folded from the
//! turn's events.

use std::borrow::Cow;

use ev_protocol::{Event, TURN_DONE, Usage};
use serde::Serialize;
use sha2::{Digest as _, Sha256};

/// A restart changes stream lineage even when the durable session survives.
/// Rebuild the fold from zero, but never emit output or answer a request
/// twice. Hash only records since submission so long histories stay cheap.
#[derive(Default)]
pub struct History<'a> {
    submitted: Option<(&'a str, u64)>,
    digest: Sha256,
    replay: Option<(u64, [u8; 32])>,
}

impl<'a> History<'a> {
    pub fn submitted(&mut self, incarnation: &'a str, after: u64) {
        self.submitted = Some((incarnation, after));
    }

    pub fn restart(&mut self, through: u64) -> bool {
        if self.submitted.is_none() || self.replay.is_some() || through == 0 {
            return false;
        }
        self.replay = Some((through, self.digest.finalize_reset().into()));
        true
    }

    /// True while rebuilding the prefix already handled by this process.
    pub fn replaying(
        &mut self,
        event: &Event,
        state: &ev_protocol::State,
        input: &str,
    ) -> Result<bool, &'static str> {
        let Some((incarnation, after)) = self.submitted else {
            return Ok(false);
        };
        if event.kind == ev_protocol::TYPE_LIVE && (self.replay.is_some() || !state.seen(input)) {
            return Err("the recovered journal is missing accepted input or earlier records");
        }
        if !event.persisted() {
            return Ok(self.replay.is_some());
        }
        if state.session.incarnation.as_deref() != Some(incarnation) {
            return Err("the session incarnation changed");
        }
        if event.seq > after {
            serde_json::to_writer(&mut self.digest, event)
                .map_err(|_| "cannot verify the turn history")?;
        }
        let Some((through, expected)) = self.replay else {
            return Ok(false);
        };
        if event.seq == through {
            if self.digest.clone().finalize().as_slice() != expected {
                return Err("the recovered turn differs from the observed history");
            }
            self.replay = None;
        }
        Ok(true)
    }
}

/// The text of a message that answers, as `ev ask` prints it: an
/// assistant's that calls no tool, without its marks and outer space.
pub fn final_text(event: &Event) -> Option<Cow<'_, str>> {
    let message = event.message.as_ref()?;
    if message.role != "assistant" || !message.tool_calls.is_empty() || message.text.is_empty() {
        return None;
    }
    Some(
        match crate::terminal::unmark(&message.text, &message.marks) {
            Cow::Borrowed(text) => Cow::Borrowed(text.trim()),
            // trimmed in place: the text without its marks is already a copy.
            Cow::Owned(mut text) => {
                text.truncate(text.trim_end().len());
                text.drain(..text.len() - text.trim_start().len());
                Cow::Owned(text)
            }
        },
    )
}

fn retry_line(event: &Event, last: &mut Option<String>) -> Option<String> {
    use ev_protocol::RetryReason;
    let retry = event.live.as_ref()?.status.provider_retry.as_ref()?;
    if let Some(id) = &retry.id {
        if last.as_ref() == Some(id) {
            return None;
        }
        *last = Some(id.clone());
    }
    let reason = match retry.reason {
        RetryReason::RateLimited => "rate limited",
        RetryReason::Http(429) => "429 rate limited",
        RetryReason::Overloaded => "provider overloaded",
        RetryReason::Connection => "could not connect to provider",
        RetryReason::Transport => "provider connection interrupted",
        RetryReason::Http(status) => return Some(format_retry(retry, &format!("HTTP {status}"))),
        RetryReason::Provider => "provider error",
    };
    Some(format_retry(retry, reason))
}

fn format_retry(retry: &ev_protocol::ProviderRetry, reason: &str) -> String {
    let attempt = retry.attempt;
    let limit = retry
        .limit
        .map_or_else(String::new, |limit| format!(" of {limit}"));
    let seconds = std::time::Duration::from_millis(retry.delay_ms).as_secs_f64();
    if matches!(retry.reason, ev_protocol::RetryReason::Http(400 | 415)) {
        return format!("ev: {reason}, resending in {seconds} s");
    }
    format!("ev: {reason}, attempt {attempt}{limit} in {seconds} s")
}

pub fn report_retry(event: &Event, last: &mut Option<String>) {
    if let Some(line) = retry_line(event, last) {
        say!("{line}");
    }
}

/// One input's result. A field ev does not know is left out, not empty.
#[derive(Debug, Serialize)]
pub struct Outcome {
    session: String,
    /// The last turn that ended; a subagent's result starts another.
    #[serde(skip_serializing_if = "String::is_empty")]
    turn: String,
    /// How that turn ended, or the word for what kept ev from its end.
    #[serde(skip_serializing_if = "String::is_empty")]
    status: String,
    /// What plain `ev ask` prints, less its last newline. Known once a
    /// turn ended, even if empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    answer: Option<String>,
    /// Of the turns that ended, together.
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<Usage>,
    /// What plain `ev ask` says of a failure, less its `ev: `.
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
    /// A question that paused a passive wait.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub question: Option<ev_protocol::Question>,
    /// Whether the answer holds a message, which may be an empty line.
    #[serde(skip)]
    said: bool,
}

impl Outcome {
    pub fn new(session: &str) -> Self {
        Self {
            session: session.to_owned(),
            turn: String::new(),
            status: String::new(),
            answer: None,
            usage: None,
            error: String::new(),
            question: None,
            said: false,
        }
    }

    /// Folds in the next event of the input's turns; the others say
    /// nothing of its result.
    pub fn record(&mut self, event: &Event) {
        if let Some(text) = final_text(event) {
            let answer = self.answer.get_or_insert_default();
            if self.said {
                answer.push('\n');
            }
            answer.push_str(&text);
            self.said = true;
        }
        if let Some(end) = event.turn_end.as_ref() {
            end.id.clone_into(&mut self.turn);
            end.status.clone_into(&mut self.status);
            self.error = if end.status == TURN_DONE {
                String::new()
            } else {
                crate::terminal::turn_outcome(end)
            };
            self.usage.get_or_insert_default().add(end.usage);
            self.answer.get_or_insert_default();
        }
    }

    pub fn name_turn(&mut self, turn: &str) {
        turn.clone_into(&mut self.turn);
    }

    /// Names what ended the wait when a finished turn did not; what is
    /// known of the turns stays.
    pub fn fail(&mut self, status: &str, error: String) {
        status.clone_into(&mut self.status);
        self.error = error;
    }

    /// Whether a turn ended.
    pub fn ended(&self) -> bool {
        self.usage.is_some()
    }

    /// What plain `ev ask` printed, less its last newline; `None` if no
    /// message answered, when it printed nothing.
    pub fn printed(&self) -> Option<&str> {
        self.said
            .then(|| self.answer.as_deref().unwrap_or_default())
    }

    /// Why the result is not a turn that ended done; empty when it is.
    pub fn error(&self) -> &str {
        &self.error
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn retry_line_only_uses_structured_details() {
        let event: Event = serde_json::from_value(json!({
            "type": "live", "time": "2026-10-31T00:00:00Z",
            "live": {"status": {"activity": "fixture secret\nmessage body",
                "provider_retry": {"attempt": 2, "limit": 5, "delay_ms": 8000, "reason": "rate_limited"}}}
        })).unwrap();
        assert_eq!(
            retry_line(&event, &mut None).as_deref(),
            Some("ev: rate limited, attempt 2 of 5 in 8 s")
        );
    }

    #[test]
    fn a_replayed_retry_is_silent_even_with_a_shorter_delay() {
        let frame = |id, delay_ms| -> Event {
            serde_json::from_value(json!({
                "type": "live", "time": "2026-10-31T00:00:00Z",
                "live": {"status": {"provider_retry": {
                    "id": id, "attempt": 2, "delay_ms": delay_ms, "reason": "rate_limited"
                }}}
            }))
            .unwrap()
        };
        let mut last = None;
        assert!(retry_line(&frame("first", 8000), &mut last).is_some());
        assert!(retry_line(&frame("first", 3000), &mut last).is_none());
        assert!(retry_line(&frame("second", 8000), &mut last).is_some());
    }

    #[test]
    fn replay_requires_the_same_submitted_span_and_incarnation() {
        let records = [
            r#"{"seq":1,"time":"2026-10-31T00:00:00Z","type":"session","session":{"id":"abc","cwd":"/","incarnation":"original"}}"#,
            r#"{"seq":2,"time":"2026-10-31T00:00:01Z","type":"input","input":{"id":"mine","mode":"queue","text":"Fix issue"}}"#,
            r#"{"seq":3,"time":"2026-10-31T00:00:02Z","type":"turn.start","turn_start":{"id":"turn"}}"#,
            r#"{"seq":4,"time":"2026-10-31T00:00:03Z","type":"message","message":{"role":"user","input":"mine","text":"Fix issue"}}"#,
        ];
        let live: Event =
            serde_json::from_str(r#"{"type":"live","time":"2026-10-31T00:00:00Z"}"#).unwrap();
        for variant in ["same", "changed", "replacement", "short"] {
            let mut history = History::default();
            let mut state = ev_protocol::State::default();
            for (index, raw) in records.iter().enumerate() {
                let event: Event = serde_json::from_str(raw).unwrap();
                state.apply(&event).unwrap();
                assert!(!history.replaying(&event, &state, "mine").unwrap());
                if index == 0 {
                    history.submitted("original", state.last_seq);
                }
            }
            assert!(history.restart(state.last_seq));
            state = ev_protocol::State::default();
            let mut rejected = false;
            for (index, raw) in records.iter().enumerate() {
                if variant == "short" && index == 3 {
                    break;
                }
                let raw = match (variant, index) {
                    ("changed", 3) => raw.replace("Fix issue", "changed"),
                    ("replacement", 0) => raw.replace("original", "replacement"),
                    _ => raw.to_string(),
                };
                let event: Event = serde_json::from_str(&raw).unwrap();
                state.apply(&event).unwrap();
                match history.replaying(&event, &state, "mine") {
                    Ok(true) => {}
                    Ok(false) => panic!("record was not suppressed: {variant}"),
                    Err(_) => {
                        rejected = true;
                        break;
                    }
                }
            }
            if !rejected {
                rejected = history.replaying(&live, &state, "mine").is_err();
            }
            assert_eq!(rejected, variant != "same", "{variant}");
        }
        let mut unsubmitted = History::default();
        assert!(!unsubmitted.restart(1));
    }

    fn event(kind: &str, field: &str, body: &Value) -> Event {
        serde_json::from_value(json!({
            "time": "2026-11-13T00:00:00Z", "type": kind, field: body,
        }))
        .unwrap()
    }

    fn message(body: &Value) -> Event {
        event("message", "message", body)
    }

    fn end(body: &Value) -> Event {
        event("turn.end", "turn_end", body)
    }

    fn outcome(events: &[Event]) -> Value {
        let mut outcome = Outcome::new("abc");
        for event in events {
            outcome.record(event);
        }
        serde_json::to_value(outcome).unwrap()
    }

    #[test]
    fn a_finished_turn_gives_its_answer_and_usage() {
        let call = json!({"id": "c", "name": "shell", "arguments": {}});
        let result = outcome(&[
            message(&json!({"role": "user", "input": "i", "text": "ignored"})),
            message(&json!({"role": "assistant", "text": "working", "tool_calls": [call]})),
            message(&json!({"role": "tool", "tool_call_id": "c", "text": "ignored"})),
            message(&json!({"role": "assistant", "text": "  the answer\n"})),
            end(&json!({"id": "t1", "status": "done",
                "usage": {"input_tokens": 5, "output_tokens": 3, "cost_usd": 0.5}})),
        ]);
        assert_eq!(
            result,
            json!({
                "session": "abc", "turn": "t1", "status": "done", "answer": "the answer",
                "usage": {"input_tokens": 5, "output_tokens": 3, "cached_input_tokens": 0,
                    "reasoning_tokens": 0, "cost_usd": 0.5},
            })
        );
    }

    #[test]
    fn an_ended_turn_that_said_nothing_has_an_empty_answer() {
        let result = outcome(&[end(&json!({"id": "t1", "status": "done"}))]);
        assert_eq!(result["answer"], "");
        // with no end the answer is not known to be empty.
        assert_eq!(outcome(&[]), json!({"session": "abc"}));
    }

    #[test]
    fn the_answer_is_each_final_message_on_its_own_line() {
        let said = |text: &str| message(&json!({"role": "assistant", "text": text}));
        let done = |id: &str| {
            end(&json!({"id": id, "status": "done",
                "usage": {"input_tokens": 2, "output_tokens": 1}}))
        };
        let result = outcome(&[said("first"), done("t1"), said("second\n"), done("t2")]);
        assert_eq!(result["answer"], "first\nsecond");
        // the last turn names the result; the usage is of both.
        assert_eq!(result["turn"], "t2");
        assert_eq!(result["usage"]["input_tokens"], 4);
        assert_eq!(result["usage"]["output_tokens"], 2);
        // plain ask prints a message of blanks as an empty line.
        let result = outcome(&[said(" "), said("second"), said(" ")]);
        assert_eq!(result["answer"], "\nsecond\n");
    }

    /// `run_ask` writes each final message and a newline as it comes.
    #[test]
    fn the_printed_answer_is_what_plain_ask_wrote() {
        let said = |text: &str| message(&json!({"role": "assistant", "text": text}));
        let call = json!({"id": "c", "name": "shell", "arguments": {}});
        let done = end(&json!({"id": "t1", "status": "done"}));
        for events in [
            vec![],
            vec![done.clone()],
            vec![said(" answer\n"), done.clone()],
            vec![said("first"), said("second"), done.clone()],
            // a message of blanks is an empty line, not nothing.
            vec![said(" "), done.clone()],
            vec![said(" "), said("second"), said("\n")],
            vec![
                message(&json!({"role": "assistant", "text": "working", "tool_calls": [call]})),
                done.clone(),
            ],
        ] {
            let mut wrote = String::new();
            for text in events.iter().filter_map(final_text) {
                wrote.push_str(&text);
                wrote.push('\n');
            }
            let mut outcome = Outcome::new("abc");
            for event in &events {
                outcome.record(event);
            }
            let printed = outcome
                .printed()
                .map_or(String::new(), |text| format!("{text}\n"));
            assert_eq!(printed, wrote, "{events:?}");
            assert_eq!(outcome.ended(), events.contains(&done), "{events:?}");
        }
    }

    #[test]
    fn the_answer_has_no_marks() {
        let result = outcome(&[message(&json!({
            "role": "assistant", "text": "\n It [failed](ev:ref/sh1). \n",
            "marks": [{"kind": "ref", "src": [5, 25], "text": [6, 12]}],
        }))]);
        assert_eq!(result["answer"], "It failed.");
    }

    #[test]
    fn a_turn_that_did_not_finish_says_why() {
        let failed = end(&json!({"id": "t1", "status": "error", "error": "provider said no"}));
        assert_eq!(
            outcome(std::slice::from_ref(&failed)),
            json!({
                "session": "abc", "turn": "t1", "status": "error", "answer": "",
                "usage": {"input_tokens": 0, "output_tokens": 0, "cached_input_tokens": 0,
                    "reasoning_tokens": 0, "cost_usd": 0.0},
                "error": "turn error: provider said no",
            })
        );
        // a failure with no end keeps what the turns before it left.
        let mut outcome = Outcome::new("abc");
        outcome.record(&message(&json!({"role": "assistant", "text": "partial"})));
        outcome.fail("lost", "the server stayed unreachable".into());
        assert_eq!(
            serde_json::to_value(outcome).unwrap(),
            json!({
                "session": "abc", "status": "lost", "answer": "partial",
                "error": "the server stayed unreachable",
            })
        );
    }
}
