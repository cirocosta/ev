use super::{DENIED, Host, Signals, write};
use crate::{Error, Message, Progress, ToolCall, Usage};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
pub(super) struct Protocol<'a> {
    pub writer: &'a mut dyn Write,
    pub host: &'a mut dyn Host,
    pub signals: &'a Signals,
    pub cancel: &'a AtomicBool,
    pub content: Value,
    pub initialized: bool,
    pub seen: HashSet<String>,
    pub approved: HashMap<String, ToolCall>,
    pub proposed: HashMap<String, ToolCall>,
    pub denied: HashMap<String, ToolCall>,
    pub saw_thinking: bool,
    pub streamed: HashMap<(Arc<str>, u64), String>,
    pub message_id: Arc<str>,
    pub blocks: HashMap<String, u64>,
    /// What Claude Code said in the model's place when a call failed.
    pub failure: String,
}
impl<'a> Protocol<'a> {
    pub fn new(
        writer: &'a mut dyn Write,
        host: &'a mut dyn Host,
        signals: &'a Signals,
        cancel: &'a AtomicBool,
        content: Value,
    ) -> Self {
        Self {
            writer,
            host,
            signals,
            cancel,
            content,
            initialized: false,
            seen: HashSet::new(),
            approved: HashMap::new(),
            proposed: HashMap::new(),
            denied: HashMap::new(),
            saw_thinking: false,
            streamed: HashMap::new(),
            message_id: "".into(),
            blocks: HashMap::new(),
            failure: String::new(),
        }
    }

    /// `error`, which ended the run at `frame`, or that the conversation is
    /// too long if the frame says so.
    pub fn refusal(&self, frame: &Value, error: Error) -> Error {
        if frame["type"] != "result" || frame["terminal_reason"] != "prompt_too_long" {
            return error;
        }
        // one Claude process can make several calls. replaying
        // a later refusal could repeat a tool's effects.
        let started = !self.blocks.is_empty()
            || self.saw_thinking
            || !self.streamed.is_empty()
            || !self.proposed.is_empty()
            || !self.approved.is_empty();
        let refusal = if started {
            Error::Protocol(
                "Claude ran out of context after starting work. Review the turn and compact before continuing.".into(),
            )
        } else {
            Error::ContextLimit("the conversation no longer fits this Claude model".into())
        };
        refusal.with_usage(error.usage())
    }

    pub fn consume(&mut self, frame: &Value) -> Result<Option<Usage>, Error> {
        let kind = frame["type"].as_str().unwrap_or_default();
        if !(self.initialized
            || kind == "control_response" && frame["response"]["request_id"] == "ev-initialize")
        {
            return if kind == "result" {
                Err(Error::Protocol(
                    "Claude failed before initialization; check claude auth status".into(),
                ))
            } else {
                Ok(None)
            };
        }
        if frame["parent_tool_use_id"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
            && kind != "control_request"
        {
            return Ok(None);
        }
        if frame["uuid"]
            .as_str()
            .filter(|s| !s.is_empty())
            .is_some_and(|id| !self.seen.insert(format!("frame:{id}")))
        {
            return Ok(None);
        }
        match kind {
            "control_response" if frame["response"]["request_id"] == "ev-initialize" => {
                if frame["response"]["subtype"] != "success" {
                    return Err(Error::Protocol("Claude initialization rejected".into()));
                }
                if !self.initialized {
                    write(
                        self.writer,
                        &json!({"type":"user","message":{"role":"user","content":self.content},"parent_tool_use_id":null,"session_id":""}),
                    )?;
                    self.initialized = true;
                }
            }
            "system" if frame["subtype"] == "api_retry" => self.retry(frame),
            "control_request" => self.control(frame)?,
            "stream_event" => self.stream(&frame["event"]),
            // not the model's words, so not an answer to record or to repeat
            // to it in the next turn.
            "assistant" if frame["error"].is_string() => {
                self.failure = block_text(&frame["message"]["content"]);
                if frame["error"] == "authentication_failed" {
                    // its own advice, /login, is for its terminal.
                    self.failure.push_str("; run claude auth login");
                }
            }
            "assistant" | "user" => self.message(kind, &frame["message"])?,
            "result" => return result(frame, &self.failure).map(Some),
            _ => {}
        }
        Ok(None)
    }
    fn control(&mut self, frame: &Value) -> Result<(), Error> {
        let id = frame["request_id"].as_str().unwrap_or_default();
        let request = &frame["request"];
        let nested = frame["parent_tool_use_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty());
        let response = if request["subtype"] == "hook_callback" && nested {
            json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"nested native agents cannot receive ev authorization"}})
        } else if nested {
            json!({"behavior":"deny","message":"nested native agents cannot receive ev authorization"})
        } else if request["subtype"] == "hook_callback" {
            self.hook(id, request)?
        } else {
            let call = ToolCall {
                id: request["tool_use_id"].as_str().unwrap_or_default().into(),
                name: request["tool_name"].as_str().unwrap_or_default().into(),
                arguments: request["input"].clone(),
            };
            if request["subtype"] == "can_use_tool" && self.approved.get(&call.id) == Some(&call) {
                json!({"behavior":"allow","updatedInput":call.arguments})
            } else {
                json!({"behavior":"deny","message":"Tool call was not approved by ev."})
            }
        };
        write(
            self.writer,
            &json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":response}}),
        )
    }
    fn hook(&mut self, id: &str, request: &Value) -> Result<Value, Error> {
        let input = &request["input"];
        let call = ToolCall {
            id: request["tool_use_id"].as_str().unwrap_or_default().into(),
            name: input["tool_name"].as_str().unwrap_or_default().into(),
            arguments: input["tool_input"].clone(),
        };
        // any hook means claude code asked ev, so a later error is not a rejection.
        self.seen.insert(format!("hook:{}", call.id));
        let valid = request["callback_id"] == "ev-before-tool"
            && input["hook_event_name"] == "PreToolUse"
            && !call.id.is_empty()
            && !call.name.is_empty()
            && call.arguments.is_object()
            && self
                .proposed
                .get(&call.id)
                .is_none_or(|proposal| proposal == &call);
        let eligible = valid
            && !["Agent", "Task"].contains(&call.name.as_str())
            && input["agent_id"].as_str().is_none_or(str::is_empty);
        if let Some(previous) = self
            .approved
            .get(&call.id)
            .or_else(|| self.denied.get(&call.id))
        {
            if previous != &call {
                return Err(Error::Protocol(
                    "Claude changed an authorization request".into(),
                ));
            }
            let allowed = eligible
                && self.approved.contains_key(&call.id)
                && !self.cancel.load(Ordering::Acquire)
                && !self.signals.canceled.lock().unwrap().contains(id)
                && !self.signals.read_closed.load(Ordering::Acquire);
            return Ok(
                json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":if allowed {"allow"} else {"deny"}}}),
            );
        }
        let flag = Arc::new(AtomicBool::new(
            self.signals.canceled.lock().unwrap().contains(id)
                || self.cancel.load(Ordering::Acquire)
                || self.signals.read_closed.load(Ordering::Acquire),
        ));
        self.signals
            .pending
            .lock()
            .unwrap()
            .insert(id.into(), Arc::clone(&flag));
        let result = if eligible {
            self.host.approve(&call, &flag)
        } else {
            Ok(Err(DENIED))
        };
        self.signals.pending.lock().unwrap().remove(id);
        let cancelled = flag.load(Ordering::Acquire) || self.cancel.load(Ordering::Acquire);
        let denied = match result {
            Ok(Ok(())) if !cancelled => None,
            Ok(Ok(())) | Err(Error::Cancelled) => Some(DENIED),
            Ok(Err(reason)) => Some(reason),
            Err(error) => return Err(error),
        };
        if denied.is_none() {
            self.approved.insert(call.id.clone(), call);
        } else if valid {
            self.denied.insert(call.id.clone(), call);
        }
        Ok(
            json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":if denied.is_none(){"allow"}else{"deny"},"permissionDecisionReason":denied.unwrap_or("approved in ev")}}),
        )
    }
    /// Claude Code repeats a refused or lost call itself, up to 10 times over
    /// some three minutes, and says so before each wait.
    fn retry(&mut self, frame: &Value) {
        let number = |key: &str| frame[key].as_u64().unwrap_or_default();
        let count = |key: &str| usize::try_from(number(key)).unwrap_or_default();
        let status = u16::try_from(number("error_status")).unwrap_or_default();
        let error = if status == 0 {
            Error::Transport("Claude Code could not reach its provider".into())
        } else {
            Error::Provider {
                status,
                code: frame["error"].as_str().unwrap_or_default().into(),
                message: "Claude Code repeats the call".into(),
                retry_after: None,
            }
        };
        self.host.progress(Progress::Retry {
            // it counts the retries, and ev the attempts.
            attempt: count("attempt") + 1,
            delay: Duration::from_millis(number("retry_delay_ms")),
            error: error.to_string(),
            limit: Some(count("max_retries") + 1),
            reason: crate::retry_reason(&error),
        });
    }
    fn stream(&mut self, event: &Value) {
        if event["type"] == "message_start" {
            self.message_id = event["message"]["id"].as_str().unwrap_or_default().into();
        }
        if event["content_block"]["type"] == "thinking" {
            self.saw_thinking = true;
            self.host.progress(Progress::Thinking);
        }
        if event["type"] != "content_block_delta" {
            return;
        }
        let delta = &event["delta"];
        if delta["type"] == "text_delta"
            && let Some(text) = delta["text"].as_str()
        {
            self.streamed
                .entry((
                    self.message_id.clone(),
                    event["index"].as_u64().unwrap_or_default(),
                ))
                .or_default()
                .push_str(text);
            self.host.progress(Progress::Text(text.into()));
        }
        if delta["type"] == "thinking_delta"
            && let Some(thinking) = delta["thinking"].as_str()
            && !thinking.is_empty()
        {
            self.saw_thinking = true;
            self.host.progress(Progress::Reasoning(thinking.into()));
        }
    }
    fn message(&mut self, kind: &str, message: &Value) -> Result<(), Error> {
        let id = message["id"].as_str().unwrap_or_default();
        if let Some(content) = message["content"].as_array() {
            for block in content {
                let next = self.blocks.entry(id.into()).or_default();
                let index = *next;
                *next += 1;
                self.block(kind, id, index, block)?;
            }
        }
        Ok(())
    }
    fn proposal(&mut self, block: &Value) -> Result<(), Error> {
        let call = ToolCall {
            id: block["id"].as_str().unwrap_or_default().into(),
            name: block["name"].as_str().unwrap_or_default().into(),
            arguments: block["input"].clone(),
        };
        if call.id.is_empty() || call.name.is_empty() || !call.arguments.is_object() {
            return Err(Error::Protocol(
                "Claude proposed an invalid tool call".into(),
            ));
        }
        if let Some(previous) = self.proposed.get(&call.id) {
            return if previous == &call {
                Ok(())
            } else {
                Err(Error::Protocol(
                    "Claude changed a proposed tool call".into(),
                ))
            };
        }
        if self
            .approved
            .get(&call.id)
            .or_else(|| self.denied.get(&call.id))
            .is_some_and(|decision| decision != &call)
        {
            return Err(Error::Protocol(
                "Claude used a tool without matching ev approval".into(),
            ));
        }
        // Claude announces intent before requesting PreToolUse authorization.
        self.proposed.insert(call.id.clone(), call.clone());
        self.host.activity(&call.name);
        self.host.record(
            Message {
                role: "assistant".into(),
                tool_calls: vec![call],
                ..Message::default()
            },
            false,
        )?;
        Ok(())
    }
    fn block(
        &mut self,
        kind: &str,
        message_id: &str,
        index: u64,
        block: &Value,
    ) -> Result<(), Error> {
        match (kind, block["type"].as_str()) {
            ("assistant", Some("text")) => {
                let text = block["text"].as_str().unwrap_or_default();
                if text.is_empty() {
                    return Ok(());
                }
                let previous = self
                    .streamed
                    .remove(&(message_id.into(), index))
                    .unwrap_or_default();
                let remainder = text.strip_prefix(&previous).unwrap_or(text);
                if !remainder.is_empty() {
                    self.host.progress(Progress::Text(remainder.into()));
                }
                self.host.record(
                    Message {
                        role: "assistant".into(),
                        text: text.into(),
                        ..Message::default()
                    },
                    false,
                )?;
            }
            ("assistant", Some("tool_use")) => {
                self.proposal(block)?;
            }
            ("user", Some("tool_result")) => {
                let call_id = block["tool_use_id"].as_str().unwrap_or_default();
                if self.seen.contains(&format!("result:{call_id}")) {
                    return Ok(());
                }
                let failed = block["is_error"] == true;
                let authorized = self.proposed.get(call_id).is_some_and(|call| {
                    self.approved.get(call_id) == Some(call)
                        || self.denied.get(call_id) == Some(call) && failed
                });
                // claude code rejects some input before PreToolUse, such as an
                // edit whose old_string is missing. ending the turn would hide
                // that error and the model repeats the call; an undecided
                // success or a result after any hook still fails closed.
                let rejected = failed
                    && self.proposed.contains_key(call_id)
                    && !self.seen.contains(&format!("hook:{call_id}"));
                if !authorized && !rejected {
                    return Err(Error::Protocol(
                        "Claude returned an unapproved tool result".into(),
                    ));
                }
                let mut text = block_text(&block["content"]);
                if rejected {
                    // a late hook for this call is denied without asking the host.
                    self.denied
                        .insert(call_id.into(), self.proposed[call_id].clone());
                    // an error does not prove the tool never ran, so say who decided.
                    text = format!("ev never authorized this call; Claude Code reported: {text}");
                }
                self.seen.insert(format!("result:{call_id}"));
                self.host.record(
                    Message {
                        role: "tool".into(),
                        text: cap_result(text),
                        tool_call_id: call_id.into(),
                        ..Message::default()
                    },
                    block["is_error"].as_bool().unwrap_or(false),
                )?;
            }
            _ => {}
        }
        Ok(())
    }
}
/// The text of a message's or a tool result's content.
fn block_text(content: &Value) -> String {
    content.as_str().map_or_else(
        || {
            content
                .as_array()
                .map(|parts| parts.iter().filter_map(|p| p["text"].as_str()).collect())
                .unwrap_or_default()
        },
        str::to_owned,
    )
}
/// Why a turn failed: what Claude Code `said` of a failed call, or its result.
fn failure(frame: &Value, said: &str) -> String {
    if frame["terminal_reason"] == "prompt_too_long" {
        // ev sends the history as one message, which Claude Code can't compact.
        return "the conversation no longer fits this model; start a new session or fork from an earlier message".into();
    }
    [said, frame["result"].as_str().unwrap_or_default()]
        .into_iter()
        .map(|reason| reason[..reason.floor_char_boundary(2048)].trim())
        .find(|reason| !reason.is_empty())
        .unwrap_or("inspect the recorded transcript and check claude auth status")
        .into()
}
fn result(frame: &Value, said: &str) -> Result<Usage, Error> {
    let usage = &frame["usage"];
    let counts = [
        "input_tokens",
        "output_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
    ]
    .map(|key| usage[key].as_i64().unwrap_or_default());
    let reasoning = usage["output_tokens_details"]["thinking_tokens"]
        .as_i64()
        .unwrap_or_default();
    let cost = frame["total_cost_usd"].as_f64().unwrap_or_default();
    if counts.iter().any(|n| *n < 0) || reasoning < 0 || !cost.is_finite() || cost < 0.0 {
        return Err(Error::Protocol(
            "Claude returned invalid token usage or cost".into(),
        ));
    }
    let input = counts[0]
        .checked_add(counts[2])
        .and_then(|n| n.checked_add(counts[3]))
        .ok_or_else(|| Error::Protocol("Claude token usage exceeds its limit".into()))?;
    let usage = Usage {
        input_tokens: input,
        output_tokens: counts[1],
        cached_input_tokens: counts[2],
        cache_write_tokens: counts[3],
        reasoning_tokens: reasoning,
        cost_usd: cost,
    };
    if frame["is_error"].as_bool() == Some(true) || frame["subtype"].as_str() != Some("success") {
        return Err(
            Error::Protocol(format!("Claude turn failed: {}", failure(frame, said)))
                .with_usage(usage),
        );
    }
    Ok(usage)
}
fn cap_result(text: String) -> String {
    const LIMIT: usize = 64 << 10;
    const MARKER: &str = "\n[tool result truncated]\n";
    if text.len() <= LIMIT {
        return text;
    }
    let half = (LIMIT - MARKER.len()) / 2;
    let first = text.floor_char_boundary(half);
    let last = text.ceil_char_boundary(text.len() - half);
    format!("{}{MARKER}{}", &text[..first], &text[last..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::Host;
    #[derive(Default)]
    struct TestHost {
        messages: Vec<Message>,
        text: String,
        approvals: usize,
        /// The reason the host denies every call with.
        deny: Option<&'static str>,
        failures: Vec<bool>,
        reasoning: Vec<String>,
        retries: Vec<(usize, Option<usize>, Duration, ev_protocol::RetryReason)>,
        retry_errors: Vec<String>,
    }
    impl Host for TestHost {
        fn progress(&mut self, p: Progress) {
            if let Progress::Reasoning(text) = &p {
                self.reasoning.push(text.clone());
            }
            if let Progress::Retry {
                attempt,
                delay,
                error,
                limit,
                reason,
            } = &p
            {
                self.retries.push((*attempt, *limit, *delay, *reason));
                self.retry_errors.push(error.clone());
            }
            if let Progress::Text(text) = p {
                self.text.push_str(&text);
            }
        }
        fn record(&mut self, m: Message, failed: bool) -> Result<(), Error> {
            self.failures.push(failed);
            self.messages.push(m);
            Ok(())
        }
        fn approve(
            &mut self,
            _: &ToolCall,
            _: &AtomicBool,
        ) -> Result<Result<(), &'static str>, Error> {
            self.approvals += 1;
            Ok(self.deny.map_or(Ok(()), Err))
        }
    }
    fn run(frames: Vec<Value>) -> (TestHost, Vec<u8>) {
        let (host, writer, result) = try_run(frames, false);
        result.unwrap();
        (host, writer)
    }
    fn try_run(frames: Vec<Value>, deny: bool) -> (TestHost, Vec<u8>, Result<(), Error>) {
        let mut writer = Vec::new();
        let mut host = TestHost {
            deny: deny.then_some(DENIED),
            ..TestHost::default()
        };
        let result = consume(&mut host, &mut writer, frames);
        (host, writer, result)
    }
    fn consume(host: &mut TestHost, writer: &mut Vec<u8>, frames: Vec<Value>) -> Result<(), Error> {
        let signals = Signals::default();
        let cancel = AtomicBool::new(false);
        let mut p = Protocol::new(writer, host, &signals, &cancel, Value::Null);
        p.initialized = true;
        frames
            .into_iter()
            .try_for_each(|frame| p.consume(&frame).map(|_| ()))
    }
    #[test]
    fn a_denial_gives_claude_the_hosts_reason() {
        let mut host = TestHost {
            deny: Some("this session is read-only"),
            ..TestHost::default()
        };
        let mut writer = Vec::new();
        consume(&mut host, &mut writer, vec![proposal(), hook()]).unwrap();
        let answer: Value = serde_json::from_slice(&writer).unwrap();
        let decision = &answer["response"]["response"]["hookSpecificOutput"];
        assert_eq!(decision["permissionDecision"], "deny");
        assert_eq!(
            decision["permissionDecisionReason"],
            "this session is read-only"
        );
        // a denied call still accepts only an error result.
        assert!(consume(&mut host, &mut writer, vec![tool_result(false)]).is_err());
    }
    #[test]
    fn claude_codes_own_retries_are_shown_like_ev_s() {
        use ev_protocol::RetryReason;
        let retry = |attempt: u64, status: Value, error: &str| json!({"type":"system","subtype":"api_retry","attempt":attempt,"max_retries":10,"retry_delay_ms":1093,"error_status":status,"error":error});
        let (host, _) = run(vec![
            json!({"type":"system","subtype":"status","status":"requesting"}),
            retry(1, json!(529), "overloaded"),
            retry(2, json!(401), "authentication_failed"),
            retry(3, Value::Null, "unknown"),
        ]);
        let delay = Duration::from_millis(1093);
        assert_eq!(
            host.retries,
            [
                (2, Some(11), delay, RetryReason::Overloaded),
                (3, Some(11), delay, RetryReason::Http(401)),
                (4, Some(11), delay, RetryReason::Transport),
            ]
        );
        assert_eq!(
            host.retry_errors[1],
            "provider HTTP 401 (authentication_failed): Claude Code repeats the call"
        );
    }
    #[test]
    fn readable_thinking_deltas_never_export_signatures() {
        let (host, _) = run(vec![
            json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":" \n"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"readable"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"signature_delta","signature":"PRIVATE_SIGNATURE"}}}),
        ]);
        assert_eq!(host.reasoning, [" \n", "readable"]);
        assert_eq!(host.messages, [] as [Message; 0]);
        assert_eq!(host.text, "");
    }

    #[test]
    fn split_message_envelopes_keep_stream_block_identity_after_thinking() {
        let (host, _) = run(vec![
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"hi"}}}),
            json!({"type":"assistant","uuid":"thinking","message":{"id":"m","content":[{"type":"thinking"}]}}),
            json!({"type":"assistant","uuid":"text","message":{"id":"m","content":[{"type":"text","text":"hi there"}]}}),
        ]);
        assert_eq!(host.text, "hi there");
        assert_eq!(host.messages.len(), 1);
    }
    #[test]
    fn repeated_call_and_result_frames_are_recorded_once_and_user_text_is_not_assistant() {
        let hook = json!({"type":"control_request","request_id":"r","request":{"subtype":"hook_callback","callback_id":"ev-before-tool","tool_use_id":"c","input":{"hook_event_name":"PreToolUse","tool_name":"Read","tool_input":{}}}});
        let call = json!({"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"c","name":"Read","input":{}}]}});
        let result = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c","content":"observed"},{"type":"text","text":"not an assistant answer"}]}});
        let (host, _) = run(vec![hook, call.clone(), call, result.clone(), result]);
        assert_eq!(host.approvals, 1);
        assert_eq!(host.messages.len(), 2);
        assert_eq!(host.messages[1].text, "observed");
        assert_eq!(host.text, "");
    }
    fn proposal() -> Value {
        json!({"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"c","name":"Read","input":{}}]}})
    }
    fn hook() -> Value {
        json!({"type":"control_request","request_id":"r","request":{"subtype":"hook_callback","callback_id":"ev-before-tool","tool_use_id":"c","input":{"hook_event_name":"PreToolUse","tool_name":"Read","tool_input":{}}}})
    }
    fn tool_result(failed: bool) -> Value {
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c","content":"result","is_error":failed}]}})
    }
    #[test]
    fn proposal_before_hook_and_repeated_hook_approve_once() {
        let (host, _) = run(vec![proposal(), hook(), hook(), tool_result(false)]);
        assert_eq!(host.approvals, 1);
        assert_eq!(host.messages.len(), 2);
    }
    #[test]
    fn denied_calls_accept_only_error_results_in_both_orders() {
        for frames in [vec![proposal(), hook()], vec![hook(), proposal()]] {
            for failed in [false, true] {
                let mut frames = frames.clone();
                frames.push(tool_result(failed));
                let (host, _, result) = try_run(frames, true);
                assert_eq!(result.is_ok(), failed);
                assert_eq!(host.approvals, 1);
                assert_eq!(host.messages.len(), if failed { 2 } else { 1 });
                if failed {
                    assert_eq!(host.failures, vec![false, true]);
                }
            }
        }
    }
    #[test]
    fn policy_denial_records_error_and_continues_without_host_approval() {
        let mut proposal = proposal();
        proposal["message"]["content"][0]["name"] = json!("Agent");
        let mut hook = hook();
        hook["request"]["input"]["tool_name"] = json!("Agent");
        let (host, _) = run(vec![
            proposal,
            hook.clone(),
            hook,
            tool_result(true),
            json!({"type":"assistant","message":{"id":"next","content":[{"type":"text","text":"continuing"}]}}),
        ]);
        assert_eq!(host.approvals, 0);
        assert_eq!(host.failures, vec![false, true, false]);
        assert_eq!(host.text, "continuing");
    }
    #[test]
    fn repeated_denial_does_not_reprompt() {
        let (host, _, result) = try_run(vec![proposal(), hook(), hook(), tool_result(true)], true);
        result.unwrap();
        assert_eq!(host.approvals, 1);
        assert_eq!(host.failures, vec![false, true]);
    }
    #[test]
    fn proposals_and_error_results_do_not_grant_authority() {
        for frames in [
            vec![tool_result(true)],
            vec![proposal(), tool_result(false)],
        ] {
            let (_, _, result) = try_run(frames, false);
            assert!(result.is_err());
        }
    }
    #[test]
    fn invalid_edit_input_error_reaches_the_model_and_the_turn_continues() {
        // claude code validates edit input before PreToolUse, so no hook arrives.
        let edit = json!({"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"c","name":"Edit","input":{"file_path":"/w/a.rs","old_string":"        .child(","new_string":"x"}}]}});
        let error = "<tool_use_error>String to replace not found in file.\nString:         .child(</tool_use_error>";
        let mut late_hook = hook();
        late_hook["request"]["input"]["tool_name"] = json!("Edit");
        late_hook["request"]["input"]["tool_input"] =
            edit["message"]["content"][0]["input"].clone();
        let result = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c","content":error,"is_error":true}]}});
        let (host, writer) = run(vec![
            edit,
            result.clone(),
            result,
            late_hook,
            json!({"type":"assistant","message":{"id":"next","content":[{"type":"text","text":"retrying"}]}}),
        ]);
        // the late hook is denied without asking the host.
        assert_eq!(host.approvals, 0);
        let reply: Value = serde_json::from_slice(&writer).unwrap();
        assert_eq!(
            reply["response"]["response"]["hookSpecificOutput"]["permissionDecision"],
            "deny"
        );
        assert_eq!(host.failures, vec![false, true, false]);
        assert_eq!(
            host.messages[1].text,
            format!("ev never authorized this call; Claude Code reported: {error}")
        );
        assert_eq!(host.text, "retrying");
    }
    #[test]
    fn conflicting_proposals_and_decisions_fail_closed() {
        let mut changed_proposal = proposal();
        changed_proposal["message"]["content"][0]["input"] = json!({"changed":true});
        for frames in [
            vec![proposal(), changed_proposal.clone()],
            vec![hook(), changed_proposal],
        ] {
            assert!(try_run(frames, false).2.is_err());
        }
        let mut changed_hook = hook();
        changed_hook["request"]["input"]["tool_input"] = json!({"changed":true});
        let (host, reply, result) = try_run(
            vec![proposal(), changed_hook.clone(), tool_result(true)],
            false,
        );
        assert_eq!(host.approvals, 0);
        assert!(String::from_utf8(reply).unwrap().contains("deny"));
        // the hook arrived, so the error result is not a claude code rejection.
        assert!(
            matches!(&result, Err(Error::Protocol(m)) if m == "Claude returned an unapproved tool result"),
            "{result:?}"
        );
        assert!(try_run(vec![hook(), changed_hook], false).2.is_err());
    }
    #[test]
    fn nested_tool_hook_cannot_reuse_full_access_host_authority() {
        let (host, reply) = run(vec![
            json!({"type":"control_request","parent_tool_use_id":"native-child","request_id":"r","request":{"subtype":"hook_callback","callback_id":"ev-before-tool","tool_use_id":"c","input":{"hook_event_name":"PreToolUse","tool_name":"Read","tool_input":{}}}}),
        ]);
        assert_eq!(host.approvals, 0);
        assert!(String::from_utf8(reply).unwrap().contains("deny"));
    }
    #[test]
    fn nested_permission_cannot_reuse_an_approved_parent_call() {
        let (host, reply) = run(vec![
            json!({"type":"control_request","request_id":"parent","request":{"subtype":"hook_callback","callback_id":"ev-before-tool","tool_use_id":"c","input":{"hook_event_name":"PreToolUse","tool_name":"Read","tool_input":{}}}}),
            json!({"type":"control_request","parent_tool_use_id":"native-child","request_id":"nested","request":{"subtype":"can_use_tool","tool_use_id":"c","tool_name":"Read","input":{}}}),
        ]);
        assert_eq!(host.approvals, 1);
        let frames = String::from_utf8(reply).unwrap();
        let last: Value = serde_json::from_str(frames.lines().last().unwrap()).unwrap();
        assert_eq!(last["response"]["request_id"], "nested");
        assert_eq!(last["response"]["response"]["behavior"], "deny");
    }
    #[test]
    fn a_failed_call_gives_the_turn_its_reason_and_no_answer() {
        let failed = |said: &str, error: Value, result: Value| {
            let (host, _, outcome) = try_run(
                vec![
                    json!({"type":"assistant","error":error,"message":{"id":"m","model":"<synthetic>","content":[{"type":"text","text":said}]}}),
                    result,
                ],
                false,
            );
            assert_eq!(host.messages, [] as [Message; 0]);
            assert_eq!(host.text, "");
            outcome.unwrap_err().to_string()
        };
        let low = "Credit balance is too low";
        let result = json!({"type":"result","subtype":"success","is_error":true,"result":low});
        assert_eq!(
            failed(low, json!("billing_error"), result.clone()),
            "Claude turn failed: Credit balance is too low"
        );
        assert_eq!(
            failed("Not logged in", json!("authentication_failed"), result),
            "Claude turn failed: Not logged in; run claude auth login"
        );
        assert_eq!(
            failed(
                "Prompt is too long",
                json!("invalid_request"),
                json!({"type":"result","subtype":"success","is_error":true,"terminal_reason":"prompt_too_long"})
            ),
            "Claude turn failed: the conversation no longer fits this model; start a new session or fork from an earlier message"
        );
        let (_, _, unexplained) = try_run(
            vec![json!({"type":"result","subtype":"error_during_execution","is_error":true})],
            false,
        );
        assert_eq!(
            unexplained.unwrap_err().to_string(),
            "Claude turn failed: inspect the recorded transcript and check claude auth status"
        );
    }
    #[test]
    fn failed_results_retain_usage_and_missing_success_marker_fails() {
        let failed=result(&json!({"type":"result","subtype":"error_max_turns","is_error":true,"usage":{"input_tokens":5,"output_tokens":2,"cache_read_input_tokens":3},"total_cost_usd":0.5}), "").unwrap_err();
        assert_eq!(failed.usage().input_tokens, 8);
        assert_eq!(failed.usage().cost_usd, 0.5);
        let usage = result(&json!({"subtype":"success","usage":{"input_tokens":5,"output_tokens":2,"cache_read_input_tokens":30,"cache_creation_input_tokens":40}}), "").unwrap();
        assert_eq!(
            (
                usage.input_tokens,
                usage.cached_input_tokens,
                usage.cache_write_tokens
            ),
            (75, 30, 40)
        );
        assert!(result(&json!({"type":"result"}), "").is_err());
        assert!(
            result(
                &json!({"subtype":"success","usage":{"input_tokens":-1}}),
                ""
            )
            .is_err()
        );
    }
    #[test]
    fn tool_result_cap_preserves_utf8_head_and_tail() {
        let text = format!("first{}last", "é".repeat(40_000));
        let capped = cap_result(text);
        assert!(capped.len() <= 64 << 10);
        assert!(capped.starts_with("first"));
        assert!(capped.ends_with("last"));
        assert!(capped.contains("truncated"));
    }
}
