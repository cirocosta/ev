//! A request owns only the composer revision that started it.

use std::io::{BufRead as _, Read as _, Write as _};
use std::net::TcpListener;
use std::thread::JoinHandle;
use std::time::Duration;

use ev_client::{Client, Endpoint, Signal};
use ev_gui::{AppContext as _, Entity, TestAppContext};
use serde_json::{Value, json};

use super::SessionView;
use super::steering::Steering;
use crate::commands::GoalSupport;
use crate::feed::Followed;

struct Request {
    line: String,
    body: Value,
}

fn read_request(stream: &mut std::net::TcpStream) -> Request {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = std::io::BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let mut length = 0;
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).unwrap();
        if header == "\r\n" {
            break;
        }
        if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse::<usize>().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    Request {
        line,
        body: if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap()
        },
    }
}

fn accept_request(listener: &TcpListener) -> std::net::TcpStream {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        match listener.accept() {
            Ok((stream, _)) => return stream,
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    std::time::Instant::now() < deadline,
                    "no request reached the server"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(err) => panic!("accept request: {err}"),
        }
    }
}

fn server(status: u16) -> (Client, JoinHandle<Request>) {
    server_with_body(
        status,
        if status == 200 {
            "{}"
        } else {
            r#"{"error":"rejected","code":"invalid"}"#
        },
    )
}

fn server_with_body(status: u16, body: &'static str) -> (Client, JoinHandle<Request>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "viewer",
    );
    listener.set_nonblocking(true).unwrap();
    let worker = std::thread::spawn(move || {
        let mut stream = accept_request(&listener);
        let request = read_request(&mut stream);
        write!(
            stream,
            "HTTP/1.1 {status} test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        request
    });
    (client, worker)
}

fn session(cx: &mut TestAppContext, client: Client) -> Entity<SessionView> {
    cx.new(|cx| make_session(client, cx))
}

fn make_session(client: Client, cx: &mut ev_gui::Context<SessionView>) -> SessionView {
    let mut view = crate::session::closed_view("machine", "session", cx);
    view.steering = Steering::new(cx);
    view.client = client;
    view.goals = GoalSupport::Available;
    let event = json!({
        "seq":1, "time":"2026-10-18T12:00:00Z", "type":"session",
        "session":{"id":"session", "cwd":"/tmp", "settings":{"model":"m"}},
    });
    view.apply(
        vec![Followed::Signal(Signal::Event(Box::new(
            serde_json::from_value(event).unwrap(),
        )))],
        cx,
    );
    view
}

#[ev_gui::test]
fn inspector_goal_actions_preserve_drafts_and_send_exact_commands(cx: &mut TestAppContext) {
    for (selector, status, command) in [
        ("goal-pause", ev_protocol::GOAL_WORKING, "goal.pause"),
        ("goal-resume", ev_protocol::GOAL_PAUSED, "goal.resume"),
        ("goal-clear", ev_protocol::GOAL_VERIFIED, "goal.clear"),
    ] {
        let (client, worker) = server(200);
        let (view, cx) = cx.add_window_view(|_, cx| make_session(client, cx));
        cx.simulate_resize(ev_gui::size(ev_gui::px(1000.), ev_gui::px(900.)));
        view.update(cx, |v, cx| {
            v.transcript.state.goal = Some(ev_protocol::Goal {
                id: "g".into(),
                objective: "Scope".into(),
                status: status.into(),
                ..Default::default()
            });
            v.set_box("  unrelated draft\n ", cx);
            cx.notify();
        });
        cx.run_until_parked();
        view.update(cx, |v, _| v.goals = GoalSupport::Available);
        let button = cx
            .debug_bounds(selector)
            .expect("inspector action is visible");
        cx.simulate_click(button.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        let request = worker.join().expect(selector);
        assert_eq!(
            request.line,
            "POST /v1/sessions/session/commands HTTP/1.1\r\n"
        );
        assert_eq!(request.body, json!({"type":command}));
        view.read_with(cx, |v, cx| {
            assert!(v.submitting.is_none());
            assert_eq!(v.box_text(cx), "  unrelated draft\n ");
        });
    }
}

#[test]
fn rejected_commands_keep_the_exact_draft_until_and_after_the_response() {
    for (draft, body) in [
        (
            "/goal objective  ",
            json!({"type":"goal.set","objective":"objective"}),
        ),
        ("/plan on  ", json!({"type":"planning.set","enabled":true})),
        (
            "/compact",
            json!({"type":"input.submit","mode":"queue","compact":true}),
        ),
    ] {
        let mut cx = TestAppContext::single();
        let (client, worker) = server(400);
        let view = session(&mut cx, client);
        view.update(&mut cx, |v, cx| {
            v.set_box(draft, cx);
            v.pick_slash(0, cx);
            assert!(v.submitting.is_some());
            assert_eq!(v.box_text(cx), draft);
            v.send(false, false, cx);
            assert_eq!(v.sending, []);
            assert_eq!(v.box_text(cx), draft);
        });
        cx.run_until_parked();
        let request = worker.join().unwrap();
        assert_eq!(
            request.line,
            "POST /v1/sessions/session/commands HTTP/1.1\r\n"
        );
        // optional protocol fields may also be serialized.
        for (key, value) in body.as_object().unwrap() {
            assert_eq!(&request.body[key], value);
        }
        view.read_with(&cx, |v, cx| {
            assert!(v.submitting.is_none());
            assert_eq!(v.box_text(cx), draft);
            assert!(v.notice.is_some());
        });
    }
}

#[test]
fn accepted_requests_clear_only_the_unchanged_revision() {
    for draft in [
        "/goal objective  ",
        "/plan on  ",
        "/compact",
        "  hello\n\t ",
    ] {
        for replacement in [None, Some("newer draft"), Some(draft)] {
            let mut cx = TestAppContext::single();
            let (client, worker) = server(200);
            let view = session(&mut cx, client);
            view.update(&mut cx, |v, cx| {
                v.set_box(draft, cx);
                v.send(false, false, cx);
                assert!(v.submitting.is_some());
                assert_eq!(v.box_text(cx), draft);
                v.send(false, false, cx);
                assert!(v.sending.len() <= 1);
                if let Some(replacement) = replacement {
                    // editing away and back is not the submitted revision.
                    v.set_box("intermediate", cx);
                    v.set_box(replacement, cx);
                }
            });
            cx.run_until_parked();
            worker.join().unwrap();
            view.read_with(&cx, |v, cx| {
                assert!(v.submitting.is_none());
                assert_eq!(v.box_text(cx), replacement.unwrap_or(""));
            });
        }
    }
}

#[test]
fn sending_preserves_the_readers_follow_intent() {
    for following in [false, true] {
        let mut cx = TestAppContext::single();
        let (client, worker) = server(200);
        let view = session(&mut cx, client);
        view.update(&mut cx, |view, cx| {
            view.at_tail.set(following);
            view.set_box("Continue investigating", cx);
            view.send(false, false, cx);
            assert!(view.submitting.is_some());
            assert_eq!(view.at_tail.get(), following);
        });
        cx.run_until_parked();
        worker.join().unwrap();
        view.read_with(&cx, |view, _| assert_eq!(view.at_tail.get(), following));
    }
}

#[test]
fn rejected_input_preserves_whitespace_and_attachment_chips() {
    let mut cx = TestAppContext::single();
    let (client, worker) = server(400);
    let view = session(&mut cx, client);
    let draft = " \t hello\n\n ";
    let attachment = ev_protocol::Attachment {
        reference: "aabb".into(),
        name: "image.png".into(),
        mime: "image/png".into(),
        ..Default::default()
    };
    view.update(&mut cx, |v, cx| {
        v.set_box(draft, cx);
        v.restore_attachments(std::slice::from_ref(&attachment));
        let key = v.attaching.pending[0].key;
        v.send(false, false, cx);
        assert!(v.submitting.is_some());
        assert_eq!(v.box_text(cx), draft);
        assert_eq!(v.attaching.pending[0].key, key);
        v.send(false, false, cx);
        assert_eq!(v.sending.len(), 1);
    });
    cx.run_until_parked();
    let request = worker.join().unwrap();
    assert_eq!(
        request.line,
        "POST /v1/sessions/session/commands HTTP/1.1\r\n"
    );
    assert_eq!(request.body["text"], "hello");
    assert_eq!(request.body["attachments"][0]["ref"], attachment.reference);
    view.read_with(&cx, |v, cx| {
        assert!(v.submitting.is_none());
        assert_eq!(v.box_text(cx), draft);
        assert_eq!(v.attaching.ready().unwrap(), vec![attachment]);
    });
}

#[test]
fn failed_response_after_input_event_does_not_restore_or_clear_a_newer_draft() {
    let mut cx = TestAppContext::single();
    let (client, worker) = server(400);
    let view = session(&mut cx, client);
    view.update(&mut cx, |v, cx| {
        v.set_box("first", cx);
        v.send(false, false, cx);
        let input = v.sending[0].clone();
        v.set_box("newer draft", cx);
        let event = json!({
            "seq":2, "time":"2026-10-18T12:00:00Z", "type":"input", "input":input,
        });
        v.apply(
            vec![Followed::Signal(Signal::Event(Box::new(
                serde_json::from_value(event).unwrap(),
            )))],
            cx,
        );
        assert_eq!(v.box_text(cx), "newer draft");
    });
    cx.run_until_parked();
    worker.join().unwrap();
    view.read_with(&cx, |v, cx| {
        assert!(v.submitting.is_none());
        assert_eq!(v.box_text(cx), "newer draft");
        assert_eq!(v.sending, []);
        assert!(v.unsent.is_none());
    });
}

#[ev_gui::test]
fn editing_the_goal_does_not_replace_a_retained_draft(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| make_session(crate::bench_client(), cx));
    view.update_in(cx, |v, window, cx| {
        v.set_box("  rejected draft\n ", cx);
        v.goal_action("edit", window, cx);
        assert_eq!(v.box_text(cx), "  rejected draft\n ");
        assert!(v.notice.as_deref().unwrap().contains("draft"));
    });
}

#[test]
fn unavailable_goal_interactions_never_replace_or_send_the_draft() {
    let mut cx = TestAppContext::single();
    let view = session(&mut cx, crate::bench_client());
    view.update(&mut cx, |v, cx| {
        v.goals = GoalSupport::Unavailable;
        v.steering.controller = "terminal".into();
        for draft in ["/goal long objective  ", "/goal long\nobjective"] {
            v.set_box(draft, cx);
            for event in [
                crate::editor::EditorEvent::Complete,
                crate::editor::EditorEvent::Send,
                crate::editor::EditorEvent::Queue,
            ] {
                v.slash_key(event, cx);
                assert_eq!(v.box_text(cx), draft);
                assert!(v.submitting.is_none());
                assert!(
                    v.confirm.is_none(),
                    "unavailable goals must not ask for takeover"
                );
            }
            v.pick_slash(0, cx);
            assert_eq!(v.box_text(cx), draft);
            assert_eq!(v.sending, []);
        }
    });
}

#[test]
fn accepted_input_removes_only_submitted_attachment_chips_and_keeps_new_picks() {
    let mut cx = TestAppContext::single();
    let (client, worker) = server(200);
    let view = session(&mut cx, client);
    view.update(&mut cx, |v, cx| {
        let attachment = ev_protocol::Attachment {
            reference: "old".into(),
            ..Default::default()
        };
        v.restore_attachments(&[attachment]);
        v.set_box("hello", cx);
        v.send(false, false, cx);
        v.choice.model = "next model".into();
        let attachment = ev_protocol::Attachment {
            reference: "new".into(),
            ..Default::default()
        };
        v.restore_attachments(&[attachment]);
    });
    cx.run_until_parked();
    worker.join().unwrap();
    view.read_with(&cx, |v, _| {
        assert_eq!(v.attaching.ready().unwrap()[0].reference, "new");
        assert_eq!(v.attaching.pending.len(), 1);
        assert_eq!(v.choice.model, "next model");
    });
}

#[test]
fn goal_cleanup_still_reaches_the_server_with_jev_disabled() {
    for (action, body) in [
        ("pause", json!({"type":"goal.pause"})),
        ("clear", json!({"type":"goal.clear"})),
    ] {
        let mut cx = TestAppContext::single();
        let (client, worker) = server(200);
        let view = session(&mut cx, client);
        view.update(&mut cx, |v, cx| {
            v.goals = GoalSupport::Unavailable;
            v.transcript.state.goal = Some(ev_protocol::Goal {
                id: "existing".into(),
                status: ev_protocol::GOAL_PAUSED.into(),
                ..Default::default()
            });
            v.set_box(&format!("/goal {action}"), cx);
            v.send(false, false, cx);
            assert!(v.submitting.is_some());
        });
        cx.run_until_parked();
        let request = worker.join().unwrap();
        assert_eq!(
            request.line,
            "POST /v1/sessions/session/commands HTTP/1.1\r\n"
        );
        assert_eq!(request.body, body);
        view.read_with(&cx, |v, cx| assert_eq!(v.box_text(cx), ""));
    }
}

#[test]
fn goal_discovery_refreshes_existing_suggestions_and_fails_closed() {
    for (status, body, expected) in [
        (
            200,
            r#"{"api":9,"capabilities":["goals"]}"#,
            GoalSupport::Available,
        ),
        (200, r#"{"api":9}"#, GoalSupport::Unavailable),
        (400, r#"{"error":"offline"}"#, GoalSupport::Failed),
    ] {
        let mut cx = TestAppContext::single();
        let (client, worker) = server_with_body(status, body);
        let view = session(&mut cx, crate::bench_client());
        cx.run_until_parked();
        view.update(&mut cx, |v, cx| {
            v.goals = GoalSupport::Loading;
            v.set_box("/goal objective", cx);
            assert_eq!(
                v.slash.items.as_ref().unwrap()[0].pick,
                crate::commands::Pick::Unavailable
            );
            SessionView::fetch_goal_support(client, v.services_generation, cx);
        });
        cx.run_until_parked();
        assert_eq!(worker.join().unwrap().line, "GET /v1/info HTTP/1.1\r\n");
        view.read_with(&cx, |v, cx| {
            assert_eq!(v.goals, expected);
            assert_eq!(v.box_text(cx), "/goal objective");
            assert_eq!(
                v.slash.items.as_ref().unwrap()[0].pick == crate::commands::Pick::Unavailable,
                expected != GoalSupport::Available
            );
        });
    }
}

#[test]
fn header_takeover_does_not_turn_an_unrelated_draft_into_a_command() {
    let mut cx = TestAppContext::single();
    let view = session(&mut cx, crate::bench_client());
    view.update(&mut cx, |v, cx| {
        v.set_box("unsent message", cx);
        v.steering.controller = "terminal".into();
        v.execute_command(
            crate::commands::Command::Goal,
            Some("pause".into()),
            None,
            cx,
        );
        assert_eq!(v.box_text(cx), "unsent message");
        assert!(v.notice.as_deref().unwrap().contains("again"));
        assert!(!v.notice.as_deref().unwrap().contains("Click Send"));
        assert!(v.submitting.is_none());
    });
}

#[test]
fn switching_inspector_goal_action_requires_its_own_takeover_confirmation() {
    let mut cx = TestAppContext::single();
    let view = session(&mut cx, crate::bench_client());
    view.update(&mut cx, |v, cx| {
        v.set_box("unrelated draft", cx);
        v.steering.controller = "terminal".into();
        for action in ["pause", "clear", "pause"] {
            v.execute_command(
                crate::commands::Command::Goal,
                Some(action.into()),
                None,
                cx,
            );
            let notice = v.notice.as_deref().expect("confirmation hint");
            assert!(notice.contains("again") && notice.contains(action));
            assert_eq!(v.box_text(cx), "unrelated draft");
            assert!(v.submitting.is_none());
        }
    });
}

#[test]
fn inspector_confirmation_cannot_confirm_a_composer_goal_action() {
    let mut cx = TestAppContext::single();
    let view = session(&mut cx, crate::bench_client());
    view.update(&mut cx, |v, cx| {
        v.set_box("/goal pause", cx);
        v.steering.controller = "terminal".into();
        v.execute_command(
            crate::commands::Command::Goal,
            Some("pause".into()),
            None,
            cx,
        );
        let revision = v.editor.read(cx).draft_snapshot().unwrap().0;
        v.execute_command(
            crate::commands::Command::Goal,
            Some("pause".into()),
            Some(revision),
            cx,
        );
        assert!(matches!(
            v.confirm,
            Some(super::composing::Confirm::Run { composer: true, .. })
        ));
        assert!(v.notice.as_deref().unwrap().contains("take control"));
        assert!(
            v.notice
                .as_deref()
                .is_some_and(|hint| hint.contains("again") && hint.contains("goal"))
        );
        assert!(v.submitting.is_none());
    });
}

#[test]
fn refreshed_services_replace_choices_without_consuming_draft() {
    let mut cx = TestAppContext::single();
    let view = session(&mut cx, crate::bench_client());
    cx.run_until_parked();
    for enabled in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = Client::new(
            Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "viewer",
        );
        let worker = std::thread::spawn(move || {
            for _ in 0..2 {
                let mut stream = accept_request(&listener);
                let request = read_request(&mut stream);
                let body = if request.line.starts_with("GET /v1/info ") {
                    if enabled {
                        r#"{"api":9,"capabilities":["goals"]}"#
                    } else {
                        r#"{"api":9}"#
                    }
                } else {
                    assert!(request.line.starts_with("GET /v1/models "));
                    r#"{"providers":[{"name":"custom","models":["new"]}]}"#
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        view.update(&mut cx, |v, cx| {
            v.client = client;
            v.set_box("/goal unsent objective", cx);
            v.refresh_services(cx);
        });
        cx.run_until_parked();
        worker.join().unwrap();
        view.read_with(&cx, |v, cx| {
            assert_eq!(
                v.goals,
                if enabled {
                    GoalSupport::Available
                } else {
                    GoalSupport::Unavailable
                }
            );
            assert_eq!(v.models.providers[0].models, ["new"]);
            assert_eq!(v.box_text(cx), "/goal unsent objective");
        });
    }
}
