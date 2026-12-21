use crate::{Error, controller::Update};
use ev_protocol::authority::text;
use serde_json::Value;
use std::collections::HashMap;

const INTERRUPTED: &str =
    "The session's work was interrupted before it finished. Do not claim success.";

#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub id: String,
    pub input: String,
    pub revision: u64,
}
struct ReceivedRequest {
    request: Request,
    children: Vec<String>,
}
#[derive(Default)]
pub(crate) struct Tracker {
    state: ev_protocol::authority::AuthoritativeState,
    live: bool,
    pending: HashMap<String, Request>,
    turn: Vec<ReceivedRequest>,
    waiting: Vec<ReceivedRequest>,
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
            "turn.start" => self.answer.clear(),
            "delegation" => self.delegation_changed(&event["delegation"], &mut output),
            "message"=>{let message=&event["message"];match text(message,"role"){
                "user" => self.receive_user_message(message, &mut output),
                "assistant"=>{let calls=message["tool_calls"].as_array();if !text(message,"text").is_empty()&&calls.is_none_or(Vec::is_empty)&&message["interrupted"]!=true{self.answer=text(message,"text").into();}for call in calls.into_iter().flatten(){self.calls.insert(text(call,"id").into(),text(call,"name").into());self.progress(&mut output,&format!("Session tool {} started. This is progress, not a final result.",text(call,"name")));}},
                "tool"=>{let name=self.calls.remove(text(message,"tool_call_id")).unwrap_or_default();self.progress(&mut output,&format!("Session tool {name} {}. This is progress, not a final result.",if message["failed"]==true{"failed"}else{"finished"}));},_=>{}}},
            "compact"=>self.progress(&mut output,"The session is compacting its context before it continues. This is progress, not a final result; do not repeat the pending request."),
            "discard"=>{if let Some(request)=self.pending.remove(text(&event["discard"],"input")){output.push(tracked(&request,"failed",true,&format!("The session dropped the request: {}. Do not claim it was done.",text(&event["discard"],"reason"))));}},
            "turn.end"=>self.end(&mut output,&event["turn_end"]),
            "close"=>return Err("the session was closed".into()),_=>{}}
        Ok(output)
    }
    fn receive_user_message(&mut self, message: &Value, output: &mut Vec<Tracked>) {
        if let Some(request) = self.pending.remove(text(message, "input")) {
            self.answer.clear();
            output.push(tracked(
                &request,
                "running",
                false,
                "The session started working on the request. A final result is still pending.",
            ));
            // A transcript correction has a new input but still depends on
            // the children launched for this request earlier in the turn.
            if let Some(entry) = self
                .turn
                .iter_mut()
                .find(|entry| entry.request.id == request.id)
            {
                if request.revision > entry.request.revision {
                    entry.request = request;
                }
            } else {
                self.turn.push(ReceivedRequest {
                    request,
                    children: Vec::new(),
                });
            }
        }
        let child = text(message, "delegation");
        if !child.is_empty() {
            // This turn received a model-visible result for a specific
            // child. Unrelated turns must not pick up suspended requests.
            let before = self.turn.len();
            self.turn.extend(
                self.waiting
                    .extract_if(.., |entry| entry.children.iter().any(|id| id == child)),
            );
            if self.turn.len() != before {
                self.answer.clear();
            }
        }
    }

    fn delegation_changed(&mut self, delegation: &Value, output: &mut Vec<Tracked>) {
        match text(delegation, "action") {
            "start" => {
                let child = text(delegation, "child");
                for entry in &mut self.turn {
                    entry.children.push(child.into());
                }
            }
            "pause" => {
                // The session interrupted delivery for all outstanding children.
                // A later input may resume a child, but not the stopped request.
                output.extend(
                    self.waiting
                        .drain(..)
                        .map(|entry| tracked(&entry.request, "failed", true, INTERRUPTED)),
                );
            }
            _ => {}
        }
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
                    .map(|entry| tracked(&entry.request, "", false, text)),
            );
        }
    }
    fn end(&mut self, output: &mut Vec<Tracked>, end: &Value) {
        let (status, answer) = match text(end, "status") {
            "interrupted" => ("failed", INTERRUPTED.into()),
            "error" | "failed" => (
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
            let view = &self.state.view;
            for mut entry in self.turn.drain(..) {
                if text(end, "status") == "done" {
                    entry.children.retain(|child| {
                        view.delegation(child).is_some_and(|value| {
                            !value.paused && (!value.terminal() || !value.delivered)
                        })
                    });
                    if !entry.children.is_empty() {
                        output.push(tracked(&entry.request, "", false,
                            "The session handed work to subagents and waits for their results. A final result is still pending."));
                        self.waiting.push(entry);
                        continue;
                    }
                }
                output.push(tracked(&entry.request, status, true, &answer));
            }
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

    struct Scenario {
        tracker: Tracker,
        seq: u64,
    }

    impl Scenario {
        fn new() -> Self {
            let mut s = Self {
                tracker: Tracker::default(),
                seq: 0,
            };
            s.apply(
                "session",
                "session",
                json!({
                    "id": "a".repeat(32), "cwd": "/work",
                    "settings": {"provider": "codex", "model": "m"}
                }),
            );
            s.tracker.apply(&json!({"type":"live"})).unwrap();
            s
        }

        fn apply(&mut self, kind: &str, key: &str, payload: Value) -> Vec<Tracked> {
            self.seq += 1;
            self.tracker
                .apply(&event(self.seq, kind, key, payload))
                .unwrap()
        }

        fn queue_voice(&mut self) {
            self.tracker.track(Request {
                id: "spoken".into(),
                input: "input".into(),
                revision: 1,
            });
            self.apply(
                "input",
                "input",
                json!({"id":"input","text":"work","mode":"steer"}),
            );
        }

        fn deliver_voice(&mut self) {
            self.apply(
                "message",
                "message",
                json!({"role":"user","text":"work","input":"input"}),
            );
        }

        fn correct_voice(&mut self, input: &str, revision: u64) {
            self.tracker.track(Request {
                id: "spoken".into(),
                input: input.into(),
                revision,
            });
            self.apply(
                "input",
                "input",
                json!({"id":input,"text":"corrected","mode":"steer"}),
            );
            self.apply(
                "message",
                "message",
                json!({"role":"user","text":"corrected","input":input}),
            );
        }

        fn start(&mut self, id: &str) {
            self.apply("turn.start", "turn_start", json!({"id":id}));
        }

        fn assistant(&mut self, answer: &str) {
            self.apply(
                "message",
                "message",
                json!({"role":"assistant","text":answer}),
            );
        }

        fn end(&mut self, id: &str) -> Vec<Tracked> {
            self.apply("turn.end", "turn_end", json!({"id":id,"status":"done"}))
        }

        fn launch(&mut self, call: &str) -> String {
            let child = ev_protocol::child_id(&"a".repeat(32), call);
            self.apply(
                "delegation",
                "delegation",
                json!({
                    "action":"start", "child":child, "call":call,
                    "task":"work", "permissions":"ask", "status":"starting"
                }),
            );
            child
        }

        fn child_done(&mut self, child: &str) {
            self.apply(
                "delegation",
                "delegation",
                json!({
                    "action":"update", "child":child,"status":"done","text":"verified"
                }),
            );
        }

        fn deliver_child(&mut self, child: &str) {
            self.apply(
                "message",
                "message",
                json!({
                    "role":"user", "delegation":child,
                    "text":format!("Subagent {child} on this machine (done):\nverified")
                }),
            );
        }
    }

    #[test]
    fn existing_background_work_does_not_delay_the_voice_answer() {
        let mut s = Scenario::new();
        s.launch("background");
        s.queue_voice();
        s.start("voice");
        s.deliver_voice();
        s.assistant("Quick answer.");
        let result = s.end("voice");

        assert_eq!(result.len(), 1);
        assert_eq!(result[0].update.id, "spoken");
        assert_eq!(result[0].update.text, "Quick answer.");
        assert!(result[0].update.final_);
    }

    #[test]
    fn a_correction_keeps_children_started_for_the_original_request() {
        let mut s = Scenario::new();
        s.queue_voice();
        s.start("voice");
        s.deliver_voice();
        let child = s.launch("related");

        s.correct_voice("correction", 2);
        s.assistant("Waiting for the result.");
        let waiting = s.end("voice");
        assert!(waiting.iter().all(|entry| !entry.update.final_));
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].update.revision, 2);

        s.child_done(&child);
        s.start("continuation");
        s.deliver_child(&child);
        s.assistant("The requested checks passed.");
        let result = s.end("continuation");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].update.id, "spoken");
        assert_eq!(result[0].update.revision, 2);
        assert_eq!(result[0].input, "correction");
        assert_eq!(result[0].update.text, "The requested checks passed.");
        assert!(result[0].update.final_);
    }

    #[test]
    fn a_late_older_correction_cannot_take_over_the_answer() {
        let mut s = Scenario::new();
        s.queue_voice();
        s.start("voice");
        s.deliver_voice();
        s.correct_voice("newer", 3);
        s.correct_voice("older", 2);
        s.assistant("Finished.");
        let result = s.end("voice");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].update.revision, 3);
        assert_eq!(result[0].input, "newer");
        assert!(result[0].update.final_);
    }

    #[test]
    fn only_dependent_child_delivery_resumes_a_waiting_voice_request() {
        let mut s = Scenario::new();
        let unrelated = s.launch("unrelated");
        s.queue_voice();
        s.start("voice");
        s.deliver_voice();
        let related = s.launch("related");
        s.assistant("Waiting for the result.");
        let result = s.end("voice");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].update.id, "spoken");
        assert!(!result[0].update.final_);

        s.child_done(&unrelated);
        s.start("unrelated");
        s.deliver_child(&unrelated);
        s.assistant("Answer for an unrelated turn.");
        let unrelated_result = s.end("unrelated");
        assert!(
            unrelated_result
                .iter()
                .all(|event| event.update.id != "spoken"),
            "an unrelated turn must not emit a result for the waiting handoff"
        );

        s.child_done(&related);
        s.start("continuation");
        s.deliver_child(&related);
        s.assistant("The requested checks passed.");
        let result = s.end("continuation");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].update.id, "spoken");
        assert_eq!(result[0].update.text, "The requested checks passed.");
        assert!(result[0].update.final_);
    }

    #[test]
    fn interrupting_delegation_delivery_finishes_the_waiting_request_once() {
        let mut s = Scenario::new();
        s.queue_voice();
        s.start("voice");
        s.deliver_voice();
        let child = s.launch("related");
        let waiting = s.end("voice");
        assert_eq!(waiting[0].update.id, "spoken");
        assert!(!waiting[0].update.final_);

        // The runtime pauses all delegations immediately before recording
        // an interrupted turn, even if the turn did not receive this child.
        s.start("unrelated");
        let mut stopped = s.apply("delegation", "delegation", json!({"action":"pause"}));
        stopped.extend(s.apply(
            "turn.end",
            "turn_end",
            json!({"id":"unrelated","status":"interrupted"}),
        ));
        let spoken: Vec<_> = stopped
            .iter()
            .filter(|entry| entry.update.id == "spoken")
            .collect();
        assert_eq!(
            spoken.len(),
            1,
            "the stopped request must not remain pending"
        );
        assert!(spoken[0].update.final_);
        assert_eq!(spoken[0].status, "failed");

        // A later input can make the child deliverable again, but cannot
        // reopen the voice request that already reported the interruption.
        s.apply(
            "input",
            "input",
            json!({"id":"later","text":"resume","mode":"steer"}),
        );
        s.child_done(&child);
        s.start("later");
        s.deliver_child(&child);
        s.assistant("A later answer.");
        assert!(
            s.end("later")
                .iter()
                .all(|entry| entry.update.id != "spoken")
        );
    }

    #[test]
    fn an_errored_continuation_does_not_report_a_successful_handoff() {
        let mut s = Scenario::new();
        s.queue_voice();
        s.start("voice");
        s.deliver_voice();
        let child = s.launch("related");
        s.end("voice");

        s.child_done(&child);
        s.start("continuation");
        s.deliver_child(&child);
        s.assistant("The requested checks passed.");
        let result = s.apply(
            "turn.end",
            "turn_end",
            json!({"id":"continuation","status":"error","error":"provider disconnected"}),
        );
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].update.id, "spoken");
        assert!(result[0].update.final_);
        assert_eq!(result[0].status, "failed");
        assert!(result[0].update.text.contains("provider disconnected"));
    }

    #[test]
    fn text_before_child_delivery_is_not_the_resumed_voice_answer() {
        let mut s = Scenario::new();
        s.queue_voice();
        s.start("voice");
        s.deliver_voice();
        let related = s.launch("related");
        s.end("voice");

        s.start("continuation");
        s.assistant("Answer before the requested result arrived.");
        s.child_done(&related);
        s.deliver_child(&related);
        let result = s.end("continuation");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].update.id, "spoken");
        assert!(result[0].update.final_);
        assert_eq!(
            result[0].update.text,
            "The session returned no final result. Do not claim the task succeeded."
        );
    }
}
