//! Outbound remote supervision uses the same client transport as the viewer.
use crate::ErrorCode;
use crate::{Result, SessionError, valid_id};
use ev_client::Client;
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
const TEXT_LIMIT: usize = 64 << 10;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHandle {
    pub machine: String,
    pub session: String,
    pub client: String,
}
pub trait RemoteChildren: Send + Sync {
    fn models(&self, machine: &str, cancel: &AtomicBool) -> Result<Value>;
    fn launch(
        &self,
        machine: &str,
        description: Value,
        input: Input,
        cancel: &AtomicBool,
    ) -> Result<RemoteHandle>;
    fn observe(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<Value>;
    fn decide(&self, handle: &RemoteHandle, decision: Decision, cancel: &AtomicBool) -> Result<()>;
    fn stop(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<()>;
    fn machines(&self, cancel: &AtomicBool) -> Result<Value>;
}
type Resolver = Arc<dyn Fn(&str) -> Result<Client> + Send + Sync>;
type Listing = Arc<dyn Fn(&AtomicBool) -> Result<Value> + Send + Sync>;
#[derive(Clone, Default)]
struct Observation {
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
}
impl Observation {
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
pub struct RemotePool {
    resolve: Resolver,
    list: Listing,
    observations: Mutex<HashMap<(String, String), Observation>>,
}
impl RemotePool {
    pub fn new(resolve: Resolver, list: Listing) -> Self {
        Self {
            resolve,
            list,
            observations: Mutex::default(),
        }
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
                let info = self.observe(handle, cancel).map_err(|_| error.clone())?;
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
            self.observations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry((handle.machine.clone(), handle.session.clone()))
                .or_default()
                .controller = controller.into();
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
        if self
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&(handle.machine.clone(), handle.session.clone()))
            .is_some_and(|o| o.state.seen(&input.id))
        {
            return Ok(());
        }
        match client
            .child_submit(&handle.session, input, CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))
        {
            Ok(()) => Ok(()),
            Err(error) if error.code == ErrorCode::Unavailable => {
                self.observe(handle, cancel).map_err(|_| error.clone())?;
                let cache = self
                    .observations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if cache
                    .get(&(handle.machine.clone(), handle.session.clone()))
                    .is_some_and(|o| o.state.seen(&input.id))
                {
                    Ok(())
                } else {
                    Err(error)
                }
            }
            Err(error) => Err(error),
        }
    }
    fn snapshot(&self, handle: &RemoteHandle) -> Result<Value> {
        let mut cache = self
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = cache
            .get_mut(&(handle.machine.clone(), handle.session.clone()))
            .ok_or_else(|| SessionError::unavailable("remote child observation is unavailable"))?;
        let task_running = state.ended.is_null()
            && state.task_turn.is_some()
            && state.task_turn == state.state.turn;
        let controls = state.controller.is_empty() || state.controller == handle.client;
        let activities = std::mem::take(&mut state.activities);
        Ok(
            json!({"id":state.state.session.id,"cwd":state.state.session.cwd,"parent":state.state.session.parent,"status":if state.state.closed{"closed"}else if task_running{"running"}else{"idle"},"closed":state.state.closed,"turn":if task_running{state.task_turn.clone()}else{None},"current_turn":state.state.turn,"ended":state.ended,"approval":if task_running && controls{state.state.approval.clone()}else{None},"text":state.text,"updated":state.updated,"seq":state.state.last_seq,"controller":state.controller,"activities":activities}),
        )
    }
    fn apply(&self, handle: &RemoteHandle, events: Vec<Value>) -> Result<()> {
        let mut cache = self
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = cache
            .entry((handle.machine.clone(), handle.session.clone()))
            .or_default();
        // validate the complete batch before advancing the reconnect cursor.
        let mut candidate = current.clone();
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
            let event: Event = serde_json::from_value(raw.clone())
                .map_err(|e| SessionError::invalid(format!("invalid remote child event: {e}")))?;
            let turn = candidate.state.turn.clone();
            if event.kind == "input"
                && raw["input"]["id"] == candidate.task
                && candidate
                    .expected_text
                    .as_ref()
                    .is_some_and(|expected| raw["input"]["text"] != *expected)
            {
                return Err(SessionError::conflict(
                    "remote child already accepted a different task",
                ));
            }
            candidate
                .state
                .apply(&event)
                .map_err(|e| SessionError::invalid(format!("invalid remote child history: {e}")))?;
            if candidate.state.session.id != handle.session {
                return Err(SessionError::invalid(
                    "remote child journal identity changed",
                ));
            }
            if !candidate.parent.is_null()
                && serde_json::to_value(&candidate.state.session.parent)
                    .map_err(|e| SessionError::invalid(e.to_string()))?
                    != candidate.parent
            {
                return Err(SessionError::conflict(
                    "remote child journal belongs to another parent",
                ));
            }
            if event.kind == "message" && raw["message"]["input"] == candidate.task {
                candidate.task_turn.clone_from(&candidate.state.turn);
            }
            if event.kind == "message" && turn.is_some() && turn == candidate.task_turn {
                candidate.activity(handle, &raw["message"]);
            }
            if event.kind == "message"
                && turn.is_some()
                && turn == candidate.task_turn
                && raw["message"]["role"] == "assistant"
                && raw["message"]["tool_calls"]
                    .as_array()
                    .is_none_or(Vec::is_empty)
            {
                candidate.text = ev_tools::cap_at(
                    raw["message"]["text"].as_str().unwrap_or_default(),
                    TEXT_LIMIT,
                );
            }
            if event.kind == "turn.end" && turn.is_some() && turn == candidate.task_turn {
                candidate.ended = raw["turn_end"].clone();
            }
            if event.kind == "discard" && raw["discard"]["input"] == candidate.task {
                candidate.ended = json!({"status":"failed","error":raw["discard"]["reason"]});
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
        *current = candidate;
        Ok(())
    }
}
impl RemoteChildren for RemotePool {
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
            client: format!("ev-parent-{session}"),
            session,
        };
        let client = self.client(&handle, cancel)?;
        {
            let mut cache = self
                .observations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let observation = cache
                .entry((handle.machine.clone(), handle.session.clone()))
                .or_default();
            if observation
                .expected_text
                .as_ref()
                .is_some_and(|text| text != &input.text)
            {
                return Err(SessionError::conflict(
                    "remote child task changed for the same identity",
                ));
            }
            observation.task.clone_from(&input.id);
            observation.expected_text = Some(input.text.clone());
            observation.parent = description["parent"].clone();
        }
        self.ensure_created(&client, &handle, &description, cancel)?;
        self.ensure_submitted(&client, &handle, &input, cancel)?;
        check(cancel)?;
        Ok(handle)
    }
    fn observe(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<Value> {
        let client = self.client(handle, cancel)?;
        let after = self
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&(handle.machine.clone(), handle.session.clone()))
            .map_or(0, |o| o.state.last_seq);
        let (events, complete) = match client.child_event_batch(
            &handle.session,
            after,
            CALL_TIMEOUT,
        ) {
            Ok(events) => events,
            Err(error) if error.code() == Some("cursor") => {
                return Err(SessionError::conflict(
                    "remote child history was replaced or truncated; inspect it before continuing",
                ));
            }
            Err(error) => return Err(remote_error(&error)),
        };
        check(cancel)?;
        self.apply(handle, events)?;
        if !complete {
            return Err(SessionError::unavailable(
                "remote child replay is catching up",
            ));
        }
        self.snapshot(handle)
    }
    fn decide(&self, handle: &RemoteHandle, decision: Decision, cancel: &AtomicBool) -> Result<()> {
        let client = self.client(handle, cancel)?;
        client
            .child_decide(&handle.session, &decision, CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))?;
        check(cancel)
    }
    fn stop(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<()> {
        let client = self.client(handle, cancel)?;
        let snapshot = self.observe(handle, cancel)?;
        if snapshot["controller"]
            .as_str()
            .is_some_and(|owner| !owner.is_empty() && owner != handle.client)
        {
            return Err(SessionError::conflict(
                "remote child is controlled by another client",
            ));
        }
        let turn = snapshot["current_turn"].as_str().unwrap_or_default();
        if snapshot["status"] == "closed" || turn.is_empty() {
            return Ok(());
        }
        client
            .child_interrupt(&handle.session, turn, CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))?;
        check(cancel)
    }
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
mod tests {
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

    fn request(stream: &mut TcpStream) -> (String, Value) {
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
    fn stream(events: Vec<Value>) -> String {
        let mut text = String::new();
        for event in events {
            text.push_str(&event.to_string());
            text.push('\n');
        }
        text.push_str("{\"type\":\"live\",\"live\":{}}\n");
        text
    }
    fn awaiting_events(id: &str, parent: &Value, input: &str) -> Vec<Value> {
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
            "{}".into(),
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
        assert!(requests.iter().all(|(head, _)| !head.contains("/claim ")));
        assert!(
            requests
                .iter()
                .all(|(head, _)| head.contains(&handle.client))
        );
        assert_eq!(requests[0].1["parent"]["call"], "delegate-call");
    }
    #[test]
    fn lost_launch_responses_are_confirmed_from_remote_durable_events() {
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
            None,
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
                .filter(|(head, _)| head.lines().next().unwrap().contains("/input "))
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
    fn offline_pool() -> RemotePool {
        RemotePool::new(
            Arc::new(|_| panic!("unexpected network")),
            Arc::new(|_| Ok(json!([]))),
        )
    }
    fn fixture_handle() -> RemoteHandle {
        RemoteHandle {
            machine: "worker".into(),
            session: "a".repeat(32),
            client: "parent".into(),
        }
    }
    #[test]
    fn task_result_survives_later_human_turns_and_approvals() {
        let pool = offline_pool();
        let handle = fixture_handle();
        let input = task_id(&handle.session);
        pool.apply(
            &handle,
            awaiting_events(
                &handle.session,
                &json!({"session":"b".repeat(32),"call":"delegate"}),
                &input,
            ),
        )
        .unwrap();
        pool.apply(&handle, completed_events()).unwrap();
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
        pool.apply(&handle, later).unwrap();
        let info = pool.snapshot(&handle).unwrap();
        assert_eq!(info["ended"]["id"], "turn");
        assert_eq!(info["text"], "finished");
        assert!(info["turn"].is_null());
        assert!(info["approval"].is_null());
        assert_eq!(info["current_turn"], "human-turn");
        assert_eq!(info["activities"].as_array().unwrap().len(), 2);
        assert_eq!(pool.snapshot(&handle).unwrap()["activities"], json!([]));
    }
    #[test]
    fn discarded_task_reports_failure_instead_of_waiting_forever() {
        let pool = offline_pool();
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
        pool.apply(&handle, events).unwrap();
        let info = pool.snapshot(&handle).unwrap();
        assert_eq!(info["ended"]["status"], "failed");
        assert_eq!(info["ended"]["error"], "server restarted");
    }
    #[test]
    fn human_control_withdraws_remote_task_approval_without_claiming_it() {
        let pool = offline_pool();
        let handle = fixture_handle();
        let mut events = awaiting_events(&handle.session, &Value::Null, &task_id(&handle.session));
        events.push(json!({"type":"live","live":{"controller":"human"}}));
        pool.apply(&handle, events).unwrap();
        let info = pool.snapshot(&handle).unwrap();
        assert!(info["approval"].is_null());
        assert_eq!(info["controller"], "human");
        assert_eq!(info["turn"], "turn");
    }
    #[test]
    fn large_replay_advances_cursor_without_exposing_partial_approvals() {
        let handle = fixture_handle();
        let mut events = awaiting_events(&handle.session, &Value::Null, &task_id(&handle.session));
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
        let partial = pool.observe(&handle, &cancel).unwrap_err();
        assert_eq!(partial.code, ErrorCode::Unavailable);
        let live = pool.observe(&handle, &cancel).unwrap();
        assert_eq!(live["seq"], 260);
        assert_eq!(live["approval"]["id"], "approval");
        let requests = server.join().unwrap();
        assert!(requests[1].contains("events?after=256"));
    }
}
