thread_local! {
    pub(crate) static BEFORE_STOP_CLAIM: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    pub(crate) static BEFORE_FOLD: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}
use super::*;
use crate::remote_children::observation::{RetireProbe, TEXT_LIMIT};
use serde_json::json;
use std::sync::atomic::Ordering;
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
            json!({"id":id,"cwd":"/tmp","parent":parent,"settings":{"model":"fixture"}}),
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
fn serve(replies: Vec<(u16, String)>) -> (String, std::thread::JoinHandle<Vec<(String, Value)>>) {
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
fn outbound_child_supervision_resumes_cursor() {
    let id = "a".repeat(32);
    let parent = "b".repeat(32);
    let input = "c".repeat(32);
    let remote_parent = json!({"session":parent,"call":"delegate-call","machine":"local-host"});
    let description =
        json!({"id":id,"cwd":"/tmp","parent":remote_parent,"provider":"codex","model":"fixture"});
    let events = awaiting_events(&id, &remote_parent, &input);
    let completed = completed_events();
    let replies = vec![
        json!({"id":id,"parent":remote_parent}).to_string(),
        input_acceptance(&input, 2),
        stream(events),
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
            Client::from_url(&endpoint, "ignored-resolver-id").map_err(|error| remote_error(&error))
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
    assert_eq!(pending["activities"].as_array().unwrap().len(), 1);
    assert_eq!(pending["activities"][0]["tool"], "shell");
    let done = pool.observe(&handle, &cancel).unwrap();
    assert_eq!(done["status"], "idle");
    assert_eq!(done["text"], "finished");
    assert_eq!(done["ended"]["status"], "done");
    assert_eq!(done["activities"].as_array().unwrap().len(), 1);
    pool.stop(&handle, &cancel).unwrap();
    let requests = server.join().unwrap();
    assert!(requests[3].0.contains("events?after=6"));
    assert!(requests[4].0.contains("events?after=10"));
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
        json!({"id":id,"cwd":"/tmp","parent":parent,"settings":{"model":"fixture"}}),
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
            json!({"id":id,"cwd":"/tmp","parent":parent}),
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
    let refusal = json!({"error":"the turn this input steers is not running","code":"conflict"});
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
    let refusal = json!({"error":"the turn changed; reload before interrupting","code":"conflict"});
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
            &awaiting_events(
                &handle.session,
                &json!({"session":"b".repeat(32),"call":"delegate"}),
                &input,
            ),
        )
        .unwrap();
    observation.apply(&handle, &completed_events()).unwrap();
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
    observation.apply(&handle, &later).unwrap();
    let info = observation.snapshot();
    assert_eq!(info["ended"]["id"], "turn");
    assert_eq!(info["text"], "finished");
    assert!(info["turn"].is_null());
    assert!(info["approval"].is_null());
    assert_eq!(info["current_turn"], "human-turn");
    assert_eq!(info["activities"].as_array().unwrap().len(), 2);
    assert_eq!(observation.snapshot()["activities"], json!([]));
    observation
        .apply(
            &handle,
            &[event(
                17,
                "turn.end",
                "turn_end",
                json!({"id":"human-turn","status":"done"}),
            )],
        )
        .unwrap();
    let info = observation.snapshot();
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
    observation.apply(&handle, &events).unwrap();
    let info = observation.snapshot();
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
fn remote_child_observation_keeps_the_human_controller() {
    let mut observation = Observation::default();
    let handle = fixture_handle();
    let mut events = awaiting_events(&handle.session, &Value::Null, &task_id(&handle.session));
    events.push(json!({"type":"live","live":{"controller":"human"}}));
    observation.apply(&handle, &events).unwrap();
    let info = observation.snapshot();
    assert_eq!(info["controller"], "human");
    assert_eq!(info["turn"], "turn");
}
#[test]
fn large_replay_advances_cursor_without_exposing_partial_results() {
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
