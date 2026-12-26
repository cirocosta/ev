//! Outbound remote supervision uses the same client transport as the viewer.
use crate::ErrorCode;
use crate::delegation::stop_request;
use crate::delegation::task::Task;
use crate::{Result, SessionError, lock, valid_id};
use ev_client::{Client, Endpoint};
use ev_protocol::peer::{Mail, MailReceipt, PeerList, PeerPage};
use ev_protocol::{Decision, Event, Input, State};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const CALL_TIMEOUT: Duration = Duration::from_secs(3);
// passive pages fold an unloaded journal on the remote server.
const PEER_TIMEOUT: Duration = Duration::from_secs(10);
const TEXT_LIMIT: usize = 64 << 10;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHandle {
    pub machine: String,
    pub session: String,
    pub client: String,
}
/// The client identity a parent holds on a remote child session.
pub(crate) fn parent_client(session: &str) -> String {
    format!("ev-parent-{session}")
}

/// Claims outbound mutations through the parent before sending them.
/// A declined claim returns no handle. A claim error prevents the send and propagates.
pub type PreparedLaunch<'a> =
    Box<dyn FnOnce(&AtomicBool, &dyn Fn() -> Result<bool>) -> Result<Option<RemoteHandle>> + 'a>;

/// Runs a short operation under the parent owner lock, if still current.
#[doc(hidden)]
pub type ObservationFence<'a> = dyn Fn(&mut dyn FnMut()) -> bool + 'a;

/// A displaced replay the caller must drop outside the parent owner lock.
#[doc(hidden)]
pub struct RetiredObservation {
    _observation: Observation,
}

#[doc(hidden)]
pub struct ObservationEvidence {
    pub(crate) result: Result<Value>,
    revision: Option<(ObservationCell, u64)>,
    client: Option<Client>,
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

pub trait RemoteChildren: Send + Sync {
    /// Account-trusted validated tree coordination; unavailable on older servers.
    fn coordinate(
        &self,
        _machine: &str,
        _session: &str,
        _request: &ev_protocol::coordination::CoordinationRequest,
        _timeout: Duration,
        _cancel: &AtomicBool,
    ) -> Result<ev_protocol::coordination::CoordinationResponse> {
        Err(peers_unavailable())
    }
    fn models(&self, machine: &str, cancel: &AtomicBool) -> Result<Value>;
    fn launch(
        &self,
        machine: &str,
        description: Value,
        input: Input,
        cancel: &AtomicBool,
    ) -> Result<RemoteHandle>;
    /// Resolves and validates a launch without creating a child or sending input.
    fn prepare_launch(
        &self,
        machine: &str,
        description: Value,
        input: Input,
        _cancel: &AtomicBool,
    ) -> Result<PreparedLaunch<'_>> {
        let machine = machine.to_owned();
        Ok(Box::new(move |cancel, claim| {
            if !claim()? {
                return Ok(None);
            }
            self.launch(&machine, description, input, cancel).map(Some)
        }))
    }
    fn observe(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<Value>;
    /// Follow an exact existing task after its parent fenced new launches.
    fn observe_stopped(
        &self,
        _handle: &RemoteHandle,
        _parent: &Value,
        _input: &Input,
        _finish_stop: bool,
        _cancel: &AtomicBool,
    ) -> Result<Value> {
        Err(peers_unavailable())
    }
    #[doc(hidden)]
    fn observe_bound(
        &self,
        handle: &RemoteHandle,
        parent: &Value,
        input: &Input,
        stopped: bool,
        cancel: &AtomicBool,
        _fence: &ObservationFence<'_>,
    ) -> Option<ObservationEvidence> {
        let result = if stopped {
            self.observe_stopped(handle, parent, input, false, cancel)
        } else {
            self.observe(handle, cancel)
        };
        Some(ObservationEvidence {
            result,
            revision: None,
            client: None,
        })
    }
    #[cfg(test)]
    fn interrupt_fixture(
        &self,
        _handle: &RemoteHandle,
        _cancel: &AtomicBool,
        _fence: &ObservationFence<'_>,
    ) -> Result<bool> {
        Ok(false)
    }
    /// What the child's delegated task reported, whole, read from the
    /// child's journal: `None` until the task ends. An observation holds
    /// at most 64 KiB of it.
    fn report(&self, _handle: &RemoteHandle, _cancel: &AtomicBool) -> Result<Option<String>> {
        Err(peers_unavailable())
    }
    fn decide(&self, handle: &RemoteHandle, decision: Decision, cancel: &AtomicBool) -> Result<()>;
    /// Bind the durable Stop target and return any replay displaced by the binding.
    #[doc(hidden)]
    fn bind_stop_task(
        &self,
        _handle: &RemoteHandle,
        _parent: &Value,
        _input: &Input,
    ) -> Result<Option<RetiredObservation>> {
        Ok(None)
    }
    /// Send the child the stop request, as steering input for the turn
    /// of its task. False, with nothing sent, when that turn does not
    /// run: the request would start one. Unavailable where the transport
    /// cannot send it; the caller interrupts instead.
    fn request_stop(&self, _handle: &RemoteHandle, _cancel: &AtomicBool) -> Result<bool> {
        Err(peers_unavailable())
    }
    fn request_stop_fenced(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        fence: &ObservationFence<'_>,
    ) -> Result<bool> {
        under_fence(fence, || check(cancel))?;
        self.request_stop(handle, cancel)
    }
    /// Interrupt the turn of the child's task, if it still runs; a later
    /// turn is left alone. Its end withdraws a stop request it did not
    /// read.
    fn stop(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<()>;
    fn stop_before(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        deadline: std::time::Instant,
    ) -> Result<()> {
        remaining(Some(deadline))?;
        self.stop(handle, cancel)
    }
    #[doc(hidden)]
    fn stop_fenced(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        deadline: Option<std::time::Instant>,
        fence: &ObservationFence<'_>,
    ) -> Result<()> {
        under_fence(fence, || check(cancel))?;
        match deadline {
            Some(deadline) => self.stop_before(handle, cancel, deadline),
            None => self.stop(handle, cancel),
        }
    }
    fn machines(&self, cancel: &AtomicBool) -> Result<Value>;
    /// Passive session summaries of one machine; never loads or wakes them.
    fn peer_list(
        &self,
        _machine: &str,
        _after: u64,
        _limit: usize,
        _cancel: &AtomicBool,
    ) -> Result<PeerList> {
        Err(peers_unavailable())
    }
    /// One session's passive summary and public records.
    fn peer_page(
        &self,
        _machine: &str,
        _session: &str,
        _after: u64,
        _limit: usize,
        _cancel: &AtomicBool,
    ) -> Result<PeerPage> {
        Err(peers_unavailable())
    }
    /// Delivers one recipient's mail without waking or claiming it.
    fn send_mail(&self, _machine: &str, _mail: &Mail, _cancel: &AtomicBool) -> Result<MailReceipt> {
        Err(peers_unavailable())
    }
}
fn unfenced(action: &mut dyn FnMut()) -> bool {
    action();
    true
}

fn under_fence<T>(fence: &ObservationFence<'_>, action: impl FnOnce() -> Result<T>) -> Result<T> {
    let mut action = Some(action);
    let mut result = None;
    if fence(&mut || {
        let action = action.take().expect("observation fence executed twice");
        result = Some(action());
    }) {
        result.expect("observation fence did not execute the action")
    } else {
        Err(SessionError::unavailable(
            "remote child observation was superseded",
        ))
    }
}

fn peers_unavailable() -> SessionError {
    SessionError::unavailable("remote session coordination is unavailable on this server")
}
type Resolver = Arc<dyn Fn(&str) -> Result<Client> + Send + Sync>;
type Listing = Arc<dyn Fn(&AtomicBool) -> Result<Value> + Send + Sync>;
#[derive(Clone, Default)]
struct Observation {
    revision: u64,
    endpoint: Option<Endpoint>,
    state: State,
    ended: Value,
    text: String,
    updated: Value,
    task: String,
    expected_text: Option<String>,
    task_turn: Option<String>,
    controller: String,
    parent: Value,
    activities: Vec<Value>,
    tools: HashMap<String, Value>,
    #[cfg(test)]
    retire_probe: RetireProbe,
}

#[cfg(test)]
#[derive(Default)]
struct RetireProbe(Option<Box<dyn FnOnce() + Send>>);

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
    fn expect_task(&mut self, parent: &Value, input: &Input) -> Result<Option<Self>> {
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
    fn bind_endpoint(&mut self, endpoint: &Endpoint) {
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
    fn snapshot(&mut self, handle: &RemoteHandle) -> Value {
        let state = self;
        let task_running = state.ended.is_null()
            && state.task_turn.is_some()
            && state.task_turn == state.state.turn;
        let controls = state.controller.is_empty() || state.controller == handle.client;
        let activities = std::mem::take(&mut state.activities);
        json!({"id":state.state.session.id,"cwd":state.state.session.cwd,"parent":state.state.session.parent,"status":if state.state.closed{"closed"}else if task_running{"running"}else{"idle"},"closed":state.state.closed,"turn":if task_running{state.task_turn.clone()}else{None},"current_turn":state.state.turn,"ended":state.ended,"approval":if task_running && controls{state.state.approval.clone()}else{None},"text":state.text,"updated":state.updated,"seq":state.state.last_seq,"controller":state.controller,"activities":activities})
    }
    fn apply(&mut self, handle: &RemoteHandle, events: Vec<Value>) -> Result<()> {
        // validate the complete batch before advancing the reconnect cursor.
        let mut candidate = self.clone();
        if candidate.task.is_empty() {
            candidate.task = task_id(&handle.session);
        }
        for raw in events {
            if raw["type"] == "live" {
                candidate.controller = raw["live"]["controller"]
                    .as_str()
                    .unwrap_or_default()
                    .into();
                continue;
            }
            let seq = raw["seq"].as_u64().unwrap_or_default();
            if seq == 0 || seq <= candidate.state.last_seq {
                continue;
            }
            let event = Event::deserialize(&raw)
                .map_err(|e| SessionError::invalid(format!("invalid remote child event: {e}")))?;
            if event.kind == "input"
                && raw["input"]["id"] == candidate.task
                && candidate.expected_text.as_ref().is_some_and(|expected| {
                    raw["input"]["text"] != *expected || raw["input"]["mode"] != "queue"
                })
            {
                return Err(SessionError::conflict(
                    "remote child already accepted a different task",
                ));
            }
            candidate
                .state
                .apply(&event)
                .map_err(|e| SessionError::invalid(format!("invalid remote child history: {e}")))?;
            // identity is fixed by the single session event at seq 1.
            if event.kind == ev_protocol::TYPE_SESSION {
                if candidate.state.session.id != handle.session {
                    return Err(SessionError::invalid(
                        "remote child journal identity changed",
                    ));
                }
                if !candidate.parent.is_null()
                    && (candidate.state.session.companion.is_some()
                        || serde_json::to_value(&candidate.state.session.parent)
                            .map_err(|e| SessionError::invalid(e.to_string()))?
                            != candidate.parent)
                {
                    return Err(SessionError::conflict(
                        "remote child journal belongs to another parent",
                    ));
                }
            }
            if event.kind == "message" {
                // folding a message leaves the active turn unchanged.
                let message = &raw["message"];
                if message["input"] == candidate.task {
                    candidate.task_turn.clone_from(&candidate.state.turn);
                }
                if candidate.task_turn.is_some() && candidate.state.turn == candidate.task_turn {
                    candidate.activity(handle, message);
                    if message["role"] == "assistant"
                        && message["tool_calls"].as_array().is_none_or(Vec::is_empty)
                    {
                        candidate.text = ev_tools::cap_at(
                            message["text"].as_str().unwrap_or_default(),
                            TEXT_LIMIT,
                        );
                    }
                }
            }
            // the fold verifies the end names the active turn before clearing it.
            if event.kind == "turn.end"
                && event
                    .turn_end
                    .as_ref()
                    .is_some_and(|end| candidate.task_turn.as_deref() == Some(end.id.as_str()))
            {
                candidate.ended = raw["turn_end"].clone();
            }
            if event.kind == "discard" && raw["discard"]["input"] == candidate.task {
                candidate.ended = json!({
                    "status":"interrupted",
                    "error":format!(
                        "delegated input was discarded before execution: {}",
                        raw["discard"]["reason"].as_str().unwrap_or_default()
                    )
                });
            }
            if event.kind == "close" && candidate.ended.is_null() {
                candidate.ended =
                    json!({"status":"interrupted","error":"child closed before task completion"});
            }
            if event.kind == "control" {
                candidate.controller = raw["control"]["client"].as_str().unwrap_or_default().into();
            }
            candidate.updated = raw["time"].clone();
        }
        *self = candidate;
        Ok(())
    }
    fn activity(&mut self, handle: &RemoteHandle, message: &Value) {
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
type ObservationKey = (String, String);
type ObservationCell = Arc<Mutex<Observation>>;

struct ObservationRequest<'a> {
    client: &'a Client,
    handle: &'a RemoteHandle,
    cancel: &'a AtomicBool,
    deadline: Option<std::time::Instant>,
}

fn observation_key(handle: &RemoteHandle) -> ObservationKey {
    (handle.machine.clone(), handle.session.clone())
}

pub struct RemotePool {
    resolve: Resolver,
    list: Listing,
    // Release the index before taking a cell lock; replay can fold a large batch.
    observations: Mutex<HashMap<ObservationKey, ObservationCell>>,
}
impl RemotePool {
    pub fn new(resolve: Resolver, list: Listing) -> Self {
        Self {
            resolve,
            list,
            observations: Mutex::default(),
        }
    }
    fn observation(&self, handle: &RemoteHandle) -> ObservationCell {
        lock(&self.observations)
            .entry(observation_key(handle))
            .or_default()
            .clone()
    }
    fn cached_observation(&self, handle: &RemoteHandle) -> Option<ObservationCell> {
        lock(&self.observations)
            .get(&observation_key(handle))
            .cloned()
    }
    fn with_observation<T>(
        &self,
        handle: &RemoteHandle,
        f: impl FnOnce(&mut Observation) -> T,
    ) -> T {
        let cell = self.observation(handle);
        let mut observation = lock(&cell);
        let revision = observation
            .revision
            .checked_add(1)
            .expect("observation revision exhausted");
        let result = f(&mut observation);
        observation.revision = revision;
        result
    }
    fn has_input(&self, client: &Client, handle: &RemoteHandle, input: &Input) -> bool {
        self.cached_observation(handle).is_some_and(|cell| {
            let observation = lock(&cell);
            observation.endpoint.as_ref() == Some(client.endpoint())
                && observation.state.seen(&input.id)
        })
    }
    fn client(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<Client> {
        check(cancel)?;
        if handle.machine.is_empty() || !valid_id(&handle.session) || handle.client.is_empty() {
            return Err(SessionError::invalid("invalid remote child handle"));
        }
        let client = (self.resolve)(&handle.machine)?;
        check(cancel)?;
        Ok(Client::new(
            client.endpoint().clone(),
            handle.client.clone(),
        ))
    }
    fn ensure_created(
        &self,
        client: &Client,
        handle: &RemoteHandle,
        description: &Value,
        cancel: &AtomicBool,
    ) -> Result<()> {
        check(cancel)?;
        let info = match client
            .create_child(description, CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))
        {
            Ok(info) => info,
            Err(error) if error.code == ErrorCode::Unavailable => {
                check(cancel)?;
                let info = self
                    .observe_on(client, handle, cancel)
                    .map_err(|_| error.clone())?;
                if info["id"] != description["id"] || info["parent"] != description["parent"] {
                    return Err(SessionError::conflict(
                        "remote session belongs to another parent",
                    ));
                }
                info
            }
            Err(error) => return Err(error),
        };
        if info["id"] != description["id"] || info["parent"] != description["parent"] {
            return Err(SessionError::conflict(
                "remote session identity belongs to another parent or tool call",
            ));
        }
        if let Some(controller) = info["controller"].as_str() {
            self.with_observation(handle, |observation| {
                observation.bind_endpoint(client.endpoint());
                observation.controller = controller.into();
            });
        }
        Ok(())
    }
    fn ensure_submitted(
        &self,
        client: &Client,
        handle: &RemoteHandle,
        input: &Input,
        cancel: &AtomicBool,
    ) -> Result<()> {
        check(cancel)?;
        if self.has_input(client, handle, input) {
            return Ok(());
        }
        match client
            .submit_with_timeout(&handle.session, input, CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))
        {
            Ok(()) => Ok(()),
            Err(error) if error.code == ErrorCode::Unavailable => {
                self.observe_on(client, handle, cancel)
                    .map_err(|_| error.clone())?;
                if self.has_input(client, handle, input) {
                    Ok(())
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    }
    /// A client for a machine that serves passive peer routes.
    fn peer_client(&self, machine: &str, cancel: &AtomicBool) -> Result<Client> {
        check(cancel)?;
        if machine.is_empty() {
            return Err(SessionError::invalid("a remote peer needs a machine"));
        }
        (self.resolve)(machine)
    }
    fn observe_on(
        &self,
        client: &Client,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let cell = self.observation(handle);
        let base = lock(&cell).clone();
        Self::fold_observation(
            &ObservationRequest {
                client,
                handle,
                cancel,
                deadline: None,
            },
            &cell,
            &base,
            &unfenced,
            &mut None,
        )
    }

    fn observe_before(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        deadline: Option<std::time::Instant>,
    ) -> Result<(Client, Value)> {
        self.observe_fenced(handle, cancel, deadline, &unfenced)
            .map(|(client, snapshot, _, _)| (client, snapshot))
    }

    fn observe_fenced(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        deadline: Option<std::time::Instant>,
        fence: &ObservationFence<'_>,
    ) -> Result<(Client, Value, ObservationCell, u64)> {
        let cell = self.observation(handle);
        let base = under_fence(fence, || Ok(lock(&cell).clone()))?;
        let resolved = self.client(handle, cancel);
        let client = under_fence(fence, || {
            Self::check_observation(&lock(&cell), &base)?;
            resolved
        })?;
        let mut revision = None;
        let snapshot = Self::fold_observation(
            &ObservationRequest {
                client: &client,
                handle,
                cancel,
                deadline,
            },
            &cell,
            &base,
            fence,
            &mut revision,
        )?;
        Ok((
            client,
            snapshot,
            cell,
            revision.expect("successful fold records a revision"),
        ))
    }

    fn check_observation(current: &Observation, base: &Observation) -> Result<()> {
        if current.revision != base.revision
            || current.endpoint != base.endpoint
            || current.state.last_seq != base.state.last_seq
        {
            return Err(SessionError::unavailable(
                "remote child observation was superseded",
            ));
        }
        Ok(())
    }

    fn fold_observation(
        request: &ObservationRequest<'_>,
        cell: &ObservationCell,
        base: &Observation,
        fence: &ObservationFence<'_>,
        revision: &mut Option<u64>,
    ) -> Result<Value> {
        let ObservationRequest {
            client,
            handle,
            cancel,
            deadline,
        } = *request;
        check(cancel)?;
        let after = if base.endpoint.as_ref() == Some(client.endpoint()) {
            base.state.last_seq
        } else {
            0
        };
        let candidate = (|| {
            let (events, complete) = client
                .child_event_batch(&handle.session, after, remaining(deadline)?)
                .map_err(|error| {
                    if error.code() == Some("cursor") {
                        SessionError::conflict("remote child history was replaced or truncated; inspect it before continuing")
                    } else {
                        remote_error(&error)
                    }
                })?;
            #[cfg(test)]
            tests::BEFORE_FOLD.with(|hook| {
                if let Some(hook) = hook.take() {
                    hook();
                }
            });
            let mut candidate = base.clone();
            candidate.bind_endpoint(client.endpoint());
            candidate.apply(handle, events)?;
            let snapshot = complete.then(|| candidate.snapshot(handle));
            Ok::<_, SessionError>((candidate, snapshot))
        })();
        let mut retired = None;
        let result = under_fence(fence, || {
            let mut current = lock(cell);
            check(cancel)?;
            Self::check_observation(&current, base)?;
            *revision = Some(base.revision);
            let (mut candidate, snapshot) = candidate?;
            candidate.revision = base
                .revision
                .checked_add(1)
                .expect("observation revision exhausted");
            *revision = Some(candidate.revision);
            retired = Some(std::mem::replace(&mut *current, candidate));
            snapshot.ok_or_else(|| SessionError::unavailable("remote child replay is catching up"))
        });
        // partial replay also replaces the cell; retire it after both guards unwind.
        drop(retired);
        result
    }
    fn expect_task(
        &self,
        handle: &RemoteHandle,
        parent: &Value,
        input: &Input,
    ) -> Result<Option<Observation>> {
        self.with_observation(handle, |observation| observation.expect_task(parent, input))
    }
}
impl RemoteChildren for RemotePool {
    fn coordinate(
        &self,
        machine: &str,
        session: &str,
        request: &ev_protocol::coordination::CoordinationRequest,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<ev_protocol::coordination::CoordinationResponse> {
        if timeout.is_zero() {
            return Err(SessionError::unavailable(
                "tree coordination deadline exceeded",
            ));
        }
        let client = self.peer_client(machine, cancel)?;
        check(cancel)?;
        let response = client
            .coordinate(session, request, timeout.min(CALL_TIMEOUT))
            .map_err(|error| peer_error(&error))?;
        check(cancel)?;
        Ok(response)
    }
    fn peer_list(
        &self,
        machine: &str,
        after: u64,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<PeerList> {
        let client = self.peer_client(machine, cancel)?;
        let list = client
            .peers(after, limit, PEER_TIMEOUT)
            .map_err(|error| peer_error(&error))?;
        check(cancel)?;
        Ok(list)
    }
    fn peer_page(
        &self,
        machine: &str,
        session: &str,
        after: u64,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<PeerPage> {
        let client = self.peer_client(machine, cancel)?;
        let page = client
            .peer(session, after, limit, PEER_TIMEOUT)
            .map_err(|error| peer_error(&error))?;
        check(cancel)?;
        if page.session.session != session {
            return Err(SessionError::invalid(
                "remote server answered for another session",
            ));
        }
        Ok(page)
    }
    fn send_mail(&self, machine: &str, mail: &Mail, cancel: &AtomicBool) -> Result<MailReceipt> {
        let client = self.peer_client(machine, cancel)?;
        let receipt = client
            .send_mail(mail, PEER_TIMEOUT)
            .map_err(|error| peer_error(&error))?;
        if receipt.id != mail.id {
            return Err(SessionError::unavailable(
                "remote server returned another receipt; retry with the same key",
            ));
        }
        Ok(receipt)
    }
    fn models(&self, machine: &str, cancel: &AtomicBool) -> Result<Value> {
        check(cancel)?;
        let client = (self.resolve)(machine)?;
        let result = client
            .child_models(CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))?;
        check(cancel)?;
        Ok(result)
    }
    fn machines(&self, cancel: &AtomicBool) -> Result<Value> {
        check(cancel)?;
        (self.list)(cancel)
    }
    fn launch(
        &self,
        machine: &str,
        description: Value,
        input: Input,
        cancel: &AtomicBool,
    ) -> Result<RemoteHandle> {
        self.prepare_launch(machine, description, input, cancel)?(cancel, &|| Ok(true))?
            .ok_or_else(|| SessionError::unavailable("remote launch was cancelled"))
    }
    fn prepare_launch(
        &self,
        machine: &str,
        description: Value,
        input: Input,
        cancel: &AtomicBool,
    ) -> Result<PreparedLaunch<'_>> {
        check(cancel)?;
        let session = description["id"].as_str().unwrap_or_default().to_owned();
        let parent = description["parent"]["session"]
            .as_str()
            .unwrap_or_default();
        let call = description["parent"]["call"].as_str().unwrap_or_default();
        if machine.is_empty()
            || !valid_id(&session)
            || !valid_id(parent)
            || call.is_empty()
            || description["parent"]["machine"]
                .as_str()
                .is_none_or(str::is_empty)
            || !valid_id(&input.id)
        {
            return Err(SessionError::invalid(
                "remote child requires machine, session, parent, call and deterministic input identities",
            ));
        }
        let handle = RemoteHandle {
            machine: machine.into(),
            client: parent_client(&session),
            session,
        };
        let client = self.client(&handle, cancel)?;
        Ok(Box::new(move |cancel, claim| {
            check(cancel)?;
            drop(self.expect_task(&handle, &description["parent"], &input)?);
            if !claim()? {
                return Ok(None);
            }
            self.ensure_created(&client, &handle, &description, cancel)?;
            if !claim()? {
                return Ok(None);
            }
            self.ensure_submitted(&client, &handle, &input, cancel)?;
            check(cancel)?;
            Ok(Some(handle))
        }))
    }
    fn observe(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<Value> {
        self.observe_before(handle, cancel, None)
            .map(|(_, snapshot)| snapshot)
    }
    fn observe_stopped(
        &self,
        handle: &RemoteHandle,
        parent: &Value,
        input: &Input,
        _finish_stop: bool,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        drop(self.expect_task(handle, parent, input)?);
        self.observe(handle, cancel)
    }
    fn observe_bound(
        &self,
        handle: &RemoteHandle,
        parent: &Value,
        input: &Input,
        _stopped: bool,
        cancel: &AtomicBool,
        fence: &ObservationFence<'_>,
    ) -> Option<ObservationEvidence> {
        let cell = self.observation(handle);
        let mut retired = None;
        let bound = under_fence(fence, || {
            let mut state = lock(&cell);
            let revision = state.revision;
            let binding = state.expect_task(parent, input).map(|displaced| {
                retired = displaced;
                if retired.is_some() {
                    state.revision = revision
                        .checked_add(1)
                        .expect("observation revision exhausted");
                }
            });
            Ok((state.clone(), binding))
        });
        // a first binding can retire a populated replay, just like publication.
        drop(retired);
        let (base, binding) = bound.ok()?;
        let mut revision = Some(base.revision);
        let mut sender = None;
        let result = binding.and_then(|()| {
            let resolved = self.client(handle, cancel);
            under_fence(fence, || {
                Self::check_observation(&lock(&cell), &base)?;
                revision = Some(base.revision);
                Ok(())
            })?;
            let client = resolved?;
            revision = None;
            let result = Self::fold_observation(
                &ObservationRequest {
                    client: &client,
                    handle,
                    cancel,
                    deadline: None,
                },
                &cell,
                &base,
                fence,
                &mut revision,
            );
            sender = Some(client);
            result
        });
        Some(ObservationEvidence {
            result,
            revision: Some((cell, revision?)),
            client: sender,
        })
    }
    fn report(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<Option<String>> {
        let client = self.client(handle, cancel)?;
        let mut task = Task::new(task_id(&handle.session));
        // replayed from the start rather than kept: an observation caps
        // the answer so that a followed child costs a bounded amount.
        let mut after = 0;
        loop {
            let (events, complete) = client
                .child_event_batch(&handle.session, after, CALL_TIMEOUT)
                .map_err(|error| remote_error(&error))?;
            check(cancel)?;
            let before = after;
            for event in &events {
                // the live frame that ends a replay has no sequence.
                let seq = event["seq"].as_u64().unwrap_or_default();
                if seq > after {
                    after = seq;
                    task.event(event);
                }
            }
            if task.outcome.is_some() || complete {
                return Ok(task.outcome.map(|outcome| outcome.text));
            }
            if after == before {
                return Err(SessionError::unavailable(
                    "remote child replay is catching up",
                ));
            }
        }
    }
    fn decide(&self, handle: &RemoteHandle, decision: Decision, cancel: &AtomicBool) -> Result<()> {
        let client = self.client(handle, cancel)?;
        client
            .child_decide(&handle.session, &decision, CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))?;
        check(cancel)
    }
    fn bind_stop_task(
        &self,
        handle: &RemoteHandle,
        parent: &Value,
        input: &Input,
    ) -> Result<Option<RetiredObservation>> {
        Ok(self
            .expect_task(handle, parent, input)?
            .map(|observation| RetiredObservation {
                _observation: observation,
            }))
    }
    fn request_stop(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<bool> {
        self.request_stop_fenced(handle, cancel, &unfenced)
    }
    fn request_stop_fenced(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        fence: &ObservationFence<'_>,
    ) -> Result<bool> {
        let (client, observed, cell, revision) =
            self.observe_fenced(handle, cancel, None, fence)?;
        under_fence(fence, || check_revision(&cell, revision, cancel))?;
        let Some(turn) = observed["turn"].as_str() else {
            return Ok(false);
        };
        // a server older than the bound input refuses it, and the caller
        // interrupts instead.
        let request = stop_request(&handle.session, turn);
        match client
            .submit_with_timeout(&handle.session, &request, CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))
        {
            Ok(()) => Ok(true),
            // refused because the turn ended meanwhile, and the request with
            // it; another client's control is refused alike, and remains.
            Err(error) if error.code == ErrorCode::Conflict => {
                let (_, fresh, cell, revision) =
                    self.observe_fenced(handle, cancel, None, fence)?;
                under_fence(fence, || check_revision(&cell, revision, cancel))?;
                if fresh["turn"].as_str() == Some(turn) {
                    Err(error)
                } else {
                    Ok(false)
                }
            }
            Err(error) => Err(error),
        }
    }
    fn stop(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<()> {
        self.stop_fenced(handle, cancel, None, &unfenced)
    }
    fn stop_before(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        deadline: std::time::Instant,
    ) -> Result<()> {
        self.stop_fenced(handle, cancel, Some(deadline), &unfenced)
    }
    fn stop_fenced(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        deadline: Option<std::time::Instant>,
        fence: &ObservationFence<'_>,
    ) -> Result<()> {
        let deadline = Some(deadline.unwrap_or_else(|| std::time::Instant::now() + CALL_TIMEOUT));
        for attempt in 0..2 {
            let (client, snapshot, cell, revision) =
                self.observe_fenced(handle, cancel, deadline, fence)?;
            #[cfg(test)]
            tests::BEFORE_STOP_CLAIM.with(|hook| {
                if let Some(hook) = hook.take() {
                    hook();
                }
            });
            let superseded = std::cell::Cell::new(false);
            let claim = |action: &mut dyn FnMut()| {
                let mut current = false;
                fence(&mut || {
                    let state = lock(&cell);
                    if state.revision == revision {
                        current = true;
                        action();
                    } else {
                        superseded.set(true);
                    }
                }) && current
            };
            let result = self.stop_observed(
                &ObservationRequest {
                    client: &client,
                    handle,
                    cancel,
                    deadline,
                },
                &snapshot,
                fence,
                &claim,
            );
            if !superseded.get() || attempt == 1 {
                return result;
            }
        }
        unreachable!()
    }
}

impl RemotePool {
    fn stop_observed(
        &self,
        request: &ObservationRequest<'_>,
        snapshot: &Value,
        fence: &ObservationFence<'_>,
        claim: &ObservationFence<'_>,
    ) -> Result<()> {
        let ObservationRequest {
            client,
            handle,
            cancel,
            deadline,
        } = *request;
        under_fence(claim, || check(cancel))?;
        if snapshot["controller"]
            .as_str()
            .is_some_and(|owner| !owner.is_empty() && owner != handle.client)
        {
            return Err(SessionError::conflict(
                "remote child is controlled by another client",
            ));
        }
        // only the task's turn, which an observation names while it runs:
        // a later turn in the child is not the task's to stop.
        let task_ended =
            |observation: &Value| observation["ended"].is_object() || observation["closed"] == true;
        let Some(turn) = snapshot["turn"].as_str() else {
            return if task_ended(snapshot) {
                Ok(())
            } else {
                Err(SessionError::unavailable(
                    "the remote task has no confirmed turn or outcome yet",
                ))
            };
        };
        // claim under the owner fence; the peer independently fences the named turn.
        let timeout = under_fence(claim, || {
            check(cancel)?;
            remaining(deadline)
        })?;
        match client
            .child_interrupt(&handle.session, turn, timeout)
            .map_err(|error| remote_error(&error))
        {
            Ok(()) => check(cancel),
            Err(error) if error.code == ErrorCode::Conflict => {
                let (_, fresh, cell, revision) =
                    self.observe_fenced(handle, cancel, deadline, fence)?;
                if under_fence(fence, || {
                    check(cancel)?;
                    if lock(&cell).revision != revision {
                        return Err(SessionError::unavailable(
                            "remote child observation was superseded",
                        ));
                    }
                    Ok(task_ended(&fresh))
                })? {
                    Ok(())
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    }
}
fn remaining(deadline: Option<std::time::Instant>) -> Result<Duration> {
    let now = std::time::Instant::now();
    match deadline {
        None => Ok(CALL_TIMEOUT),
        Some(deadline) if deadline > now => Ok((deadline - now).min(CALL_TIMEOUT)),
        Some(_) => Err(SessionError::unavailable("child stop deadline elapsed")),
    }
}

fn check_revision(cell: &ObservationCell, revision: u64, cancel: &AtomicBool) -> Result<()> {
    check(cancel)?;
    if lock(cell).revision != revision {
        return Err(SessionError::unavailable(
            "remote child observation was superseded",
        ));
    }
    Ok(())
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err(SessionError::unavailable(
            "remote child operation cancelled",
        ))
    } else {
        Ok(())
    }
}
fn task_id(session: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(format!("{session}/task")))[..32].into()
}
/// Explicit refusals keep their codes; everything else may have taken effect.
fn peer_error(error: &ev_client::Error) -> SessionError {
    let code = match error.code() {
        Some("invalid") => ErrorCode::Invalid,
        Some("not_found") => ErrorCode::NotFound,
        Some("conflict" | "not_controller") => ErrorCode::Conflict,
        Some("unauthorized" | "forbidden") => ErrorCode::Forbidden,
        Some("closed") => ErrorCode::Closed,
        _ => ErrorCode::Unavailable,
    };
    SessionError::new(code, format!("remote session: {error}"))
}
fn remote_error(error: &ev_client::Error) -> SessionError {
    let code = match error.code() {
        Some("not_found") => ErrorCode::NotFound,
        Some("conflict" | "not_controller" | "cursor") => ErrorCode::Conflict,
        Some("unauthorized" | "forbidden") => ErrorCode::Forbidden,
        Some("closed") => ErrorCode::Closed,
        _ => ErrorCode::Unavailable,
    };
    SessionError::new(code, format!("remote child: {error}"))
}

#[cfg(test)]
pub(crate) mod tests {
    thread_local! {
        pub(crate) static BEFORE_STOP_CLAIM: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
        pub(crate) static BEFORE_FOLD: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    }
    use super::*;
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
    };
    #[test]
    fn remote_errors_narrow_known_codes_and_preserve_unknown_fallback() {
        for (wire, expected) in [
            ("not_found", ErrorCode::NotFound),
            ("conflict", ErrorCode::Conflict),
            ("not_controller", ErrorCode::Conflict),
            ("cursor", ErrorCode::Conflict),
            ("unauthorized", ErrorCode::Forbidden),
            ("forbidden", ErrorCode::Forbidden),
            ("closed", ErrorCode::Closed),
            ("future_server_code", ErrorCode::Unavailable),
            ("", ErrorCode::Unavailable),
        ] {
            let incoming = ev_client::Error::Refused {
                status: 409,
                code: wire.into(),
                text: "remote diagnostic".into(),
                reason: None,
            };
            let error = remote_error(&incoming);
            assert_eq!(error.code, expected, "{wire}");
            assert_eq!(error.message, "remote child: remote diagnostic (409)");
        }
        let error = remote_error(&ev_client::Error::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "connection lost",
        )));
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert_eq!(error.message, "remote child: connection lost");
    }

    pub(crate) fn request(stream: &mut TcpStream) -> (String, Value) {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut head = Vec::new();
        let mut byte = [0];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let length = head
            .lines()
            .find_map(|line| {
                line.split_once(':')
                    .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .and_then(|(_, size)| size.trim().parse::<usize>().ok())
            })
            .unwrap_or_default();
        let mut body = vec![0; length];
        stream.read_exact(&mut body).unwrap();
        (head, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }
    fn event(seq: u64, kind: &str, field: &str, payload: Value) -> Value {
        let mut event = json!({"seq":seq,"time":"2026-10-23T12:00:00Z","type":kind});
        event[field] = payload;
        event
    }
    pub(crate) fn stream(events: Vec<Value>) -> String {
        let mut text = String::new();
        for event in events {
            text.push_str(&event.to_string());
            text.push('\n');
        }
        text.push_str("{\"type\":\"live\",\"live\":{}}\n");
        text
    }
    pub(crate) fn awaiting_events(id: &str, parent: &Value, input: &str) -> Vec<Value> {
        vec![
            event(
                1,
                "session",
                "session",
                json!({"id":id,"cwd":"/tmp","parent":parent,"settings":{"model":"fixture","permissions":"ask"}}),
            ),
            event(
                2,
                "input",
                "input",
                json!({"id":input,"text":"work","mode":"queue"}),
            ),
            event(3, "turn.start", "turn_start", json!({"id":"turn"})),
            event(
                4,
                "message",
                "message",
                json!({"role":"user","text":"work","input":input}),
            ),
            event(
                5,
                "message",
                "message",
                json!({"role":"assistant","tool_calls":[{"id":"call","name":"shell","arguments":{}}]}),
            ),
            event(
                6,
                "approval",
                "approval",
                json!({"id":"approval","call_id":"call","effect":"run command"}),
            ),
        ]
    }
    fn completed_events() -> Vec<Value> {
        vec![
            event(
                7,
                "decision",
                "decision",
                json!({"approval":"approval","approved":true}),
            ),
            event(
                8,
                "message",
                "message",
                json!({"role":"tool","tool_call_id":"call","text":"result"}),
            ),
            event(
                9,
                "message",
                "message",
                json!({"role":"assistant","text":"finished"}),
            ),
            event(
                10,
                "turn.end",
                "turn_end",
                json!({"id":"turn","status":"done","usage":{}}),
            ),
        ]
    }
    /// Answer one request with each of `replies`; the head and the body
    /// of each request.
    fn serve(
        replies: Vec<(u16, String)>,
    ) -> (String, std::thread::JoinHandle<Vec<(String, Value)>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut heads = Vec::new();
            for (status, body) in replies {
                let (mut socket, _) = listener.accept().unwrap();
                heads.push(request(&mut socket));
                write!(
                    socket,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
            heads
        });
        (endpoint, server)
    }
    fn pool(endpoint: String) -> RemotePool {
        RemotePool::new(
            Arc::new(move |_| {
                Client::from_url(&endpoint, "ev-subagent").map_err(|error| remote_error(&error))
            }),
            Arc::new(|_| Ok(json!([]))),
        )
    }
    #[test]
    fn coordination_transport_deadline_bounds_a_stalled_response() {
        use ev_protocol::coordination::CoordinationRequest;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            request(&mut socket);
            std::thread::sleep(Duration::from_millis(150));
        });
        let started = std::time::Instant::now();
        let error = pool(endpoint)
            .coordinate(
                "worker",
                &"a".repeat(32),
                &CoordinationRequest::Identity {},
                Duration::from_millis(20),
                &AtomicBool::new(false),
            )
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert!(started.elapsed() < Duration::from_secs(2));
        server.join().unwrap();
    }

    #[test]
    fn coordination_uses_the_validated_route_and_preserves_refusal_codes() {
        use ev_protocol::coordination::{CoordinationRequest, CoordinationResponse};
        let id = "a".repeat(32);
        let response = json!({"kind":"identity","value":{"address":{"session":id,"machine":""},"machine":"worker","parent":null,"companion":false}}).to_string();
        let (endpoint, server) = serve(vec![(200, response)]);
        let pool = pool(endpoint);
        let response = pool
            .coordinate(
                "worker",
                &id,
                &CoordinationRequest::Identity {},
                Duration::from_secs(1),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert!(
            matches!(response, CoordinationResponse::Identity(identity) if identity.address.session == id)
        );
        assert!(
            server.join().unwrap()[0]
                .0
                .starts_with(&format!("POST /v1/sessions/{id}/coordination "))
        );
        // cancellation is checked before resolution or I/O.
        assert!(
            pool.coordinate(
                "worker",
                &id,
                &CoordinationRequest::Identity {},
                Duration::from_secs(1),
                &AtomicBool::new(true)
            )
            .is_err()
        );
        let refusal = json!({"error":"intent mismatch","code":"conflict"}).to_string();
        let (endpoint, server) = serve(vec![(409, refusal)]);
        assert_eq!(
            self::pool(endpoint)
                .coordinate(
                    "worker",
                    &id,
                    &CoordinationRequest::Identity {},
                    Duration::from_secs(1),
                    &AtomicBool::new(false)
                )
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        server.join().unwrap();
    }

    #[test]
    fn peer_operations_keep_refusal_codes() {
        let cancel = AtomicBool::new(false);
        let refusal = json!({"error":"mail key reused","code":"conflict"}).to_string();
        let (endpoint, server) = serve(vec![(409, refusal)]);
        let mail = Mail {
            id: ev_protocol::peer::mail_id(&"b".repeat(32), "k", &"a".repeat(32)),
            key: "k".into(),
            to: ev_protocol::peer::PeerAddress {
                machine: "worker".into(),
                session: "a".repeat(32),
            },
            ..Mail::default()
        };
        let error = pool(endpoint)
            .send_mail("worker", &mail, &cancel)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        let heads = server.join().unwrap();
        assert!(
            heads[0]
                .0
                .starts_with(&format!("POST /v1/peers/{}/mail ", "a".repeat(32)))
        );

        let page = json!({"machine":"worker","session":{"session":"c".repeat(32)}}).to_string();
        let (endpoint, server) = serve(vec![(200, page)]);
        let error = pool(endpoint)
            .peer_page("worker", &"a".repeat(32), 0, 0, &cancel)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Invalid);
        server.join().unwrap();
    }
    fn input_acceptance(id: &str, seq: u64) -> String {
        json!({"seq":seq,"input":{"id":id,"seq":seq},"lineage":"fixture"}).to_string()
    }

    #[test]
    fn outbound_child_supervision_resumes_cursor_and_forwards_approval() {
        let id = "a".repeat(32);
        let parent = "b".repeat(32);
        let input = "c".repeat(32);
        let remote_parent = json!({"session":parent,"call":"delegate-call","machine":"local-host"});
        let description = json!({"id":id,"cwd":"/tmp","parent":remote_parent,"provider":"codex","model":"fixture","permissions":"ask"});
        let events = awaiting_events(&id, &remote_parent, &input);
        let completed = completed_events();
        let replies = vec![
            json!({"id":id,"parent":remote_parent}).to_string(),
            input_acceptance(&input, 2),
            stream(events),
            "{}".into(),
            stream(completed),
            stream(vec![]),
        ];
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for body in replies {
                let (mut socket, _) = listener.accept().unwrap();
                requests.push(request(&mut socket));
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .unwrap();
            }
            requests
        });
        let pool = RemotePool::new(
            Arc::new(move |_| {
                Client::from_url(&endpoint, "ignored-resolver-id")
                    .map_err(|error| remote_error(&error))
            }),
            Arc::new(|_| Ok(json!([]))),
        );
        let cancel = AtomicBool::new(false);
        let handle = pool
            .launch(
                "worker",
                description,
                Input {
                    id: input,
                    text: "work".into(),
                    mode: "queue".into(),
                    ..Input::default()
                },
                &cancel,
            )
            .unwrap();
        let pending = pool.observe(&handle, &cancel).unwrap();
        assert_eq!(pending["status"], "running");
        assert_eq!(pending["approval"]["id"], "approval");
        assert_eq!(pending["activities"].as_array().unwrap().len(), 1);
        assert_eq!(pending["activities"][0]["tool"], "shell");
        pool.decide(
            &handle,
            Decision {
                approval: "approval".into(),
                approved: true,
                ..Decision::default()
            },
            &cancel,
        )
        .unwrap();
        let done = pool.observe(&handle, &cancel).unwrap();
        assert_eq!(done["status"], "idle");
        assert_eq!(done["text"], "finished");
        assert_eq!(done["ended"]["status"], "done");
        assert_eq!(done["activities"].as_array().unwrap().len(), 1);
        pool.stop(&handle, &cancel).unwrap();
        let requests = server.join().unwrap();
        assert!(requests[4].0.contains("events?after=6"));
        assert!(requests[5].0.contains("events?after=10"));
        assert!(
            requests
                .iter()
                .all(|(_, body)| body["type"] != "control.claim")
        );
        assert!(
            requests
                .iter()
                .all(|(head, _)| head.contains(&handle.client))
        );
        assert_eq!(requests[0].1["parent"]["call"], "delegate-call");
    }
    #[test]
    fn lost_launch_responses_are_confirmed_from_remote_durable_events() {
        launch_response_recovery(None);
        launch_response_recovery(Some(r#"{"seq":2}"#.into()));
    }

    fn launch_response_recovery(input_reply: Option<String>) {
        let id = "d".repeat(32);
        let parent = "e".repeat(32);
        let input_id = "f".repeat(32);
        let parent = json!({"session":parent,"call":"delegate","machine":"origin"});
        let first = event(
            1,
            "session",
            "session",
            json!({"id":id,"cwd":"/tmp","parent":parent,"settings":{"model":"fixture","permissions":"ask"}}),
        );
        let accepted = event(
            2,
            "input",
            "input",
            json!({"id":input_id,"text":"task","mode":"queue"}),
        );
        let replies = vec![
            None,
            Some(stream(vec![first])),
            input_reply,
            Some(stream(vec![accepted])),
        ];
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut calls = Vec::new();
            for response in replies {
                let (mut socket, _) = listener.accept().unwrap();
                calls.push(request(&mut socket));
                if let Some(body) = response {
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .unwrap();
                }
            }
            calls
        });
        let pool = RemotePool::new(
            Arc::new(move |_| {
                Client::from_url(&address, "resolver").map_err(|error| remote_error(&error))
            }),
            Arc::new(|_| Ok(json!([]))),
        );
        let handle = pool
            .launch(
                "worker",
                json!({"id":id,"cwd":"/tmp","parent":parent,"permissions":"ask"}),
                Input {
                    id: input_id,
                    text: "task".into(),
                    mode: "queue".into(),
                    ..Input::default()
                },
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(handle.session, id);
        let calls = server.join().unwrap();
        assert_eq!(calls.len(), 4);
        assert!(calls[1].0.contains("events?after=0"));
        assert!(calls[3].0.contains("events?after=1"));
        assert_eq!(
            calls
                .iter()
                .filter(|(head, _)| head.starts_with("POST /v1/sessions HTTP"))
                .count(),
            1
        );
        assert_eq!(
            calls
                .iter()
                .filter(|(head, _)| head.lines().next().unwrap().contains("/commands "))
                .count(),
            1
        );
    }
    #[test]
    fn cancelled_operation_never_resolves_a_machine() {
        let pool = RemotePool::new(
            Arc::new(|_| panic!("cancelled operation reached resolver")),
            Arc::new(|_| panic!("cancelled listing reached adapter")),
        );
        let cancel = AtomicBool::new(true);
        assert!(pool.models("worker", &cancel).is_err());
        assert!(pool.machines(&cancel).is_err());
    }
    fn fixture_handle() -> RemoteHandle {
        RemoteHandle {
            machine: "worker".into(),
            session: "a".repeat(32),
            client: "parent".into(),
        }
    }
    #[test]
    fn a_report_is_read_whole_from_the_remote_journal() {
        let handle = fixture_handle();
        let parent = json!({"session":"b".repeat(32),"call":"call","machine":"local-host"});
        let mut events = awaiting_events(&handle.session, &parent, &task_id(&handle.session));
        // an observation keeps 64 KiB of an answer; the journal has it all.
        let answer = "finding é\n".repeat(10_000);
        assert!(answer.len() > TEXT_LIMIT);
        let unfinished = stream(events.clone());
        events.push(event(
            7,
            "message",
            "message",
            json!({"role":"assistant","text":answer}),
        ));
        events.push(event(
            8,
            "turn.end",
            "turn_end",
            json!({"id":"turn","status":"error","error":"provider disconnected","usage":{}}),
        ));
        let (endpoint, server) = serve(vec![(200, unfinished), (200, stream(events))]);
        let pool = pool(endpoint);
        let cancel = AtomicBool::new(false);
        assert_eq!(pool.report(&handle, &cancel).unwrap(), None);
        assert_eq!(
            pool.report(&handle, &cancel).unwrap(),
            Some(format!("{answer}\n\nprovider disconnected"))
        );
        // each read replays the journal from its start.
        for (head, _) in server.join().unwrap() {
            assert!(head.contains("events?after=0 "), "{head}");
        }
    }

    #[test]
    fn stale_terminal_route_cannot_acknowledge_foreground_stop() {
        let (handle, running) = running_child();
        let mut ended = running.clone();
        ended.push(event(
            7,
            "turn.end",
            "turn_end",
            json!({"id":"turn","status":"done","usage":{}}),
        ));
        let (old, a) = serve(vec![(200, stream(ended))]);
        let (new, b) = serve(vec![
            (200, stream(running.clone())),
            (200, stream(running)),
            (200, "{}".into()),
        ]);
        let resolutions = std::sync::atomic::AtomicUsize::new(0);
        let pool = Arc::new(RemotePool::new(
            Arc::new(move |_| {
                let url = if resolutions.fetch_add(1, Ordering::Relaxed) == 0 {
                    &old
                } else {
                    &new
                };
                Ok(Client::from_url(url, "fixture").unwrap())
            }),
            Arc::new(|_| Ok(json!([]))),
        ));
        let observer = pool.clone();
        let watched = handle.clone();
        BEFORE_STOP_CLAIM.set(Some(Box::new(move || {
            assert_eq!(
                observer.observe(&watched, &AtomicBool::new(false)).unwrap()["turn"],
                "turn"
            );
        })));
        pool.stop(&handle, &AtomicBool::new(false)).unwrap();
        assert_eq!(a.join().unwrap().len(), 1);
        let requests = b.join().unwrap();
        assert_eq!(
            requests[2].1,
            json!({"type":"turn.interrupt","expect":{"turn":"turn"}})
        );
    }

    /// A child whose task's turn runs: its handle and its records.
    fn running_child() -> (RemoteHandle, Vec<Value>) {
        let handle = fixture_handle();
        let parent = json!({"session":"b".repeat(32),"call":"call","machine":"local-host"});
        let events = awaiting_events(&handle.session, &parent, &task_id(&handle.session));
        (handle, events)
    }
    #[test]
    fn a_stop_request_is_steering_input_bound_to_the_turn_that_runs() {
        let (handle, events) = running_child();
        let cancel = AtomicBool::new(false);
        let accepted = (
            200,
            input_acceptance(&stop_request(&handle.session, "turn").id, 7),
        );
        let (endpoint, server) = serve(vec![(200, stream(events.clone())), accepted]);
        assert!(pool(endpoint).request_stop(&handle, &cancel).unwrap());
        let (head, sent) = &server.join().unwrap()[1];
        assert!(
            head.starts_with(&format!("POST /v1/sessions/{}/commands ", handle.session)),
            "{head}"
        );
        // a server older than the bound input refuses the unknown field.
        assert_eq!(
            *sent,
            json!({"type":"input.submit","id":crate::delegation::stop_id(&handle.session, "turn"),"mode":"steer","turn":"turn","text":crate::delegation::STOP_REQUEST})
        );
        // a task that ended is sent nothing: there is no turn to ask.
        let mut ended = events.clone();
        ended.extend(completed_events());
        let (endpoint, server) = serve(vec![(200, stream(ended))]);
        assert!(!pool(endpoint).request_stop(&handle, &cancel).unwrap());
        assert_eq!(server.join().unwrap().len(), 1);
        // a turn that ends before the request lands refuses it, and with no
        // turn left there was none to ask.
        let refusal =
            json!({"error":"the turn this input steers is not running","code":"conflict"});
        let (endpoint, server) = serve(vec![
            (200, stream(events.clone())),
            (409, refusal.to_string()),
            (200, stream(completed_events())),
        ]);
        assert!(!pool(endpoint).request_stop(&handle, &cancel).unwrap());
        assert_eq!(server.join().unwrap().len(), 3);
        // a refusal while the turn still runs is the caller's to act on.
        let refusal = json!({"error":"another client controls it","code":"not_controller"});
        let (endpoint, server) = serve(vec![
            (200, stream(events)),
            (409, refusal.to_string()),
            (200, stream(vec![])),
        ]);
        let error = pool(endpoint).request_stop(&handle, &cancel).unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        server.join().unwrap();
    }
    #[test]
    fn a_stop_sends_only_the_interrupt_even_with_a_request_queued() {
        let (handle, mut events) = running_child();
        let cancel = AtomicBool::new(false);
        let accepted = || (200, "{}".to_owned());
        let commands = |server: std::thread::JoinHandle<Vec<(String, Value)>>| {
            let sent = server.join().unwrap().into_iter().skip(1);
            sent.map(|(_, body)| body).collect::<Vec<_>>()
        };
        let interrupt = json!({"type":"turn.interrupt","expect":{"turn":"turn"}});
        let (endpoint, server) = serve(vec![(200, stream(events.clone())), accepted()]);
        pool(endpoint).stop(&handle, &cancel).unwrap();
        assert_eq!(commands(server), std::slice::from_ref(&interrupt));
        // the turn's end withdraws a request it did not read, on the child.
        let request = stop_request(&handle.session, "turn");
        events.push(event(7, "input", "input", json!(request)));
        let (endpoint, server) = serve(vec![(200, stream(events)), accepted()]);
        pool(endpoint).stop(&handle, &cancel).unwrap();
        assert_eq!(commands(server), [interrupt]);
    }

    #[test]
    fn a_stop_does_not_acknowledge_a_child_created_before_input_was_sent() {
        let (handle, mut events) = running_child();
        events.truncate(1);
        let (endpoint, server) = serve(vec![(200, stream(events))]);
        let error = pool(endpoint)
            .stop(&handle, &AtomicBool::new(false))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert_eq!(server.join().unwrap().len(), 1);
    }

    /// What follows the records of `completed_events`: another turn, which
    /// is not the task's, has started.
    fn later_turn() -> Vec<Value> {
        vec![
            event(11, "turn.start", "turn_start", json!({"id":"later"})),
            event(
                12,
                "message",
                "message",
                json!({"role":"assistant","tool_calls":[{"id":"later-call","name":"shell","arguments":{}}]}),
            ),
        ]
    }
    #[test]
    fn a_stop_leaves_a_later_turn_alone_once_the_task_ended() {
        let (handle, mut events) = running_child();
        events.extend(completed_events());
        events.extend(later_turn());
        // only the observation: no interrupt is sent for the later turn.
        let (endpoint, server) = serve(vec![(200, stream(events))]);
        pool(endpoint)
            .stop(&handle, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(server.join().unwrap().len(), 1);
    }
    #[test]
    fn a_new_route_replays_without_the_old_route_turn_or_cursor() {
        let (handle, events) = running_child();
        let parent = &events[0]["session"]["parent"];
        let mut wrong_header = events[0].clone();
        wrong_header["session"]["parent"]["call"] = json!("another call");
        let (first, first_server) = serve(vec![(200, stream(events.clone()))]);
        let (second, second_server) = serve(vec![(200, stream(vec![events[0].clone()]))]);
        let (third, third_server) = serve(vec![(200, stream(vec![wrong_header]))]);
        let endpoints = Mutex::new([first, second, third].into_iter());
        let pool = RemotePool::new(
            Arc::new(move |_| {
                Ok(Client::from_url(&lock(&endpoints).next().unwrap(), "fixture").unwrap())
            }),
            Arc::new(|_| Ok(json!([]))),
        );
        let cancel = AtomicBool::new(false);
        let input = Input {
            id: task_id(&handle.session),
            text: "work".into(),
            mode: "queue".into(),
            ..Default::default()
        };
        pool.expect_task(&handle, parent, &input).unwrap();
        assert_eq!(pool.observe(&handle, &cancel).unwrap()["turn"], "turn");
        let error = pool.stop(&handle, &cancel).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert_eq!(
            error.message,
            "the remote task has no confirmed turn or outcome yet"
        );
        assert_eq!(first_server.join().unwrap().len(), 1);
        let requests = second_server.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].0.contains("events?after=0"));
        let error = pool.stop(&handle, &cancel).unwrap_err();
        assert_eq!(
            error.message,
            "remote child journal belongs to another parent"
        );
        let requests = third_server.join().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(requests[0].0.contains("events?after=0"));
    }
    #[test]
    fn a_replayed_stop_requires_the_original_parent_and_input() {
        let (handle, events) = running_child();
        let parent = events[0]["session"]["parent"].clone();
        let mut input = Input {
            id: task_id(&handle.session),
            text: "work".into(),
            mode: "queue".into(),
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        let (endpoint, server) = serve(vec![(200, stream(events.clone())), (200, "{}".into())]);
        let mut observation = pool(endpoint)
            .observe_bound(&handle, &parent, &input, true, &cancel, &unfenced)
            .unwrap();
        assert_eq!(observation.result.as_ref().unwrap()["turn"], "turn");
        assert!(observation.interrupt(&handle, &unfenced).unwrap());
        assert!(!observation.interrupt(&handle, &unfenced).unwrap());
        let requests = server.join().unwrap();
        assert_eq!(
            requests[1].1,
            json!({"type":"turn.interrupt","expect":{"turn":"turn"}})
        );

        // A prepared claim must not send once a newer observation supersedes it.
        let (endpoint, server) = serve(vec![(200, stream(events.clone()))]);
        let revoked_pool = pool(endpoint);
        let mut revoked = revoked_pool
            .observe_bound(&handle, &parent, &input, true, &cancel, &unfenced)
            .unwrap();
        revoked_pool.with_observation(&handle, |_| {});
        assert!(!revoked.interrupt(&handle, &unfenced).unwrap());
        assert_eq!(server.join().unwrap().len(), 1);

        let mut other_parent = parent.clone();
        other_parent["call"] = json!("other");
        let (endpoint, server) = serve(vec![(200, stream(events.clone()))]);
        let error = pool(endpoint)
            .observe_stopped(&handle, &other_parent, &input, true, &cancel)
            .unwrap_err();
        assert_eq!(
            error.message,
            "remote child journal belongs to another parent"
        );
        assert_eq!(server.join().unwrap().len(), 1);

        input.text = "other work".into();
        let (endpoint, server) = serve(vec![(200, stream(events.clone())), (200, stream(events))]);
        let pool = pool(endpoint);
        assert_eq!(pool.observe(&handle, &cancel).unwrap()["turn"], "turn");
        let error = pool
            .observe_stopped(&handle, &parent, &input, true, &cancel)
            .unwrap_err();
        assert_eq!(
            error.message,
            "remote child already accepted a different task"
        );
        assert!(server.join().unwrap()[1].0.contains("events?after=0"));
    }
    #[test]
    fn a_failed_dispatch_claim_sends_no_request() {
        let (handle, events) = running_child();
        let description = json!({"id":handle.session,"parent":events[0]["session"]["parent"]});
        let input = Input {
            id: task_id(&handle.session),
            text: "work".into(),
            mode: "queue".into(),
            ..Default::default()
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let pool = pool(format!("http://{}", listener.local_addr().unwrap()));
        let cancel = AtomicBool::new(false);
        let launch = pool
            .prepare_launch(&handle.machine, description, input, &cancel)
            .unwrap();
        let error = launch(&cancel, &|| {
            Err(SessionError::unavailable("claim sync failed"))
        })
        .unwrap_err();
        assert_eq!(error.message, "claim sync failed");
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[test]
    fn stop_after_create_declines_submission_even_if_the_create_reply_was_lost() {
        let (handle, events) = running_child();
        let parent = &events[0]["session"]["parent"];
        let description = json!({"id":handle.session,"parent":parent});
        let input = Input {
            id: task_id(&handle.session),
            text: "work".into(),
            mode: "queue".into(),
            ..Default::default()
        };
        for replies in [
            vec![(200, description.to_string())],
            vec![(503, "{}".into()), (200, stream(vec![events[0].clone()]))],
        ] {
            let expected_requests = replies.len();
            let (endpoint, server) = serve(replies);
            let pool = pool(endpoint);
            let cancel = AtomicBool::new(false);
            let launch = pool
                .prepare_launch(&handle.machine, description.clone(), input.clone(), &cancel)
                .unwrap();
            let claims = std::cell::Cell::new(0);
            let handle = launch(&cancel, &|| {
                claims.set(claims.get() + 1);
                Ok(claims.get() == 1)
            })
            .unwrap();
            assert!(handle.is_none());
            assert_eq!(claims.get(), 2);
            let requests = server.join().unwrap();
            assert_eq!(requests.len(), expected_requests);
            assert!(requests[0].0.starts_with("POST /v1/sessions "));
            if expected_requests == 2 {
                assert!(requests[1].0.starts_with("GET "));
            }
        }
    }
    #[test]
    fn a_stop_that_finds_the_task_ended_meanwhile_stops_nothing() {
        let (handle, events) = running_child();
        // the task's turn ends between the observation and the interrupt,
        // which names that turn, so the child refuses it.
        let refusal =
            json!({"error":"the turn changed; reload before interrupting","code":"conflict"});
        let mut ended = completed_events();
        ended.extend(later_turn());
        let (endpoint, server) = serve(vec![
            (200, stream(events)),
            (409, refusal.to_string()),
            (200, stream(ended)),
        ]);
        pool(endpoint)
            .stop(&handle, &AtomicBool::new(false))
            .unwrap();
        let requests = server.join().unwrap();
        assert_eq!(
            requests[1].1,
            json!({"type":"turn.interrupt","expect":{"turn":"turn"}})
        );
        assert_eq!(requests.len(), 3);
    }

    #[test]
    fn task_result_survives_later_human_turns_and_approvals() {
        let mut observation = Observation::default();
        let handle = fixture_handle();
        let input = task_id(&handle.session);
        observation
            .apply(
                &handle,
                awaiting_events(
                    &handle.session,
                    &json!({"session":"b".repeat(32),"call":"delegate"}),
                    &input,
                ),
            )
            .unwrap();
        observation.apply(&handle, completed_events()).unwrap();
        let mut later = awaiting_events(&handle.session, &Value::Null, &"c".repeat(32));
        later.remove(0);
        for (offset, raw) in later.iter_mut().enumerate() {
            raw["seq"] = json!(11 + offset);
        }
        later[1]["turn_start"]["id"] = json!("human-turn");
        later.push(event(
            16,
            "message",
            "message",
            json!({"role":"assistant","text":"human answer"}),
        ));
        observation.apply(&handle, later).unwrap();
        let info = observation.snapshot(&handle);
        assert_eq!(info["ended"]["id"], "turn");
        assert_eq!(info["text"], "finished");
        assert!(info["turn"].is_null());
        assert!(info["approval"].is_null());
        assert_eq!(info["current_turn"], "human-turn");
        assert_eq!(info["activities"].as_array().unwrap().len(), 2);
        assert_eq!(observation.snapshot(&handle)["activities"], json!([]));
        observation
            .apply(
                &handle,
                vec![event(
                    17,
                    "turn.end",
                    "turn_end",
                    json!({"id":"human-turn","status":"done"}),
                )],
            )
            .unwrap();
        let info = observation.snapshot(&handle);
        assert!(info["current_turn"].is_null());
        assert_eq!(info["ended"]["id"], "turn");
        assert_eq!(info["text"], "finished");
    }
    #[test]
    fn discarded_task_reports_interruption_instead_of_waiting_forever() {
        let mut observation = Observation::default();
        let handle = fixture_handle();
        let input = task_id(&handle.session);
        let mut events = awaiting_events(&handle.session, &Value::Null, &input);
        events.truncate(2);
        events.push(event(
            3,
            "discard",
            "discard",
            json!({"input":input,"reason":"server restarted"}),
        ));
        observation.apply(&handle, events).unwrap();
        let info = observation.snapshot(&handle);
        assert_eq!(info["ended"]["status"], "interrupted");
        assert_eq!(
            info["ended"]["error"],
            "delegated input was discarded before execution: server restarted"
        );
    }
    #[test]
    fn discarded_remote_task_is_terminal_and_delivered_once_to_parent() {
        use crate::tests::{Script, private_config, wait};
        use crate::{Manager, Settings, new_id};

        let root = std::env::temp_dir().join(format!("ev-remote-discard-{}", new_id()));
        std::fs::create_dir(&root).unwrap();
        let parent_id = new_id();
        let child = ev_protocol::child_id(&parent_id, "delegate");
        let parent = json!({"session":parent_id,"call":"delegate","machine":"local-host"});
        let mut events = awaiting_events(&child, &parent, &task_id(&child));
        events.truncate(2);
        events.push(event(
            3,
            "discard",
            "discard",
            json!({"input":task_id(&child),"reason":"server restarted"}),
        ));
        let (endpoint, server) = serve(vec![
            (200, json!({"id":child,"parent":parent}).to_string()),
            (200, input_acceptance(&task_id(&child), 2)),
            (200, stream(events)),
        ]);
        let remote = Arc::new(pool(endpoint));
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(Script::default()));
        config.machine = Some(Arc::new(|| "local-host".into()));
        config.remote_children = Some(remote.clone());
        let manager = Manager::open(config).unwrap();
        let session = manager
            .create(
                &parent_id,
                root.to_str().unwrap(),
                vec![],
                Settings {
                    provider: "test".into(),
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap();
        let scheduled = session.subagent(
            &ev_protocol::model::ToolCall {
                id: "delegate".into(),
                name: "subagent".into(),
                arguments: json!({"task":"work","machine":"worker","cwd":root}),
            },
            &AtomicBool::new(false),
        );
        assert!(!scheduled.failed, "{}", scheduled.text);
        assert_eq!(server.join().unwrap().len(), 3);
        // the follower drops its transport when its observation thread ends.
        wait(|| Arc::strong_count(&remote) == 2);
        {
            let owner = lock(&session.inner);
            let delegation = &owner.state.view.delegations()[0];
            assert_eq!(delegation.status, "interrupted");
            assert!(delegation.terminal());
            assert_eq!(
                delegation.text,
                "delegated input was discarded before execution: server restarted"
            );
        }
        wait(|| lock(&session.inner).state.view.delegations()[0].delivered);
        {
            let mut owner = lock(&session.inner);
            assert!(!session.deliver_delegations(&mut owner).unwrap());
        }
        assert_eq!(
            session
                .events()
                .iter()
                .filter(|event| event["message"]["delegation"] == child)
                .count(),
            1
        );
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn human_control_withdraws_remote_task_approval_without_claiming_it() {
        let mut observation = Observation::default();
        let handle = fixture_handle();
        let mut events = awaiting_events(&handle.session, &Value::Null, &task_id(&handle.session));
        events.push(json!({"type":"live","live":{"controller":"human"}}));
        observation.apply(&handle, events).unwrap();
        let info = observation.snapshot(&handle);
        assert!(info["approval"].is_null());
        assert_eq!(info["controller"], "human");
        assert_eq!(info["turn"], "turn");
    }
    #[test]
    fn large_replay_advances_cursor_without_exposing_partial_approvals() {
        let (handle, mut events) = running_child();
        let parent = events[0]["session"]["parent"].clone();
        for seq in 7..=260 {
            events.push(event(
                seq,
                "message",
                "message",
                json!({"role":"assistant","text":"progress"}),
            ));
        }
        let replies = [
            stream(events[..256].to_vec()),
            stream(events[256..].to_vec()),
        ];
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for body in replies {
                let (mut socket, _) = listener.accept().unwrap();
                requests.push(request(&mut socket).0);
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            requests
        });
        let pool = RemotePool::new(
            Arc::new(move |_| {
                Client::from_url(&endpoint, "unused").map_err(|error| remote_error(&error))
            }),
            Arc::new(|_| Ok(json!([]))),
        );
        let cancel = AtomicBool::new(false);
        let input = Input {
            id: task_id(&handle.session),
            text: "work".into(),
            mode: "queue".into(),
            ..Default::default()
        };
        pool.expect_task(&handle, &parent, &input).unwrap();
        let partial = pool.observe(&handle, &cancel).unwrap_err();
        assert_eq!(partial.code, ErrorCode::Unavailable);
        let live = pool.observe(&handle, &cancel).unwrap();
        assert_eq!(live["seq"], 260);
        assert_eq!(live["approval"]["id"], "approval");
        let requests = server.join().unwrap();
        assert!(requests[1].contains("events?after=256"));
    }

    #[test]
    fn a_held_resolver_cannot_use_a_newer_observation_base() {
        for fail in [false, true] {
            let (handle, events) = running_child();
            let (endpoint, server) = serve(vec![(200, stream(events))]);
            let winner = Client::from_url(&endpoint, "unused").unwrap();
            let calls = std::sync::atomic::AtomicUsize::new(0);
            let (ready, started) = std::sync::mpsc::sync_channel(0);
            let (release, released) = std::sync::mpsc::channel();
            let released = Mutex::new(released);
            let pool = RemotePool::new(
                Arc::new(move |_| {
                    if calls.fetch_add(1, Ordering::Relaxed) != 0 {
                        return Ok(winner.clone());
                    }
                    ready.send(()).unwrap();
                    lock(&released)
                        .recv_timeout(Duration::from_secs(3))
                        .unwrap();
                    if fail {
                        Err(SessionError::unavailable("old resolver failure"))
                    } else {
                        Client::from_url("http://127.0.0.1:1", "unused")
                            .map_err(|error| remote_error(&error))
                    }
                }),
                Arc::new(|_| Ok(json!([]))),
            );
            std::thread::scope(|scope| {
                let attempt = scope.spawn(|| pool.observe(&handle, &AtomicBool::new(false)));
                started.recv_timeout(Duration::from_secs(3)).unwrap();
                let winning = pool.observe(&handle, &AtomicBool::new(false)).unwrap();
                assert_eq!(winning["turn"], "turn");
                release.send(()).unwrap();
                let error = attempt.join().unwrap().unwrap_err();
                assert_eq!(error.to_string(), "remote child observation was superseded");
                let cell = pool.observation(&handle);
                let state = lock(&cell);
                assert_eq!(Some(state.state.last_seq), winning["seq"].as_u64());
                assert_eq!(
                    state.endpoint.as_ref(),
                    Some(Client::from_url(&endpoint, "unused").unwrap().endpoint())
                );
            });
            assert!(server.join().unwrap()[0].0.contains("events?after=0"));
        }
    }

    #[test]
    fn displaced_observation_drops_after_both_fences_release() {
        let (handle, events) = running_child();
        let (endpoint, server) = serve(vec![(200, stream(events))]);
        let pool = pool(endpoint);
        let cell = pool.observation(&handle);
        let owner = Arc::new(Mutex::new(()));
        let (sent, observed) = std::sync::mpsc::channel();
        let (probe_owner, probe_cell) = (owner.clone(), Arc::downgrade(&cell));
        lock(&cell).retire_probe = RetireProbe(Some(Box::new(move || {
            let cell = probe_cell.upgrade().unwrap();
            sent.send((probe_owner.try_lock().is_ok(), cell.try_lock().is_ok()))
                .unwrap();
        })));
        let fence = |action: &mut dyn FnMut()| {
            let _owner = lock(&owner);
            action();
            true
        };
        let (_, snapshot, _, _) = pool
            .observe_fenced(&handle, &AtomicBool::new(false), None, &fence)
            .unwrap();
        assert_eq!(snapshot["turn"], "turn");
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(1)).unwrap(),
            (true, true)
        );
        assert_eq!(server.join().unwrap().len(), 1);
    }

    pub(crate) fn probe_unbound_replay(
        pool: &RemotePool,
        handle: &RemoteHandle,
        owner_available: impl FnOnce() -> bool + Send + 'static,
    ) -> std::sync::mpsc::Receiver<(bool, bool)> {
        let cell = pool.observation(handle);
        let mut state = lock(&cell);
        assert!(state.expected_text.is_none());
        assert!(state.state.last_seq > 0);
        assert!(state.endpoint.is_some());
        let (sent, observed) = std::sync::mpsc::channel();
        let cell = Arc::downgrade(&cell);
        state.retire_probe = RetireProbe(Some(Box::new(move || {
            let owner = owner_available();
            let cell = cell.upgrade().is_some_and(|cell| cell.try_lock().is_ok());
            let _ = sent.send((owner, cell));
        })));
        observed
    }

    #[test]
    fn first_observer_binding_retires_after_both_fences_release() {
        let (handle, events) = running_child();
        let parent = events[0]["session"]["parent"].clone();
        let body = stream(events);
        let (endpoint, server) = serve(vec![
            (200, body.clone()),
            (200, body),
            (200, stream(vec![])),
        ]);
        let pool = Arc::new(pool(endpoint));
        let cancel = AtomicBool::new(false);
        assert_eq!(pool.observe(&handle, &cancel).unwrap()["seq"], 6);
        let owner = Arc::new(Mutex::new(()));
        let observed = probe_unbound_replay(&pool, &handle, {
            let owner = owner.clone();
            move || owner.try_lock().is_ok()
        });
        let input = Input {
            id: task_id(&handle.session),
            text: "work".into(),
            ..Default::default()
        };
        let fence = |action: &mut dyn FnMut()| {
            let _owner = lock(&owner);
            action();
            true
        };
        let cell = pool.observation(&handle);
        let base = lock(&cell).clone();
        let revision = base.revision;
        assert!(
            pool.observe_bound(&handle, &parent, &input, false, &cancel, &|_| false)
                .is_none()
        );
        assert_eq!(lock(&cell).revision, revision);
        BEFORE_FOLD.set(Some(Box::new({
            let (pool, handle, cell, owner) =
                (pool.clone(), handle.clone(), cell.clone(), owner.clone());
            move || {
                // try publishing a candidate from the pre-binding base before the new replay can publish.
                let cancel = AtomicBool::new(false);
                let client = pool.client(&handle, &cancel).unwrap();
                let error = RemotePool::fold_observation(
                    &ObservationRequest {
                        client: &client,
                        handle: &handle,
                        cancel: &cancel,
                        deadline: None,
                    },
                    &cell,
                    &base,
                    &|action| {
                        let _owner = lock(&owner);
                        action();
                        true
                    },
                    &mut None,
                )
                .unwrap_err();
                assert_eq!(error.to_string(), "remote child observation was superseded");
                let current = lock(&cell);
                assert_eq!(current.revision, revision + 1);
                assert_eq!(current.state.last_seq, 0);
                assert_eq!(current.expected_text.as_deref(), Some("work"));
            }
        })));
        let evidence = pool
            .observe_bound(&handle, &parent, &input, false, &cancel, &fence)
            .unwrap();
        assert_eq!(evidence.result.unwrap()["turn"], "turn");
        assert_eq!(lock(&cell).revision, revision + 2);
        let requests = server.join().unwrap();
        assert!(requests[1].0.contains("events?after=0 "));
        assert!(requests[2].0.contains("events?after=6 "));
        assert_eq!(observed.try_recv().unwrap(), (true, true));
    }

    #[test]
    fn repeat_and_conflicting_bindings_keep_the_cursor() {
        let (handle, events) = running_child();
        let parent = events[0]["session"]["parent"].clone();
        let (endpoint, server) = serve(vec![(200, stream(events))]);
        let pool = pool(endpoint);
        let input = Input {
            id: task_id(&handle.session),
            text: "work".into(),
            ..Default::default()
        };
        pool.expect_task(&handle, &parent, &input).unwrap();
        assert_eq!(
            pool.observe(&handle, &AtomicBool::new(false)).unwrap()["seq"],
            6
        );
        server.join().unwrap();
        let cell = pool.observation(&handle);
        let revision = lock(&cell).revision;
        for (binding, code) in [
            (&parent, ErrorCode::Unavailable),
            (&Value::Null, ErrorCode::Conflict),
        ] {
            // cancellation prevents any new fold, but does not skip binding.
            let evidence = pool
                .observe_bound(
                    &handle,
                    binding,
                    &input,
                    false,
                    &AtomicBool::new(true),
                    &unfenced,
                )
                .unwrap();
            assert_eq!(evidence.result.unwrap_err().code, code);
            let state = lock(&cell);
            assert_eq!(state.revision, revision);
            assert_eq!(state.state.last_seq, 6);
            assert_eq!(state.parent, parent);
        }
        assert!(pool.bind_stop_task(&handle, &parent, &input).is_ok());
        assert_eq!(lock(&cell).revision, revision + 1);
        assert_eq!(lock(&cell).state.last_seq, 6);
        assert!(
            matches!(pool.bind_stop_task(&handle, &Value::Null, &input), Err(error) if error.code == ErrorCode::Conflict)
        );
        let state = lock(&cell);
        assert_eq!(state.revision, revision + 2);
        assert_eq!(state.state.last_seq, 6);
        assert_eq!(state.parent, parent);
    }

    #[test]
    fn held_child_observation_does_not_block_another_child() {
        let pool = pool("http://127.0.0.1:1".into());
        let held = fixture_handle();
        let other = RemoteHandle {
            session: "c".repeat(32),
            ..held.clone()
        };
        let (ready, started) = std::sync::mpsc::sync_channel(0);
        let (release, released) = std::sync::mpsc::channel();
        let (read, observed) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let pool = &pool;
            scope.spawn(move || {
                pool.with_observation(&held, |_| {
                    ready.send(()).unwrap();
                    released.recv().unwrap();
                });
            });
            started.recv().unwrap();
            scope.spawn(|| {
                pool.with_observation(&other, |state| {
                    read.send(state.state.last_seq).unwrap();
                });
            });
            let result = observed.recv_timeout(Duration::from_secs(1));
            release.send(()).unwrap();
            assert_eq!(
                result,
                Ok(0),
                "an unrelated cursor read waited for the held replay"
            );
        });
    }
}
