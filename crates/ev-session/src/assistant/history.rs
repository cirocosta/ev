//! recent conversation for the first model context of a new assistant journal.
use std::sync::Arc;

use ev_protocol::model::Message;
use serde_json::Value;

use crate::{Session, journal::decode, text};

const HISTORY_BYTES: usize = 24 << 10;
const MESSAGE_BYTES: usize = 8 << 10;

impl Session {
    /// derive this from committed records so an existing empty successor works
    /// too. the predecessor may have been deleted. never wake its runtime.
    pub(crate) fn previous_exchange(&self, session: &Value) -> Option<Vec<Arc<Message>>> {
        let previous = session["assistant"]["previous"].as_str()?;
        let owner = super::owner(session)?;
        let lines = self
            .manager()
            .ok()?
            .passive(previous, |summary, lines| {
                (summary.status == "closed").then(|| lines.to_vec())
            })
            .ok()??;
        let header = &decode(lines.first()?)["session"];
        if text(header, "id") != previous
            || super::owner(header)? != owner
            || header["assistant_project"] != session["assistant_project"]
            || header["assistant"]["chapter"].as_u64()?.checked_add(1)?
                != session["assistant"]["chapter"].as_u64()?
        {
            return None;
        }
        let mut messages = Vec::new();
        let mut remaining = HISTORY_BYTES;
        for line in lines.iter().rev() {
            let event = decode(line);
            if event["type"] != "message" {
                continue;
            }
            let message = &event["message"];
            let role = text(message, "role");
            // only delivered inputs and replies. harness context can also
            // use the user role. never copy replay, tools or blob references.
            match role {
                "user"
                    if !text(message, "input").is_empty()
                        && matches!(crate::peers::origin(message), "human" | "voice") => {}
                "assistant"
                    if message["phase"] != "commentary"
                        && message["interrupted"] != true
                        && message["tool_calls"].as_array().is_none_or(Vec::is_empty) => {}
                _ => continue,
            }
            let body = text(message, "text");
            if body.trim().is_empty() {
                continue;
            }
            let limit = MESSAGE_BYTES.min(remaining);
            let body = if body.len() > limit {
                format!("{}...", &body[..body.floor_char_boundary(limit - 3)])
            } else {
                body.to_owned()
            };
            remaining -= body.len();
            messages.push(Arc::new(Message {
                role: role.into(),
                text: body,
                ..Message::default()
            }));
            if remaining < 64 || messages.len() == 32 {
                break;
            }
        }
        messages.reverse();
        Some(messages)
    }
}
