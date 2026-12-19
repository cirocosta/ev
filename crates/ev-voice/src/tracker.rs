use crate::{Error, controller::Update};
use ev_protocol::authority::text;
use serde_json::Value;
use std::collections::HashMap;
#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub id: String,
    pub input: String,
    pub revision: u64,
}
#[derive(Default)]
pub(crate) struct Tracker {
    state: ev_protocol::authority::AuthoritativeState,
    live: bool,
    pending: HashMap<String, Request>,
    turn: Vec<Request>,
    waiting: Vec<Request>,
    calls: HashMap<String, String>,
    answer: String,
}
pub(crate) struct Tracked {
    pub update: Update,
    pub input: String,
    pub status: String,
}
pub(crate) enum CorrectionTarget {
    Waiting,
    Current(String),
    Unavailable,
}

impl Tracker {
    /// Bind a correction to the durable delivery of its original input.
    pub fn correction_target(&self, input: &str) -> CorrectionTarget {
        use ev_protocol::command::InputState;
        match self.state.view.input_status(input).map(|(_, state)| state) {
            None | Some(InputState::Queued) => CorrectionTarget::Waiting,
            Some(InputState::Delivered {
                turn: Some(turn), ..
            }) if self.state.turn.as_deref() == Some(turn.as_str()) => {
                CorrectionTarget::Current(turn)
            }
            _ => CorrectionTarget::Unavailable,
        }
    }
    pub fn track(&mut self, request: Request) {
        self.pending.insert(request.input.clone(), request);
    }
    pub fn forget(&mut self, input: &str) {
        self.pending.remove(input);
    }
    pub fn apply(&mut self, event: &Value) -> Result<Vec<Tracked>, Error> {
        let kind = text(event, "type");
        if kind == "live" {
            self.live = true;
            return Ok(Vec::new());
        }
        if event["seq"].as_u64().unwrap_or_default() == 0 {
            return Ok(Vec::new());
        }
        self.state.apply(event)?;
        if !self.live {
            return Ok(Vec::new());
        }
        let mut output = Vec::new();
        match kind{
            "input"=>{if let Some(request)=self.pending.get(text(&event["input"],"id")){output.push(tracked(request,"accepted",false,"The session accepted the request into its queue. Work and a final result are still pending."));}},
            "turn.start"=>{self.turn=std::mem::take(&mut self.waiting);self.answer.clear();},
            "message"=>{let message=&event["message"];match text(message,"role"){
                "user"=>{if let Some(request)=self.pending.remove(text(message,"input")){self.answer.clear();output.push(tracked(&request,"running",false,"The session started working on the request. A final result is still pending."));self.turn.push(request);}},
                "assistant"=>{let calls=message["tool_calls"].as_array();if !text(message,"text").is_empty()&&calls.is_none_or(Vec::is_empty)&&message["interrupted"]!=true{self.answer=text(message,"text").into();}for call in calls.into_iter().flatten(){self.calls.insert(text(call,"id").into(),text(call,"name").into());self.progress(&mut output,&format!("Session tool {} started. This is progress, not a final result.",text(call,"name")));}},
                "tool"=>{let name=self.calls.remove(text(message,"tool_call_id")).unwrap_or_default();self.progress(&mut output,&format!("Session tool {name} {}. This is progress, not a final result.",if message["failed"]==true{"failed"}else{"finished"}));},_=>{}}},
            "compact"=>self.progress(&mut output,"The session is compacting its context before it continues. This is progress, not a final result; do not repeat the pending request."),
            "discard"=>{if let Some(request)=self.pending.remove(text(&event["discard"],"input")){output.push(tracked(&request,"failed",true,&format!("The session dropped the request: {}. Do not claim it was done.",text(&event["discard"],"reason"))));}},
            "turn.end"=>self.end(&mut output,&event["turn_end"]),
            "close"=>return Err("the session was closed".into()),_=>{}}
        Ok(output)
    }
    fn progress(&self, output: &mut Vec<Tracked>, text: &str) {
        if self.turn.is_empty() {
            if self.state.turn.is_some() {
                output.push(Tracked {
                    update: Update {
                        text: text.into(),
                        ..Update::default()
                    },
                    input: String::new(),
                    status: String::new(),
                });
            }
        } else {
            output.extend(
                self.turn
                    .iter()
                    .map(|request| tracked(request, "", false, text)),
            );
        }
    }
    fn end(&mut self, output: &mut Vec<Tracked>, end: &Value) {
        let working = self
            .state
            .view
            .delegations()
            .iter()
            .any(|value| !value.paused && (!value.terminal() || !value.delivered));
        if text(end, "status") == "done" && !self.turn.is_empty() && working {
            self.progress(output,"The session handed work to subagents and waits for their results. A final result is still pending.");
            self.waiting = std::mem::take(&mut self.turn);
            self.answer.clear();
            return;
        }
        let (status, answer) = match text(end, "status") {
            "interrupted" => (
                "failed",
                "The session's work was interrupted before it finished. Do not claim success."
                    .into(),
            ),
            "failed" => (
                "failed",
                format!(
                    "The session's work did not complete successfully: {}. Do not claim success or retry automatically.",
                    text(end, "error")
                ),
            ),
            _ if self.answer.is_empty() => (
                "done",
                "The session returned no final result. Do not claim the task succeeded.".into(),
            ),
            _ => ("done", self.answer.clone()),
        };
        if self.turn.is_empty() {
            output.push(Tracked {
                update: Update {
                    text: answer.clone(),
                    final_: true,
                    ..Update::default()
                },
                input: String::new(),
                status: String::new(),
            });
        } else {
            output.extend(
                self.turn
                    .drain(..)
                    .map(|request| tracked(&request, status, true, &answer)),
            );
        }
        self.answer.clear();
    }
}
fn tracked(request: &Request, status: &str, final_: bool, text: &str) -> Tracked {
    Tracked {
        update: Update {
            id: request.id.clone(),
            revision: request.revision,
            text: text.into(),
            final_,
        },
        input: request.input.clone(),
        status: status.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn event(sequence: u64, kind: &str, key: &str, payload: Value) -> Value {
        let mut value = json!({"seq":sequence,"type":kind,"time":"2026-10-23T12:00:00Z"});
        value[key] = payload;
        value
    }
    #[test]
    fn request_completion_follows_delivered_input_and_real_turn_end() {
        let mut tracker = Tracker::default();
        tracker.apply(&event(1,"session","session",json!({"id":"a".repeat(32),"cwd":"/work","settings":{"provider":"codex","model":"m"}}))).unwrap();
        tracker.apply(&json!({"type":"live"})).unwrap();
        tracker.track(Request {
            id: "request".into(),
            input: "input".into(),
            revision: 2,
        });
        let accepted = tracker
            .apply(&event(
                2,
                "input",
                "input",
                json!({"id":"input","text":"work","mode":"steer"}),
            ))
            .unwrap();
        assert_eq!(accepted[0].status, "accepted");
        tracker
            .apply(&event(3, "turn.start", "turn_start", json!({"id":"turn"})))
            .unwrap();
        let running = tracker
            .apply(&event(
                4,
                "message",
                "message",
                json!({"role":"user","text":"work","input":"input"}),
            ))
            .unwrap();
        assert_eq!(running[0].status, "running");
        tracker
            .apply(&event(
                5,
                "message",
                "message",
                json!({"role":"assistant","text":"The tests passed."}),
            ))
            .unwrap();
        let result = tracker
            .apply(&event(
                6,
                "turn.end",
                "turn_end",
                json!({"id":"turn","status":"done"}),
            ))
            .unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].status, "done");
        assert!(result[0].update.final_);
        assert_eq!(result[0].update.revision, 2);
        assert_eq!(result[0].update.text, "The tests passed.");
    }
}
