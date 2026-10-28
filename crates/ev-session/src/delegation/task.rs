//! A delegation observes its accepted task, independently of later human turns.
use super::{Value, json, text};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Outcome {
    pub status: String,
    pub text: String,
}
pub(super) struct Task {
    input: String,
    cursor: usize,
    current: String,
    pub turn: Option<String>,
    text: String,
    pub outcome: Option<Outcome>,
    calls: BTreeMap<String, (String, String)>,
    activities: Vec<Value>,
}
impl Task {
    pub fn new(input: String) -> Self {
        Self {
            input,
            cursor: 0,
            current: String::new(),
            turn: None,
            text: String::new(),
            outcome: None,
            calls: BTreeMap::new(),
            activities: Vec::new(),
        }
    }
    /// Follow the child's journal lines from the last observed one.
    #[cfg(test)]
    pub fn observe(&mut self, lines: &[bytes::Bytes]) {
        let (end, unobserved) = self.unobserved(lines);
        self.follow(end, &unobserved);
    }
    /// The child's journal lines from the last observed one, and where
    /// they end: copies that share the journal's bytes, so the caller
    /// can release the child's lock before decoding them.
    pub fn unobserved(&self, lines: &[bytes::Bytes]) -> (usize, Vec<bytes::Bytes>) {
        if self.outcome.is_some() {
            return (self.cursor, Vec::new());
        }
        (lines.len(), lines[self.cursor.min(lines.len())..].to_vec())
    }
    /// Follow `lines`, from [`Self::unobserved`], up to `end`.
    pub fn follow(&mut self, end: usize, lines: &[bytes::Bytes]) {
        if self.outcome.is_some() {
            return;
        }
        for line in lines {
            let event = &crate::journal::decode(line);
            match text(event, "type") {
                "turn.start" => self.current = text(&event["turn_start"], "id").into(),
                "message" => self.message(&event["message"]),
                "turn.end" if self.turn.as_deref() == Some(text(&event["turn_end"], "id")) => {
                    let status = text(&event["turn_end"], "status");
                    let error = text(&event["turn_end"], "error");
                    self.outcome = Some(Outcome {
                        status: status.into(),
                        text: if self.text.is_empty() {
                            error.into()
                        } else if !error.is_empty() {
                            format!("{}\n\n{error}", self.text)
                        } else {
                            self.text.clone()
                        },
                    });
                }
                "discard"
                    if text(&event["discard"], "input") == self.input && self.turn.is_none() =>
                {
                    self.outcome = Some(Outcome {
                        status: "interrupted".into(),
                        text: format!(
                            "delegated input was discarded before execution: {}",
                            text(&event["discard"], "reason")
                        ),
                    });
                }
                "close" => {
                    self.outcome = Some(Outcome {
                        status: "interrupted".into(),
                        text: "child session closed before the delegated task finished".into(),
                    });
                }
                _ => {}
            }
            if self.outcome.is_some() {
                break;
            }
        }
        self.cursor = end;
    }
    fn message(&mut self, message: &Value) {
        if text(message, "input") == self.input && self.turn.is_none() {
            self.turn = Some(self.current.clone());
        }
        if self.turn.as_deref() != Some(self.current.as_str()) {
            return;
        }
        if text(message, "role") == "assistant" {
            if let Some(calls) = message["tool_calls"].as_array() {
                for call in calls {
                    let name = text(call, "name").to_owned();
                    let args = &call["arguments"];
                    let hint = ["command", "path", "query", "task"]
                        .into_iter()
                        .find_map(|field| args[field].as_str())
                        .unwrap_or("");
                    let hint = ev_tools::cap_at(hint, 160);
                    self.calls
                        .insert(text(call, "id").into(), (name.clone(), hint.clone()));
                    self.activities
                        .push(json!({"tool":name,"hint":hint,"failed":false}));
                }
            }
            if message["tool_calls"].as_array().is_none_or(Vec::is_empty) {
                self.text = text(message, "text").into();
            }
        } else if text(message, "role") == "tool"
            && message["failed"] == true
            && let Some((tool, hint)) = self.calls.get(text(message, "tool_call_id"))
        {
            self.activities
                .push(json!({"tool":tool,"hint":hint,"failed":true}));
        }
    }
    pub fn activities(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.activities)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn lines(records: &[Value]) -> Vec<bytes::Bytes> {
        records
            .iter()
            .map(|record| crate::journal::encode(record).unwrap().into())
            .collect()
    }
    #[test]
    fn first_task_outcome_is_stable_when_later_human_work_finishes() {
        let mut task = Task::new("accepted".into());
        task.observe(&lines(&[
        json!({"type":"turn.start","turn_start":{"id":"first"}}),json!({"type":"message","message":{"role":"user","input":"accepted","text":"task"}}),json!({"type":"message","message":{"role":"assistant","text":"original answer"}}),json!({"type":"turn.end","turn_end":{"id":"first","status":"done"}}),json!({"type":"turn.start","turn_start":{"id":"later"}}),json!({"type":"message","message":{"role":"assistant","text":"unrelated later answer"}}),json!({"type":"turn.end","turn_end":{"id":"later","status":"error"}})]));
        assert_eq!(
            task.outcome,
            Some(Outcome {
                status: "done".into(),
                text: "original answer".into()
            })
        );
    }
    #[test]
    fn discarded_accepted_input_is_terminal_without_a_turn() {
        let mut task = Task::new("accepted".into());
        task.observe(&lines(&[
            json!({"type":"discard","discard":{"input":"accepted","reason":"restart"}}),
        ]));
        assert_eq!(task.outcome.unwrap().status, "interrupted");
    }
    #[test]
    fn failed_task_retains_partial_answer_and_concrete_failure() {
        let mut task = Task::new("accepted".into());
        task.observe(&lines(&[
            json!({"type":"turn.start","turn_start":{"id":"task"}}),
            json!({"type":"message","message":{"role":"user","input":"accepted"}}),
            json!({"type":"message","message":{"role":"assistant","text":"partial progress"}}),
            json!({"type":"turn.end","turn_end":{"id":"task","status":"error","error":"provider disconnected"}}),
        ]));
        assert_eq!(
            task.outcome.unwrap().text,
            "partial progress\n\nprovider disconnected"
        );
    }
    #[test]
    fn cursor_emits_tool_activity_once_and_failed_outcomes_are_distinct() {
        let mut task = Task::new("accepted".into());
        let records = vec![
            json!({"type":"turn.start","turn_start":{"id":"first"}}),
            json!({"type":"message","message":{"role":"user","input":"accepted"}}),
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"read","name":"read_file","arguments":{"path":"file"}}]}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"read","failed":true}}),
        ];
        task.observe(&lines(&records));
        let activities = task.activities();
        assert_eq!(activities.len(), 2);
        assert_eq!(activities[0]["tool"], "read_file");
        assert_eq!(activities[1]["failed"], true);
        task.observe(&lines(&records));
        assert_eq!(task.activities().len(), 0);
    }
}
