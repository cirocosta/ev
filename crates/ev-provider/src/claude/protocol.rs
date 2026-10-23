use super::{Host, Signals, write};
use crate::{Error, Message, Progress, ToolCall, Usage};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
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
    pub streamed: HashMap<(String, u64), String>,
    pub message_id: String,
}
impl Protocol<'_> {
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
            .is_some_and(|id| !self.seen.insert(id.into()))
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
            "control_request" => self.control(frame)?,
            "stream_event" => self.stream(&frame["event"]),
            "assistant" | "user" => self.message(&frame["message"])?,
            "result" => return result(frame).map(Some),
            _ => {}
        }
        Ok(None)
    }
    fn control(&mut self, frame: &Value) -> Result<(), Error> {
        let id = frame["request_id"].as_str().unwrap_or_default();
        let request = &frame["request"];
        let response = if request["subtype"] == "hook_callback" {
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
        self.approved.remove(&call.id);
        let valid = request["callback_id"] == "ev-before-tool"
            && input["hook_event_name"] == "PreToolUse"
            && !call.id.is_empty()
            && !call.name.is_empty()
            && !["Agent", "Task"].contains(&call.name.as_str())
            && input["agent_id"].as_str().is_none_or(str::is_empty)
            && call.arguments.is_object();
        let flag = Arc::new(AtomicBool::new(
            self.signals.canceled.lock().unwrap().contains(id)
                || self.cancel.load(Ordering::Acquire),
        ));
        self.signals
            .pending
            .lock()
            .unwrap()
            .insert(id.into(), Arc::clone(&flag));
        let result = if valid {
            self.host.approve(&call, &flag)
        } else {
            Ok(false)
        };
        self.signals.pending.lock().unwrap().remove(id);
        let allowed = match result {
            Ok(allowed) => allowed,
            Err(Error::Cancelled) => false,
            Err(error) => return Err(error),
        } && !flag.load(Ordering::Acquire)
            && !self.cancel.load(Ordering::Acquire);
        if allowed {
            self.approved.insert(call.id.clone(), call);
        }
        Ok(
            json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":if allowed{"allow"}else{"deny"},"permissionDecisionReason":if allowed{"approved in ev"}else{"ev denied this tool call; do not retry it unchanged"}}}),
        )
    }
    fn stream(&mut self, event: &Value) {
        if event["type"] == "message_start" {
            self.message_id = event["message"]["id"].as_str().unwrap_or_default().into();
        }
        if event["type"] != "content_block_delta" {
            return;
        }
        let delta = &event["delta"];
        if let Some(text) = delta["text"].as_str() {
            self.streamed
                .entry((
                    self.message_id.clone(),
                    event["index"].as_u64().unwrap_or_default(),
                ))
                .or_default()
                .push_str(text);
            self.host.progress(Progress::Text(text.into()));
        }
        if delta["type"] == "thinking_delta" || delta["type"] == "signature_delta" {
            self.host.progress(Progress::Thinking);
        }
    }
    fn message(&mut self, message: &Value) -> Result<(), Error> {
        let id = message["id"].as_str().unwrap_or_default();
        if let Some(content) = message["content"].as_array() {
            for (index, block) in content.iter().enumerate() {
                self.block(id, index as u64, block)?;
            }
        }
        Ok(())
    }
    fn block(&mut self, message_id: &str, index: u64, block: &Value) -> Result<(), Error> {
        match block["type"].as_str() {
            Some("text") => {
                let text = block["text"].as_str().unwrap_or_default();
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
            Some("tool_use") => {
                let call = ToolCall {
                    id: block["id"].as_str().unwrap_or_default().into(),
                    name: block["name"].as_str().unwrap_or_default().into(),
                    arguments: block["input"].clone(),
                };
                if self.approved.get(&call.id) != Some(&call) {
                    return Err(Error::Protocol(
                        "Claude used a tool without matching ev approval".into(),
                    ));
                }
                self.host.activity(&call.name);
                self.host.record(
                    Message {
                        role: "assistant".into(),
                        tool_calls: vec![call],
                        ..Message::default()
                    },
                    false,
                )?;
            }
            Some("tool_result") => {
                let call_id = block["tool_use_id"].as_str().unwrap_or_default();
                if !self.approved.contains_key(call_id) {
                    return Err(Error::Protocol(
                        "Claude returned an unapproved tool result".into(),
                    ));
                }
                let text = block["content"].as_str().map_or_else(
                    || {
                        block["content"]
                            .as_array()
                            .map(|parts| parts.iter().filter_map(|p| p["text"].as_str()).collect())
                            .unwrap_or_default()
                    },
                    str::to_owned,
                );
                self.host.record(
                    Message {
                        role: "tool".into(),
                        text,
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
fn result(frame: &Value) -> Result<Usage, Error> {
    if frame["is_error"].as_bool() == Some(true)
        || frame["subtype"].as_str().is_some_and(|s| s != "success")
    {
        return Err(Error::Protocol(
            "Claude turn failed; inspect the recorded transcript".into(),
        ));
    }
    let usage = &frame["usage"];
    Ok(Usage {
        input_tokens: usage["input_tokens"].as_i64().unwrap_or_default()
            + usage["cache_read_input_tokens"]
                .as_i64()
                .unwrap_or_default()
            + usage["cache_creation_input_tokens"]
                .as_i64()
                .unwrap_or_default(),
        output_tokens: usage["output_tokens"].as_i64().unwrap_or_default(),
        cached_input_tokens: usage["cache_read_input_tokens"]
            .as_i64()
            .unwrap_or_default(),
        reasoning_tokens: usage["output_tokens_details"]["thinking_tokens"]
            .as_i64()
            .unwrap_or_default(),
        cost_usd: frame["total_cost_usd"].as_f64().unwrap_or_default(),
    })
}
