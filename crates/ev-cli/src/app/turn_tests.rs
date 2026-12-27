use serde_json::{Value, json};

use super::*;

// Only tests of the outage deadline should depend on a short timeout.
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(10);
const OUTAGE_TIMEOUT: Duration = Duration::from_millis(300);

fn input(id: &str, text: &str) -> Input {
    Input {
        id: id.into(),
        text: text.into(),
        ..Input::default()
    }
}

fn queued_input(id: &str, text: &str) -> Input {
    Input {
        mode: "queue".into(),
        ..input(id, text)
    }
}

fn event(kind: &str, message: &Value) -> ev_protocol::Event {
    serde_json::from_value(json!({
        "time": "2026-10-31T00:00:00Z", "type": kind, "message": message,
    }))
    .unwrap()
}

/// A server giving each connection the next of `responses`, and then
/// refusing them.
fn scripted(responses: Vec<String>) -> (Client, std::thread::JoinHandle<()>) {
    let (client, _, server) = recorded(responses);
    (client, server)
}

/// `scripted`, which also says what each request asked: a command's
/// type, or the method and path of anything else.
fn recorded(
    responses: Vec<String>,
) -> (
    Client,
    std::sync::mpsc::Receiver<String>,
    std::thread::JoinHandle<()>,
) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let (asked, requests) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        for response in responses {
            let deadline = Instant::now() + Duration::from_secs(5);
            let socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("expected scripted request: {error}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(socket);
            let mut length = 0;
            let mut head = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if head.is_empty() {
                    head = line.split(' ').take(2).collect::<Vec<_>>().join(" ");
                }
                if let Some(value) = line.to_lowercase().strip_prefix("content-length: ") {
                    length = value.trim().parse().unwrap();
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut request = vec![0; length];
            reader.read_exact(&mut request).unwrap();
            let kind = serde_json::from_slice::<Value>(&request)
                .ok()
                .and_then(|body| {
                    let kind = body["type"].as_str()?;
                    if kind == "turn.interrupt" {
                        Some(format!(
                            "{kind} {} {} {}",
                            body["expect"]["turn"],
                            body["expect"]["last_input"],
                            body["expected_incarnation"]
                        ))
                    } else if kind == "input.submit_plan" {
                        Some(format!(
                            "{kind} {} {} {}",
                            body["lineage"],
                            body["input"]["expected_incarnation"],
                            body["expected_planning"]
                        ))
                    } else if kind == "input.submit" || body.get("expected_incarnation").is_some() {
                        Some(format!("{kind} {}", body["expected_incarnation"]))
                    } else {
                        Some(kind.to_owned())
                    }
                });
            let response = if head.starts_with("GET /v1/sessions/")
                && head.contains("/events?")
                && response.starts_with("HTTP/1.1 200 OK\r\n")
                && !response.contains("X-Ev-Lineage:")
            {
                response.replacen(
                    "HTTP/1.1 200 OK\r\n",
                    "HTTP/1.1 200 OK\r\nX-Ev-Lineage: fixture-life\r\n",
                    1,
                )
            } else {
                response
            };
            let _ = asked.send(kind.unwrap_or(head));
            reader.get_mut().write_all(response.as_bytes()).unwrap();
        }
    });
    (
        Client::new(Endpoint::Tcp(address.to_string()), "fixture"),
        requests,
        server,
    )
}

fn reply(status: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[test]
fn signal_interrupt_keeps_input_across_follow_up_and_stops_on_conflict() {
    let listing = |turn: &str| {
        reply(
            "200 OK",
            &format!(
                r#"[{{"id":"s","cwd":"/","status":"running","updated":"2026-10-31T00:00:00Z","incarnation":"inc","turn":"{turn}"}}]"#
            ),
        )
    };
    let (client, requests, server) = recorded(vec![
        listing("first"),
        reply("200 OK", "{}"),
        listing("child-follow-up"),
        reply(
            "409 Conflict",
            r#"{"code":"conflict","reason":"interrupt_input_changed","error":"input changed"}"#,
        ),
    ]);
    assert!(stop_delivered_turn(&client, "s", "inc", "ask-input", "resume", "close").is_err());
    server.join().unwrap();
    let seen: Vec<_> = requests.try_iter().collect();
    assert_eq!(
        seen,
        [
            "GET /v1/sessions",
            "turn.interrupt \"first\" \"ask-input\" \"inc\"",
            "GET /v1/sessions",
            "turn.interrupt \"child-follow-up\" \"ask-input\" \"inc\"",
        ]
    );
}

#[test]
fn a_lost_submit_is_sent_again_until_its_bound() {
    let input = input("stable", "hi");
    // a guarded submit can retry the frozen input after a lost response.
    let mut cut = vec![String::new(); 4];
    cut.push(reply(
        "200 OK",
        r#"{"seq":1,"input":{"id":"stable","seq":1},"lineage":"journal"}"#,
    ));
    let (client, server) = scripted(cut);
    let bound = |ms| Some(Duration::from_millis(ms));
    submit_until(&client, "s", &input, "inc", None, bound(10_000), "resume").unwrap();
    server.join().unwrap();
    // a server that stays away fails once the bound passes.
    let (client, server) = scripted(vec![String::new(); 3]);
    let error = submit_until(&client, "s", &input, "inc", None, bound(200), "resume")
        .unwrap_err()
        .to_string();
    assert!(error.contains("unreachable"), "{error}");
    server.join().unwrap();
    // a refusal is final at once.
    let (client, server) = scripted(vec![reply("400 Bad Request", r#"{"error":"bad"}"#)]);
    assert!(submit_until(&client, "s", &input, "inc", None, bound(10_000), "resume").is_err());
    server.join().unwrap();
}

#[test]
fn server_lost_gives_up_only_with_a_bound() {
    let long_ago = Instant::now().checked_sub(Duration::from_secs(60)).unwrap();
    let bound = Some(Duration::from_secs(30));
    assert!(server_lost(&mut Some(long_ago), "cut", bound, "resume").is_err());
    assert!(server_lost(&mut Some(long_ago), "cut", None, "resume").is_ok());
}

#[test]
fn a_later_refusal_does_not_clear_an_uncertain_submit() {
    let input = input("stable", "hi");
    let (client, server) = scripted(vec![
        String::new(),
        String::new(),
        String::new(),
        reply(
            "400 Bad Request",
            r#"{"code":"conflict","error":"refused"}"#,
        ),
    ]);
    let error = submit_until(
        &client,
        "s",
        &input,
        "inc",
        None,
        Some(SCRIPT_TIMEOUT),
        "resume",
    )
    .unwrap_err()
    .to_string();
    server.join().unwrap();
    assert!(error.contains("outcome is unknown"), "{error}");
}

#[test]
fn guarded_submit_resolves_lost_acceptance_only_on_original_incarnation() {
    let session = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let input = input("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "hi");
    for incarnation in ["original", "replacement"] {
        let status = format!(
            r#"{{"id":"{}","seq":1,"lineage":"journal","incarnation":"{incarnation}","status":"queued"}}"#,
            input.id
        );
        let (client, requests, server) = recorded(vec![
            String::new(),
            String::new(),
            String::new(),
            reply("200 OK", &status),
        ]);
        let result = submit_until(
            &client,
            session,
            &input,
            "original",
            None,
            Some(SCRIPT_TIMEOUT),
            "resume",
        );
        server.join().unwrap();
        if incarnation == "original" {
            result.unwrap();
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("outcome is unknown"), "{error}");
        }
        let asked: Vec<_> = requests.try_iter().collect();
        assert_eq!(asked[0], "input.submit \"original\"");
        assert!(
            asked
                .last()
                .unwrap()
                .ends_with(&format!("/inputs/{}", input.id))
        );
    }
}

#[test]
fn a_lost_response_cannot_turn_a_discard_or_id_collision_into_acceptance() {
    let session = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let input = input("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "my prompt");
    for collision in [false, true] {
        let mut status = json!({
            "id": input.id, "incarnation": "original", "lineage": "journal",
            "seq": 1, "status": "queued"
        });
        let mut replies = vec![String::new()];
        if collision {
            replies.push(reply(
                "409 Conflict",
                r#"{"code":"conflict","reason":"input_id_conflict","error":"different input"}"#,
            ));
        } else {
            replies.extend([String::new(), String::new()]);
            status["status"] = json!("discarded");
            status["resolved_seq"] = json!(2);
        }
        replies.push(reply("200 OK", &status.to_string()));
        let (client, requests, server) = recorded(replies);
        let result = submit_until(
            &client,
            session,
            &input,
            "original",
            None,
            Some(Duration::from_secs(3)),
            "resume",
        );
        if collision {
            // A different input owns this ID. Its status cannot confirm ours.
            let error = result.unwrap_err().to_string();
            assert!(error.contains("different input"), "{error}");
            // Confirm the unrelated queued record was still available.
            client.input_status(session, &input.id).unwrap();
            assert_eq!(requests.try_iter().count(), 3);
        } else {
            assert!(
                matches!(result, Err(Error::Turn(ref status, _)) if status == "discarded"),
                "{result:?}"
            );
        }
        server.join().unwrap();
    }
}

#[test]
fn status_lookup_failure_never_clears_uncertainty() {
    let session = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let input = input("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "hi");
    let missing = reply("404 Not Found", r#"{"code":"not_found","error":"missing"}"#);
    let refused = reply(
        "400 Bad Request",
        r#"{"code":"conflict","error":"refused"}"#,
    );
    let (client, requests, server) = recorded(vec![
        String::new(),
        String::new(),
        String::new(),
        missing.clone(),
        refused,
        missing,
    ]);
    let error = submit_until(
        &client,
        session,
        &input,
        "original",
        None,
        Some(SCRIPT_TIMEOUT),
        "resume",
    )
    .unwrap_err()
    .to_string();
    server.join().unwrap();
    assert!(error.contains("outcome is unknown"), "{error}");
    let asked: Vec<_> = requests.try_iter().collect();
    assert_eq!(
        asked
            .iter()
            .filter(|value| value.starts_with("input.submit"))
            .count(),
        4
    );
    assert!(
        asked
            .iter()
            .filter(|value| value.starts_with("input.submit"))
            .all(|value| value == "input.submit \"original\"")
    );
}

#[test]
fn guarded_acceptance_after_failed_lookup_resolves_uncertainty() {
    let session = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let input = input("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "hi");
    let receipt = format!(
        r#"{{"seq":1,"input":{{"id":"{}","seq":1}},"lineage":"journal"}}"#,
        input.id
    );
    let missing = reply("404 Not Found", r#"{"code":"not_found","error":"missing"}"#);
    let (client, requests, server) = recorded(vec![
        String::new(),
        String::new(),
        String::new(),
        missing,
        reply("200 OK", &receipt),
    ]);
    submit_until(
        &client,
        session,
        &input,
        "original",
        None,
        Some(SCRIPT_TIMEOUT),
        "resume",
    )
    .unwrap();
    server.join().unwrap();
    let asked: Vec<_> = requests.try_iter().collect();
    assert_eq!(asked.last().unwrap(), "input.submit \"original\"");
}

#[test]
fn a_connection_without_frames_does_not_restart_the_outage_bound() {
    let mut lost = Some(Instant::now().checked_sub(Duration::from_secs(60)).unwrap());
    let mut outage = true;
    let bound = Some(Duration::from_secs(30));
    follow_signal(
        Signal::Connected,
        &mut lost,
        &mut outage,
        false,
        bound,
        "resume",
    )
    .unwrap();
    assert!(
        follow_signal(
            Signal::Lost("cut".into()),
            &mut lost,
            &mut outage,
            false,
            bound,
            "resume"
        )
        .is_err()
    );
}

#[test]
fn settings_retry_keeps_the_selected_incarnation_through_claim() {
    let (client, requests, server) = recorded(vec![
        reply(
            "409 Conflict",
            r#"{"code":"not_controller","error":"claim first"}"#,
        ),
        reply("200 OK", "{}"),
        reply(
            "409 Conflict",
            r#"{"code":"conflict","reason":"session_incarnation_mismatch","error":"changed"}"#,
        ),
    ]);
    let change = command::Configure {
        effort: "high".into(),
        ..Default::default()
    };
    let error = configure(&client, "abc", change, "original").unwrap_err();
    assert!(
        matches!(error, Error::Client(error) if error.reason() == Some("session_incarnation_mismatch"))
    );
    server.join().unwrap();
    assert_eq!(
        requests.try_iter().collect::<Vec<_>>(),
        [
            r#"settings.change "original""#,
            r#"control.claim "original""#,
            r#"settings.change "original""#,
        ]
    );
}

#[test]
fn coded_gateway_failure_does_not_claim_after_settings_change() {
    for status in [
        "408 Request Timeout",
        "429 Too Many Requests",
        "504 Gateway Timeout",
    ] {
        let (client, requests, server) = recorded(vec![reply(
            status,
            r#"{"code":"not_controller","error":"gateway"}"#,
        )]);
        let change = command::Configure {
            effort: "high".into(),
            ..Default::default()
        };
        let error = configure(&client, "abc", change, "original").unwrap_err();
        assert!(
            matches!(error, Error::Client(ev_client::Error::Refused { code, .. }) if code == "not_controller")
        );
        server.join().unwrap();
        assert_eq!(
            requests.try_iter().collect::<Vec<_>>(),
            [r#"settings.change "original""#]
        );
    }
}

#[test]
fn changed_incarnation_in_replay_does_not_send_input() {
    let history = replay(false).replace("original", "replacement");
    let (client, requests, server) =
        recorded(vec![reply("200 OK", "{}"), reply("200 OK", &history)]);
    let input = input("mine", "hi");
    let result = follow_turn(
        &client,
        "abc",
        TurnSubmission {
            input: &input,
            plan: false,
            detach: false,
            guard: &Once::new(),
            expected: "original",
        },
        "resume",
        Some(SCRIPT_TIMEOUT),
        |_| Ok(()),
    );
    let error = result.unwrap_err().to_string();
    server.join().unwrap();
    assert!(error.contains("incarnation changed"), "{error}");
    assert!(error.contains("not sent"), "{error}");
    assert_eq!(
        requests.try_iter().collect::<Vec<_>>(),
        [
            "control.claim \"original\"",
            "GET /v1/sessions/abc/events?after=0",
        ]
    );
}

fn accepted() -> String {
    reply(
        "200 OK",
        r#"{"seq":2,"input":{"id":"mine","seq":2},"lineage":"journal"}"#,
    )
}

/// The status and the message a followed turn fails with.
fn follow(client: &Client, bound: Duration) -> (String, String) {
    match follow_plan(client, false, bound).unwrap_err() {
        Error::Turn(status, message) => (status, message),
        error => panic!("no status: {error}"),
    }
}

fn follow_plan(client: &Client, plan: bool, bound: Duration) -> Result<()> {
    let input = queued_input("mine", "Fix issue");
    follow_turn(
        client,
        "abc",
        TurnSubmission {
            input: &input,
            plan,
            detach: false,
            guard: &Once::new(),
            expected: "original",
        },
        "ev resume abc",
        Some(bound),
        |_| Ok(()),
    )
}

/// A replay of an idle session, or of one whose turn got in first,
/// followed by the live marker.
fn replay(busy: bool) -> String {
    let mut lines = vec![
        r#"{"seq":1,"time":"2026-10-31T00:00:00Z","type":"session","session":{"id":"abc","cwd":"/","incarnation":"original"}}"#,
    ];
    if busy {
        lines.push(r#"{"seq":2,"time":"2026-10-31T00:00:00Z","type":"turn.start","turn_start":{"id":"other"}}"#);
    }
    lines.push(r#"{"time":"2026-10-31T00:00:00Z","type":"live"}"#);
    lines.join("\n") + "\n"
}

#[test]
fn a_reconnect_during_replay_must_confirm_api_before_sending() {
    let history = replay(false);
    let (header, live) = history.split_once('\n').unwrap();
    let (client, requests, server) = recorded(vec![
        reply("200 OK", "{}"),
        reply("200 OK", &format!("{header}\n")),
        reply("200 OK", live),
        reply("200 OK", &format!(r#"{{"api":{}}}"#, ev_protocol::API - 1)),
    ]);
    let error = follow_plan(&client, true, SCRIPT_TIMEOUT)
        .unwrap_err()
        .to_string();
    server.join().unwrap();
    assert_eq!(
        requests.try_iter().collect::<Vec<_>>(),
        [
            "control.claim \"original\"",
            "GET /v1/sessions/abc/events?after=0",
            "GET /v1/sessions/abc/events?after=1",
            "GET /v1/info",
        ]
    );
    assert!(error.contains("incompatible with API"), "{error}");
    assert!(error.contains("not sent"), "{error}");
}

#[test]
fn a_replayed_answer_with_the_same_input_id_is_not_ours() {
    let empty = replay(false);
    let (header, live) = empty.split_once('\n').unwrap();
    let other = r#"{"seq":2,"time":"2026-10-31T00:00:01Z","type":"input","input":{"id":"mine","mode":"queue","text":"another prompt"}}
{"seq":3,"time":"2026-10-31T00:00:02Z","type":"turn.start","turn_start":{"id":"turn"}}
{"seq":4,"time":"2026-10-31T00:00:03Z","type":"message","message":{"role":"user","input":"mine","text":"another prompt"}}
{"seq":5,"time":"2026-10-31T00:00:04Z","type":"message","message":{"role":"assistant","text":"not our answer"}}
{"seq":6,"time":"2026-10-31T00:00:05Z","type":"turn.end","turn_end":{"id":"turn","status":"done"}}"#;
    let history = format!("{header}\n{other}\n{live}");
    let (client, server) = scripted(vec![reply("200 OK", "{}"), reply("200 OK", &history)]);
    let error = follow_plan(&client, false, SCRIPT_TIMEOUT)
        .unwrap_err()
        .to_string();
    server.join().unwrap();
    assert!(error.contains("already recorded"), "{error}");
    assert!(error.contains("not sent"), "{error}");
}

#[test]
fn unreadable_history_before_live_does_not_send_the_prompt() {
    let history = format!(
        "{{\"seq\":1,\"type\":\"message\",\"time\":1}}\n{}",
        replay(false).lines().last().unwrap()
    );
    let (client, requests, server) =
        recorded(vec![reply("200 OK", "{}"), reply("200 OK", &history)]);
    let (status, error) = follow(&client, SCRIPT_TIMEOUT);
    server.join().unwrap();
    assert_eq!(status, "unreadable");
    assert!(error.contains("event 1"), "{error}");
    assert!(error.contains("not sent"), "{error}");
    assert_eq!(requests.try_iter().count(), 2);
}

#[test]
fn unreadable_history_after_submit_reports_uncertain_outcome() {
    let history = format!(
        "{}{{\"seq\":2,\"type\":\"message\",\"time\":1}}\n",
        replay(false)
    );
    let (client, requests, server) = recorded(vec![
        reply("200 OK", "{}"),
        reply("200 OK", &history),
        accepted(),
    ]);
    let (status, error) = follow(&client, SCRIPT_TIMEOUT);
    server.join().unwrap();
    assert_eq!(status, "unreadable");
    assert!(error.contains("event 2"), "{error}");
    assert!(error.contains("outcome"), "{error}");
    assert!(error.contains("ev resume abc"), "{error}");
    assert_eq!(requests.try_iter().count(), 3);
}

#[test]
fn guarded_restart_emits_each_answer_once_and_rejects_changed_history() {
    let header = "{\"seq\":1,\"time\":\"2026-10-31T00:00:00Z\",\"type\":\"session\",\"session\":{\"id\":\"abc\",\"cwd\":\"/\",\"incarnation\":\"original\"}}\n";
    let body = r#"{"seq":2,"time":"2026-10-31T00:00:01Z","type":"input","input":{"id":"mine","mode":"queue","text":"Fix issue"}}
{"seq":3,"time":"2026-10-31T00:00:02Z","type":"turn.start","turn_start":{"id":"turn"}}
{"seq":4,"time":"2026-10-31T00:00:03Z","type":"message","message":{"role":"user","input":"mine","text":"Fix issue"}}
{"seq":5,"time":"2026-10-31T00:00:04Z","type":"message","message":{"role":"assistant","text":"first"}}
"#;
    let end = r#"{"seq":6,"time":"2026-10-31T00:00:05Z","type":"message","message":{"role":"assistant","text":"second"}}
{"seq":7,"time":"2026-10-31T00:00:06Z","type":"turn.end","turn_end":{"id":"turn","status":"done"}}
"#;
    let live = "{\"type\":\"live\",\"time\":\"2026-10-31T00:00:00Z\"}\n";
    let stream = |lineage: &str, body: &str| {
        reply("200 OK", body).replacen(
            "Content-Length:",
            &format!("X-Ev-Lineage: {lineage}\r\nContent-Length:"),
            1,
        )
    };
    let original = format!("{header}{body}");
    for recovered in [
        original.clone(),
        original.replace("first", "changed"),
        original.replace("original", "replacement"),
        format!("{header}{live}"),
    ] {
        let (client, requests, server) = recorded(vec![
            reply("200 OK", "{}"),
            stream("old", &format!("{header}{live}{body}")),
            reply(
                "200 OK",
                r#"{"seq":2,"input":{"id":"mine","seq":2},"lineage":"old"}"#,
            ),
            stream("new", ""),
            stream("new", &format!("{recovered}{end}")),
        ]);
        let mut answers = vec![];
        let input = Input {
            id: "mine".into(),
            text: "Fix issue".into(),
            mode: "queue".into(),
            ..Default::default()
        };
        let result = follow_turn(
            &client,
            "abc",
            TurnSubmission {
                input: &input,
                plan: false,
                detach: false,
                guard: &Once::new(),
                expected: "original",
            },
            "resume",
            Some(Duration::from_secs(3)),
            |event| {
                if let Some(text) = crate::turn::final_text(event) {
                    answers.push(text.into_owned());
                }
                Ok(())
            },
        );
        if recovered == original {
            result.unwrap();
            assert_eq!(answers, ["first", "second"]);
        } else {
            assert!(
                matches!(result, Err(Error::Turn(ref status, _)) if status == "reset"),
                "{result:?}"
            );
            assert_eq!(answers, ["first"]);
        }
        server.join().unwrap();
        let requests: Vec<_> = requests.try_iter().collect();
        assert_eq!(
            requests[3..],
            [
                "GET /v1/sessions/abc/events?after=5",
                "GET /v1/sessions/abc/events?after=0"
            ]
        );
    }
}

#[test]
fn reset_after_submit_reports_uncertain_outcome() {
    let (client, requests, server) = recorded(vec![
        reply("200 OK", "{}"),
        reply("200 OK", &replay(false)),
        accepted(),
        reply(
            "409 Conflict",
            r#"{"code":"cursor","error":"the log is shorter"}"#,
        ),
        // The replacement journal reaches live without the accepted input.
        reply("200 OK", &replay(false)),
    ]);
    let (status, error) = follow(&client, SCRIPT_TIMEOUT);
    server.join().unwrap();
    assert_eq!(status, "reset");
    assert!(error.contains("outcome is unknown"), "{error}");
    assert!(error.contains("before retrying"), "{error}");
    assert_eq!(requests.try_iter().count(), 5);
}

#[test]
fn lost_after_submit_reports_uncertain_outcome() {
    let (client, requests, server) = recorded(vec![
        reply("200 OK", "{}"),
        reply("200 OK", &replay(false)),
        accepted(),
    ]);
    let (status, error) = follow(&client, OUTAGE_TIMEOUT);
    server.join().unwrap();
    assert_eq!(status, "lost");
    assert!(error.contains("outcome is unknown"), "{error}");
    assert!(error.contains("before retrying"), "{error}");
    assert_eq!(requests.try_iter().count(), 3);
}

/// The session looked idle to `ev ask --id`, but the claim's replay
/// shows work that got in first: no mode change and no input.
#[test]
fn a_plan_ask_that_finds_the_session_busy_changes_nothing() {
    let (client, requests, server) =
        recorded(vec![reply("200 OK", "{}"), reply("200 OK", &replay(true))]);
    match follow_plan(&client, true, SCRIPT_TIMEOUT).unwrap_err() {
        Error::Turn(status, _) => assert_eq!(status, "busy"),
        error => panic!("no status: {error}"),
    }
    server.join().unwrap();
    let asked: Vec<_> = requests.try_iter().collect();
    assert_eq!(
        asked,
        [
            r#"control.claim "original""#,
            "GET /v1/sessions/abc/events?after=0"
        ]
    );
}

#[test]
fn a_refused_plan_mode_sends_no_input() {
    let (client, requests, server) = recorded(vec![
        reply("200 OK", "{}"),
        reply("200 OK", &replay(false)),
        reply(
            "409 Conflict",
            r#"{"code":"conflict","error":"Pause or clear the goal before changing Plan mode"}"#,
        ),
    ]);
    let error = follow_plan(&client, true, SCRIPT_TIMEOUT)
        .unwrap_err()
        .to_string();
    assert!(error.contains("cannot enter Plan mode"), "{error}");
    assert!(error.contains("Pause or clear the goal"), "{error}");
    assert!(error.contains("not sent"), "{error}");
    server.join().unwrap();
    let asked: Vec<_> = requests.try_iter().collect();
    assert_eq!(
        asked,
        [
            r#"control.claim "original""#,
            "GET /v1/sessions/abc/events?after=0",
            r#"planning.set "original""#
        ]
    );
}

#[test]
fn plan_submit_requires_the_lineage_from_planning_set() {
    let input = queued_input("mine", "draft");
    let (client, requests, server) = recorded(vec![
        reply("200 OK", r#"{"seq":1,"lineage":"journal"}"#),
        reply(
            "409 Conflict",
            r#"{"code":"conflict","error":"Plan mode is off"}"#,
        ),
    ]);
    let error = plan_and_submit(
        &client,
        "abc",
        &input,
        true,
        "inc",
        Some(Duration::from_secs(1)),
        "resume",
    )
    .unwrap_err();
    assert!(error.to_string().contains("Plan mode is off"), "{error}");
    server.join().unwrap();
    assert_eq!(
        requests.try_iter().collect::<Vec<_>>(),
        [
            "planning.set \"inc\"",
            "input.submit_plan \"journal\" \"inc\" true"
        ]
    );
}

#[test]
fn plan_mode_without_lineage_does_not_send_input() {
    let input = queued_input("mine", "draft");
    let (client, requests, server) = recorded(vec![reply("200 OK", "{}")]);
    let error = plan_and_submit(
        &client,
        "abc",
        &input,
        true,
        "inc",
        Some(Duration::from_secs(1)),
        "resume",
    )
    .unwrap_err()
    .to_string();
    server.join().unwrap();
    assert!(error.contains("no lineage"), "{error}");
    assert!(error.contains("not sent"), "{error}");
    assert_eq!(
        requests.try_iter().collect::<Vec<_>>(),
        ["planning.set \"inc\""]
    );
}

#[test]
fn plan_status_must_match_both_incarnation_and_lineage() {
    let session = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let input = queued_input("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "draft");
    for lineage in ["journal", "replacement"] {
        let status = format!(
            r#"{{"id":"{}","seq":1,"lineage":"{lineage}","incarnation":"inc","status":"queued"}}"#,
            input.id
        );
        let (client, requests, server) = recorded(vec![
            String::new(),
            String::new(),
            String::new(),
            reply("200 OK", &status),
        ]);
        let result = submit_until(
            &client,
            session,
            &input,
            "inc",
            Some("journal"),
            Some(Duration::from_secs(1)),
            "resume",
        );
        server.join().unwrap();
        if lineage == "journal" {
            result.unwrap();
        } else {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("outcome is unknown")
            );
        }
        let asked: Vec<_> = requests.try_iter().collect();
        assert!(
            asked[..3]
                .iter()
                .all(|request| request == "input.submit_plan \"journal\" \"inc\" true")
        );
    }
}

/// A rewound log replays requests this client already saw as its own.
#[test]
fn a_reset_history_ends_the_turn_instead_of_replaying_it() {
    let event = r#"{"seq":1,"time":"2026-10-31T00:00:00Z","type":"session","session":{"id":"abc","cwd":"/","incarnation":"original"}}"#;
    let (client, _server) = scripted(vec![
        reply("200 OK", "{}"),
        reply("200 OK", &format!("{event}\n")),
        reply(
            "409 Conflict",
            r#"{"code":"cursor","error":"the log is shorter"}"#,
        ),
    ]);
    let (status, error) = follow(&client, SCRIPT_TIMEOUT);
    assert_eq!(status, "reset");
    assert!(error.contains("history was reset"), "{error}");
    assert!(error.contains("ev resume abc"), "{error}");
}

#[test]
fn a_server_that_stays_gone_ends_the_turn_within_the_bound() {
    // answers the claim, ends the stream, and then the port refuses.
    let (client, server) = scripted(vec![reply("200 OK", "{}"), reply("200 OK", "")]);
    let (status, error) = follow(&client, OUTAGE_TIMEOUT);
    server.join().unwrap();
    assert_eq!(status, "lost");
    assert!(error.contains("ev resume abc"), "{error}");
    assert!(error.contains("unreachable"), "{error}");
}

#[test]
fn an_earlier_turn_is_not_the_inputs_own() {
    let message = |value: &Value| delivered_input(&event(TYPE_MESSAGE, value)).to_owned();
    assert_eq!(message(&json!({"role": "user", "input": "mine"})), "mine");
    // a turn opening's voice context names no input.
    assert_eq!(message(&json!({"role": "user", "text": "mine"})), "");
    assert_eq!(message(&json!({"role": "assistant", "input": "mine"})), "");
    assert_eq!(delivered_input(&event(TYPE_TURN_END, &Value::Null)), "");
}
