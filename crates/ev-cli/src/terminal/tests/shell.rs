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
    let (sender, updates) = mpsc::sync_channel(16);
    let mut ui = test_ui_with_sender(app, "", sender);
    ui.client = Client::new(ev_client::Endpoint::Socket(socket), &app.client_id);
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

fn record(ui: &mut Ui<'_>, kind: &str, field: &str, body: &Value) {
    ui.event(
        serde_json::from_value(
            json!({"seq":ui.state.last_seq+1,"time":"2026-10-23T00:00:00Z","type":kind,field:body}),
        )
        .unwrap(),
    )
    .unwrap();
}

fn background_yield(ui: &mut Ui<'_>, n: u32) {
    let call = format!("run-{n}");
    let id = format!("sh{n}");
    let command = format!("sh checks/scan.sh {n}");
    record(
        ui,
        "message",
        "message",
        &json!({
            "role":"assistant","tool_calls":[{"id":call,"name":"shell","arguments":{"command":command}}]
        }),
    );
    record(
        ui,
        "shell.lifecycle",
        "shell_lifecycle",
        &json!({
            "id":id,"time":"2026-10-23T00:00:00Z","phase":"started","call_id":call,
            "command":command,"cwd":"/tmp","pid":n
        }),
    );
    record(
        ui,
        "message",
        "message",
        &json!({
            "role":"tool","tool_call_id":call,
            "text":json!({"id":id,"running":true,"output":""}).to_string(),
            "facts":{"shell":{"id":id,"background":true}}
        }),
    );
}

fn background_exit(ui: &mut Ui<'_>, n: u32, code: i64) {
    record(
        ui,
        "shell.lifecycle",
        "shell_lifecycle",
        &json!({
            "id":format!("sh{n}"),"time":"2026-10-23T00:00:02Z","phase":"exited",
            "duration_ms":2000,"exit_code":code
        }),
    );
}

#[test]
fn background_shells_remain_visible_until_their_own_lifecycle_ends() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.tty = true;
    replay_header(&mut ui, "fixture");
    record(&mut ui, "turn.start", "turn_start", &json!({"id":"busy"}));
    background_yield(&mut ui, 1);
    background_yield(&mut ui, 2);
    ui.live = true;
    ui.controller = ui.client.id().into();
    ui.activity = "waiting for model".into();
    let status = ui.status(80);
    assert!(status.contains("waiting for model"), "{status}");
    assert!(status.contains("2 shells: sh1, sh2"), "{status}");
    let status = ui.status(28);
    assert!(status.contains("2 shells"), "{status}");
    assert!(super::super::feed::cells(&status) < 28, "{status}");
    ui.live = false;
    background_exit(&mut ui, 2, 7);
    record(
        &mut ui,
        "turn.end",
        "turn_end",
        &json!({"id":"busy","status":"done"}),
    );
    ui.live = true;
    assert!(ui.status(80).contains("1 shell: sh1"), "{}", ui.status(80));
    ui.reconnect = Reconnect::Disconnected;
    assert!(!ui.status(80).contains("sh1"));
    let feed = ui.take_replay("abc");
    let exits = feed
        .iter()
        .filter(|row| row.text.contains("[exit 7 | sh2]"))
        .collect::<Vec<_>>();
    assert_eq!(exits.len(), 1);
    assert!(exits[0].text.contains("sh checks/scan.sh 2"));
}

fn screenshot_fixture() -> ev_protocol::Attachment {
    ev_protocol::Attachment {
        reference: "ab".repeat(32),
        name: "Screenshot.png".into(),
        mime: "image/png".into(),
        ..Default::default()
    }
}

#[test]
fn image_state_stays_visible_beside_two_background_shells() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.tty = true;
    replay_header(&mut ui, "fixture");
    record(&mut ui, "turn.start", "turn_start", &json!({"id":"busy"}));
    background_yield(&mut ui, 1);
    background_yield(&mut ui, 2);
    ui.live = true;
    ui.controller = ui.client.id().into();
    ui.activity = "waiting for fixture-model".into();
    let check = |ui: &Ui<'_>, state: &str| {
        for columns in [44, 80] {
            let status = ui.status(columns);
            assert!(status.contains(state), "{columns}: {status}");
            assert!(status.contains("2 shells"), "{columns}: {status}");
            assert!(status.contains("Esc interrupt"), "{columns}: {status}");
            assert!(
                super::super::feed::cells(&status) <= columns - 3,
                "{status}"
            );
        }
    };
    let pending = ui.fixture_pending_paste();
    check(&ui, "pasting…");
    ui.image_pasted(&pending, Ok(screenshot_fixture())).unwrap();
    check(&ui, "1 image");
    let pending = ui.fixture_pending_paste();
    ui.image_pasted(&pending, Err(Error::Message("fixture paste failed".into())))
        .unwrap();
    check(&ui, "paste failed");
}

#[test]
fn review_image_only_draft_survives_unconfirmed_input_capabilities() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, updates) = attached(&app, dir.path());
    replay_header(&mut ui, "fixture");
    let image = screenshot_fixture();
    ui.draft.attachments.push(image.clone());
    ui.disconnect();
    press(&mut ui, KeyCode::Tab);
    assert_eq!(ui.draft.attachments, [image]);
    quiet(&ui, &updates, &listener);
}

#[test]
fn review_acknowledgement_cannot_clear_a_draft_during_or_after_paste() {
    for pending in [false, true] {
        let app = test_app();
        let mut ui = test_ui(&app);
        replay_header(&mut ui, "fixture");
        ui.live = true;
        let input = Input {
            id: ev_client::new_input_id(),
            mode: ev_protocol::QUEUE.into(),
            text: "keep this caption".into(),
            ..Default::default()
        };
        ui.unconfirmed.push((input.id.clone(), input.text.clone()));
        ui.queued_here.insert(input.id.clone());
        ui.input_failed(input.clone(), None, &Error::Message("response lost".into()))
            .unwrap();
        assert!(ui.draft.recovery.is_some());
        let image = screenshot_fixture();
        let ticket = ui.fixture_pending_paste();
        if !pending {
            ui.image_pasted(&ticket, Ok(image.clone())).unwrap();
        }
        record(&mut ui, "input", "input", &json!(input));
        assert!(
            ui.retry_input.is_none(),
            "the acknowledgement was not reconciled"
        );
        if pending {
            ui.image_pasted(&ticket, Ok(image.clone())).unwrap();
        }
        assert_eq!(&*ui.draft, input.text);
        assert_eq!(ui.draft.attachments, [image]);
    }
}

#[test]
fn review_cancelled_paste_still_reconciles_the_original_draft() {
    for ack_while_pending in [false, true] {
        let app = test_app();
        let mut ui = test_ui(&app);
        replay_header(&mut ui, "fixture");
        ui.live = true;
        let input = Input {
            id: ev_client::new_input_id(),
            mode: ev_protocol::QUEUE.into(),
            text: "already submitted".into(),
            ..Default::default()
        };
        ui.queued_here.insert(input.id.clone());
        ui.input_failed(input.clone(), None, &Error::Message("response lost".into()))
            .unwrap();
        let ticket = ui.fixture_pending_paste();
        if ack_while_pending {
            record(&mut ui, "input", "input", &json!(input));
            assert_eq!(&*ui.draft, input.text);
        }
        ui.remove_draft_image();
        if !ack_while_pending {
            assert_eq!(&*ui.draft, input.text);
            record(&mut ui, "input", "input", &json!(input));
        }
        ui.image_pasted(&ticket, Ok(screenshot_fixture())).unwrap();
        assert!(ui.retry_input.is_none());
        assert_eq!(&*ui.draft, "");
        assert_eq!(ui.draft.attachments, []);
    }
}

#[test]
fn review_removing_an_image_owns_a_recovered_draft() {
    let app = test_app();
    let mut ui = test_ui(&app);
    replay_header(&mut ui, "fixture");
    ui.live = true;
    let input = Input {
        id: ev_client::new_input_id(),
        mode: ev_protocol::QUEUE.into(),
        text: "keep this caption".into(),
        attachments: vec![screenshot_fixture()],
        ..Default::default()
    };
    ui.queued_here.insert(input.id.clone());
    ui.input_failed(input.clone(), None, &Error::Message("response lost".into()))
        .unwrap();
    assert!(ui.draft.recovery.is_some());
    let token = ui.paint_prompt();
    let key =
        crossterm::event::KeyEvent::new(KeyCode::Char('v'), crossterm::event::KeyModifiers::ALT);
    ui.key_read(key, token).unwrap();
    record(&mut ui, "input", "input", &json!(input));
    assert!(ui.retry_input.is_none());
    assert_eq!(&*ui.draft, input.text);
    assert_eq!(ui.draft.attachments, []);
}

#[test]
fn review_image_only_steer_retries_with_the_original_wire_input() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, updates) = attached(&app, dir.path());
    replay_header(&mut ui, "fixture");
    record(&mut ui, "turn.start", "turn_start", &json!({"id":"busy"}));
    let input = Input {
        id: ev_client::new_input_id(),
        mode: ev_protocol::STEER.into(),
        turn: Some("busy".into()),
        attachments: vec![screenshot_fixture()],
        ..Default::default()
    };
    ui.unconfirmed.push((input.id.clone(), String::new()));
    ui.input_failed(input.clone(), None, &Error::Message("response lost".into()))
        .unwrap();
    press(&mut ui, KeyCode::Enter);
    assert!(ui.draft.is_empty(), "recovered steer was not scheduled");
    let (wire, body) = request(&listener);
    assert_eq!(body["type"], "input.submit");
    assert_eq!(body["id"], input.id);
    assert_eq!(body["mode"], ev_protocol::STEER);
    assert_eq!(body["turn"], "busy");
    assert!(body.get("text").is_none_or(|text| text == ""));
    assert_eq!(body["attachments"], json!(input.attachments));
    accept(wire);
    completed(&mut ui, &updates);
}

#[test]
fn an_image_only_draft_sends_the_staged_reference_and_clears_after_admission() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, updates) = attached(&app, dir.path());
    replay_header(&mut ui, "fixture");
    let image = screenshot_fixture();
    ui.draft.attachments.push(image.clone());
    assert!(ui.status(80).contains("1 image"));
    press(&mut ui, KeyCode::Tab);
    let (wire, body) = request(&listener);
    assert!(body.to_string().contains(&image.reference), "{body}");
    assert_eq!(ui.draft.attachments, []);
    accept(wire);
    completed(&mut ui, &updates);
}

#[test]
fn a_watcher_reads_recorded_direct_shell_output_beyond_the_preview() {
    const CHILD: &str = "EV_TEST_RECORDED_SHELL_OUTPUT";
    if std::env::var_os(CHILD).is_none() {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "terminal::tests::shell::a_watcher_reads_recorded_direct_shell_output_beyond_the_preview", "--nocapture"])
            .env(CHILD, "1")
            .output().unwrap();
        let stdout = String::from_utf8(child.stdout).unwrap();
        assert!(
            child.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&child.stderr)
        );
        let (preview, output) = stdout.split_once("REQUEST RECORDED OUTPUT").unwrap();
        assert!(!preview.contains("last-recorded-line"), "{preview}");
        assert!(preview.contains("… /output sh1"), "{preview}");
        assert!(output.contains("last-recorded-line"), "{output}");
        return;
    }

    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, updates) = attached(&app, dir.path());
    ui.passive = true;
    ui.controller = "other".into();
    let id = "0123456789abcdef0123456789abcdef";
    let call = "human-shell-reader-demo";
    let output = "one\ntwo\nthree\nfour\nfive\nlast-recorded-line\n";
    for (kind, field, body) in [
        (
            "session",
            "session",
            json!({"id":"abc","cwd":"/tmp","settings":{}}),
        ),
        (
            "input",
            "input",
            json!({"id":id,"text":"make check","mode":"queue","from":"human_shell"}),
        ),
        (
            "turn.start",
            "turn_start",
            json!({"id":"turn","human_shell":true}),
        ),
        (
            "discard",
            "discard",
            json!({"input":id,"reason":"handed to the shell worker"}),
        ),
        (
            "message",
            "message",
            json!({"role":"assistant","human_shell":true,"tool_calls":[{"id":call,"name":"shell","arguments":{"action":"run","command":"make check"}}]}),
        ),
        (
            "message",
            "message",
            json!({"role":"tool","human_shell":true,"tool_call_id":call,"text":json!({"id":"sh1","output":output,"running":false,"exit_code":0}).to_string(),"facts":{"shell":{"id":"sh1","exit_code":0}}}),
        ),
        (
            "turn.end",
            "turn_end",
            json!({"id":"turn","status":"done","human_shell":true}),
        ),
    ] {
        record(&mut ui, kind, field, &body);
    }
    println!("REQUEST RECORDED OUTPUT");
    ui.draft.set("/output ");
    assert_eq!(ui.status(52), "Recent  sh1");
    ui.draft.set("/output sh1");
    assert!(ui.status(52).starts_with("Enter show sh1"));
    press(&mut ui, KeyCode::Enter);
    quiet(&ui, &updates, &listener);
    assert_eq!(ui.controller, "other");
}

#[test]
fn shell_drafts_stay_identifiable_after_scrolling_past_the_command() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.draft.set(&format!("/shell echo {}", "test".repeat(50)));
    for columns in [12, 30, 52, 80] {
        let status = ui.status(columns);
        let layout = editor::Layout::new(&ui.draft, "> ", &status, columns, 8);
        assert!(layout.status.contains("[shell]"), "{status}");
        assert_eq!(layout.prompt, "« ");
        assert!(!layout.draft.contains("/shell"));
    }
    ui.planning = true;
    assert!(ui.status(60).contains("[shell · Plan mode]"));
    ui.planning = false;
    ui.session.permissions = ev_protocol::PERMISSIONS_READ_ONLY.into();
    assert!(ui.status(60).contains("[shell · read-only]"));
    ui.approval = Some(Approval::default());
    assert!(!ui.status(60).contains("[shell"));
    ui.approval = None;
    ui.controller = "other".into();
    assert!(!ui.status(60).contains("[shell"));
    ui.controller = ui.client.id().into();
    for draft in ["//shell echo", " /shell echo", "/shellfish", "echo"] {
        ui.draft.set(draft);
        assert!(!ui.status(60).contains("[shell"), "{draft}");
    }
    ui.draft.set("/shell");
    assert!(ui.status(80).starts_with("/shell COMMAND"));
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
    assert_eq!(body["expected_incarnation"], "fixture");
    assert!(body["id"].as_str().is_some_and(|id| !id.is_empty()));
    accept(post);
    completed(&mut ui, &updates);
    assert_eq!(&*ui.draft, "");
    quiet(&ui, &updates, &listener);
}

#[test]
fn shell_requires_confirmed_input_capability() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, updates) = attached(&app, dir.path());
    ui.input_capability_ready = false;
    ui.draft.set("/shell true");
    press(&mut ui, KeyCode::Enter);
    assert_eq!(&*ui.draft, "/shell true");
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
        &json!({"id":"abc","cwd":"/tmp","settings":{}}),
    );
    record(&mut ui, "turn.start", "turn_start", &json!({"id":"busy"}));
    press(&mut ui, KeyCode::Enter);
    let held = ui.paint_prompt();
    record(
        &mut ui,
        "turn.end",
        "turn_end",
        &json!({"id":"busy","status":"done"}),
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
            &json!({"id":"abc","cwd":"/tmp","settings":{}}),
        );
        ui.draft.set("/shell pwd");
        press(&mut ui, KeyCode::Enter);
        let (post, body) = request(&listener);
        let id = body["id"].as_str().unwrap();
        record(
            &mut ui,
            "input",
            "input",
            &json!({"id":id,"text":"pwd","mode":"queue","from":"human_shell"}),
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
                &json!({"input":id,"reason":ev_protocol::HUMAN_SHELL_UNSTARTED}),
            );
            assert_eq!(&*ui.draft, "/shell pwd");
        } else {
            record(
                &mut ui,
                "turn.start",
                "turn_start",
                &json!({"id":"turn","human_shell":true}),
            );
            record(
                &mut ui,
                "discard",
                "discard",
                &json!({"input":id,"reason":ev_protocol::HUMAN_SHELL_CONSUMED}),
            );
            assert!(ui.shell.is_some());
            record(
                &mut ui,
                "message",
                "message",
                &json!({"role":"assistant","human_shell":true,"tool_calls":[{"id":format!("human-shell-{id}"),"name":"shell","arguments":{"command":"pwd","action":"run"}}]}),
            );
            assert_eq!(&*ui.draft, "");
        }
        assert!(ui.shell.is_none());
        quiet(&ui, &updates, &listener);
    }
}

#[test]
fn shell_enter_needs_the_painted_command_after_paste_recall_or_recovery() {
    let app = test_app();
    for mode in ["paste", "recall", "recover", "change"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut ui, listener, updates) = attached(&app, dir.path());
        if mode == "change" {
            ui.draft.set("/shell old");
        }
        if mode == "recall" {
            ui.remember("/shell pwd");
        }
        let old = ui.paint_prompt();
        match mode {
            "paste" => {
                ui.update(Update::Terminal(
                    TerminalEvent::Paste("/shell pwd".into()),
                    old,
                ))
                .unwrap();
            }
            "recall" => ui.key_read(KeyCode::Up.into(), old).unwrap(),
            "recover" => ui.recover_draft("/shell pwd"),
            _ => {
                ui.draft.clear();
                ui.draft.insert("/shell pwd");
            }
        }
        ui.key_read(KeyCode::Enter.into(), old).unwrap();
        assert!(ui.shell.is_none(), "unpainted {mode} command was submitted");
        let painted = ui.paint_prompt();
        ui.key_read(KeyCode::Enter.into(), old).unwrap();
        assert!(ui.shell.is_none(), "old Enter after new {mode} paint");
        ui.key_read(KeyCode::Enter.into(), painted).unwrap();
        let (post, body) = request(&listener);
        assert_eq!(body["command"], "pwd");
        accept(post);
        completed(&mut ui, &updates);
    }
}

#[test]
fn a_full_reset_cannot_retry_the_previous_journals_uncertain_shell() {
    let app = test_app();
    for (before, after) in [
        (json!("a".repeat(32)), json!("a".repeat(32))),
        (json!("a".repeat(32)), json!("b".repeat(32))),
        (Value::Null, Value::Null),
        (json!("INVALID"), json!("INVALID")),
        (json!(9), json!(9)),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (mut ui, listener, updates) = attached(&app, dir.path());
        record(
            &mut ui,
            "session",
            "session",
            &json!({"id":"abc","cwd":"/tmp","settings":{},"incarnation":before}),
        );
        ui.draft.set("/shell pwd");
        press(&mut ui, KeyCode::Enter);
        let (post, first) = request(&listener);
        drop(post);
        completed(&mut ui, &updates);
        ui.update(Update::Follow(Signal::Reset)).unwrap();
        record(
            &mut ui,
            "session",
            "session",
            &json!({"id":"abc","cwd":"/tmp","settings":{}, "incarnation":after}),
        );
        ui.go_live(Some(&ev_protocol::Live {
            controller: app.client_id.clone(),
            ..Default::default()
        }))
        .unwrap();
        // A fresh capability result must not release the old shell retry.
        ui.update(Update::InputCapabilities(1, Ok(()))).unwrap();
        press(&mut ui, KeyCode::Enter);
        quiet(&ui, &updates, &listener);
        ui.draft.set("/shell");
        press(&mut ui, KeyCode::Enter);
        quiet(&ui, &updates, &listener);
        ui.paste("/shell pwd");
        press(&mut ui, KeyCode::Enter);
        let (post, current) = request(&listener);
        assert_ne!(current["id"], first["id"]);
        accept(post);
        completed(&mut ui, &updates);
    }
}

#[test]
fn resetting_to_the_same_session_record_cannot_execute_an_unconfirmed_command_twice() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, updates) = attached(&app, dir.path());
    let opening = json!({"id":"abc","cwd":"/tmp","incarnation":"a".repeat(32),"settings":{}});
    let count = dir.path().join("count");
    let run = |body: &Value| {
        let command = "printf x >> count";
        assert_eq!(body["command"], command);
        assert!(
            std::process::Command::new("/bin/sh")
                .args(["-c", command])
                .current_dir(dir.path())
                .status()
                .unwrap()
                .success()
        );
    };
    record(&mut ui, "session", "session", &opening);
    ui.draft.set("/shell printf x >> count");
    press(&mut ui, KeyCode::Enter);
    let (post, first) = request(&listener);
    run(&first);
    drop(post);
    completed(&mut ui, &updates);
    ui.update(Update::Follow(Signal::Reset)).unwrap();
    record(&mut ui, "session", "session", &opening);
    ui.go_live(Some(&ev_protocol::Live {
        controller: app.client_id.clone(),
        ..Default::default()
    }))
    .unwrap();
    press(&mut ui, KeyCode::Enter);
    // The barrier arrives on this socket after every prior normal request.
    let path = dir.path().join("server.sock");
    let (arrived, hold) = mpsc::channel();
    ui.action(Lane::Normal, move |_, _| {
        let mut marker = UnixStream::connect(path)?;
        marker.write_all(
            b"POST /v1/sessions/abc/commands HTTP/1.1\r\n\r\n{\"type\":\"fixture.barrier\"}",
        )?;
        hold.recv_timeout(Duration::from_secs(5)).unwrap();
        Ok(None)
    });
    loop {
        let (post, body) = request(&listener);
        if body["type"] == "fixture.barrier" {
            arrived.send(()).unwrap();
            break;
        }
        run(&body);
        accept(post);
    }
    assert_eq!(std::fs::read(count).unwrap(), b"x");
}

#[test]
fn a_mode_change_requires_a_new_shell_key_and_read_only_sends_nothing() {
    let app = test_app();
    for permissions in ["read-only", "ask"] {
        let dir = tempfile::tempdir().unwrap();
        let (mut ui, listener, updates) = attached(&app, dir.path());
        record(
            &mut ui,
            "session",
            "session",
            &json!({"id":"abc","cwd":"/tmp","settings":{"permissions":permissions}}),
        );
        ui.draft.set("/shell pwd");
        if permissions == "read-only" {
            press(&mut ui, KeyCode::Enter);
        } else {
            record(&mut ui, "planning", "planning", &json!({"enabled":true}));
            press(&mut ui, KeyCode::Enter);
            let held = ui.paint_prompt();
            record(&mut ui, "planning", "planning", &json!({"enabled":false}));
            ui.key_read(KeyCode::Enter.into(), held).unwrap();
        }
        quiet(&ui, &updates, &listener);
        assert_eq!(&*ui.draft, "/shell pwd");
    }
}

#[test]
fn losing_control_before_the_worker_starts_cancels_the_shell_post() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, updates) = attached(&app, dir.path());
    let (release, hold) = mpsc::channel();
    ui.action(Lane::Normal, move |_, _| {
        hold.recv_timeout(Duration::from_secs(3)).unwrap();
        Ok(None)
    });
    ui.draft.set("/shell pwd");
    press(&mut ui, KeyCode::Enter);
    ui.observe_controller("other");
    ui.observe_controller(&app.client_id);
    ui.draft.set("new draft");
    release.send(()).unwrap();
    completed(&mut ui, &updates);
    completed(&mut ui, &updates);
    assert_eq!(&*ui.draft, "new draft");
    quiet(&ui, &updates, &listener);
}

#[test]
fn only_a_retained_opening_in_the_original_journal_settles_an_uncertain_shell() {
    let app = test_app();
    for incarnation in ["a".repeat(32), "b".repeat(32)] {
        let dir = tempfile::tempdir().unwrap();
        let (mut ui, listener, updates) = attached(&app, dir.path());
        record(
            &mut ui,
            "session",
            "session",
            &json!({"id":"abc","cwd":"/tmp","settings":{},"incarnation":"a".repeat(32)}),
        );
        ui.draft.set("/shell pwd");
        press(&mut ui, KeyCode::Enter);
        let (post, body) = request(&listener);
        let id = body["id"].as_str().unwrap();
        drop(post);
        completed(&mut ui, &updates);
        ui.update(Update::Follow(Signal::Reset)).unwrap();
        ui.draft.set("/shell pwd");
        record(
            &mut ui,
            "session",
            "session",
            &json!({"id":"abc","cwd":"/tmp","settings":{},"incarnation":incarnation}),
        );
        record(
            &mut ui,
            "input",
            "input",
            &json!({"id":id,"text":"pwd","mode":"queue","from":"human_shell"}),
        );
        record(
            &mut ui,
            "turn.start",
            "turn_start",
            &json!({"id":"turn","human_shell":true}),
        );
        record(
            &mut ui,
            "discard",
            "discard",
            &json!({"input":id,"reason":ev_protocol::HUMAN_SHELL_CONSUMED}),
        );
        record(
            &mut ui,
            "message",
            "message",
            &json!({"role":"assistant","human_shell":true,"tool_calls":[{"id":format!("human-shell-{id}"),"name":"shell","arguments":{"command":"pwd","action":"run"}}]}),
        );
        assert_eq!(ui.shell.is_none(), incarnation.starts_with('a'));
        assert_eq!(&*ui.draft, "/shell pwd");
        quiet(&ui, &updates, &listener);
    }
}

#[test]
fn a_replayed_shell_opening_settles_only_the_original_draft_after_losing_control() {
    let app = test_app();
    for edit in [
        "untouched",
        "empty",
        "identical",
        "edited",
        "parked",
        "parked-identical",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (mut ui, listener, updates) = attached(&app, dir.path());
        record(
            &mut ui,
            "session",
            "session",
            &json!({"id":"abc","cwd":"/tmp","settings":{}}),
        );
        let spelling = "/shell pwd";
        ui.draft.set(spelling);
        press(&mut ui, KeyCode::Enter);
        let (post, body) = request(&listener);
        let id = body["id"].as_str().unwrap();
        match edit {
            "empty" => ui.draft.clear(),
            "identical" | "parked-identical" => ui.draft.set(spelling),
            "edited" => ui.draft.set("new"),
            _ => {}
        }
        if edit.starts_with("parked") {
            ui.recall(0);
            ui.draft.set("new");
        }
        if edit == "untouched" {
            ui.update(Update::Follow(Signal::Lost("fixture".into())))
                .unwrap();
            drop(post);
            completed(&mut ui, &updates);
            ui.update(Update::Follow(Signal::Connected)).unwrap();
            let mut info = crate::test_http::accept(&listener, "GET /v1/info");
            let body = format!(r#"{{"api":{}}}"#, ev_protocol::API);
            write!(
                info.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            drop(info);
            completed(&mut ui, &updates);
            completed(&mut ui, &updates);
        } else {
            ui.observe_controller("other");
            accept(post);
            completed(&mut ui, &updates);
        }
        assert!(ui.shell.is_some(), "stale worker completion for {edit}");
        record(
            &mut ui,
            "input",
            "input",
            &json!({"id":id,"text":"pwd","mode":"queue","from":"human_shell"}),
        );
        record(
            &mut ui,
            "turn.start",
            "turn_start",
            &json!({"id":"turn","human_shell":true}),
        );
        record(
            &mut ui,
            "discard",
            "discard",
            &json!({"input":id,"reason":ev_protocol::HUMAN_SHELL_CONSUMED}),
        );
        record(
            &mut ui,
            "message",
            "message",
            &json!({"role":"assistant","human_shell":true,"tool_calls":[{"id":format!("human-shell-{id}"),"name":"shell","arguments":{"command":"pwd","action":"run"}}]}),
        );
        ui.go_live(Some(&ev_protocol::Live {
            controller: app.client_id.clone(),
            ..Default::default()
        }))
        .unwrap();
        assert!(ui.shell.is_none());
        let expected = match edit {
            "untouched" | "empty" => "",
            "identical" => spelling,
            _ => "new",
        };
        assert_eq!(&*ui.draft, expected, "{edit}");
        if edit.starts_with("parked") {
            ui.recall(1);
            assert_eq!(&*ui.draft, if edit == "parked" { "" } else { spelling });
        }
        quiet(&ui, &updates, &listener);
    }
}

#[test]
fn a_full_worker_lane_preserves_the_shell_draft_and_caret() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, updates) = attached(&app, dir.path());
    let (started, ready) = mpsc::channel();
    let (release, hold) = mpsc::channel();
    ui.action(Lane::Normal, move |_, _| {
        started.send(()).unwrap();
        hold.recv_timeout(Duration::from_secs(3)).unwrap();
        Ok(None)
    });
    ready.recv_timeout(Duration::from_secs(3)).unwrap();
    let mut waiting = 0;
    while ui
        .schedule(Lane::Normal, Failure::Report, |_, _| Ok(None))
        .is_ok()
    {
        waiting += 1;
        assert!(waiting <= 128);
    }
    ui.draft.set("/shell pwd");
    press(&mut ui, KeyCode::Left);
    press(&mut ui, KeyCode::Enter);
    assert!(ui.shell.is_none());
    assert_eq!(&*ui.draft, "/shell pwd");
    ui.paste("x");
    assert_eq!(&*ui.draft, "/shell pwxd");
    assert!(ui.history.is_empty());
    release.send(()).unwrap();
    for _ in 0..=waiting {
        completed(&mut ui, &updates);
    }
    quiet(&ui, &updates, &listener);
}

#[test]
fn an_attention_prompt_or_a_literal_message_never_schedules_a_shell_command() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, updates) = attached(&app, dir.path());
    ui.approval = Some(Approval {
        id: "approval".into(),
        ..Default::default()
    });
    ui.draft.set("/shell pwd");
    press(&mut ui, KeyCode::Enter);
    assert_eq!(&*ui.draft, "/shell pwd");
    ui.approval = None;
    ui.question = Some(Question {
        id: "question".into(),
        questions: vec![ev_protocol::Query::default(); 2],
        ..Default::default()
    });
    press(&mut ui, KeyCode::Enter);
    assert_eq!(&*ui.draft, "/shell pwd");
    assert_eq!(ui.replies, Vec::<Reply>::new());
    ui.draft.set(" /shell pwd");
    press(&mut ui, KeyCode::Enter);
    assert_eq!(ui.replies[0].text, " /shell pwd");
    quiet(&ui, &updates, &listener);
    ui.question = None;
    for (spelling, text) in [("//shell pwd", "/shell pwd"), ("!pwd", "!pwd")] {
        ui.draft.set(spelling);
        press(&mut ui, KeyCode::Enter);
        let (post, body) = request(&listener);
        assert_eq!(body["type"], "input.submit");
        assert_eq!(body["text"], text);
        accept(post);
        completed(&mut ui, &updates);
    }
    quiet(&ui, &updates, &listener);
}

#[test]
fn an_output_lookup_entered_during_replay_needs_a_fresh_enter_once_live() {
    let app = test_app();
    let mut ui = test_ui(&app);
    let loading = ui.paint_prompt();
    ui.draft.set("/output sh1");
    ui.go_live(None).unwrap();
    ui.key_read(KeyCode::Enter.into(), loading).unwrap();
    let live = ui.paint_prompt();
    ui.key_read(KeyCode::Enter.into(), loading).unwrap();
    assert_eq!(&*ui.draft, "/output sh1");
    assert_eq!(ui.status(52), "No recent output for sh1");
    ui.key_read(KeyCode::Enter.into(), live).unwrap();
    assert_eq!(&*ui.draft, "");
}

#[test]
fn output_never_retries_an_approval_or_claims_control_and_answers_stay_literal() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, updates) = attached(&app, dir.path());
    ui.approval = Some(Approval {
        id: "approval".into(),
        ..Default::default()
    });
    ui.retry_decision = Some(ev_protocol::Decision {
        approval: "approval".into(),
        approved: true,
        ..Default::default()
    });
    for (text, kept) in [
        ("/output", ""),
        ("/output sh1", ""),
        ("/output sh1 sh2", "/output sh1 sh2"),
        ("/output invalid", "/output invalid"),
    ] {
        ui.draft.set(text);
        if text == "/output sh1" {
            assert!(!ui.status(80).contains("retry"));
        }
        press(&mut ui, KeyCode::Enter);
        assert_eq!(&*ui.draft, kept);
        assert!(
            ui.retry_decision
                .as_ref()
                .is_some_and(|decision| decision.approved)
        );
        quiet(&ui, &updates, &listener);
    }
    ui.approval = None;
    ui.retry_decision = None;
    ui.question = Some(Question {
        id: "question".into(),
        questions: vec![ev_protocol::Query::default(); 2],
        ..Default::default()
    });
    ui.draft.set("/output");
    press(&mut ui, KeyCode::Enter);
    assert_eq!(ui.replies, Vec::<Reply>::new());
    ui.draft.set("=/output");
    press(&mut ui, KeyCode::Enter);
    assert_eq!(ui.replies[0].text, "/output");
    quiet(&ui, &updates, &listener);
    ui.question = None;
    ui.controller = "other".into();
    ui.draft.set("/output invalid");
    press(&mut ui, KeyCode::Enter);
    assert_eq!(&*ui.draft, "/output invalid");
    assert_eq!(ui.controller, "other");
    quiet(&ui, &updates, &listener);
}
