//! Outbound remote supervision uses the same client transport as the viewer.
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
#[derive(Default)]
struct Observation {
    state: State,
    ended: Value,
    text: String,
    updated: Value,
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
            Err(error) if error.code == "unavailable" => {
                check(cancel)?;
                let events = client
                    .child_events(&handle.session, 0, CALL_TIMEOUT)
                    .map_err(|_| error.clone())?;
                let info = events
                    .iter()
                    .find_map(|event| {
                        (event["type"] == "session").then(|| event["session"].clone())
                    })
                    .ok_or(error)?;
                self.apply(handle, events)?;
                info
            }
            Err(error) => return Err(error),
        };
        if info["id"] != description["id"] || info["parent"] != description["parent"] {
            return Err(SessionError::conflict(
                "remote session identity belongs to another parent or tool call",
            ));
        }
        Ok(())
    }
    fn ensure_claimed(
        &self,
        client: &Client,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
    ) -> Result<()> {
        check(cancel)?;
        match client
            .child_claim(&handle.session, CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))
        {
            Ok(()) => Ok(()),
            Err(error) if error.code == "unavailable" => {
                check(cancel)?;
                let events = client
                    .child_events(&handle.session, 0, CALL_TIMEOUT)
                    .map_err(|_| error.clone())?;
                let claimed = events.iter().any(|event| {
                    event["type"] == "live" && event["live"]["controller"] == handle.client
                });
                self.apply(handle, events)?;
                if claimed { Ok(()) } else { Err(error) }
            }
            Err(error) => Err(error),
        }
    }
    fn ensure_submitted(
        &self,
        client: &Client,
        handle: &RemoteHandle,
        input: &Input,
        cancel: &AtomicBool,
    ) -> Result<()> {
        check(cancel)?;
        match client
            .child_submit(&handle.session, input, CALL_TIMEOUT)
            .map_err(|error| remote_error(&error))
        {
            Ok(()) => Ok(()),
            Err(error) if error.code == "unavailable" => {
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
        let cache = self
            .observations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = cache
            .get(&(handle.machine.clone(), handle.session.clone()))
            .ok_or_else(|| {
                SessionError::new("unavailable", "remote child observation is unavailable")
            })?;
        Ok(
            json!({"id":state.state.session.id,"cwd":state.state.session.cwd,"parent":state.state.session.parent,"status":if state.state.closed{"closed"}else if state.state.turn.is_some(){"running"}else{"idle"},"closed":state.state.closed,"turn":state.state.turn,"ended":state.ended,"approval":state.state.approval,"text":state.text,"updated":state.updated,"seq":state.state.last_seq}),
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
        let mut candidate = Observation {
            state: current.state.clone(),
            ended: current.ended.clone(),
            text: current.text.clone(),
            updated: current.updated.clone(),
        };
        for raw in events {
            let seq = raw["seq"].as_u64().unwrap_or_default();
            if seq == 0 || seq <= candidate.state.last_seq {
                continue;
            }
            let event: Event = serde_json::from_value(raw.clone())
                .map_err(|e| SessionError::invalid(format!("invalid remote child event: {e}")))?;
            candidate
                .state
                .apply(&event)
                .map_err(|e| SessionError::invalid(format!("invalid remote child history: {e}")))?;
            if candidate.state.session.id != handle.session {
                return Err(SessionError::invalid(
                    "remote child journal identity changed",
                ));
            }
            if event.kind == "message"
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
            if event.kind == "turn.end" {
                candidate.ended = raw["turn_end"].clone();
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
        mut description: Value,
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
            || !valid_id(&input.id)
        {
            return Err(SessionError::invalid(
                "remote child requires machine, session, parent, call and deterministic input identities",
            ));
        }
        if description["parent"]["machine"]
            .as_str()
            .is_none_or(str::is_empty)
        {
            description["parent"]["machine"] = json!("remote");
        }
        let handle = RemoteHandle {
            machine: machine.into(),
            client: format!("ev-parent-{session}"),
            session,
        };
        let client = self.client(&handle, cancel)?;
        self.ensure_created(&client, &handle, &description, cancel)?;
        self.ensure_claimed(&client, &handle, cancel)?;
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
        let events = match client.child_events(&handle.session, after, CALL_TIMEOUT) {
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
        let turn = snapshot["turn"].as_str().unwrap_or_default();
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
        Err(SessionError::new(
            "unavailable",
            "remote child operation cancelled",
        ))
    } else {
        Ok(())
    }
}
fn remote_error(error: &ev_client::Error) -> SessionError {
    let code = match error.code() {
        Some("not_found") => "not_found",
        Some("conflict" | "not_controller" | "cursor") => "conflict",
        Some("unauthorized" | "forbidden") => "forbidden",
        Some("closed") => "closed",
        _ => "unavailable",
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
        pool.stop(&handle, &cancel).unwrap();
        let requests = server.join().unwrap();
        assert!(requests[5].0.contains("events?after=6"));
        assert!(requests[6].0.contains("events?after=10"));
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
            Some("{}".into()),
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
        assert_eq!(calls.len(), 5);
        assert!(calls[1].0.contains("events?after=0"));
        assert!(calls[4].0.contains("events?after=1"));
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
}
