use super::*;
use crossterm::event::KeyCode;
use serde_json::{Value, json};
use std::io::BufReader;
use std::os::unix::net::{UnixListener, UnixStream};

fn attached<'a>(
    app: &'a App,
    dir: &std::path::Path,
) -> (Ui<'a>, UnixListener, mpsc::Receiver<Envelope>) {
    let socket = dir.join("server.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut ui = test_ui(app);
    ui.client = Client::new(ev_client::Endpoint::Socket(socket), &app.client_id);
    let (sender, updates) = mpsc::sync_channel(16);
    ui.requests = Requests::new(sender.clone(), ui.current_generation.clone());
    ui.sender = sender;
    ui.go_live(Some(&ev_protocol::Live {
        controller: app.client_id.clone(),
        ..Default::default()
    }))
    .unwrap();
    (ui, listener, updates)
}

fn press(ui: &mut Ui<'_>, code: KeyCode) {
    let token = ui.paint_prompt();
    ui.key_read(code.into(), token).unwrap();
}

fn request(listener: &UnixListener) -> (BufReader<UnixStream>, Value) {
    let mut request = crate::test_http::accept(listener, "POST /v1/sessions/abc/commands");
    let body = serde_json::Deserializer::from_reader(&mut request)
        .into_iter::<Value>()
        .next()
        .unwrap()
        .unwrap();
    (request, body)
}

fn accept(mut request: BufReader<UnixStream>) {
    request
        .get_mut()
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
        .unwrap();
}

fn completed(ui: &mut Ui<'_>, updates: &mpsc::Receiver<Envelope>) {
    let event = updates.recv_timeout(Duration::from_secs(5)).unwrap();
    ui.update(event.update).unwrap();
}

fn quiet(ui: &Ui<'_>, updates: &mpsc::Receiver<Envelope>, listener: &UnixListener) {
    for lane in [Lane::Normal, Lane::Urgent] {
        ui.action(lane, |_, _| Ok(None));
    }
    for _ in 0..2 {
        let Update::Finished(done) = updates.recv_timeout(Duration::from_secs(3)).unwrap().update
        else {
            panic!("expected lane marker")
        };
        assert!(matches!(done.failure, Failure::Report));
        assert!(done.result.unwrap().is_none());
    }
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

fn record(ui: &mut Ui<'_>, kind: &str, field: &str, body: Value) {
    ui.event(
        serde_json::from_value(
            json!({"seq":ui.state.last_seq+1,"time":"2026-10-23T00:00:00Z","type":kind,field:body}),
        )
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn fresh_enter_on_shell_posts_the_literal_command() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, updates) = attached(&app, dir.path());
    let command = "printf '%s\\n' '字'  ";
    ui.draft.set(&format!("/shell {command}"));
    press(&mut ui, KeyCode::Enter);
    let (post, body) = request(&listener);
    assert_eq!(body["type"], "shell.run");
    assert_eq!(body["command"], command);
    assert!(body["id"].as_str().is_some_and(|id| !id.is_empty()));
    accept(post);
    completed(&mut ui, &updates);
    assert_eq!(&*ui.draft, "");
    quiet(&ui, &updates, &listener);
}

#[test]
fn uncertain_shell_retries_only_its_original_command_and_keeps_newer_equal_draft() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, updates) = attached(&app, dir.path());
    let spelling = "/shell  echo hello\n  printf '字' ";
    ui.draft.set(spelling);
    press(&mut ui, KeyCode::Enter);
    let (post, first) = request(&listener);
    assert_eq!(first["command"], " echo hello\n  printf '字' ");
    drop(post);
    completed(&mut ui, &updates);
    assert_eq!(&*ui.draft, spelling);
    ui.draft.set("/shell different");
    press(&mut ui, KeyCode::Enter);
    quiet(&ui, &updates, &listener);
    ui.draft.set(spelling);
    press(&mut ui, KeyCode::Enter);
    let (post, retry) = request(&listener);
    assert_eq!(retry, first);
    // The user edited back to identical text while the reply was pending.
    ui.draft.set("different");
    ui.draft.set(spelling);
    accept(post);
    completed(&mut ui, &updates);
    assert_eq!(&*ui.draft, spelling);
    assert!(ui.shell.is_none());
}

#[test]
fn shell_needs_a_fresh_idle_paint_and_positive_control() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, updates) = attached(&app, dir.path());
    ui.draft.set("/shell pwd");
    press(&mut ui, KeyCode::Tab);
    record(
        &mut ui,
        "session",
        "session",
        json!({"id":"abc","cwd":"/tmp","settings":{}}),
    );
    record(&mut ui, "turn.start", "turn_start", json!({"id":"busy"}));
    press(&mut ui, KeyCode::Enter);
    let held = ui.paint_prompt();
    record(
        &mut ui,
        "turn.end",
        "turn_end",
        json!({"id":"busy","status":"done"}),
    );
    ui.key_read(KeyCode::Enter.into(), held).unwrap();
    ui.observe_controller("observer");
    press(&mut ui, KeyCode::Enter);
    press(&mut ui, KeyCode::Tab);
    ui.observe_controller(&app.client_id);
    ui.update(Update::Follow(Signal::Reset)).unwrap();
    ui.go_live(Some(&ev_protocol::Live::default())).unwrap();
    assert_eq!(ui.controller, app.client_id);
    press(&mut ui, KeyCode::Enter);
    assert_eq!(&*ui.draft, "/shell pwd");
    quiet(&ui, &updates, &listener);
}

#[test]
fn shell_receipt_alone_never_acknowledges_the_opening() {
    let app = test_app();
    for partial in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut ui, listener, updates) = attached(&app, dir.path());
        record(
            &mut ui,
            "session",
            "session",
            json!({"id":"abc","cwd":"/tmp","settings":{}}),
        );
        ui.draft.set("/shell pwd");
        press(&mut ui, KeyCode::Enter);
        let (post, body) = request(&listener);
        let id = body["id"].as_str().unwrap();
        record(
            &mut ui,
            "input",
            "input",
            json!({"id":id,"text":"pwd","mode":"queue","from":"human_shell"}),
        );
        drop(post);
        completed(&mut ui, &updates);
        assert!(ui.shell.is_some());
        assert_eq!(&*ui.draft, "/shell pwd");
        if partial {
            record(
                &mut ui,
                "discard",
                "discard",
                json!({"input":id,"reason":ev_protocol::HUMAN_SHELL_UNSTARTED}),
            );
            assert_eq!(&*ui.draft, "/shell pwd");
        } else {
            record(
                &mut ui,
                "turn.start",
                "turn_start",
                json!({"id":"turn","human_shell":true}),
            );
            record(
                &mut ui,
                "discard",
                "discard",
                json!({"input":id,"reason":ev_protocol::HUMAN_SHELL_CONSUMED}),
            );
            assert!(ui.shell.is_some());
            record(
                &mut ui,
                "message",
                "message",
                json!({"role":"assistant","human_shell":true,"tool_calls":[{"id":format!("human-shell-{id}"),"name":"shell","arguments":{"command":"pwd","action":"run"}}]}),
            );
            assert_eq!(&*ui.draft, "");
        }
        assert!(ui.shell.is_none());
        quiet(&ui, &updates, &listener);
    }
}
