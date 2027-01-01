//! What one remote child's events say about the task it was given, and the
//! evidence that a caller may act on while it is current.
use super::{CALL_TIMEOUT, ObservationFence, RemoteHandle, remote_error, task_id};
use crate::{Result, SessionError, lock};
use ev_client::{Client, Endpoint};
use ev_protocol::{Event, Input, State};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

pub(super) const TEXT_LIMIT: usize = 64 << 10;

/// A displaced replay the caller must drop outside the parent owner lock.
#[doc(hidden)]
pub struct RetiredObservation {
    pub(super) _observation: Observation,
}

#[doc(hidden)]
pub struct ObservationEvidence {
    pub(crate) result: Result<Value>,
    pub(super) revision: Option<(ObservationCell, u64)>,
    pub(super) client: Option<Client>,
}

impl ObservationEvidence {
    pub(crate) fn interrupt(
        &mut self,
        handle: &RemoteHandle,
        fence: &ObservationFence<'_>,
    ) -> Result<bool> {
        let Some(client) = self.client.take() else {
            return Ok(false);
        };
        let mut turn = None;
        let authorized = fence(&mut || {
            self.with_current(|result| {
                if let Ok(info) = result
                    && info["controller"]
                        .as_str()
                        .is_none_or(|owner| owner.is_empty() || owner == handle.client)
                {
                    turn = info["turn"].as_str().map(str::to_owned);
                }
            });
        });
        if let Some(turn) = turn.filter(|_| authorized) {
            client
                .child_interrupt(&handle.session, &turn, CALL_TIMEOUT)
                .map_err(|error| remote_error(&error))?;
            return Ok(true);
        }
        Ok(false)
    }

    // The caller holds the parent lock; never acquire it inside `use_result`.
    pub(crate) fn with_current(&self, use_result: impl FnOnce(&Result<Value>)) -> bool {
        let guard = self.revision.as_ref().map(|(cell, _)| lock(cell));
        if let (Some(current), Some((_, revision))) = (&guard, &self.revision)
            && current.revision != *revision
        {
            return false;
        }
        use_result(&self.result);
        true
    }
}

#[derive(Clone, Default)]
pub(super) struct Observation {
    pub(super) revision: u64,
    pub(super) endpoint: Option<Endpoint>,
    pub(super) state: State,
    pub(super) ended: Value,
    pub(super) text: String,
    pub(super) updated: Value,
    pub(super) task: String,
    pub(super) expected_text: Option<String>,
    pub(super) task_turn: Option<String>,
    pub(super) controller: String,
    pub(super) parent: Value,
    pub(super) activities: Vec<Value>,
    pub(super) tools: HashMap<String, Value>,
    #[cfg(test)]
    pub(super) retire_probe: RetireProbe,
}

#[cfg(test)]
#[derive(Default)]
pub(super) struct RetireProbe(pub(super) Option<Box<dyn FnOnce() + Send>>);

#[cfg(test)]
impl Clone for RetireProbe {
    fn clone(&self) -> Self {
        // the probe belongs only to the installed observation, not the fold copies.
        Self::default()
    }
}

#[cfg(test)]
impl Drop for RetireProbe {
    fn drop(&mut self) {
        if let Some(probe) = self.0.take() {
            probe();
        }
    }
}

impl Observation {
    pub(super) fn expect_task(&mut self, parent: &Value, input: &Input) -> Result<Option<Self>> {
        if let Some(expected) = &self.expected_text {
            if expected != &input.text || self.task != input.id || &self.parent != parent {
                return Err(SessionError::conflict(
                    "remote child task or parent changed for the same identity",
                ));
            }
            return Ok(None);
        }
        // a stop may have cached events before it knew the binding.
        // replay them with the binding before trusting their outcome.
        Ok(Some(std::mem::replace(
            self,
            Self {
                task: input.id.clone(),
                expected_text: Some(input.text.clone()),
                parent: parent.clone(),
                ..Default::default()
            },
        )))
    }
    pub(super) fn bind_endpoint(&mut self, endpoint: &Endpoint) {
        if self.endpoint.as_ref() != Some(endpoint) {
            // a cursor only describes the journal read from its own endpoint.
            *self = Self {
                endpoint: Some(endpoint.clone()),
                task: std::mem::take(&mut self.task),
                expected_text: self.expected_text.take(),
                parent: self.parent.take(),
                ..Default::default()
            };
        }
    }
    pub(super) fn snapshot(&mut self) -> Value {
        let state = self;
        let task_running = state.ended.is_null()
            && state.task_turn.is_some()
            && state.task_turn == state.state.turn;
        let activities = std::mem::take(&mut state.activities);
        json!({"id":state.state.session.id,"cwd":state.state.session.cwd,"parent":state.state.session.parent,"status":if state.state.closed{"closed"}else if task_running{"running"}else{"idle"},"closed":state.state.closed,"turn":if task_running{state.task_turn.clone()}else{None},"current_turn":state.state.turn,"ended":state.ended,"text":state.text,"updated":state.updated,"seq":state.state.last_seq,"controller":state.controller,"activities":activities})
    }
    pub(super) fn apply(&mut self, handle: &RemoteHandle, events: &[Value]) -> Result<()> {
        // validate the complete batch before advancing the reconnect cursor.
        let mut candidate = self.clone();
        if candidate.task.is_empty() {
            candidate.task = task_id(&handle.session);
        }
        for raw in events {
            candidate.apply_event(handle, raw)?;
        }
        *self = candidate;
        Ok(())
    }
    pub(super) fn apply_event(&mut self, handle: &RemoteHandle, raw: &Value) -> Result<()> {
        if raw["type"] == "live" {
            self.controller = raw["live"]["controller"]
                .as_str()
                .unwrap_or_default()
                .into();
            return Ok(());
        }
        let seq = raw["seq"].as_u64().unwrap_or_default();
        if seq == 0 || seq <= self.state.last_seq {
            return Ok(());
        }
        let event = Event::deserialize(raw)
            .map_err(|e| SessionError::invalid(format!("invalid remote child event: {e}")))?;
        if event.kind == "input"
            && raw["input"]["id"] == self.task
            && self.expected_text.as_ref().is_some_and(|expected| {
                raw["input"]["text"] != *expected || raw["input"]["mode"] != "queue"
            })
        {
            return Err(SessionError::conflict(
                "remote child already accepted a different task",
            ));
        }
        self.state
            .apply(&event)
            .map_err(|e| SessionError::invalid(format!("invalid remote child history: {e}")))?;
        // identity is fixed by the single session event at seq 1.
        if event.kind == ev_protocol::TYPE_SESSION {
            self.check_identity(handle)?;
        }
        if event.kind == "message" {
            self.message(handle, &raw["message"]);
        }
        // the fold verifies the end names the active turn before clearing it.
        if event.kind == "turn.end"
            && event
                .turn_end
                .as_ref()
                .is_some_and(|end| self.task_turn.as_deref() == Some(end.id.as_str()))
        {
            self.ended = raw["turn_end"].clone();
        }
        if event.kind == "discard" && raw["discard"]["input"] == self.task {
            self.ended = json!({
                "status":"interrupted",
                "error":format!(
                    "delegated input was discarded before execution: {}",
                    raw["discard"]["reason"].as_str().unwrap_or_default()
                )
            });
        }
        if event.kind == "close" && self.ended.is_null() {
            self.ended =
                json!({"status":"interrupted","error":"child closed before task completion"});
        }
        if event.kind == "control" {
            self.controller = raw["control"]["client"].as_str().unwrap_or_default().into();
        }
        self.updated = raw["time"].clone();
        Ok(())
    }
    /// Refuse a journal that is not the child's, or whose parent changed.
    pub(super) fn check_identity(&self, handle: &RemoteHandle) -> Result<()> {
        if self.state.session.id != handle.session {
            return Err(SessionError::invalid(
                "remote child journal identity changed",
            ));
        }
        if !self.parent.is_null()
            && (self.state.session.companion.is_some()
                || serde_json::to_value(&self.state.session.parent)
                    .map_err(|e| SessionError::invalid(e.to_string()))?
                    != self.parent)
        {
            return Err(SessionError::conflict(
                "remote child journal belongs to another parent",
            ));
        }
        Ok(())
    }
    pub(super) fn message(&mut self, handle: &RemoteHandle, message: &Value) {
        // folding a message leaves the active turn unchanged.
        if message["input"] == self.task {
            self.task_turn.clone_from(&self.state.turn);
        }
        if self.task_turn.is_some() && self.state.turn == self.task_turn {
            self.activity(handle, message);
            if message["role"] == "assistant"
                && message["tool_calls"].as_array().is_none_or(Vec::is_empty)
            {
                self.text =
                    ev_tools::cap_at(message["text"].as_str().unwrap_or_default(), TEXT_LIMIT);
            }
        }
    }
    pub(super) fn activity(&mut self, handle: &RemoteHandle, message: &Value) {
        if let Some(calls) = message["tool_calls"].as_array() {
            for call in calls {
                let hint = call["arguments"]["command"]
                    .as_str()
                    .or_else(|| call["arguments"]["path"].as_str())
                    .unwrap_or_default();
                let activity = json!({"child":handle.session,"machine":handle.machine,"tool":call["name"],"hint":ev_tools::cap_at(hint,300),"failed":false});
                self.tools.insert(
                    call["id"].as_str().unwrap_or_default().into(),
                    activity.clone(),
                );
                self.activities.push(activity);
            }
        }
        if message["role"] == "tool"
            && let Some(mut activity) = self
                .tools
                .remove(message["tool_call_id"].as_str().unwrap_or_default())
        {
            activity["failed"] = json!(message["failed"] == true);
            self.activities.push(activity);
        }
        if self.activities.len() > 64 {
            self.activities.drain(..self.activities.len() - 64);
        }
    }
}

pub(super) type ObservationCell = Arc<Mutex<Observation>>;
