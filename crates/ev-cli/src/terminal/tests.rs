mod file_picker;
mod queue_edit;
mod resume_search;
mod shell;

use super::commands::Delivery;
use super::composer::stream_preview;
use super::*;
use ev_protocol::TYPE_SESSION;

impl Ui<'_> {
    fn history_lines(&self) -> Vec<&str> {
        self.history
            .iter()
            .map(|entry| entry.text.as_str())
            .collect()
    }
    fn take_replay(&mut self, id: &str) -> Vec<feed::Block> {
        self.replay.take(id, &self.args)
    }
}

fn test_ui(app: &App) -> TestUi<'_> {
    test_ui_with_prompt(app, "")
}
fn test_session() -> SessionInfo {
    serde_json::from_value(serde_json::json!({
        "id":"abc","cwd":"/tmp","status":"idle",
        "updated":"2026-10-23T00:00:00Z","incarnation":"fixture"
    }))
    .unwrap()
}
fn replay_header(ui: &mut Ui<'_>, incarnation: &str) {
    let header = serde_json::json!({
        "seq":1, "time":"2026-10-23T00:00:00Z", "type":"session",
        "session":{"id":ui.session.id, "cwd":"/tmp", "incarnation":incarnation}
    });
    ui.event(serde_json::from_value(header).unwrap()).unwrap();
}

/// A UI and the receiver its request workers report to. a worker stops once
/// nobody receives its updates, and later sends are then refused.
struct TestUi<'a> {
    ui: Ui<'a>,
    _updates: mpsc::Receiver<Envelope>,
}
impl<'a> std::ops::Deref for TestUi<'a> {
    type Target = Ui<'a>;
    fn deref(&self) -> &Ui<'a> {
        &self.ui
    }
}
impl std::ops::DerefMut for TestUi<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.ui
    }
}

fn test_ui_with_prompt<'a>(app: &'a App, prompt: &str) -> TestUi<'a> {
    let (sender, updates) = mpsc::sync_channel(64);
    TestUi {
        ui: test_ui_with_sender(app, prompt, sender),
        _updates: updates,
    }
}
fn test_ui_with_sender<'a>(
    app: &'a App,
    prompt: &str,
    sender: mpsc::SyncSender<Envelope>,
) -> Ui<'a> {
    Ui::new(
        app,
        Client::new(
            ev_client::Endpoint::Socket("/no-test-server".into()),
            "test-client",
        ),
        test_session(),
        Args::default(),
        prompt.into(),
        sender,
    )
}
/// A private socket for request/response tests; the directory owns its lifetime.
fn socket_client() -> (tempfile::TempDir, std::os::unix::net::UnixListener, Client) {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("server.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = Client::new(ev_client::Endpoint::Socket(socket), "test-client");
    (dir, listener, client)
}

fn request_json(
    listener: &std::os::unix::net::UnixListener,
    path: &str,
) -> (
    std::io::BufReader<std::os::unix::net::UnixStream>,
    serde_json::Value,
) {
    let mut request = crate::test_http::accept(listener, path);
    let body = serde_json::Deserializer::from_reader(&mut request)
        .into_iter()
        .next()
        .unwrap()
        .unwrap();
    (request, body)
}

fn respond(
    request: &mut std::io::BufReader<std::os::unix::net::UnixStream>,
    status: &str,
    body: &str,
) {
    write!(
        request.get_mut(),
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

fn accept_plan_input(
    listener: &std::os::unix::net::UnixListener,
    selected: bool,
    seq: u64,
) -> String {
    let (mut request, body) = request_json(listener, "POST /v1/sessions/abc/commands");
    assert_eq!(body["type"], "input.submit_plan");
    assert_eq!(body["lineage"], "journal");
    assert_eq!(body["expected_planning"], selected);
    assert_eq!(body["input"]["expected_incarnation"], "fixture");
    assert_eq!(body["input"]["mode"], "queue");
    let id = body["input"]["id"].as_str().unwrap().to_owned();
    let reply =
        serde_json::json!({"seq":seq,"lineage":"journal","input":{"id":id.as_str(),"seq":seq}})
            .to_string();
    respond(&mut request, "200 OK", &reply);
    id
}

fn test_app() -> App {
    App {
        paths: crate::paths::Paths {
            state: "/unused".into(),
            config: "/unused".into(),
            codex: "/unused".into(),
            path: None,
        },
        client_id: "test-client".into(),
    }
}

#[test]
fn reset_rebuilds_history_and_keeps_new_or_changed_display() {
    let app = test_app();
    let session = serde_json::json!({"seq":1,"time":"2026-10-23T00:00:00Z","type":"session","session":{"id":"abc","cwd":"/tmp","settings":{}}});
    let turn = serde_json::json!({"seq":2,"time":"2026-10-23T00:00:00Z","type":"turn.start","turn_start":{"id":"turn"}});
    let message = |seq, text| serde_json::json!({"seq":seq,"time":"2026-10-23T00:00:00Z","type":"message","message":{"role":"user","text":text}});
    for changed in [false, true] {
        let mut ui = test_ui(&app);
        ui.event(serde_json::from_value(session.clone()).unwrap())
            .unwrap();
        ui.live = true;
        ui.event(serde_json::from_value(turn.clone()).unwrap())
            .unwrap();
        ui.event(serde_json::from_value(message(3, "original")).unwrap())
            .unwrap();
        ui.update(Update::Follow(Signal::Reset)).unwrap();
        ui.event(serde_json::from_value(session.clone()).unwrap())
            .unwrap();
        ui.event(serde_json::from_value(turn.clone()).unwrap())
            .unwrap();
        ui.event(
            serde_json::from_value(message(3, if changed { "replacement" } else { "original" }))
                .unwrap(),
        )
        .unwrap();
        ui.event(serde_json::from_value(message(4, "new output")).unwrap())
            .unwrap();
        let replay = ui.replay.take_text("abc").join("\n");
        assert!(replay.contains("new output"), "{replay}");
        assert_eq!(replay.contains("replacement"), changed, "{replay}");
        assert!(!replay.contains("original"), "{replay}");
        assert_eq!(ui.state.last_seq, 4);
    }
}
// Each marker runs after all earlier jobs on its own FIFO. Any extra request
// must reach the listener before its lane can finish.
fn drained(
    ui: &Ui<'_>,
    listener: &std::os::unix::net::UnixListener,
    updates: &mpsc::Receiver<Envelope>,
) -> Envelope {
    const MARKER: &str = "request lane drained";
    for lane in [Lane::Normal, Lane::Urgent] {
        let report = ui.reporter();
        ui.action(lane, move |_, _| {
            report(Update::Print(MARKER.into()));
            Ok(None)
        });
    }
    let mut result = None;
    let mut markers = 0;
    while markers < 2 {
        let envelope = updates.recv_timeout(Duration::from_secs(5)).expect(MARKER);
        match envelope.update {
            Update::Print(text) if text == MARKER => markers += 1,
            Update::Finished(job) => assert!(job.result.unwrap().is_none()),
            _ => assert!(
                result.replace(envelope).is_none(),
                "unexpected second update"
            ),
        }
    }
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    result.expect("expected a command result")
}

fn accepted_input(ui: &mut Ui<'_>, text: &str) {
    accepted_input_with_id(ui, "stable", text);
}
fn accepted_input_with_id(ui: &mut Ui<'_>, id: &str, text: &str) {
    let first:Event=serde_json::from_value(serde_json::json!({"seq":1,"time":"2026-10-23T00:00:00Z","type":"session","session":{"id":"abc","cwd":"/tmp","incarnation":"fixture","settings":{}}})).unwrap();
    if ui.state.last_seq == 0 {
        ui.apply_history(&first).unwrap();
    }
    let input:Event=serde_json::from_value(serde_json::json!({"seq":2,"time":"2026-10-23T00:00:00Z","type":"input","input":{"id":id,"mode":"queue","text":text}})).unwrap();
    ui.apply_history(&input).unwrap();
}
fn recorded_turn_endings(ui: &mut Ui<'_>, endings: &[(&str, &str)]) {
    ui.event(
        serde_json::from_value(serde_json::json!({
            "seq":1,"time":"2026-10-23T00:00:00Z","type":TYPE_SESSION,
            "session":{"id":"abc","cwd":"/tmp","settings":{}}
        }))
        .unwrap(),
    )
    .unwrap();
    for (index, (status, error)) in endings.iter().enumerate() {
        let id = format!("turn{index}");
        ui.event(
            serde_json::from_value(serde_json::json!({
                "seq":2+index*2,"time":"2026-10-23T00:00:00Z","type":TYPE_TURN_START,
                "turn_start":{"id":id}
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(ui.turn, id);
        assert_eq!(ui.state.turn.as_deref(), Some(id.as_str()));
        ui.event(
            serde_json::from_value(serde_json::json!({
                "seq":3+index*2,"time":"2026-10-23T00:00:00Z","type":TYPE_TURN_END,
                "turn_end":{"id":id,"status":status,"error":error}
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(ui.turn, "");
        assert_eq!(ui.state.turn, None);
    }
}

#[test]
fn exceptional_turn_notice_has_one_gutter_in_replay_and_live_rendering() {
    let app = test_app();
    let mut ui = test_ui(&app);
    recorded_turn_endings(&mut ui, &[("error", "first\n  indented \x1b[31m")]);
    let blocks = ui.take_replay("abc");
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].kind, feed::Kind::Detail);
    assert_eq!(
        blocks[0].text,
        "  ev: turn error: first\n    indented \x1b[31m"
    );
    let mut grouping = feed::Grouping::default();
    assert_eq!(
        grouping.append(&blocks[0], true),
        "  ev: turn error: first\n    indented \\u{1b}[31m"
    );
    assert_eq!(
        grouping.append(
            &feed::Block::new(feed::Kind::Detail, "  next notice".into()),
            true
        ),
        "  next notice"
    );
}

#[test]
fn failed_child_activity_warning_keeps_yellow_marker_at_column_zero() {
    let activity = ev_protocol::ChildActivity {
        child: "child123".into(),
        machine: "local".into(),
        tool: "shell".into(),
        hint: "exit 1".into(),
        failed: true,
    };
    let block = feed::Block::new(
        feed::Kind::Detail,
        feed::block("!", &replay::child_activity(&activity)),
    );
    assert_eq!(
        block.text,
        "! subagent child123 on local: shell (failed) exit 1"
    );
    assert_eq!(
        feed::Grouping::default().append(&block, true),
        "\x1b[33m!\x1b[0m subagent child123 on local: shell (failed) exit 1"
    );
    assert_eq!(
        feed::Grouping::default().append(&block, false),
        "! subagent child123 on local: shell (failed) exit 1"
    );
}

#[test]
fn replayed_turn_done_is_silent_even_with_error_text() {
    let app = test_app();
    let mut ui = test_ui(&app);
    recorded_turn_endings(&mut ui, &[("done", "not shown")]);
    assert_eq!(ui.replay.take_text("abc"), Vec::<String>::new());
}

#[test]
fn replayed_turn_failure_survives_a_later_success() {
    let app = test_app();
    let mut ui = test_ui(&app);
    recorded_turn_endings(&mut ui, &[("error", "earlier overload"), ("done", "")]);
    assert_eq!(
        ui.replay.take_text("abc"),
        vec!["  ev: turn error: earlier overload"]
    );
}

#[test]
fn replayed_turn_outcome_eviction_keeps_the_normal_omission_hint() {
    let app = test_app();
    let mut ui = test_ui(&app);
    recorded_turn_endings(
        &mut ui,
        &[
            ("error", "earlier overload"),
            ("done", ""),
            ("interrupted", ""),
        ],
    );
    assert_eq!(
        ui.replay.take_text("abc"),
        vec![
            "  [1 earlier item omitted]\n  ev show --transcript abc",
            "  ev: turn interrupted",
        ]
    );
}

#[test]
fn live_turn_endings_do_not_enter_replay() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    recorded_turn_endings(
        &mut ui,
        &[
            ("error", "live overload"),
            ("interrupted", ""),
            ("done", ""),
        ],
    );
    assert_eq!(ui.replay.take_text("abc"), Vec::<String>::new());
}

#[test]
fn session_status_reports_the_selected_place_settings_and_ended_usage() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.window = None;
    ui.fallback_size = (42, 20).into();
    assert!(
        ui.session_status()
            .starts_with("Session  local\n  abc\nPlace\n  /tmp")
    );
    ui.fallback_size = (80, 20).into();
    let initial = ui.session_status();
    assert_eq!(
        initial,
        "Session  abc  ·  local\nPlace    /tmp\nModel    codex / unknown (not yet known)  ·  effort provider default\nAccess   not reported\nReported tokens (ended turns)  0 input  ·  0 output"
    );

    ui.args.set_remote("dev".into());
    ui.session.pod = Some(ev_protocol::SessionPod {
        provider: "docker".into(),
        name: "build".into(),
        context: "engine".into(),
        workspace: "/work/shop".into(),
        ..Default::default()
    });
    ui.state.session.settings = ev_protocol::Settings {
        provider: "fixture".into(),
        model: "small\nAccess".into(),
        effort: "high".into(),
        permissions: "read-only".into(),
    };
    ui.state.usage.input_tokens = 4200;
    ui.state.usage.output_tokens = 140;
    assert_eq!(
        ui.session_status(),
        "Session  abc  ·  dev\nPlace    container build on engine  ·  /work/shop\nModel    fixture / small Access  ·  effort high\nAccess   read-only\nReported tokens (ended turns)  4,200 input  ·  140 output"
    );
}

#[test]
fn status_distinguishes_reported_cache_counts_from_total_input() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.window = None;
    ui.state.usage.input_tokens = 3_940_902;
    ui.state.usage.output_tokens = 13_728;
    assert!(!ui.session_status().contains("cached"));
    ui.state.usage.cached_input_tokens = 3_877_632;
    for columns in [36, 52, 80] {
        ui.fallback_size = (columns, 20).into();
        let status = ui.session_status();
        assert!(
            status.ends_with("3,940,902 input  ·  13,728 output\n  3,877,632 cached input"),
            "{status}"
        );
    }
    ui.state.usage.cache_write_tokens = 1_234;
    assert!(
        ui.session_status()
            .ends_with("3,877,632 cached input  ·  1,234 written to cache")
    );
    ui.state.usage.cached_input_tokens = 0;
    assert!(ui.session_status().ends_with("\n  1,234 written to cache"));
    assert!(!ui.session_status().contains("cached input"));
}

#[test]
fn a_session_id_fits_status_in_the_same_split_as_the_banner() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.window = None;
    ui.session.id = "0123456789abcdef0123456789abcdef".into();
    for columns in 35..60 {
        ui.fallback_size = (columns, 20).into();
        let status = feed::Block::new(feed::Kind::Report, ui.session_status());
        let shown = feed::Grouping::default().append_at(&status, false, Some(columns.into()));
        assert!(shown.contains(&ui.session.id), "{columns} columns\n{shown}");
    }
}

#[test]
fn a_leading_space_sends_slash_commands_as_ordinary_text() {
    let app = test_app();
    for text in [
        " /status",
        " /status route is broken",
        " /quit",
        " /help",
        " /model",
        " /resume",
        " /fork example",
        " /files Straße",
        "\n/quit",
    ] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.draft.set(text);
        ui.send_line(text.into(), "queue").unwrap();
        assert_eq!(ui.unconfirmed.len(), 1);
        assert_eq!(ui.unconfirmed[0].1, text);
    }
}

#[test]
fn literal_slash_drafts_round_trip_through_recall_and_the_wire_limit() {
    let app = test_app();
    let mut ui = test_ui_with_prompt(&app, "/quit");
    let (reports, _finished) = mpsc::sync_channel(8);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    assert_eq!(ui.history_lines(), ["//quit"]);
    replay_header(&mut ui, "fixture");
    ui.lineage = Some("journal".into());
    ui.go_live(None).unwrap();
    assert_eq!(ui.unconfirmed[0].1, "/quit");
    for (spelling, raw) in [
        ("//", "/"),
        ("///Host/Share", "//Host/Share"),
        (" //quit", " //quit"),
    ] {
        ui.draft.set(spelling);
        ui.send_line(spelling.into(), "queue").unwrap();
        assert_eq!(ui.history.last().unwrap().text, spelling);
        assert_eq!(ui.unconfirmed.last().unwrap().1, raw);
    }
    let limit = ev_protocol::MAX_INPUT_TEXT;
    let mut spelling = format!("//{}", "x".repeat(limit - 1));
    ui.draft.set(&spelling);
    ui.send_line(spelling.clone(), "queue").unwrap();
    let raw = &ui.unconfirmed.last().unwrap().1;
    assert_eq!(raw.len(), limit);
    assert!(
        raw.strip_prefix('/')
            .unwrap()
            .bytes()
            .all(|byte| byte == b'x')
    );
    spelling.push('x');
    ui.draft.set(&spelling);
    ui.send_line(spelling.clone(), "queue").unwrap();
    assert_eq!(&*ui.draft, spelling);
    assert_eq!(ui.unconfirmed.last().unwrap().1.len(), limit);
}

#[test]
fn a_literal_retry_echo_leaves_a_new_slash_command_alone() {
    let app = test_app();
    for spelling in ["//quit", "/quit"] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.send_line("//quit".into(), "queue").unwrap();
        let id = ui.unconfirmed[0].0.clone();
        ui.failed(
            &Error::Message("response lost".into()),
            Failure::Input(Box::new(Input {
                id: id.clone(),
                text: "/quit".into(),
                mode: "queue".into(),
                ..Input::default()
            })),
        )
        .unwrap();
        assert_eq!(&*ui.draft, "//quit");
        if spelling == "/quit" {
            ui.draft.set(spelling);
        }
        accepted_input_with_id(&mut ui, &id, "/quit");
        assert_eq!(&*ui.draft, if spelling == "/quit" { "/quit" } else { "" });
    }
}

#[test]
fn an_observer_reads_locally_whatever_is_pending() {
    let app = test_app();
    for text in [
        "/model",
        "/provider",
        "/status",
        "/skills",
        "/skills local note",
        "/effort",
        "/help",
        "/resume",
        "/voice status",
        "/quit",
        "/exit",
        "/model \t",
    ] {
        for pending in ["nothing", "approval", "question"] {
            let mut ui = test_ui(&app);
            ui.live = true;
            ui.controller = "other".into();
            // answers from what it follows, without reaching for a server.
            ui.voice_following = true;
            if pending == "approval" {
                ui.approval = Some(Approval::default());
            }
            if pending == "question" {
                ui.question = Some(Question::default());
            }
            ui.draft.set(text);
            ui.send_line(text.into(), "queue").unwrap();
            assert_eq!(&*ui.draft, "", "{text} at {pending}");
            assert_eq!(ui.history_lines(), vec![text], "{text} at {pending}");
            assert_eq!(ui.controller, "other");
        }
    }
}

#[test]
fn an_observer_can_look_up_close_without_claiming_or_closing() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.controller = "other".into();
    ui.draft.set("/help close");
    ui.send_line("/help close".into(), "steer").unwrap();
    assert!(ui.draft.is_empty(), "the help request was handled locally");
    assert_eq!(ui.history_lines(), vec!["/help close"]);
    assert_eq!(ui.controller, "other");
    assert!(!ui.done);
    assert!(!ui.transition);
}

#[test]
fn malformed_help_stays_in_the_draft_and_a_leading_space_sends_it_literally() {
    let app = test_app();
    for text in ["/help clos", "/help close now", "/help //exit"] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.controller = "other".into();
        ui.draft.set(text);
        ui.send_line(text.into(), "queue").unwrap();
        assert_eq!(&*ui.draft, text);
        assert!(ui.history.is_empty());
        assert!(!ui.done);
    }
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.send_line(" /help close".into(), "queue").unwrap();
    assert_eq!(ui.unconfirmed[0].1, " /help close");
}

#[test]
fn detaching_names_lines_the_server_has_not_confirmed() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.draft.set("first line");
    ui.send_line("first line".into(), "queue").unwrap();
    let departure = ui.departure();
    assert!(departure.contains("1 sent line"), "{departure}");
    assert!(departure.contains("first line"), "{departure}");
    assert!(departure.contains("before resending"), "{departure}");
    // once the session records it, it is not mentioned.
    let id = ui.unconfirmed[0].0.clone();
    for event in [
        serde_json::json!({"seq":1,"time":"2026-10-23T00:00:00Z","type":"session","session":{"id":"abc","incarnation":"fixture"}}),
        serde_json::json!({"seq":2,"time":"2026-10-23T00:00:00Z","type":"input","input":{"id":id,"text":"first line","mode":"queue"}}),
    ] {
        ui.state
            .apply(&serde_json::from_value(event).unwrap())
            .unwrap();
    }
    assert!(!ui.departure().contains("sent line"), "{}", ui.departure());
}

#[test]
fn a_retried_or_refused_line_is_named_once_or_not_at_all() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.draft.set("foo");
    ui.send_line("foo".into(), "queue").unwrap();
    let input = Input {
        id: ui.unconfirmed[0].0.clone(),
        text: "foo".into(),
        mode: "queue".into(),
        ..Input::default()
    };
    // a resend of the same text reuses its input id.
    ui.retry_input = Some(input.clone());
    ui.draft.set("foo");
    ui.send_line("foo".into(), "queue").unwrap();
    assert_eq!(ui.unconfirmed.len(), 1);
    let refused = Error::Client(ev_client::Error::Refused {
        status: 409,
        code: "conflict".into(),
        text: "no".into(),
        reason: None,
    });
    ui.failed(&refused, Failure::Input(Box::new(input)))
        .unwrap();
    assert_eq!(ui.unconfirmed.len(), 0);
}

#[test]
fn coded_gateway_failure_keeps_input_id_draft_and_controller() {
    for status in [408, 429, 504] {
        let app = test_app();
        let mut ui = test_ui(&app);
        let (reports, finished) = mpsc::sync_channel(8);
        ui.requests = Requests::new(reports, ui.current_generation.clone());
        ui.live = true;
        ui.draft.set("draft");
        let submit = |ui: &mut Ui<'_>| {
            ui.send_line("draft".into(), "queue").unwrap();
            let Update::Finished(Completion {
                failure: Failure::Input(input),
                ..
            }) = finished
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .update
            else {
                panic!("expected input submission");
            };
            input
        };
        let input = submit(&mut ui);
        let controller = ui.controller.clone();
        ui.failed(
            &Error::Client(ev_client::Error::Refused {
                status,
                code: "not_controller".into(),
                text: "gateway".into(),
                reason: None,
            }),
            Failure::Input(input.clone()),
        )
        .unwrap();
        assert_eq!(ui.controller, controller);
        assert_eq!(&*ui.draft, "draft");
        assert!(ui.retry_input_uncertain);
        let retry = submit(&mut ui);
        assert_eq!(*retry, *input);
    }
}

#[test]
fn detaching_reports_running_work_only_from_a_live_snapshot() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.turn = "turn".into();
    assert_eq!(ui.departure(), "ev: detached\nev resume abc");
    ui.live = true;
    assert!(ui.departure().contains("keeps running"));
    assert!(ui.departure().ends_with("\nev resume abc"));
    ui.question = Some(Question::default());
    assert_eq!(
        ui.departure(),
        "ev: detached. Waiting for an answer.\nev resume abc"
    );
    ui.question = None;
    ui.approval = Some(Approval::default());
    assert_eq!(
        ui.departure(),
        "ev: detached. Waiting for approval.\nev resume abc"
    );
    ui.reconnect = Reconnect::Replaying;
    assert_eq!(ui.departure(), "ev: detached\nev resume abc");
    ui.reconnect = Reconnect::Disconnected;
    let departure = ui.departure();
    assert!(departure.contains("unreachable"), "{departure}");
    assert!(departure.ends_with("\nev resume abc"));
    assert!(!departure.contains("keeps running"), "{departure}");
}

#[test]
fn a_message_over_the_input_limit_stays_in_the_draft_unsent() {
    let app = test_app();
    let at_limit = "x".repeat(ev_protocol::MAX_INPUT_TEXT);
    let over = format!("{at_limit}x");
    // a first prompt arrives with no draft, so the draft must take it.
    for held in [over.as_str(), ""] {
        let mut ui = test_ui(&app);
        ui.draft.set(held);
        ui.submit(&over, Delivery::Queue).unwrap();
        assert!(*ui.draft == *over, "the text must stay in the draft");
        assert!(ui.history.is_empty());
    }
    let mut ui = test_ui(&app);
    ui.draft.set(&at_limit);
    ui.submit(&at_limit, Delivery::Queue).unwrap();
    assert!(ui.draft.is_empty(), "the limit itself is accepted");
}

#[test]
fn right_completes_a_unique_command_without_running_it() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    for literal in ["/c", " /clo", "/clo extra", "/clo\n"] {
        ui.draft.set(literal);
        let visible = ui.paint_prompt();
        ui.key_read(KeyCode::Right.into(), visible).unwrap();
        assert_eq!(&*ui.draft, literal);
    }
    ui.draft.set("/clo");
    assert!(ui.status(40).contains("/close"));
    let token = ui.paint_prompt();
    ui.key_read(KeyCode::Right.into(), token).unwrap();
    assert_eq!(&*ui.draft, "/close");
    ui.key_read(KeyCode::Right.into(), token).unwrap();
    assert!(!ui.transition && !ui.done);
    assert!(ui.history.is_empty() && ui.unconfirmed.is_empty());
}

#[test]
fn a_one_row_pane_keeps_an_unshown_slash_completion_out_of_the_draft() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.window = None;
    ui.fallback_size = (80, 1).into();
    ui.draft.set("/clo");
    assert_eq!(ui.status(80), "");
    ui.key(crossterm::event::KeyCode::Right.into()).unwrap();
    assert_eq!(&*ui.draft, "/clo");
}

#[test]
fn completion_keeps_word_motion_attention_and_history_edits_local() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.remember("/resu");
    ui.draft.set("work in progress");
    ui.key(KeyCode::Left.into()).unwrap();
    let unsent = ui.draft.display(40);
    ui.key(KeyCode::Up.into()).unwrap();
    ui.key(KeyCode::Left.into()).unwrap();
    assert!(!ui.status(40).contains("Right"));
    ui.key(KeyCode::Right.into()).unwrap();
    for modifier in [
        KeyModifiers::ALT,
        KeyModifiers::CONTROL,
        KeyModifiers::SHIFT,
    ] {
        ui.key(KeyEvent::new(KeyCode::Right, modifier)).unwrap();
        assert_eq!(&*ui.draft, "/resu");
    }
    for state in [
        "observing",
        "replaying",
        "approval",
        "question",
        "streaming",
        "planning",
    ] {
        ui.controller = if state == "observing" {
            "other"
        } else {
            ui.client.id()
        }
        .into();
        ui.reconnect = if state == "replaying" {
            Reconnect::Replaying
        } else {
            Reconnect::None
        };
        ui.approval = (state == "approval").then(Approval::default);
        ui.question = (state == "question").then(Question::default);
        ui.streamed.text = if state == "streaming" {
            "stream text"
        } else {
            ""
        }
        .into();
        ui.planning = state == "planning";
        ui.key(KeyCode::Right.into()).unwrap();
        assert_eq!(&*ui.draft, "/resu", "{state}");
    }
    ui.planning = false;
    ui.key(KeyCode::Right.into()).unwrap();
    assert_eq!(&*ui.draft, "/resume");
    assert_eq!(ui.history_lines(), ["/resu"]);
    ui.key(KeyCode::Down.into()).unwrap();
    assert_eq!(ui.draft.display(40), unsent);
    ui.key(KeyCode::Up.into()).unwrap();
    assert_eq!(&*ui.draft, "/resume");
}

#[test]
fn right_in_an_observers_private_search_or_a_new_approval_does_not_complete() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.draft.set("/clo");
    let ordinary = ui.paint_prompt();
    assert!(ui.status(40).contains("Right"));
    ui.approval = Some(Approval {
        id: "new".into(),
        ..Approval::default()
    });
    ui.key_read(KeyCode::Right.into(), ordinary).unwrap();
    assert_eq!(&*ui.draft, "/clo");
    assert!(ui.deciding.is_none() && !ui.transition);
    ui.approval = None;
    ui.controller = "other".into();
    ui.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))
        .unwrap();
    ui.paste("/resu");
    let search = ui.paint_prompt();
    ui.key_read(KeyCode::Left.into(), search).unwrap();
    ui.key_read(KeyCode::Right.into(), search).unwrap();
    ui.key_read(KeyCode::Right.into(), search).unwrap();
    ui.key_read(KeyCode::Char('x').into(), search).unwrap();
    assert_eq!(&*ui.search.as_ref().unwrap().query, "/resux");
    ui.key_read(KeyCode::Esc.into(), search).unwrap();
    assert_eq!(&*ui.draft, "/clo");
    assert_eq!(ui.controller, "other");
}

#[test]
fn skill_hints_complete_only_a_visible_unique_name_at_an_idle_prompt() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    let note = ev_protocol::Skill {
        name: "fixture-note".into(),
        path: "/skills/different/SKILL.md".into(),
        description: "Format the note".into(),
    };
    ui.state.session.skills.push(note.clone());
    ui.draft.set("Use $fix");
    assert_eq!(ui.status(80), "Right: $fixture-note  ·  Format the note");
    assert!(!ui.status(18).contains("Right"));
    ui.key(KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL))
        .unwrap();
    assert_eq!(&*ui.draft, "Use $fix");
    ui.key(KeyCode::Right.into()).unwrap();
    assert_eq!(&*ui.draft, "Use $fixture-note");
    assert_eq!(ui.status(80), "$fixture-note  ·  Format the note");
    for text in ["$Fix", "word$fix", "$$fix", "/shell echo $fix", "$fix "] {
        ui.draft.set(text);
        ui.key(KeyCode::Right.into()).unwrap();
        assert_eq!(&*ui.draft, text);
        assert!(!ui.status(80).contains("fixture"));
    }
    ui.draft.set("$fix");
    ui.key(KeyCode::Left.into()).unwrap();
    assert!(!ui.status(80).contains("Right"));
    ui.key(KeyCode::Right.into()).unwrap();
    assert_eq!(&*ui.draft, "$fix");
    ui.state.session.skills.push(ev_protocol::Skill {
        path: "/b/SKILL.md".into(),
        ..note
    });
    ui.key(KeyCode::Right.into()).unwrap();
    assert_eq!(&*ui.draft, "$fix");
    ui.draft.set("$fixture-note");
    assert!(ui.status(80).contains("ambiguous"));
}

#[test]
fn ready_workspace_skill_hints_follow_replay_and_escape_the_description() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.event(
        serde_json::from_value(serde_json::json!({
            "seq": 1, "time": "2026-11-13T00:00:00Z", "type": "session", "session": {"id":"abc"}
        }))
        .unwrap(),
    )
    .unwrap();
    ui.event(
        serde_json::from_value(serde_json::json!({
            "seq": 2, "time": "2026-11-13T00:00:00Z", "type": "workspace_ready",
            "workspace_ready": {"skills":[
                {"name":"note", "description":"write a note\n\u{1b}[2J\u{202e}"},
                {"name":"note.write", "description":"unsupported"}
            ]}
        }))
        .unwrap(),
    )
    .unwrap();
    ui.draft.set("$no");
    assert!(!ui.status(80).contains("note"));
    ui.go_live(None).unwrap();
    let hint = ui.status(80);
    assert!(hint.starts_with("Right: $note  ·  write a note"), "{hint}");
    assert!(!hint.contains(['\n', '\u{1b}', '\u{202e}']));
    ui.forget_history();
    assert_eq!(ui.state.session.skills, []);
}

#[test]
fn slash_hints_follow_the_draft_only_at_an_idle_prompt() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    for (draft, expected) in [
        (
            "/",
            "/help lists commands  /status  /model  /resume  /edits  /shell  /plan",
        ),
        (
            "/p",
            "/provider [NAME [MODEL]]  /plan [on|off|show|implement]",
        ),
        ("/plan ", "/plan [on|off|show|implement]"),
        ("/plan on", ""),
        ("/quit", "/quit  ·  Detaches this terminal."),
        (" /plan", ""),
        ("/tmp/notes", ""),
    ] {
        ui.draft.set(draft);
        assert_eq!(ui.status(80), expected, "{draft}");
    }
    ui.draft.set("/p");
    assert_eq!(ui.status(30), "/provider  /plan");
    ui.draft.set("/close");
    assert_eq!(
        ui.status(80),
        "/close  ·  Closes this session and exits the terminal client."
    );
    ui.draft.set("/clo");
    assert_eq!(ui.status(12), "/close");
    assert_eq!(commands::hint("/clo", true, 12).1, None);
    ui.draft.set("/mo");
    assert_eq!(ui.status(80), "Right: /model [ID]");
    ui.transition = true;
    assert_eq!(ui.status(80), "");
    ui.transition = false;
    ui.turn = "running".into();
    ui.activity = "waiting".into();
    assert_eq!(ui.status(80), "[waiting]  Esc interrupt");
    ui.turn.clear();
    ui.question = Some(Question::default());
    assert_eq!(ui.status(80), "");
    ui.question = None;
    ui.approval = Some(Approval::default());
    assert!(ui.status(80).contains("Ctrl-X cut draft"));
    ui.approval = None;
    ui.controller = "another client".into();
    assert_eq!(ui.status(80), "[observing] ");
}

#[test]
fn a_history_search_reports_replay_before_a_historical_approval() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.search = Some(history::Search::default());
    ui.approval = Some(Approval::default());
    assert_eq!(
        ui.status(80),
        "replaying session · Esc returns to the prompt"
    );
    ui.reconnect = Reconnect::Disconnected;
    assert_eq!(ui.status(80), "disconnected · Esc returns to the prompt");
    ui.go_live(None).unwrap();
    assert_eq!(
        ui.status(80),
        "approval pending · Esc returns to the prompt"
    );
}

#[test]
fn replay_progress_never_presents_a_historical_queue_as_current() {
    let app = test_app();
    let mut ui = test_ui(&app);
    accepted_input(&mut ui, "a previous input");
    assert_eq!(ui.status(80), "[replaying · event 2] ");
    ui.go_live(None).unwrap();
    assert_eq!(ui.status(80), "[1 queued] ");
    ui.reconnect = Reconnect::Disconnected;
    assert_eq!(ui.status(80), "[disconnected] ");
    ui.reconnect = Reconnect::Replaying;
    assert_eq!(ui.status(80), "[replaying · event 2] ");
}

#[test]
fn working_hints_follow_input_ownership_and_leave_room_for_streamed_text() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.turn = "t".into();
    assert_eq!(ui.status(80), "[working]  Esc interrupt");
    ui.draft.set("note");
    assert_eq!(
        ui.status(80),
        "[working]  Enter steer  ·  Tab queue  ·  Esc interrupt"
    );
    assert_eq!(ui.status(20), "[working] ");
    ui.approval = Some(Approval::default());
    assert!(!ui.status(80).contains("interrupt"));
    ui.approval = None;
    accepted_input(&mut ui, "pending");
    ui.streamed.text = format!("{}done", "界".repeat(50));
    assert!(ui.status(40).starts_with("[1 queued; "));
    ui.controller = "other".into();
    assert!(ui.status(40).starts_with("[observing; 1 queued; "));
    assert!(ui.status(40).ends_with("done] "));
    ui.streamed.text.clear();
    assert!(!ui.status(80).contains("interrupt"));
}

#[test]
fn a_lost_server_leaves_no_claim_of_live_work_in_the_status() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.turn = "turn".into();
    ui.activity = "waiting for model".into();
    assert_eq!(ui.status(80), "[waiting for model]  Esc interrupt");
    ui.reconnect = Reconnect::Disconnected;
    assert_eq!(ui.status(80), "[disconnected] ");
}

#[test]
fn a_closed_session_leaves_the_unsent_draft_in_scrollback() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.closed = true;
    assert_eq!(ui.departure(), "");
    ui.draft.set("careful draft\nsecond line");
    assert_eq!(
        ui.departure(),
        "ev: your unsent draft:\ncareful draft\nsecond line"
    );
    // a recalled line was already sent, and the draft is what Up set aside.
    ui.remember("sent");
    ui.key(crossterm::event::KeyCode::Up.into()).unwrap();
    assert_eq!(&*ui.draft, "sent");
    assert_eq!(
        ui.departure(),
        "ev: your unsent draft:\ncareful draft\nsecond line"
    );
    // an edit over the recall was never sent either.
    ui.draft.set("sent, edited");
    assert_eq!(
        ui.departure(),
        "ev: your unsent draft:\nsent, edited\n\ncareful draft\nsecond line"
    );
    // with nothing typed, a recall leaves nothing to save.
    let mut ui = test_ui(&app);
    ui.closed = true;
    ui.remember("sent");
    ui.key(crossterm::event::KeyCode::Up.into()).unwrap();
    assert_eq!(ui.departure(), "");
    // an edit left on another line counts, and the unedited line shown does not.
    let mut ui = test_ui(&app);
    ui.closed = true;
    ui.remember("one");
    ui.remember("two");
    ui.draft.set("typed");
    ui.key(crossterm::event::KeyCode::Up.into()).unwrap();
    ui.draft.set("two, edited");
    ui.key(crossterm::event::KeyCode::Up.into()).unwrap();
    assert_eq!(&*ui.draft, "one");
    assert_eq!(
        ui.departure(),
        "ev: your unsent draft:\ntwo, edited\n\ntyped"
    );
}

#[test]
fn history_parks_the_recovered_draft_with_its_preferred_line_column() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.remember("old input");
    ui.draft.set("first\nx\nlast");
    ui.draft.recovery = Some(Recovery::Input("id".into()));
    let up = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
    ui.key(up).unwrap();
    ui.key(KeyCode::Up.into()).unwrap();
    assert_eq!(&*ui.draft, "old input");
    ui.key(KeyCode::Down.into()).unwrap();
    ui.key(KeyEvent::new(
        KeyCode::Char('n'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    ))
    .unwrap();
    ui.key(up).unwrap();
    assert!(matches!(&ui.draft.recovery, Some(Recovery::Input(id)) if id == "id"));
    ui.paste("!");
    assert_eq!(&*ui.draft, "firs!t\nx\nlast");
    assert!(ui.draft.recovery.is_none());
}

#[test]
fn history_search_traverses_edited_inputs_and_keeps_a_recovered_draft() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.remember("first original");
    ui.remember("second check π");
    ui.recall(0);
    ui.draft.set("first\ncheck π edited");
    ui.recall(2);
    ui.draft.set("original draft");

    let ctrl_r = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
    let plain = |code| KeyEvent::new(code, KeyModifiers::NONE);
    ui.key(ctrl_r).unwrap();
    assert_eq!(
        ui.status(80),
        "type to search  ·  ↑/↓ browse  ·  Esc cancel"
    );
    ui.paste("check π");
    assert_eq!(
        ui.status(80),
        "match: second check π  ·  Enter to edit  ·  ↑/↓ browse  ·  Esc cancel"
    );
    assert_eq!(ui.status(25), "match: second check π");
    ui.key(ctrl_r).unwrap();
    assert!(ui.status(80).contains(r"first\ncheck π edited"));
    ui.key(plain(KeyCode::Down)).unwrap();
    assert!(ui.status(80).contains("second check π"));
    ui.key(plain(KeyCode::Up)).unwrap();
    ui.key(plain(KeyCode::Enter)).unwrap();
    assert_eq!(&*ui.draft, "first\ncheck π edited");
    assert_eq!(ui.history[0].text, "first original");
    assert_eq!(ui.unconfirmed, Vec::<(String, String)>::new());

    ui.key(ctrl_r).unwrap();
    ui.paste("edited");
    ui.recover_draft("restored after send failure");
    assert!(ui.status(80).contains("no matching input"));
    ui.key(plain(KeyCode::Enter)).unwrap();
    assert!(ui.search.is_some());
    ui.key(plain(KeyCode::Esc)).unwrap();
    assert_eq!(&*ui.draft, "restored after send failure");
    ui.key(plain(KeyCode::Down)).unwrap();
    ui.key(plain(KeyCode::Down)).unwrap();
    assert_eq!(&*ui.draft, "original draft");
}

#[test]
fn the_initial_prompt_keeps_a_followup_typed_during_replay() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui_with_prompt(&app, "first request");
    let before = ui.departure();
    ui.send_line("/help close".into(), "queue").unwrap();
    ui.draft.set("followup");
    ui.key(KeyCode::Left.into()).unwrap();
    replay_header(&mut ui, "fixture");
    ui.lineage = Some("journal".into());
    ui.go_live(None).unwrap();
    ui.go_live(None).unwrap();
    assert_eq!(ui.unconfirmed.len(), 1);
    assert_eq!(ui.unconfirmed[0].1, "first request");
    assert!(!ui.departure().contains("initial prompt was not sent"));
    ui.draft.insert("!");
    assert_eq!(&*ui.draft, "followu!p");
    ui.key(KeyCode::Up.into()).unwrap();
    assert_eq!(&*ui.draft, "/help close");
    ui.key(KeyCode::Up.into()).unwrap();
    assert_eq!(&*ui.draft, "first request");
    ui.key(KeyCode::Down.into()).unwrap();
    ui.key(KeyCode::Down.into()).unwrap();
    assert_eq!(&*ui.draft, "followu!p");
    assert!(before.contains("initial prompt was not sent"));
}

#[test]
fn historical_control_changes_keep_local_loading_commands_available() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    let loading = ui.paint_prompt();
    ui.draft.set("/exit");
    ui.controller = "previous controller".into();
    ui.key_read(KeyCode::Enter.into(), loading).unwrap();
    assert!(ui.done);
}

#[test]
fn a_loading_prompt_cannot_send_or_claim_after_the_session_goes_live() {
    use crossterm::event::KeyCode;
    let app = test_app();
    for (observing, approval) in [(false, false), (true, false), (false, true)] {
        let mut ui = test_ui(&app);
        if observing {
            ui.controller = "other".into();
        }
        ui.draft.set("yes");
        ui.key(KeyCode::Left.into()).unwrap();
        let loading = ui.paint_prompt();
        if approval {
            ui.approval = Some(Approval::default());
        }
        ui.go_live(None).unwrap();
        ui.key_read(KeyCode::Enter.into(), loading).unwrap();
        let live = ui.paint_prompt();
        assert_ne!(loading, live);
        for code in [KeyCode::Enter, KeyCode::Tab] {
            ui.key_read(code.into(), loading).unwrap();
        }
        assert_eq!(&*ui.draft, "yes");
        assert!(ui.deciding.is_none());
        assert_eq!(ui.unconfirmed.len(), 0);
        ui.key_read(KeyCode::Char('!').into(), live).unwrap();
        assert_eq!(&*ui.draft, "ye!s");
    }
}

#[test]
fn a_new_question_cannot_take_enter_queued_for_the_ordinary_draft() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.draft.set("next task");
    let token = ui.paint_prompt();
    let (sender, queue) = mpsc::sync_channel(2);
    for code in [KeyCode::Enter, KeyCode::Tab] {
        sender
            .send(Envelope {
                generation: ANY_GENERATION,
                update: Update::Terminal(TerminalEvent::Key(code.into()), token),
            })
            .unwrap();
    }
    let question = serde_json::from_value(serde_json::json!({
        "type":"question","time":"2026-11-13T00:00:00Z",
        "question":{"id":"q","questions":[{"question":"Which directory?"}]}
    }))
    .unwrap();
    let generation = ui.generation;
    ui.batch(
        Envelope {
            generation,
            update: Update::Follow(Signal::Event(Box::new(question))),
        },
        &queue,
    )
    .unwrap();
    assert_eq!(&*ui.draft, "next task");
    assert_eq!(ui.replies, Vec::<Reply>::new());
}

#[test]
fn each_question_part_accepts_only_keys_read_after_it_was_shown() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    let earlier = ui.paint_prompt();
    ui.question = Some(Question {
        id: "q".into(),
        questions: vec![ev_protocol::Query::default(), ev_protocol::Query::default()],
        ..Question::default()
    });
    let fresh = ui.paint_prompt();
    ui.draft.set("first answer");
    ui.key_read(KeyCode::Enter.into(), earlier).unwrap();
    assert_eq!(&*ui.draft, "first answer");
    assert_eq!(ui.replies.len(), 0);
    // A second paint of the same destination is just a new frame.
    assert_eq!(ui.paint_prompt(), fresh);
    ui.key_read(KeyCode::Enter.into(), fresh).unwrap();
    assert_eq!(ui.replies.len(), 1);
    ui.key_read(KeyCode::Enter.into(), fresh).unwrap();
    assert_eq!(
        ui.replies.len(),
        1,
        "the second question has not appeared yet"
    );
    let second = ui.paint_prompt();
    ui.key_read(KeyCode::Tab.into(), fresh).unwrap();
    assert_eq!(
        ui.replies.len(),
        1,
        "an older read can arrive after repaint"
    );
    ui.key_read(KeyCode::Tab.into(), second).unwrap();
    assert_eq!(ui.replies.len(), 2);
}

#[test]
fn withdrawing_or_replacing_a_request_keeps_its_queued_action_local() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.approval = Some(Approval {
        id: "first".into(),
        ..Approval::default()
    });
    let original = ui.paint_prompt();
    ui.draft.set("y");
    ui.approval.as_mut().unwrap().id = "replacement".into();
    ui.key_read(KeyCode::Enter.into(), original).unwrap();
    assert_eq!(&*ui.draft, "y");
    let replacement = ui.paint_prompt();
    ui.key_read(KeyCode::Enter.into(), original).unwrap();
    assert_eq!(&*ui.draft, "y");
    ui.approval = None;
    ui.key_read(KeyCode::Tab.into(), replacement).unwrap();
    assert_eq!(ui.unconfirmed.len(), 0);
    let ordinary = ui.paint_prompt();
    ui.key_read(KeyCode::Tab.into(), replacement).unwrap();
    assert_eq!(ui.unconfirmed.len(), 0);
    ui.key_read(KeyCode::Tab.into(), ordinary).unwrap();
    assert_eq!(ui.unconfirmed[0].1, "y");
}

#[test]
fn only_the_new_presentation_accepts_an_answer_after_a_change_of_target() {
    use crossterm::event::KeyCode;
    let app = test_app();
    for change in ["replacement", "withdrawal", "handoff"] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.question = Some(Question {
            id: "original".into(),
            questions: vec![ev_protocol::Query::default()],
            ..Question::default()
        });
        if change == "handoff" {
            ui.controller = "another client".into();
        }
        ui.draft.set("next task");
        ui.key(KeyCode::Left.into()).unwrap();
        let before = ui.draft.display(60);
        let held = ui.paint_prompt();
        match change {
            "replacement" => ui.question.as_mut().unwrap().id = "replacement".into(),
            "withdrawal" => ui.question = None,
            _ => ui.controller = ui.client.id().into(),
        }
        ui.key_read(KeyCode::Enter.into(), held).unwrap();
        let fresh = ui.paint_prompt();
        assert_ne!(held, fresh);
        ui.key_read(KeyCode::Tab.into(), held).unwrap();
        assert_eq!(
            ui.draft.display(60),
            before,
            "{change} must retain the cursor"
        );
        assert_eq!(&*ui.draft, "next task");
        assert_eq!(ui.replies.len() + ui.unconfirmed.len(), 0, "{change}");
        ui.key_read(KeyCode::Enter.into(), fresh).unwrap();
        if change == "withdrawal" {
            assert_eq!(ui.unconfirmed.len(), 1);
            assert_eq!(ui.unconfirmed[0].1, "next task");
        } else {
            assert_eq!(ui.replies.len(), 1);
            assert_eq!(ui.replies[0].text, "next task");
        }
    }
}

#[test]
fn a_second_escape_read_in_search_cannot_deny_the_newly_exposed_approval() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    let (reports, finished) = mpsc::sync_channel(8);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    ui.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))
        .unwrap();
    ui.approval = Some(Approval {
        id: "pending".into(),
        ..Approval::default()
    });
    let search = ui.paint_prompt();
    ui.key_read(KeyCode::Esc.into(), search).unwrap();
    assert!(ui.search.is_none());
    ui.key_read(KeyCode::Esc.into(), search).unwrap();
    let exposed = ui.paint_prompt();
    ui.key_read(KeyCode::Esc.into(), search).unwrap();
    // the urgent lane runs in order. this marker would follow any attempted denial.
    ui.action(Lane::Urgent, |_, _| Ok(None));
    let next = || {
        finished
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .update
    };
    assert!(matches!(
        next(),
        Update::Finished(Completion {
            result: Ok(None),
            ..
        })
    ));
    ui.key_read(KeyCode::Esc.into(), exposed).unwrap();
    // only the fresh Escape tries the deliberately absent test server.
    assert!(matches!(
        next(),
        Update::Finished(Completion { result: Err(_), .. })
    ));
}

#[test]
fn repeated_approval_keys_schedule_one_decision_until_confirmation() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.approval = Some(Approval {
        id: "first".into(),
        ..Approval::default()
    });
    let (reports, finished) = mpsc::sync_channel(8);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    ui.draft.set("y");
    let approval = ui.paint_prompt();
    for code in [KeyCode::Enter, KeyCode::Tab, KeyCode::Esc] {
        ui.key_read(code.into(), approval).unwrap();
    }
    let pending = ui.paint_prompt();
    ui.draft.set("unfinished notes");
    for code in [KeyCode::Esc, KeyCode::Enter, KeyCode::Tab] {
        ui.key_read(code.into(), pending).unwrap();
    }
    ui.action(Lane::Urgent, |_, _| Ok(None));
    let mut attempts = 0;
    loop {
        let Update::Finished(done) = finished
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .update
        else {
            panic!("expected a request completion");
        };
        if done.result.is_ok() {
            break;
        }
        attempts += 1;
    }
    assert_eq!(
        attempts, 1,
        "a pending approval accepts only its first decision"
    );
    assert_eq!(&*ui.draft, "unfinished notes");
}

#[test]
fn an_approval_failure_before_repaint_needs_a_fresh_retry_key() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.approval = Some(Approval {
        id: "first".into(),
        ..Approval::default()
    });
    let (reports, finished) = mpsc::sync_channel(8);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    let original = ui.paint_prompt();
    ui.draft.set("y");
    ui.key_read(KeyCode::Enter.into(), original).unwrap();
    let response = finished.recv_timeout(Duration::from_secs(5)).unwrap();
    ui.receive(response).unwrap();
    assert!(ui.draft.is_empty());
    assert!(ui.approval_retry().is_some_and(|choice| choice.approved));
    ui.key_read(KeyCode::Esc.into(), original).unwrap();
    let retry = ui.paint_prompt();
    assert_ne!(original, retry);
    ui.key_read(KeyCode::Tab.into(), original).unwrap();
    assert!(ui.deciding.is_none());
    ui.key_read(KeyCode::Enter.into(), retry).unwrap();
    assert_eq!(ui.deciding.as_deref(), Some("first"));
}

#[test]
fn a_pending_approval_explains_how_to_keep_an_unrelated_multiline_draft() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let ctrl = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL);
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.turn = "turn".into();
    ui.activity = "run a long shell command".into();
    let draft = "two lines\nwith 字";
    ui.paste(draft);
    ui.key(ctrl('a')).unwrap();
    ui.approval = Some(Approval {
        id: "a".into(),
        ..Approval::default()
    });
    let hint = ui.status(80);
    assert!(
        hint.contains("Ctrl-X cut draft") && hint.contains("Ctrl-Y"),
        "{hint}"
    );
    assert!(!hint.contains("interrupt") && !hint.contains("run a long"));
    ui.key(ctrl('x')).unwrap();
    assert!(ui.draft.is_empty());
    assert!(ui.status(80).contains("y + Enter"));
    assert!(ui.status(36).contains("Esc deny"));
    assert!(ui.deciding.is_none());
    ui.key(ctrl('x')).unwrap();
    ui.paste("y");
    assert!(ui.status(80).contains("Enter allow"));
    ui.retry_decision = Some(ev_protocol::Decision {
        approval: "a".into(),
        approved: false,
        ..Default::default()
    });
    assert!(!ui.status(80).contains("allow"));
    assert!(ui.status(80).contains("retry"));
    ui.deciding = Some("a".into());
    assert!(!ui.status(80).contains("Esc"));
    ui.approval = None;
    ui.draft.clear();
    ui.key(ctrl('y')).unwrap();
    assert_eq!(&*ui.draft, draft);
    assert!(ui.history.is_empty());
}

#[test]
fn retrying_a_refused_choice_keeps_the_newer_draft() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.approval = Some(Approval {
        id: "a".into(),
        ..Approval::default()
    });
    let (reports, finished) = mpsc::sync_channel(8);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    let shown = ui.paint_prompt();
    ui.draft.set("yes");
    ui.key_read(KeyCode::Enter.into(), shown).unwrap();
    ui.draft.set("notes for the next turn");
    let Update::Finished(completion) = finished
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .update
    else {
        panic!("missing first decision");
    };
    let refusal = ev_client::Error::Refused {
        status: 409,
        code: "conflict".into(),
        text: "please retry".into(),
        reason: None,
    };
    ui.failed(&refusal.into(), completion.failure).unwrap();
    let retry = ui.paint_prompt();
    ui.key_read(KeyCode::Enter.into(), retry).unwrap();
    assert_eq!(
        ui.deciding.as_deref(),
        Some("a"),
        "retry must carry the saved choice"
    );
    assert_eq!(&*ui.draft, "notes for the next turn");
}

#[test]
fn cancelling_an_exact_retry_requires_a_fresh_key_before_changing_the_choice() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.approval = Some(Approval {
        id: "a".into(),
        ..Approval::default()
    });
    ui.retry_decision = Some(ev_protocol::Decision {
        approval: "a".into(),
        approved: true,
        ..Default::default()
    });
    ui.draft.set("/fork");
    let retry = ui.paint_prompt();
    ui.key_read(KeyCode::Esc.into(), retry).unwrap();
    ui.key_read(KeyCode::Esc.into(), retry).unwrap();
    let fresh = ui.paint_prompt();
    ui.key_read(KeyCode::Esc.into(), retry).unwrap();
    assert!(ui.retry_decision.is_none() && ui.deciding.is_none());
    assert_eq!(&*ui.draft, "/fork");
    ui.key_read(KeyCode::Esc.into(), fresh).unwrap();
    assert_eq!(ui.deciding.as_deref(), Some("a"));
}

#[test]
fn a_gone_session_or_an_authority_refusal_keeps_the_new_draft_without_a_retry() {
    let app = test_app();
    for code in ["closed", "not_found", "not_controller"] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.approval = Some(Approval {
            id: "a".into(),
            ..Approval::default()
        });
        ui.deciding = Some("a".into());
        ui.draft.set("notes");
        let status = if code == "not_found" { 404 } else { 409 };
        ui.failed(
            &ev_client::Error::Refused {
                status,
                code: code.into(),
                text: code.into(),
                reason: None,
            }
            .into(),
            Failure::Decision(ev_protocol::Decision {
                approval: "a".into(),
                approved: true,
                ..Default::default()
            }),
        )
        .unwrap();
        assert!(ui.retry_decision.is_none() && ui.deciding.is_none());
        assert_eq!(&*ui.draft, "notes");
        assert_eq!(ui.controller.is_empty(), code == "not_controller");
    }
}

#[test]
fn coded_gateway_failure_keeps_the_approval_retry() {
    for code in ["not_controller", "closed", "not_found"] {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.approval = Some(Approval {
            id: "a".into(),
            ..Approval::default()
        });
        ui.deciding = Some("a".into());
        ui.draft.set("notes");
        let controller = ui.controller.clone();
        ui.failed(
            &Error::Client(ev_client::Error::Refused {
                status: 504,
                code: code.into(),
                text: "gateway".into(),
                reason: None,
            }),
            Failure::Decision(ev_protocol::Decision {
                approval: "a".into(),
                approved: true,
                ..Default::default()
            }),
        )
        .unwrap();
        assert!(ui.retry_decision.is_some());
        assert_eq!(ui.controller, controller);
        assert_eq!(&*ui.draft, "notes");
    }
}

#[test]
fn an_escape_denial_preserves_the_cursor_and_never_restores_decision_text() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.approval = Some(Approval {
        id: "first".into(),
        ..Approval::default()
    });
    let (reports, finished) = mpsc::sync_channel(8);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    ui.draft.set("unfinished notes");
    ui.key(KeyCode::Left.into()).unwrap();
    let before = ui.draft.display(80);
    let visible = ui.paint_prompt();
    ui.key_read(KeyCode::Esc.into(), visible).unwrap();
    assert_eq!(ui.deciding.as_deref(), Some("first"));
    assert_eq!(ui.draft.display(80), before);
    ui.receive(finished.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    assert!(ui.deciding.is_none() && ui.approval_retry().is_some_and(|choice| !choice.approved));
    assert_eq!(ui.draft.display(80), before);
}

#[test]
fn replay_reconciles_an_outstanding_decision_only_after_reaching_live() {
    let app = test_app();
    let approval = |id: &str| {
        Some(Approval {
            id: id.into(),
            ..Approval::default()
        })
    };
    for outcome in ["same", "settled", "failed", "replaced"] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.approval = approval("new");
        ui.deciding = Some("new".into());
        ui.forget_history();
        ui.approval = approval("historical");
        ui.turn_ended(None).unwrap();
        assert_eq!(ui.deciding.as_deref(), Some("new"));
        if outcome == "failed" {
            ui.failed(
                &Error::Message("request failed during replay".into()),
                Failure::Decision(ev_protocol::Decision {
                    approval: "new".into(),
                    approved: true,
                    ..Default::default()
                }),
            )
            .unwrap();
            assert!(ui.draft.is_empty());
        }
        ui.approval = match outcome {
            "settled" => None,
            "replaced" => approval("next"),
            _ => approval("new"),
        };
        ui.go_live(None).unwrap();
        assert_eq!(ui.deciding.as_deref(), (outcome == "same").then_some("new"));
        assert!(ui.draft.is_empty());
        assert_eq!(ui.approval_retry().is_some(), outcome == "failed");
    }
}

#[test]
fn idle_escape_with_a_running_child_never_sends_an_unconditional_interrupt() {
    use crossterm::event::KeyCode;
    use serde_json::json;
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    let stamp = "2026-11-13T00:00:00Z";
    for event in [
        json!({"seq":1, "time":stamp, "type":"session", "session":{"id":"abc","cwd":"/tmp"}}),
        json!({"seq":2, "time":stamp, "type":"delegation", "delegation":{
            "action":"start", "call":"spawn", "child":ev_protocol::child_id("abc", "spawn"),
            "task":"run checks", "permissions":"ask", "status":"starting"}}),
    ] {
        ui.state
            .apply(&serde_json::from_value(event).unwrap())
            .unwrap();
    }
    assert!(ui.turn.is_empty() && ui.state.can_stop());
    let (reports, finished) = mpsc::sync_channel(8);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    let idle = ui.paint_prompt();
    ui.key_read(KeyCode::Esc.into(), idle).unwrap();
    ui.action(Lane::Urgent, |_, _| Ok(None));
    assert!(
        matches!(
            finished
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .update,
            Update::Finished(Completion {
                result: Ok(None),
                ..
            })
        ),
        "idle Escape sent an interrupt without a foreground turn"
    );
}

#[test]
fn planning_receipt_orders_normal_send_and_explicit_steer() {
    let app = test_app();
    for (ack_first, next_open, explicit, staged) in [
        (true, false, false, false),
        (false, false, false, false),
        (false, true, false, false),
        (true, false, true, false),
        (true, false, false, true),
        (false, true, false, true),
    ] {
        let mut ui = test_ui(&app);
        let (reports, finished) = mpsc::sync_channel(8);
        ui.requests = Requests::new(reports, ui.current_generation.clone());
        let mut event = |seq, kind: &str, payload| {
            let mut frame =
                serde_json::json!({"seq":seq,"time":"2026-10-23T00:00:00Z","type":kind});
            frame[kind.replace('.', "_")] = payload;
            ui.event(serde_json::from_value(frame).unwrap()).unwrap();
        };
        event(1, "session", serde_json::json!({"id":"abc","cwd":"/tmp"}));
        event(2, "turn.start", serde_json::json!({"id":"turn-a"}));
        ui.live = true;
        ui.lineage = Some("journal".into());
        let receipt = Update::PlanningAccepted(
            ev_protocol::command::Accepted {
                seq: 3,
                lineage: Some("journal".into()),
                ..Default::default()
            },
            true,
        );
        if staged {
            ui.planning_waiting = true;
            ui.recover_draft("draft");
            ui.send_line("draft".into(), "steer").unwrap();
            assert!(finished.try_recv().is_err());
            assert_eq!(&*ui.draft, "draft");
        }
        if ack_first {
            ui.update(receipt).unwrap();
        } else {
            ui.event(serde_json::from_str(r#"{"seq":3,"time":"2026-10-23T00:00:00Z","type":"planning","planning":{"enabled":true}}"#).unwrap()).unwrap();
            if next_open {
                ui.event(serde_json::from_str(r#"{"seq":4,"time":"2026-10-23T00:00:00Z","type":"turn.end","turn_end":{"id":"turn-a","status":"done"}}"#).unwrap()).unwrap();
                ui.event(serde_json::from_str(r#"{"seq":5,"time":"2026-10-23T00:00:00Z","type":"turn.start","turn_start":{"id":"turn-b"}}"#).unwrap()).unwrap();
            }
            ui.update(receipt).unwrap();
        }
        if !staged {
            ui.send_line(
                if explicit { "/steer draft" } else { "draft" }.into(),
                "steer",
            )
            .unwrap();
        }
        let Update::Finished(Completion { failure, .. }) = finished
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .update
        else {
            panic!("expected input submission");
        };
        let input = match failure {
            Failure::Input(input) if explicit || (next_open && !staged) => input,
            Failure::PlanInput(input, lineage, true) if !explicit => {
                assert_eq!(lineage, "journal");
                input
            }
            _ => panic!("wrong input guard"),
        };
        assert_eq!(
            input.mode,
            if explicit || (next_open && !staged) {
                "steer"
            } else {
                "queue"
            }
        );
        assert_eq!(
            input.turn.as_deref(),
            if explicit {
                Some("turn-a")
            } else if next_open && !staged {
                Some("turn-b")
            } else {
                None
            }
        );
        assert_eq!(input.text, "draft");
    }
}

#[test]
fn ordinary_plan_send_uses_guarded_wire_command() {
    for receipt_first in [false, true] {
        let (_dir, listener, client) = socket_client();
        let app = test_app();
        let (sender, _updates) = mpsc::sync_channel(8);
        let mut ui = Ui::new(
            &app,
            client,
            test_session(),
            Args::default(),
            String::new(),
            sender,
        );
        ui.live = true;
        ui.lineage = Some("journal".into());
        ui.turn = "turn-a".into();
        if receipt_first {
            ui.planning_receipt = Some((
                ev_protocol::command::Accepted {
                    seq: 3,
                    lineage: Some("journal".into()),
                    ..Default::default()
                },
                true,
            ));
        } else {
            ui.state.planning_pending = Some(true);
        }
        ui.send_line("draft".into(), "steer").unwrap();
        accept_plan_input(&listener, true, 4);
    }
}

#[test]
fn stale_enter_cannot_send_to_a_changed_turn() {
    use crossterm::event::KeyCode;

    let app = test_app();
    for draft in ["draft", "/steer draft"] {
        for replacement in ["", "turn-b"] {
            let mut ui = test_ui(&app);
            ui.live = true;
            ui.turn = "turn-a".into();
            ui.draft.set(draft);
            let painted = ui.paint_prompt();
            ui.turn = replacement.into();
            ui.key_read(KeyCode::Enter.into(), painted).unwrap();
            assert_eq!(&*ui.draft, draft);
            assert_eq!(ui.unconfirmed, []);
        }
    }
}

#[test]
fn staged_plan_send_keeps_its_guard_after_a_lost_reply() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.lineage = Some("journal".into());
    let (reports, finished) = mpsc::sync_channel(8);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    let next = || match finished
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .update
    {
        Update::Finished(Completion { failure, .. }) => failure,
        _ => panic!("expected input submission"),
    };
    ui.planning_waiting = true;
    ui.recover_draft("draft");
    ui.send_line("draft".into(), "steer").unwrap();
    assert!(finished.try_recv().is_err());
    ui.update(Update::PlanningAccepted(
        ev_protocol::command::Accepted {
            seq: 0,
            lineage: Some("journal".into()),
            ..Default::default()
        },
        false,
    ))
    .unwrap();
    let first = next();
    let Failure::PlanInput(ref input, ref lineage, false) = first else {
        panic!("expected the Go selection, independent of the feed");
    };
    assert_eq!(lineage, "journal");
    let id = input.id.clone();
    ui.failed(&Error::Message("response lost".into()), first)
        .unwrap();
    assert_eq!(&*ui.draft, "draft");
    ui.turn = "turn-a".into();
    ui.send_line("/steer draft".into(), "steer").unwrap();
    assert!(
        finished.try_recv().is_err(),
        "explicit steer must not replace an uncertain staged queue"
    );
    assert_eq!(&*ui.draft, "draft");
    ui.send_line("draft".into(), "queue").unwrap();
    let retry = next();
    assert!(
        matches!(&retry, Failure::PlanInput(input, lineage, false) if input.id == id && lineage == "journal")
    );
    ui.failed(
        &Error::Client(ev_client::Error::Refused {
            status: 409,
            code: "conflict".into(),
            text: "Plan selection changed".into(),
            reason: None,
        }),
        retry,
    )
    .unwrap();
    assert_eq!(&*ui.draft, "draft");
    ui.send_line("draft".into(), "queue").unwrap();
    assert!(
        matches!(next(), Failure::PlanInput(input, lineage, false) if input.id == id && lineage == "journal")
    );
}

#[test]
fn escape_sends_a_guarded_interrupt_only_with_confirmed_capability() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let (_dir, listener, client) = socket_client();
    let mut ui = test_ui(&app);
    ui.client = client;
    ui.live = true;
    ui.turn = "turn-a".into();
    let (reports, finished) = mpsc::sync_channel(8);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    ui.input_capability_ready = false;
    let prompt = ui.paint_prompt();
    ui.key_read(KeyCode::Esc.into(), prompt).unwrap();
    ui.action(Lane::Urgent, |_, _| Ok(None));
    assert!(matches!(
        finished
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .update,
        Update::Finished(Completion {
            result: Ok(None),
            ..
        })
    ));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );

    ui.input_capability_ready = true;
    let prompt = ui.paint_prompt();
    ui.key_read(KeyCode::Esc.into(), prompt).unwrap();
    let (mut request, body) = request_json(&listener, "POST /v1/sessions/abc/commands");
    assert_eq!(body["type"], "turn.interrupt");
    assert_eq!(body["expect"]["turn"], "turn-a");
    assert_eq!(body["expected_incarnation"], "fixture");
    assert_ne!(body["take_control"], true);
    respond(&mut request, "200 OK", "{}");
    assert!(matches!(
        finished
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .update,
        Update::Finished(Completion {
            result: Ok(None),
            ..
        })
    ));
}

#[test]
fn escape_keeps_the_turn_it_saw_without_holding_message_input() {
    use crossterm::event::KeyCode;
    let app = test_app();
    for previous in ["turn-a", ""] {
        let mut ui = test_ui(&app);
        ui.live = true;
        let (reports, finished) = mpsc::sync_channel(8);
        ui.requests = Requests::new(reports, ui.current_generation.clone());
        ui.turn = previous.into();
        let old = ui.paint_prompt();
        ui.turn = "turn-b".into();
        ui.key_read(KeyCode::Esc.into(), old).unwrap();
        let current = ui.paint_prompt();
        ui.key_read(KeyCode::Esc.into(), old).unwrap();
        ui.action(Lane::Urgent, |_, _| Ok(None));
        let next = || {
            finished
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .update
        };
        assert!(
            matches!(
                next(),
                Update::Finished(Completion {
                    result: Ok(None),
                    ..
                })
            ),
            "stale Esc interrupted turn-b"
        );
        ui.key_read(KeyCode::Esc.into(), current).unwrap();
        assert!(matches!(
            next(),
            Update::Finished(Completion { result: Err(_), .. })
        ));

        // Enter and Tab still target the same message composer across turns.
        ui.paste("next task");
        ui.key_read(KeyCode::Tab.into(), old).unwrap();
        assert_eq!(ui.unconfirmed[0].1, "next task");
        assert!(matches!(
            next(),
            Update::Finished(Completion {
                failure: Failure::Input(_),
                ..
            })
        ));

        // restoring a draft on the same turn only changes what Enter and Tab do.
        ui.recover_draft("try again");
        assert_ne!(ui.paint_prompt(), current);
        ui.key_read(KeyCode::Esc.into(), current).unwrap();
        assert!(matches!(
            next(),
            Update::Finished(Completion {
                result: Err(_),
                failure: Failure::Report
            })
        ));
    }
}

#[test]
fn history_search_keys_in_the_same_batch_as_an_approval_stay_local() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    let event = |fields| serde_json::from_value::<Event>(fields).unwrap();
    ui.event(event(serde_json::json!({"seq":1,"time":"2026-11-13T00:00:00Z","type":"session","session":{"id":"abc"}}))).unwrap();
    ui.event(event(serde_json::json!({"seq":2,"time":"2026-11-13T00:00:00Z","type":"turn.start","turn_start":{"id":"t"}}))).unwrap();
    ui.remember("a prior command");
    ui.draft.set("y");
    let key = |code, modifiers| TerminalEvent::Key(KeyEvent::new(code, modifiers));
    ui.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))
        .unwrap();
    ui.paste("command");
    let token = ui.paint_prompt();
    let (sender, queue) = mpsc::sync_channel(4);
    for input in [
        key(KeyCode::Enter, KeyModifiers::NONE),
        key(KeyCode::Enter, KeyModifiers::NONE),
        key(KeyCode::Enter, KeyModifiers::SHIFT),
        TerminalEvent::Paste("yes".to_owned()),
    ] {
        sender
            .send(Envelope {
                generation: ANY_GENERATION,
                update: Update::Terminal(input, token),
            })
            .unwrap();
    }
    let approval = event(
        serde_json::json!({"seq":3,"time":"2026-11-13T00:00:00Z","type":"approval","approval":{"id":"approval","tool":"shell"}}),
    );
    let generation = ui.generation;
    ui.batch(
        Envelope {
            generation,
            update: Update::Follow(Signal::Event(Box::new(approval))),
        },
        &queue,
    )
    .unwrap();
    assert_eq!(
        ui.status(80),
        "approval pending · Esc returns to the prompt"
    );
    assert_eq!(&*ui.draft, "y");
    assert_eq!(&*ui.search.as_ref().unwrap().query, "command");
    ui.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE))
        .unwrap();
    assert!(ui.search.is_none());
    assert!(ui.approval.is_some());
    assert_eq!(&*ui.draft, "y");
    ui.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))
        .unwrap();
    assert!(ui.search.is_none());
    ui.controller = "other".into();
    ui.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))
        .unwrap();
    ui.paste("command");
    assert!(ui.status(80).contains("observing · match: a prior command"));
}

#[test]
fn search_edits_share_the_cut_but_a_blocked_search_keeps_it_private() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let ctrl = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL);
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.remember("yes please");
    ui.paste("yes");
    ui.key(ctrl('u')).unwrap();
    ui.key(ctrl('r')).unwrap();
    ui.key(ctrl('y')).unwrap();
    assert!(ui.status(80).contains("yes please"));
    ui.paste(" please");
    assert_eq!(&*ui.search.as_ref().unwrap().query, "yes please");
    ui.approval = Some(Approval::default());
    ui.key(ctrl('u')).unwrap();
    assert_eq!(&*ui.search.as_ref().unwrap().query, "yes please");
    ui.key(ctrl('y')).unwrap();
    assert_eq!(&*ui.search.as_ref().unwrap().query, "yes please");
    ui.key(KeyCode::Esc.into()).unwrap();
    ui.key(ctrl('y')).unwrap();
    assert_eq!(&*ui.draft, "yes");
    assert!(ui.deciding.is_none());
}

#[test]
fn the_last_cut_can_be_inserted_in_a_recalled_draft_at_its_caret() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let ctrl = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL);
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.remember("left right");
    ui.paste("cut 橋e\u{301}");
    ui.key(ctrl('w')).unwrap();
    assert_eq!(&*ui.draft, "cut ");
    ui.key(KeyCode::Up.into()).unwrap();
    ui.key(KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL))
        .unwrap();
    ui.key(ctrl('y')).unwrap();
    ui.key(KeyCode::Char('!').into()).unwrap();
    assert_eq!(&*ui.draft, "left 橋e\u{301}!right");
    ui.key(KeyCode::Down.into()).unwrap();
    ui.key(ctrl('y')).unwrap();
    assert_eq!(&*ui.draft, "cut 橋e\u{301}");
    assert_eq!(ui.history_lines(), ["left right"]);
    assert_eq!(ui.unconfirmed, Vec::<(String, String)>::new());
}

#[test]
fn moving_through_history_loses_neither_an_edit_nor_the_draft_before_it() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    const UP: &str = "<up>";
    const DOWN: &str = "<down>";
    const LEFT: &str = "<left>";
    const CLEAR: &str = "<ctrl-u>";
    const CANCEL: &str = "<ctrl-c>";
    const SEND: &str = "<enter>";
    let app = test_app();
    // each step's input, then what the draft must hold after it.
    for steps in [
        &[
            (UP, "three"),
            (CLEAR, ""),
            ("new", "new"),
            (UP, "two"),
            (DOWN, "new"),
            (DOWN, ""),
        ][..],
        // a round trip restores the insertion point in each draft.
        &[
            ("a界c", "a界c"),
            (LEFT, "a界c"),
            (UP, "three"),
            (LEFT, "three"),
            (DOWN, "a界c"),
            ("b", "a界bc"),
            (UP, "three"),
            ("!", "thre!e"),
        ],
        // a stray key on a recall leaves the draft before it reachable.
        &[
            ("orig", "orig"),
            (UP, "three"),
            ("N", "threeN"),
            (DOWN, "orig"),
            (UP, "threeN"),
        ],
        &[
            ("orig", "orig"),
            (UP, "three"),
            (CLEAR, ""),
            (UP, "two"),
            (DOWN, ""),
            (DOWN, "orig"),
        ],
        // an edit moves one step from where it is, not back to the newest.
        &[
            (UP, "three"),
            (UP, "two"),
            ("X", "twoX"),
            (UP, "one"),
            (DOWN, "twoX"),
            (DOWN, "three"),
            (DOWN, ""),
        ],
        // the ends do not move, so they lose nothing.
        &[
            ("orig", "orig"),
            (DOWN, "orig"),
            (UP, "three"),
            (UP, "two"),
            (UP, "one"),
            ("X", "oneX"),
            (UP, "oneX"),
            (DOWN, "two"),
            (UP, "oneX"),
        ],
        // edits end with Ctrl-C or a send, which also moves every index.
        &[(UP, "three"), ("X", "threeX"), (CANCEL, ""), (UP, "three")],
        &[
            (UP, "three"),
            ("X", "threeX"),
            (SEND, ""),
            (UP, "threeX"),
            (UP, "three"),
            (DOWN, "threeX"),
            (DOWN, ""),
        ],
    ] {
        let mut ui = test_ui(&app);
        ui.live = true;
        for line in ["one", "two", "three"] {
            ui.remember(line);
        }
        for (input, expected) in steps {
            let ctrl = |letter| KeyEvent::new(KeyCode::Char(letter), KeyModifiers::CONTROL);
            match *input {
                UP => ui.key(KeyCode::Up.into()).unwrap(),
                DOWN => ui.key(KeyCode::Down.into()).unwrap(),
                LEFT => ui.key(KeyCode::Left.into()).unwrap(),
                CLEAR => ui.key(ctrl('u')).unwrap(),
                CANCEL => ui.key(ctrl('c')).unwrap(),
                SEND => ui.key(KeyCode::Enter.into()).unwrap(),
                text => ui.draft.insert(text),
            }
            assert_eq!(&*ui.draft, *expected, "{input} in {steps:?}");
        }
    }
}

#[test]
fn observer_exit_commands_detach_locally() {
    let app = test_app();
    for text in ["/quit", "/exit", "/quit \t", "/exit \t"] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.controller = "other".into();
        ui.draft.set(text);
        ui.send_line(text.into(), "queue").unwrap();
        assert!(ui.done, "{text} must detach locally");
        assert_eq!(&*ui.draft, "");
        assert_eq!(ui.history_lines(), vec![text]);
        assert_eq!(ui.controller, "other");
        assert!(!ui.transition);
    }
}

#[test]
fn local_commands_preserve_replay_transition_and_attention_precedence() {
    let app = test_app();
    for text in [
        "/model",
        "/provider",
        "/effort",
        "/status",
        "/help",
        "/help close",
        "/quit",
        "/exit",
    ] {
        for observing in [false, true] {
            for guard in ["replay", "transition", "approval"] {
                // only the controller answers a prompt.
                if observing && guard == "approval" {
                    continue;
                }
                let mut ui = test_ui(&app);
                ui.live = guard != "replay";
                ui.transition = guard == "transition";
                if observing {
                    ui.controller = "other".into();
                }
                if guard == "approval" {
                    ui.approval = Some(Approval::default());
                }
                ui.draft.set(text);
                ui.send_line(text.into(), "queue").unwrap();
                if guard == "replay" && matches!(text, "/help" | "/help close" | "/quit" | "/exit")
                {
                    assert_eq!(&*ui.draft, "");
                    assert_eq!(ui.history_lines(), vec![text]);
                    assert_eq!(ui.done, matches!(text, "/quit" | "/exit"));
                    continue;
                }
                assert_eq!(&*ui.draft, text, "{guard}, observing={observing}");
                assert!(ui.history.is_empty(), "{guard}, observing={observing}");
                assert_eq!(ui.replies, Vec::<Reply>::new());
                assert!(!ui.done, "{text}: {guard}, observing={observing}");
            }
        }
    }
}

#[test]
fn a_question_takes_paths_and_spaced_lines_runs_what_reads_and_keeps_other_commands() {
    let app = test_app();
    // the line, whether it is the reply, and what the draft keeps.
    for (text, reply, kept) in [
        ("/model", false, ""),
        ("/status", false, ""),
        ("/status extra", false, "/status extra"),
        (" /status", true, ""),
        ("/help", false, ""),
        ("/help /exit", false, ""),
        (" /help close", true, ""),
        ("/quit", false, ""),
        ("/exit", false, ""),
        ("/resume", false, ""),
        ("/files source", false, ""),
        (" /files source", true, ""),
        ("/edits --all", false, ""),
        ("/edits extra", false, "/edits extra"),
        (" /edits", true, ""),
        ("/voice status", false, ""),
        ("/model next", false, "/model next"),
        ("/quit now", false, "/quit now"),
        ("/close", false, "/close"),
        ("/tmp/notes", true, ""),
        ("/unknown", true, ""),
        (" /quit", true, ""),
    ] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.voice_following = true;
        ui.question = Some(Question {
            id: "question".into(),
            questions: vec![ev_protocol::Query::default(), ev_protocol::Query::default()],
            ..Question::default()
        });
        ui.draft.set(text);
        ui.send_line(text.into(), "queue").unwrap();
        assert_eq!(&*ui.draft, kept, "{text}");
        assert_eq!(
            ui.replies.iter().map(|r| &*r.text).collect::<Vec<_>>(),
            if reply { vec![text] } else { vec![] },
            "{text}"
        );
        assert_eq!(ui.done, matches!(text, "/quit" | "/exit"), "{text}");
    }
}

#[test]
fn observing_keeps_prompts_and_mutating_commands_on_the_control_path() {
    let app = test_app();
    for text in [
        "ordinary prompt",
        "/model new-model",
        "/provider fixture",
        "/effort high",
        "/close",
        "/quit extra",
        "/exit extra",
        "/voice mute",
    ] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.controller = "other".into();
        ui.draft.set(text);
        ui.send_line(text.into(), "queue").unwrap();
        assert_eq!(&*ui.draft, text);
        assert!(ui.history.is_empty());
        assert_eq!(ui.controller, "other");
        assert!(!ui.done);
    }
}

#[test]
fn an_observer_can_read_the_recorded_input_queue() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.controller = "other".into();
    for command in ["/queue", "/queue --all"] {
        ui.draft.set(command);
        ui.send_line(command.into(), "queue").unwrap();
        assert_eq!(&*ui.draft, "");
        assert_eq!(
            ui.history.last().map(|entry| entry.text.as_str()),
            Some(command)
        );
        assert_eq!(ui.controller, "other");
    }
}

#[test]
fn workspace_reads_refused_by_the_normal_lane_keep_the_draft_and_caret() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    let (started, running) = mpsc::channel();
    let (release, blocked) = mpsc::channel();
    ui.action(Lane::Normal, move |_, _| {
        started.send(()).unwrap();
        let _ = blocked.recv();
        Ok(None)
    });
    running.recv_timeout(Duration::from_secs(5)).unwrap();
    while ui
        .schedule(Lane::Normal, Failure::Report, |_, _| Ok(None))
        .is_ok()
    {}

    for command in ["/files  Straße  地图 ", "/edits --all ", "/edits --bad "] {
        ui.draft.set(command);
        for code in [KeyCode::Left, KeyCode::Enter] {
            ui.key(KeyEvent::new(code, KeyModifiers::NONE)).unwrap();
        }
        assert_eq!(&*ui.draft, command);
        assert!(ui.history.is_empty());
        ui.draft.insert("!");
        assert_eq!(&*ui.draft, format!("{}! ", command.trim_end()));
    }
    ui.draft.set("draft text");
    ui.key(KeyCode::Left.into()).unwrap();
    ui.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL))
        .unwrap();
    ui.paste("file");
    ui.key(KeyCode::Enter.into()).unwrap();
    assert_eq!(
        &*ui.file_picker.as_ref().unwrap().line,
        "request queue is full"
    );
    ui.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL))
        .unwrap();
    assert_eq!(&*ui.file_picker.as_ref().unwrap().line, "file");
    ui.key(KeyCode::Esc.into()).unwrap();
    ui.paste("!");
    assert_eq!(&*ui.draft, "draft tex!t");
    release.send(()).unwrap();
}

#[test]
fn an_observer_searches_the_attached_workspace_and_keeps_a_new_draft() {
    held_file_search(false);
}

#[test]
fn a_held_file_search_cannot_print_in_the_next_session() {
    held_file_search(true);
}

fn held_file_search(switch: bool) {
    let body = r#"{"files":["server/blue roads.rs","unrelated.rs"],"truncated":false}"#;
    if let Some(text) = held_workspace_read("/files BLUE ROADS", "files/all", body, switch) {
        assert!(
            text.lines().any(|line| line == "server/blue roads.rs"),
            "{text}"
        );
        assert!(!text.contains("unrelated.rs"), "{text}");
    }
}

#[test]
fn an_observer_lists_edits_without_taking_control() {
    let body = r#"{"files":[{"path":"/only/on/server/changed.rs","edits":2,"net":{"hunks":[{"lines":["+patch content"]}]},"added":3,"removed":1}]}"#;
    let text = held_workspace_read("/edits", "changes?view=summary", body, false).unwrap();
    assert_eq!(text, "Recorded file edits\nchanged.rs  2 edits  +3 -1");
}

#[test]
fn an_observer_reads_one_exact_recorded_patch_and_ignores_a_late_answer() {
    let body = r#"{"files":[{"path":"/only/on/server/  --all & +.rs ","edits":1,"added":1,"net":{"hunks":[{"lines":["+chosen content"]}]}}]}"#;
    for switch in [false, true] {
        let text = held_workspace_read(
            "/edits --file ./  --all & +.rs ",
            "changes/file?path=.%2F%20%20--all%20%26%20%2B.rs%20",
            body,
            switch,
        );
        if switch {
            assert!(text.is_none());
        } else {
            assert!(text.unwrap().contains("\n+chosen content"));
        }
    }
}

#[test]
fn a_held_edits_listing_cannot_print_in_the_next_session() {
    assert!(
        held_workspace_read(
            "/edits --all",
            "changes?view=summary",
            r#"{"files":[]}"#,
            true
        )
        .is_none()
    );
}

fn held_workspace_read(command: &str, route: &str, body: &str, switch: bool) -> Option<String> {
    workspace_read_response(command, route, body, switch, 200)
}

#[test]
fn only_an_unknown_single_file_route_reports_an_older_owner() {
    for (reason, older) in [("unknown API route", true), ("no such session", false)] {
        let body = serde_json::json!({"code":"not_found", "error":reason}).to_string();
        let line = workspace_read_response(
            "/edits --file file.rs",
            "changes/file?path=file.rs",
            &body,
            false,
            404,
        )
        .unwrap();
        assert_eq!(
            line.contains("does not support single-file"),
            older,
            "{line}"
        );
        if !older {
            assert!(line.contains(reason), "{line}");
        }
    }
}

fn workspace_read_response(
    command: &str,
    route: &str,
    body: &str,
    switch: bool,
    status: u16,
) -> Option<String> {
    use std::os::unix::net::UnixListener;

    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("attached.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let (sender, results) = mpsc::sync_channel(8);
    let mut ui = Ui::new(
        &app,
        Client::new(ev_client::Endpoint::Socket(socket), &app.client_id),
        serde_json::from_value(serde_json::json!({
            "id": "remote-session", "cwd": "/only/on/server",
            "status": "idle", "updated": "2026-10-23T00:00:00Z"
        }))
        .unwrap(),
        Args::default(),
        String::new(),
        sender,
    );
    ui.live = true;
    ui.controller = "other".into();
    ui.draft.set(command);
    ui.send_line(command.into(), "queue").unwrap();
    let mut request = crate::test_http::accept(
        &listener,
        &format!("GET /v1/sessions/remote-session/{route}"),
    );
    assert!(ui.draft.is_empty());
    assert_eq!(
        ui.history.last().map(|entry| entry.text.as_str()),
        Some(command)
    );
    let generation = ui.generation;
    if switch {
        let mut next = ui.session.clone();
        next.id = "next-session".into();
        let client = Client::new(
            ev_client::Endpoint::Socket(dir.path().join("next.sock")),
            &app.client_id,
        );
        ui.update(Update::Located(Box::new((client, next, "next".into()))))
            .unwrap();
    }
    ui.draft.set("a newer draft");
    write!(
        request.get_mut(),
        "HTTP/1.1 {status} reply\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();

    if status != 200 {
        let first = results.recv_timeout(Duration::from_secs(5)).unwrap();
        let text = match first.update {
            Update::Print(hint) => {
                let completion = results.recv_timeout(Duration::from_secs(5)).unwrap();
                let Update::Finished(job) = completion.update else {
                    panic!("expected completion")
                };
                assert!(job.result.unwrap().is_none());
                hint
            }
            Update::Finished(job) => job.result.unwrap_err().to_string(),
            _ => panic!("expected a hint or an ordinary error"),
        };
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(&*ui.draft, "a newer draft");
        assert_eq!(ui.controller, "other");
        return Some(text);
    }

    if switch {
        loop {
            let reply = results.recv_timeout(Duration::from_secs(5)).unwrap();
            if matches!(reply.update, Update::Print(_) | Update::Patch(_)) {
                assert_eq!(reply.generation, generation);
                assert_eq!(ui.receive(reply).unwrap(), Paint::Unchanged);
                assert_eq!(&*ui.draft, "a newer draft");
                return None;
            }
        }
    }
    let reply = drained(&ui, &listener, &results);
    let text = match &reply.update {
        Update::Patch(text) if route.starts_with("changes/file?") => text.clone(),
        Update::Print(text) if !route.starts_with("changes/file?") => text.clone(),
        _ => panic!("expected listing or patch"),
    };
    ui.receive(reply).unwrap();
    assert_eq!(&*ui.draft, "a newer draft");
    assert_eq!(ui.controller, "other");
    Some(text)
}

#[test]
fn an_observer_lists_all_sessions_without_switching() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.controller = "other".into();
    ui.args.set_remote("vm:".into());
    for command in [
        "/resume --all",
        "/resume --search blue roads",
        "/resume --search=blue",
        "/resume --search=blue roads",
        "/resume --all --search=blue roads",
        "/resume --all --search roads",
    ] {
        ui.draft.set(command);
        ui.send_line(command.into(), "queue").unwrap();
        assert!(
            !ui.transition,
            "listing sessions must keep the current session"
        );
        assert_eq!(ui.controller, "other");
        assert_eq!(
            ui.history.last().map(|entry| entry.text.as_str()),
            Some(command)
        );
    }
}

#[test]
fn a_malformed_full_listing_keeps_an_observers_draft_and_sends_no_claim() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.controller = "other".into();
    let (reports, finished) = mpsc::sync_channel(8);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    for text in [
        "/resume --all extra",
        "/resume --search",
        "/resume --search=",
        "/resume --unknown",
        "/resume extra words",
        "/resume --all --search   ",
    ] {
        ui.draft.set(text);
        ui.send_line(text.into(), "queue").unwrap();
        assert_eq!(&*ui.draft, text);
        assert!(!ui.transition);
    }
    ui.action(Lane::Urgent, |_, _| Ok(None));
    assert!(matches!(
        finished
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .update,
        Update::Finished(Completion {
            result: Ok(None),
            ..
        })
    ));
}

#[test]
fn an_observer_leaves_for_another_session_without_seizing_this_one() {
    let app = test_app();
    for text in ["/new", "/resume abc"] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.controller = "other".into();
        // fails at once: a local resume would start a server.
        ui.args.set_remote("vm:".into());
        ui.draft.set(text);
        ui.send_line(text.into(), "queue").unwrap();
        assert_eq!(&*ui.draft, "", "{text}");
        assert!(ui.transition, "{text}");
        assert_eq!(ui.controller, "other", "{text}");
    }
}

#[test]
fn a_restarted_server_with_no_controller_takes_the_first_prompt() {
    let app = test_app();
    let mut ui = test_ui(&app);
    let live = |controller: &str| ev_protocol::Live {
        controller: controller.into(),
        ..ev_protocol::Live::default()
    };
    ui.go_live(Some(&live(""))).unwrap();
    ui.draft.set("first");
    ui.send_line("first".into(), "queue").unwrap();
    assert_eq!(&*ui.draft, "", "sent, not held for a claim");
    ui.go_live(Some(&live("other"))).unwrap();
    assert_eq!(ui.controller, "other");
    // the restart lost who held control, which does not hand it to an observer.
    ui.go_live(Some(&live(""))).unwrap();
    assert_eq!(ui.controller, "other");
}

#[test]
fn exit_commands_with_extra_arguments_keep_controller_validation() {
    let app = test_app();
    for text in ["/quit extra", "/exit extra"] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.draft.set(text);
        ui.send_line(text.into(), "queue").unwrap();
        assert!(!ui.done);
        assert_eq!(&*ui.draft, text);
        assert!(ui.history.is_empty());
    }
}

#[test]
fn a_line_that_runs_no_command_stays_in_the_draft() {
    let app = test_app();
    // no recorded message yet, so /fork refuses too.
    for text in [
        "/tmp/foo.rs has a bug",
        "/nosuch",
        "/files   ",
        "/plan typo",
        "/fork a thing",
        "/model is wrong here",
    ] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.draft.set(text);
        ui.send_line(text.into(), "queue").unwrap();
        assert_eq!(&*ui.draft, text);
        assert!(ui.history.is_empty());
    }
}

#[test]
fn bare_goal_is_a_local_read_for_an_observer() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.passive = true;
    assert!(ui.goal_status().starts_with("No goal set."));
    ui.state.goal = Some(ev_protocol::Goal {
        status: ev_protocol::GOAL_BUDGET_LIMITED.into(),
        objective: "First line\nSecond line".into(),
        tokens_used: 2501,
        token_budget: Some(2500),
        reason: "Token budget reached".into(),
        milestones: 1,
        milestone: "First phase done".into(),
        ..Default::default()
    });
    assert_eq!(
        ui.goal_status(),
        "Goal  budget reached\nObjective\n  First line\n  Second line\nTokens  2,501 / 2,500\nReason\n  Token budget reached\nLatest milestone (1)\n  First phase done"
    );
    ui.draft.set("/goal");
    ui.send_line("/goal".into(), "queue").unwrap();
    assert!(ui.draft.is_empty());
    assert_eq!(ui.history_lines(), ["/goal"]);
    ui.state.goal.as_mut().unwrap().status = ev_protocol::GOAL_CLEARED.into();
    assert!(ui.goal_status().starts_with("No goal set."));
}

#[test]
fn goal_start_and_budget_history_keep_the_seen_target() {
    use ev_protocol::command::ExpectGoal;
    let app = test_app();
    // Keep the worker's receiver alive while this test schedules commands.
    let (sender, _updates) = mpsc::sync_channel(64);
    let mut ui = test_ui_with_sender(&app, "", sender);
    let assert_target = |ui: &Ui<'_>, text: &str, expected: ExpectGoal| {
        let entry = ui.history.last().unwrap();
        assert_eq!(entry.text, text);
        assert_eq!(entry.goal_target.as_ref().unwrap().expect, expected);
    };
    ui.live = true;
    ui.draft.set("/goal first");
    ui.send_line("/goal first".into(), "queue").unwrap();
    assert_target(&ui, "/goal first", ExpectGoal::Absent {});
    // Both submissions retain absence until a journal event arrives.
    ui.draft.set("/goal second");
    ui.send_line("/goal second".into(), "queue").unwrap();
    assert_target(&ui, "/goal second", ExpectGoal::Absent {});
    let goal = ev_protocol::Goal {
        id: "first".into(),
        objective: "done".into(),
        status: ev_protocol::GOAL_COMPLETED.into(),
        ..Default::default()
    };
    ui.state.goal = Some(goal.clone());
    ui.draft.set("/goal next");
    ui.send_line("/goal next".into(), "queue").unwrap();
    assert_target(&ui, "/goal next", ExpectGoal::from(&goal));
    ui.draft.set("/goal budget off");
    ui.send_line("/goal budget off".into(), "queue").unwrap();
    assert_target(&ui, "/goal budget off", ExpectGoal::from(&goal));
    // A recalled start stays bound to absence when another goal arrives.
    ui.draft.set("/goal first");
    ui.draft.goal_target = ui.history[0].goal_target.clone();
    let count = ui.history.len();
    ui.send_line("/goal first".into(), "queue").unwrap();
    assert_eq!(ui.history.len(), count);
    assert_eq!(&*ui.draft, "/goal first");
    // A goal seen finished cannot silently become the target of a new start
    // after the same goal resumes.
    let target = ui.history[2].goal_target.clone();
    ui.draft.set("/goal next");
    ui.draft.goal_target = target;
    ui.state.goal.as_mut().unwrap().status = ev_protocol::GOAL_WORKING.into();
    ui.send_line("/goal next".into(), "queue").unwrap();
    assert_eq!(ui.history.len(), count);
    assert_eq!(&*ui.draft, "/goal next");
}

#[test]
fn absent_goal_actions_do_not_send_or_discard_a_pause_draft() {
    let app = test_app();
    for action in ["pause", "resume"] {
        let mut ui = test_ui(&app);
        ui.live = true;
        let text = format!("/goal {action}");
        ui.draft.set(&text);
        ui.send_line(text.clone(), "queue").unwrap();
        assert_eq!(&*ui.draft, text);
        assert!(ui.history.is_empty());
    }
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.draft.set("/goal clear");
    ui.send_line("/goal clear".into(), "queue").unwrap();
    assert!(ui.draft.is_empty());
    assert_eq!(ui.history_lines(), ["/goal clear"]);
}

#[test]
fn observer_absent_or_stale_goal_actions_do_not_claim_control() {
    let app = test_app();
    for (action, stale) in [
        ("pause", false),
        ("resume", false),
        ("clear", false),
        ("clear", true),
    ] {
        let (sender, updates) = mpsc::sync_channel(64);
        let mut ui = test_ui_with_sender(&app, "", sender);
        ui.live = true;
        ui.controller = "other".into();
        let text = format!("/goal {action}");
        ui.draft.set(&text);
        if stale {
            ui.state.goal = Some(ev_protocol::Goal {
                id: "new".into(),
                objective: "new".into(),
                status: ev_protocol::GOAL_WORKING.into(),
                ..Default::default()
            });
            ui.draft.goal_target = Some(Arc::new(history::GoalTarget {
                generation: ui.generation,
                expect: ev_protocol::command::ExpectGoal::Matching {
                    id: "old".into(),
                    objective: "old".into(),
                    finished: false,
                },
            }));
        }
        ui.send_line(text.clone(), "queue").unwrap();
        if action == "clear" && !stale {
            assert!(ui.draft.is_empty());
        } else {
            assert_eq!(&*ui.draft, text);
        }
        // A barrier on the urgent lane proves no earlier claim was queued.
        let (started, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        assert!(
            ui.schedule(Lane::Urgent, Failure::Report, move |_, _| {
                started.send(()).unwrap();
                wait.recv().unwrap();
                Ok(None)
            })
            .is_ok()
        );
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(updates.try_recv().is_err(), "unexpected claim for {text}");
        release.send(()).unwrap();
    }
}

#[test]
fn stale_goal_key_fence_does_not_block_a_leading_space_message() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let (sender, _updates) = mpsc::sync_channel(64);
    let mut ui = test_ui_with_sender(&app, "", sender);
    ui.live = true;
    ui.draft.set("  /goal hello");
    let before = ui.paint_prompt();
    ui.painted_prompt.goal_changed();
    ui.key_read(KeyCode::Enter.into(), before).unwrap();
    assert_eq!(ui.unconfirmed[0].1, "  /goal hello");
}

#[test]
fn goal_action_rejects_a_key_read_before_replacement_and_keeps_history_target() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let (sender, _updates) = mpsc::sync_channel(64);
    let mut ui = test_ui_with_sender(&app, "", sender);
    replay_header(&mut ui, "fixture");
    ui.live = true;
    let goal_event = |seq, id| {
        serde_json::from_value(serde_json::json!({
            "seq": seq, "time":"2026-10-23T00:00:00Z", "type":"goal",
            "goal":{"action":"set", "id":id, "objective":id}
        }))
        .unwrap()
    };
    ui.event(goal_event(2, "a")).unwrap();
    ui.draft.set("/goal pause");
    let before = ui.paint_prompt();
    ui.event(goal_event(3, "b")).unwrap();
    ui.key_read(KeyCode::Enter.into(), before).unwrap();
    assert_eq!(&*ui.draft, "/goal pause");
    assert!(ui.history.is_empty());
    let after = ui.paint_prompt();
    ui.key_read(KeyCode::Enter.into(), before).unwrap();
    assert!(ui.history.is_empty());
    ui.key_read(KeyCode::Enter.into(), after).unwrap();
    let entry = ui.history.last().unwrap().clone();
    assert_eq!(
        entry.goal_target.as_ref().unwrap().expect,
        ev_protocol::command::ExpectGoal::from(ui.current_goal().unwrap())
    );
    // A recovered or recalled action cannot silently follow another goal.
    ui.event(goal_event(4, "c")).unwrap();
    ui.recover_draft(&entry.text);
    ui.draft.goal_target = entry.goal_target;
    ui.send_line("/goal pause".into(), "queue").unwrap();
    assert_eq!(&*ui.draft, "/goal pause");
    assert_eq!(ui.history.len(), 1);
}

#[test]
fn observer_goal_confirmation_binds_the_write_and_rearms_after_refusal() {
    let app = test_app();
    for (text, kind, present) in [
        ("/goal new", "goal.set", false),
        ("/goal replace new", "goal.set", true),
        ("/goal edit new", "goal.edit", true),
        ("/goal budget 100", "goal.edit", true),
        ("/goal pause", "goal.pause", true),
        ("/goal resume", "goal.resume", true),
        ("/goal clear", "goal.clear", true),
    ] {
        let (_dir, listener, client) = socket_client();
        let (sender, received) = mpsc::sync_channel(16);
        let mut ui = Ui::new(
            &app,
            client,
            test_session(),
            Args::default(),
            String::new(),
            sender,
        );
        ui.live = true;
        ui.controller = "other".into();
        if present {
            ui.state.goal = Some(ev_protocol::Goal {
                id: "a".into(),
                objective: "old".into(),
                status: ev_protocol::GOAL_WORKING.into(),
                ..Default::default()
            });
        }
        ui.draft.set(text);
        ui.send_line(text.into(), "steer").unwrap();
        assert_eq!(&*ui.draft, text);
        assert!(ui.goal_confirmation.is_some());
        assert!(ui.history.is_empty());
        ui.send_line(text.into(), "steer").unwrap();
        let (mut request, body) = request_json(&listener, "POST /v1/sessions/abc/commands");
        assert_eq!(body["type"], kind);
        assert_eq!(body["expected_incarnation"], "fixture");
        assert_eq!(body["take_control"], true);
        assert_eq!(
            body["expect"],
            if present {
                serde_json::json!({"kind":"matching", "id":"a", "objective":"old"})
            } else {
                serde_json::json!({"kind":"absent"})
            }
        );
        respond(
            &mut request,
            "409 Conflict",
            r#"{"code":"conflict","error":"goal changed"}"#,
        );
        drop(request);
        ui.receive(received.recv_timeout(Duration::from_secs(5)).unwrap())
            .unwrap();
        assert_eq!(&*ui.draft, text);
        assert!(ui.goal_confirmation.is_none());
        ui.send_line(text.into(), "steer").unwrap();
        assert!(
            ui.goal_confirmation.is_some(),
            "refusal must require a new confirmation"
        );
    }
}

#[test]
fn observer_goal_confirmation_is_cancelled_by_edit_or_control_change() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let (sender, _updates) = mpsc::sync_channel(64);
    let mut ui = test_ui_with_sender(&app, "", sender);
    ui.live = true;
    ui.controller = "other".into();
    ui.state.goal = Some(ev_protocol::Goal {
        id: "a".into(),
        objective: "old".into(),
        status: ev_protocol::GOAL_WORKING.into(),
        ..Default::default()
    });
    ui.draft.set("/goal clear");
    let before = ui.paint_prompt();
    ui.key_read(KeyCode::Enter.into(), before).unwrap();
    ui.key_read(KeyCode::Enter.into(), before).unwrap();
    assert!(ui.goal_confirmation.is_some());
    assert!(ui.history.is_empty());
    ui.key(KeyCode::Char('x').into()).unwrap();
    ui.key(KeyCode::Backspace.into()).unwrap();
    assert!(ui.goal_confirmation.is_none());
    ui.send_line("/goal clear".into(), "steer").unwrap();
    assert!(ui.goal_confirmation.is_some());
    ui.observe_controller("another");
    assert!(ui.goal_confirmation.is_none());
    ui.state.goal.as_mut().unwrap().id = "b".into();
    ui.send_line("/goal clear".into(), "steer").unwrap();
    assert!(ui.goal_confirmation.is_none());
    assert_eq!(&*ui.draft, "/goal clear");
}

#[test]
fn goal_changes_send_the_selected_incarnation() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("goal.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let app = test_app();
    let (sender, received) = mpsc::sync_channel(16);
    let mut ui = Ui::new(
        &app,
        Client::new(ev_client::Endpoint::Socket(socket), "test-client"),
        test_session(),
        Args::default(),
        String::new(),
        sender,
    );
    ui.live = true;
    for (line, kind) in [
        ("/goal first", "goal.set"),
        ("/goal edit updated", "goal.edit"),
        ("/goal pause", "goal.pause"),
        ("/goal resume", "goal.resume"),
        ("/goal clear", "goal.clear"),
    ] {
        if kind == "goal.edit" {
            ui.state.goal = Some(ev_protocol::Goal {
                id: "first".into(),
                objective: "first".into(),
                status: ev_protocol::GOAL_WORKING.into(),
                ..Default::default()
            });
        }
        ui.send_line(line.into(), "queue").unwrap();
        let (mut request, body) = request_json(&listener, "POST /v1/sessions/abc/commands");
        assert_eq!(body["type"], kind);
        assert_eq!(body["expected_incarnation"], "fixture");
        if kind == "goal.set" {
            assert_eq!(body["expect"], serde_json::json!({"kind":"absent"}));
        } else {
            assert_eq!(
                body["expect"],
                serde_json::json!({
                    "kind":"matching", "id":"first", "objective":"first"
                })
            );
        }
        respond(&mut request, "200 OK", r#"{"seq":1}"#);
        drop(request);
        ui.receive(received.recv_timeout(Duration::from_secs(5)).unwrap())
            .unwrap();
    }
}

#[test]
fn goal_edit_prefills_multiline_text_and_preserves_it_if_the_goal_changes() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.state.goal = Some(ev_protocol::Goal {
        id: "first".into(),
        objective: "Check the build\nReport the result".into(),
        status: ev_protocol::GOAL_PAUSED.into(),
        ..Default::default()
    });
    ui.draft.set("/goal edit");
    ui.send_line("/goal edit".into(), "queue").unwrap();
    assert_eq!(&*ui.draft, "/goal edit Check the build\nReport the result");
    assert!(ui.history.is_empty());
    assert!(ui.goal_status().contains("Next  /goal resume"));

    let goal = ui.state.goal.as_mut().unwrap();
    goal.token_budget = Some(1000);
    goal.tokens_used = 1234;
    assert!(ui.goal_status().contains("Next  Raise the cap"));

    ui.state.goal.as_mut().unwrap().id = "replacement".into();
    ui.draft.insert(" briefly");
    let proposed = ui.draft.to_string();
    ui.send_line(proposed.clone(), "queue").unwrap();
    assert_eq!(&*ui.draft, proposed);
    assert!(ui.history.is_empty());
}

#[test]
fn replacing_an_unfinished_goal_requires_a_second_submission() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.state.goal = Some(ev_protocol::Goal {
        id: "first".into(),
        objective: "Keep working".into(),
        status: ev_protocol::GOAL_WORKING.into(),
        ..Default::default()
    });
    let command = "/goal --budget 5000 Finish a different job";
    ui.draft.set(command);
    let visible = ui.paint_prompt();
    ui.key_read(KeyCode::Enter.into(), visible).unwrap();
    let confirmation = "/goal replace --budget 5000 Finish a different job";
    assert_eq!(&*ui.draft, confirmation);
    ui.key_read(KeyCode::Enter.into(), visible).unwrap();
    assert!(ui.history.is_empty());
    let visible = ui.paint_prompt();
    ui.key_read(KeyCode::Enter.into(), visible).unwrap();
    assert_eq!(ui.history_lines(), [confirmation]);

    // identical goal data in another session does not transfer consent.
    let same_goal = ui.state.goal.take();
    let mut next = ui.session.clone();
    next.id = "next".into();
    ui.switch(next).unwrap();
    ui.state.goal = same_goal;
    ui.live = true;
    ui.key(KeyCode::Up.into()).unwrap();
    ui.key(KeyCode::Enter.into()).unwrap();
    assert_eq!(&*ui.draft, confirmation);
}

#[test]
fn a_refused_fork_frees_the_next_fork_and_an_uncertain_one_keeps_it() {
    let app = test_app();
    let mut ui = test_ui(&app);
    let attempt = ForkAttempt {
        source: "abc".into(),
        source_incarnation: "fixture".into(),
        target: "target".into(),
        seq: 1,
        prompt: String::new(),
        guard: Arc::default(),
        uncertain: Arc::default(),
    };
    for (refused, kept) in [(false, true), (true, false)] {
        ui.fork_attempt = Some(attempt.clone());
        ui.failed(
            &Error::Message("fork failed".into()),
            Failure::Fork(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
                refused,
            ))),
        )
        .unwrap();
        assert_eq!(ui.fork_attempt.is_some(), kept, "refused: {refused}");
    }
}

#[test]
fn accepted_input_before_failure_does_not_restore_or_resend_the_input() {
    let app = test_app();
    let mut ui = test_ui(&app);
    accepted_input(&mut ui, "sent");
    ui.failed(
        &Error::Message("response lost".into()),
        Failure::Input(Box::new(Input {
            id: "stable".into(),
            text: "sent".into(),
            ..Input::default()
        })),
    )
    .unwrap();
    assert_eq!(&*ui.draft, "");
    assert!(ui.retry_input.is_none());
}
#[test]
fn accepted_input_after_failure_clears_only_the_unchanged_recovered_draft() {
    for edited in [false, true] {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.submit("sent", Delivery::Queue).unwrap();
        let id = ui.unconfirmed[0].0.clone();
        ui.failed(
            &Error::Message("response lost".into()),
            Failure::Input(Box::new(Input {
                id: id.clone(),
                text: "sent".into(),
                ..Input::default()
            })),
        )
        .unwrap();
        if edited {
            ui.draft.set("newer draft");
        }
        accepted_input_with_id(&mut ui, &id, "sent");
        assert_eq!(&*ui.draft, if edited { "newer draft" } else { "" });
        assert!(ui.retry_input.is_none());
    }
}
#[test]
fn a_delayed_input_record_preserves_independently_typed_and_recalled_text() {
    use crossterm::event::KeyCode;
    let app = test_app();
    for scenario in ["typed before failure", "edited back", "parked", "untouched"] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.submit("//quit", Delivery::Queue).unwrap();
        let id = ui.unconfirmed[0].0.clone();
        if scenario == "typed before failure" {
            ui.paste("//quit");
        }
        ui.failed(
            &Error::Message("response lost".into()),
            Failure::Input(Box::new(Input {
                id: id.clone(),
                text: "/quit".into(),
                mode: "queue".into(),
                ..Input::default()
            })),
        )
        .unwrap();
        if scenario == "edited back" {
            ui.paste("z");
            ui.key(KeyCode::Backspace.into()).unwrap();
        } else if scenario == "parked" {
            ui.key(KeyCode::Up.into()).unwrap();
        }
        ui.key(KeyCode::Left.into()).unwrap();

        accepted_input_with_id(&mut ui, &id, "/quit");
        assert!(ui.retry_input.is_none());
        if scenario == "untouched" {
            assert_eq!(&*ui.draft, "");
        } else {
            ui.paste("!");
            assert_eq!(&*ui.draft, "//qui!t", "{scenario}");
        }
        if scenario == "parked" {
            ui.key(KeyCode::Down.into()).unwrap();
            assert_eq!(&*ui.draft, "");
        }
    }
}

#[test]
fn settling_an_input_preserves_the_selected_search_match() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.remember("needle oldest");
    ui.remember("needle newest");
    ui.submit("other", Delivery::Queue).unwrap();
    let id = ui.unconfirmed[0].0.clone();
    ui.failed(
        &Error::Message("response lost".into()),
        Failure::Input(Box::new(Input {
            id: id.clone(),
            text: "other".into(),
            ..Input::default()
        })),
    )
    .unwrap();
    ui.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))
        .unwrap();
    ui.paste("needle");
    ui.key(KeyCode::Up.into()).unwrap();
    assert!(ui.status(80).contains("needle oldest"));

    accepted_input_with_id(&mut ui, &id, "other");
    ui.key(KeyCode::Enter.into()).unwrap();
    assert_eq!(&*ui.draft, "needle oldest");
}

#[test]
fn an_enter_read_for_a_cleared_search_hit_cannot_accept_its_replacement() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.remember("needle earlier");
    ui.remember("saved row");
    ui.submit("needle recovery", Delivery::Queue).unwrap();
    let id = ui.unconfirmed[0].0.clone();
    ui.recall(1);
    ui.draft.clear();
    ui.failed(
        &Error::Message("response lost".into()),
        Failure::Input(Box::new(Input {
            id: id.clone(),
            text: "needle recovery".into(),
            ..Input::default()
        })),
    )
    .unwrap();
    ui.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))
        .unwrap();
    ui.paste("needle");
    ui.key(KeyCode::Up.into()).unwrap();
    let before = ui.paint_prompt();
    assert_eq!(ui.status(36), "match: needle recovery");

    accepted_input_with_id(&mut ui, &id, "needle recovery");
    ui.key_read(KeyCode::Enter.into(), before).unwrap();
    assert!(
        ui.search.is_some(),
        "accepted before the replacement was painted"
    );
    let after = ui.paint_prompt();
    ui.key_read(KeyCode::Enter.into(), before).unwrap();
    assert!(ui.search.is_some(), "accepted a key read for the old match");
    ui.key_read(KeyCode::Enter.into(), after).unwrap();
    assert_eq!(ui.recalled, 2, "fresh Enter accepts the latest match");
    assert_eq!(&*ui.draft, "needle recovery");
}

#[test]
fn a_full_replay_never_restores_a_previous_journals_discard() {
    let app = test_app();
    for (incarnation, discard_before_live, draft) in [
        ("a", true, ""),
        ("b", true, "newer draft"),
        ("b", false, ""),
        ("b", false, "newer draft"),
    ] {
        let mut ui = test_ui(&app);
        let session = |inc: &str| {
            serde_json::from_value(serde_json::json!({
                "seq":1,"time":"2026-10-23T00:00:00Z","type":"session",
                "session":{"id":"abc","cwd":"/tmp","incarnation":inc.repeat(32)}
            }))
            .unwrap()
        };
        ui.session.incarnation = Some("a".repeat(32));
        ui.event(session("a")).unwrap();
        ui.go_live(None).unwrap();
        ui.submit("local input", Delivery::Queue).unwrap();
        let id = ui.unconfirmed[0].0.clone();
        accepted_input_with_id(&mut ui, &id, "local input");
        ui.update(Update::Follow(Signal::Reset)).unwrap();
        ui.event(session(incarnation)).unwrap();
        accepted_input_with_id(&mut ui, &id, "local input");
        ui.draft.set(draft);
        let discard = serde_json::from_value(serde_json::json!({
            "seq":3,"time":"2026-10-23T00:00:00Z","type":"discard",
            "discard":{"input":id,"reason":"server restarted"}
        }))
        .unwrap();
        let live = serde_json::from_value(serde_json::json!({"controller":"test-client"})).unwrap();
        if discard_before_live {
            ui.event(discard).unwrap();
            assert!(
                ui.replay
                    .take_text("abc")
                    .iter()
                    .any(|line| line.contains("discarded"))
            );
            ui.go_live(Some(&live)).unwrap();
        } else {
            ui.go_live(Some(&live)).unwrap();
            ui.event(discard).unwrap();
        }
        assert_eq!(
            &*ui.draft, draft,
            "incarnation {incarnation}; discard before live {discard_before_live}"
        );
    }
}

#[test]
fn an_uncertain_input_keeps_its_id_across_a_full_reset() {
    let app = test_app();
    for recorded in [false, true] {
        let mut ui = test_ui(&app);
        let (reports, _finished) = mpsc::sync_channel(4);
        ui.requests = Requests::new(reports, ui.current_generation.clone());
        ui.live = true;
        ui.submit("notes", Delivery::Queue).unwrap();
        let id = ui.unconfirmed[0].0.clone();
        ui.failed(
            &Error::Message("response lost".into()),
            Failure::Input(Box::new(Input {
                id: id.clone(),
                text: "notes".into(),
                mode: "queue".into(),
                ..Input::default()
            })),
        )
        .unwrap();
        ui.update(Update::Follow(Signal::Reset)).unwrap();
        ui.update(Update::InputCapabilities(1, Ok(()))).unwrap();
        if recorded {
            accepted_input_with_id(&mut ui, &id, "notes");
        }
        ui.go_live(None).unwrap();
        assert_eq!(&*ui.draft, "notes");
        assert!(ui.queued_here.is_empty());
        assert_eq!(ui.retry_input.as_ref().unwrap().id, id);
        ui.submit("notes", Delivery::Steer).unwrap();
        if recorded {
            assert!(ui.retry_input.is_none());
            assert_eq!(ui.unconfirmed, Vec::<(String, String)>::new());
            assert!(ui.queued_here.is_empty());
        } else {
            assert_eq!(ui.unconfirmed, vec![(id.clone(), "notes".into())]);
            assert!(!ui.queued_here.contains(&id));
            assert_eq!(&*ui.draft, "notes");
            ui.submit("notes", Delivery::Queue).unwrap();
            assert!(ui.queued_here.contains(&id));
        }
        assert_eq!(&*ui.draft, if recorded { "notes" } else { "" });
    }
}

#[test]
fn missed_discards_wait_for_the_reconnected_controller() {
    let app = test_app();
    for (controller, newer, expected) in [
        ("other", "", ""),
        ("test-client", "", "recover me"),
        ("test-client", "already editing", "already editing"),
    ] {
        let mut ui = test_ui(&app);
        ui.live = true;
        ui.submit("recover me", Delivery::Queue).unwrap();
        let id = ui.unconfirmed[0].0.clone();
        accepted_input_with_id(&mut ui, &id, "recover me");
        ui.update(Update::Follow(Signal::Lost("fixture".into())))
            .unwrap();
        ui.update(Update::Follow(Signal::Connected)).unwrap();
        ui.apply_history(
            &serde_json::from_value(serde_json::json!({
                "seq":3, "time":"2026-10-23T00:00:00Z", "type":"discard",
                "discard":{"input":id,"reason":"server restarted"}
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(ui.draft.is_empty(), "ownership is still unknown");
        ui.draft.insert(newer);
        let live = serde_json::from_value(serde_json::json!({"controller":controller})).unwrap();
        ui.go_live(Some(&live)).unwrap();
        assert_eq!(&*ui.draft, expected);
    }
}

#[test]
fn only_recorded_input_events_change_local_recovery() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.submit("my words", Delivery::Queue).unwrap();
    let id = ui.unconfirmed[0].0.clone();
    let frame = |value| serde_json::from_value(value).unwrap();
    ui.apply_history(&frame(serde_json::json!({
        "time":"2026-10-23T00:00:00Z", "type":"input",
        "input":{"id":id, "mode":"queue", "text":"my words"}
    })))
    .unwrap();
    assert!(ui.unconfirmed_note().contains("my words"));
    accepted_input_with_id(&mut ui, &id, "my words");
    assert_eq!(ui.unconfirmed, Vec::<(String, String)>::new());
    ui.apply_history(&frame(serde_json::json!({
        "time":"2026-10-23T00:00:00Z", "type":"status",
        "message":{"role":"user","input":id,"text":"my words"},
        "discard":{"input":id,"reason":"unused payload"}
    })))
    .unwrap();
    assert!(ui.draft.is_empty());
    assert!(ui.queued_here.contains(&id));
    ui.apply_history(&frame(serde_json::json!({
        "seq":3,"time":"2026-10-23T00:00:00Z","type":"discard",
        "discard":{"input":id,"reason":"server restarted"}
    })))
    .unwrap();
    assert_eq!(&*ui.draft, "my words");
}

#[test]
fn an_identical_message_from_another_client_stays_out_of_the_draft() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.draft.set("same words");
    ui.send_line("same words".into(), "queue").unwrap();
    assert_ne!(ui.unconfirmed[0].0, "stable");
    accepted_input(&mut ui, "same words");
    ui.event(
        serde_json::from_value(serde_json::json!({
            "seq":3, "time":"2026-10-23T00:00:00Z", "type":"discard",
            "discard":{"input":"stable", "reason":"the server restarted before this input ran"}
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(ui.draft.is_empty(), "recovered another client's input");
}

#[test]
fn a_discarded_draft_accepts_only_keys_read_after_its_repaint() {
    use crossterm::event::KeyCode;
    let app = test_app();
    for (text, spelling, key) in [
        ("send again", "send again", KeyCode::Enter),
        ("/quit", "//quit", KeyCode::Tab),
    ] {
        let mut ui = test_ui(&app);
        ui.live = true;
        let (reports, _finished) = mpsc::sync_channel(4);
        ui.requests = Requests::new(reports, ui.current_generation.clone());
        // An initial prompt is submitted literally, even when it starts with '/'.
        ui.queue_message(text, Delivery::Queue).unwrap();
        let id = ui.unconfirmed[0].0.clone();
        accepted_input_with_id(&mut ui, &id, text);
        let empty = ui.paint_prompt();
        ui.event(
            serde_json::from_value(serde_json::json!({
                "seq":3,"time":"2026-10-23T00:00:00Z","type":"discard",
                "discard":{"input":id,"reason":"withdrawn"}
            }))
            .unwrap(),
        )
        .unwrap();
        ui.key_read(key.into(), empty).unwrap();
        assert_eq!(&*ui.draft, spelling, "key acted before repaint");
        let restored = ui.paint_prompt();
        ui.key_read(key.into(), empty).unwrap();
        assert_eq!(&*ui.draft, spelling, "old key acted after repaint");
        assert!(!ui.done && ui.unconfirmed.is_empty());
        ui.key_read(key.into(), restored).unwrap();
        assert!(!ui.done);
        assert_eq!(ui.unconfirmed.len(), 1);
        assert_ne!(ui.unconfirmed[0].0, id);
        assert_eq!(ui.unconfirmed[0].1, text);
        assert_eq!(ui.history.last().unwrap().text, spelling);
    }
}

#[test]
fn a_discarded_input_is_said_and_only_its_sender_gets_it_back() {
    let app = test_app();
    // live, sent here, controlling, what the draft held, what it holds after.
    for (live, sent, controlling, held, expected) in [
        (true, true, true, "", "words"),
        (true, true, true, "newer", "newer"),
        // replay finds discards from long ago.
        (false, true, true, "", ""),
        (true, false, true, "", ""),
        // a controller elsewhere withdrew it on purpose.
        (true, true, false, "", ""),
    ] {
        let mut ui = test_ui(&app);
        ui.live = live;
        let id = if sent {
            ui.submit("words", Delivery::Queue).unwrap();
            ui.unconfirmed[0].0.clone()
        } else {
            "other".into()
        };
        if !controlling {
            ui.controller = "other".into();
        }
        accepted_input_with_id(&mut ui, &id, "words");
        ui.draft.set(held);
        ui.event(serde_json::from_value(serde_json::json!({"seq":3,"time":"2026-10-23T00:00:00Z","type":"discard","discard":{"input":id,"reason":"the server restarted before this input ran"}})).unwrap()).unwrap();
        assert!(ui.queued_here.is_empty());
        assert_eq!(&*ui.draft, expected, "{live} {sent} {controlling} {held}");
        if !live {
            assert_eq!(
                ui.replay.take_text("abc"),
                vec!["  ev: discarded \"words\": the server restarted before this input ran"]
            );
        }
    }
}
#[test]
fn pending_navigation_keeps_the_next_draft_out_of_the_old_session_queue() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.transition = true;
    ui.draft.set("next session input");
    ui.send_line("next session input".into(), "queue").unwrap();
    assert_eq!(&*ui.draft, "next session input");
    assert!(ui.history.is_empty());
    ui.failed(
        &Error::Message("create refused".into()),
        Failure::Transition,
    )
    .unwrap();
    assert!(!ui.transition);
}
#[test]
fn matching_decision_after_failure_preserves_even_identical_new_text() {
    for edited in ["", "y", "new text"] {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.approval = Some(Approval {
            id: "approval".into(),
            ..Approval::default()
        });
        ui.deciding = Some("approval".into());
        ui.failed(
            &Error::Message("response lost".into()),
            Failure::Decision(ev_protocol::Decision {
                approval: "approval".into(),
                approved: true,
                ..Default::default()
            }),
        )
        .unwrap();
        assert!(ui.approval_retry().is_some());
        ui.draft.set(edited);
        let event:Event=serde_json::from_value(serde_json::json!({"type":"decision","time":"2026-10-23T00:00:00Z","decision":{"approval":"approval","approved":true}})).unwrap();
        ui.apply_history(&event).unwrap();
        assert_eq!(&*ui.draft, edited);
        assert!(ui.retry_decision.is_none());
    }
}
// Return the failed worker completion so the test controls its order relative
// to the server's journal. The test client connects to a nonexistent socket.
fn submit_question(ui: &mut Ui<'_>, last: &str) -> Envelope {
    let (sender, updates) = mpsc::sync_channel(4);
    ui.requests = Requests::new(sender, ui.current_generation.clone());
    replay_question(ui, "q");
    ui.send_line("1".into(), "queue").unwrap();
    ui.send_line(last.into(), "queue").unwrap();
    updates.recv_timeout(Duration::from_secs(5)).unwrap()
}

fn replay_question(ui: &mut Ui<'_>, id: &str) {
    use serde_json::json;
    for frame in [
        json!({"seq":1,"type":"session","session":{"id":"abc","cwd":"/tmp"}}),
        json!({"seq":2,"type":"turn.start","turn_start":{"id":"t"}}),
        json!({"seq":3,"type":"question","question":{"id":id,"questions":[
            {"question":"Which service?","options":[{"title":"web"},{"title":"api"}]},
            {"question":"Which port?","options":[{"title":"default"},{"title":"automatic"}]}
        ]}}),
        json!({"type":"live","live":{}}),
    ] {
        let mut frame = frame;
        frame["time"] = json!("2026-10-23T00:00:00Z");
        ui.event(serde_json::from_value(frame).unwrap()).unwrap();
    }
}

fn recorded_answer(ui: &mut Ui<'_>, body: serde_json::Value) {
    let mut answer = body;
    answer["question"] = "q".into();
    let frame = serde_json::json!({
        "seq":4,"time":"2026-10-23T00:00:00Z","type":"answer","answer":answer
    });
    ui.event(serde_json::from_value(frame).unwrap()).unwrap();
    assert!(ui.question.is_none());
    assert!(ui.pending_reply.is_none());
}

#[test]
fn another_clients_multipart_answer_preserves_the_recovered_draft() {
    for recorded_first in [false, true] {
        let app = test_app();
        let mut ui = test_ui(&app);
        let failed = submit_question(&mut ui, "port from my notes");
        let different =
            serde_json::json!({"answers":[{"options":[1]},{"text":"port from my notes"}]});
        if recorded_first {
            recorded_answer(&mut ui, different);
            ui.receive(failed).unwrap();
        } else {
            ui.receive(failed).unwrap();
            assert_eq!(&*ui.draft, "port from my notes");
            assert_eq!(ui.replies.len(), 1);
            assert_eq!(ui.replies[0].options, [0]);
            recorded_answer(&mut ui, different);
        }
        assert_eq!(&*ui.draft, "port from my notes");
    }
}

#[test]
fn matching_answer_clears_only_the_automatically_restored_draft() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    for typed in [
        "unchanged",
        "before failure",
        "after failure",
        "new text",
        "cleared",
    ] {
        let app = test_app();
        let mut ui = test_ui(&app);
        let failed = submit_question(&mut ui, "=2");
        if typed == "before failure" {
            ui.paste("=2");
        }
        ui.receive(failed).unwrap();
        if matches!(typed, "after failure" | "new text" | "cleared") {
            ui.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL))
                .unwrap();
            if typed != "cleared" {
                ui.paste(if typed == "new text" {
                    "new text"
                } else {
                    "=2"
                });
            }
        }
        recorded_answer(
            &mut ui,
            serde_json::json!({"answers":[{"options":[0]},{"text":"2"}]}),
        );
        let expected = match typed {
            "unchanged" | "cleared" => "",
            "new text" => "new text",
            _ => "=2",
        };
        assert_eq!(&*ui.draft, expected, "{typed}");
    }
}

#[test]
fn matching_answer_before_a_worker_error_keeps_an_independent_draft() {
    let app = test_app();
    let mut ui = test_ui(&app);
    let mut failed = submit_question(&mut ui, "last reply");
    ui.paste("last reply");
    recorded_answer(
        &mut ui,
        serde_json::json!({"answers":[{"options":[0]},{"text":"last reply"}]}),
    );
    let Update::Finished(completion) = &mut failed.update else {
        panic!("expected failure")
    };
    completion.result = Err(Error::Client(ev_client::Error::Refused {
        status: 409,
        code: "not_controller".into(),
        text: "no longer in control".into(),
        reason: None,
    }));
    ui.receive(failed).unwrap();
    assert_eq!(ui.controller, ui.client.id());
    assert_eq!(&*ui.draft, "last reply");
}

#[test]
fn settling_a_reply_preserves_an_independent_history_search_selection() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.remember("needle oldest");
    ui.remember("needle newest");
    let _failure = submit_question(&mut ui, "last reply");
    ui.controller = "other".into();
    ui.key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))
        .unwrap();
    ui.paste("needle");
    ui.key(KeyCode::Up.into()).unwrap();
    assert!(ui.status(80).contains("needle oldest"));
    recorded_answer(
        &mut ui,
        serde_json::json!({"answers":[{"options":[0]},{"text":"last reply"}]}),
    );
    assert!(ui.status(80).contains("needle oldest"));
}

#[test]
fn replay_of_the_pending_question_keeps_its_earlier_parts() {
    let app = test_app();
    let mut ui = test_ui(&app);
    let failed = submit_question(&mut ui, " port 9090 ");
    ui.update(Update::Follow(Signal::Reset)).unwrap();
    ui.receive(failed).unwrap();
    replay_question(&mut ui, "q");
    assert_eq!(ui.replies.len(), 1);
    assert_eq!(ui.replies[0].options, [0]);
    assert_eq!(&*ui.draft, " port 9090 ");
    recorded_answer(
        &mut ui,
        serde_json::json!({"answers":[{"options":[0]},{"text":" port 9090 "}]}),
    );
    assert!(ui.draft.is_empty());
}

#[test]
fn a_replayed_replacement_question_releases_the_attempt_behind_a_parked_draft() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    let failed = submit_question(&mut ui, "local port");
    ui.receive(failed).unwrap();
    ui.key(KeyCode::Up.into()).unwrap();
    let parked = ui.history.len();
    let Some(Recovery::Reply(original)) = ui.edits[&parked].recovery.clone() else {
        panic!("expected parked reply");
    };
    assert!(original.upgrade().is_some());
    ui.update(Update::Follow(Signal::Reset)).unwrap();
    replay_question(&mut ui, "replacement");
    assert!(ui.pending_reply.is_none());
    assert!(original.upgrade().is_none());
    let frame = serde_json::json!({
        "seq":4,"time":"2026-10-23T00:00:00Z","type":"answer",
        "answer":{"question":"replacement","answers":[{"options":[0]},{"text":"local port"}]}
    });
    ui.event(serde_json::from_value(frame).unwrap()).unwrap();
    ui.key(KeyCode::Down.into()).unwrap();
    assert_eq!(&*ui.draft, "local port");
}

#[test]
fn the_recovered_reply_follows_its_history_row() {
    use crossterm::event::KeyCode;
    let app = test_app();
    for parked in [false, true] {
        let mut ui = test_ui(&app);
        let failed = submit_question(&mut ui, "last reply");
        ui.receive(failed).unwrap();
        if parked {
            ui.key(KeyCode::Up.into()).unwrap();
        }
        assert_eq!(&*ui.draft, "last reply");
        // an observer keeps the same prompt when the question is settled.
        ui.controller = "other".into();
        let shown = ui.paint_prompt();
        recorded_answer(
            &mut ui,
            serde_json::json!({"answers":[{"options":[0]},{"text":"last reply"}]}),
        );
        if parked {
            assert_eq!(ui.paint_prompt(), shown);
            assert_eq!(&*ui.draft, "last reply");
            ui.key(KeyCode::Down.into()).unwrap();
        } else {
            assert_ne!(ui.paint_prompt(), shown);
        }
        assert!(ui.draft.is_empty());
    }
}

#[test]
fn a_withdrawn_question_keeps_free_text_and_retires_its_option_spelling() {
    for (typed, expected) in [(" only copy ", " only copy "), ("+1", "")] {
        let app = test_app();
        let mut ui = test_ui(&app);
        let failed = submit_question(&mut ui, typed);
        ui.receive(failed).unwrap();
        assert_eq!(&*ui.draft, typed);
        recorded_answer(
            &mut ui,
            serde_json::json!({"reason":"the turn ended before an answer"}),
        );
        assert_eq!(&*ui.draft, expected);
        assert_eq!(ui.history_lines(), ["1", typed]);
    }
}

#[test]
fn a_leading_space_keeps_a_fork_from_running_at_a_question() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.question = Some(Question {
        id: "question".into(),
        questions: vec![ev_protocol::Query::default()],
        ..Question::default()
    });
    ui.send_line(" /fork the answer".into(), "queue").unwrap();
    assert_eq!(ui.replies.len(), 1, "the line must answer, not fork");
    assert_eq!(ui.replies[0].text, " /fork the answer");
}

#[test]
fn an_approval_the_turn_withdrew_leaves_no_y_to_send_as_a_prompt() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.approval = Some(Approval {
        id: "approval".into(),
        ..Approval::default()
    });
    ui.deciding = Some("approval".into());
    ui.failed(
        &Error::Message("Connection refused".into()),
        Failure::Decision(ev_protocol::Decision {
            approval: "approval".into(),
            approved: true,
            ..Default::default()
        }),
    )
    .unwrap();
    let event:Event=serde_json::from_value(serde_json::json!({"type":"decision","time":"2026-10-23T00:00:00Z","decision":{"approval":"approval","approved":false,"reason":"the turn ended before a decision"}})).unwrap();
    ui.apply_history(&event).unwrap();
    assert_eq!(&*ui.draft, "");
    assert!(ui.retry_decision.is_none());
}
#[test]
fn old_decision_failure_cannot_restore_a_draft_into_a_new_approval() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.approval = Some(Approval {
        id: "new".into(),
        ..Approval::default()
    });
    ui.deciding = Some("new".into());
    ui.failed(
        &Error::Message("response lost".into()),
        Failure::Decision(ev_protocol::Decision {
            approval: "old".into(),
            approved: true,
            ..Default::default()
        }),
    )
    .unwrap();
    assert_eq!(&*ui.draft, "");
    assert_eq!(ui.approval.as_ref().unwrap().id, "new");
    assert_eq!(ui.deciding.as_deref(), Some("new"));
    ui.failed(
        &Error::Message("response lost".into()),
        Failure::Decision(ev_protocol::Decision {
            approval: "new".into(),
            approved: false,
            ..Default::default()
        }),
    )
    .unwrap();
    assert!(ui.draft.is_empty());
    assert!(ui.approval_retry().is_some_and(|choice| !choice.approved));
}
#[test]
fn an_unconfirmed_message_warns_once_and_then_lets_the_plan_be_implemented() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.state.planning = Some(ev_protocol::PlanningState {
        enabled: true,
        path: "plan.md".into(),
        proposal: Some(ev_protocol::PlanProposal {
            version: "v1".into(),
        }),
    });
    ui.failed(
        &Error::Message("Connection refused".into()),
        Failure::Input(Box::new(Input {
            id: "stable".into(),
            text: "never mind".into(),
            ..Input::default()
        })),
    )
    .unwrap();
    ui.send_line("/plan implement".into(), "steer").unwrap();
    assert!(!ui.implementation_pending, "the first try warns");
    ui.send_line("/plan implement".into(), "steer").unwrap();
    assert!(ui.implementation_pending, "the second goes on without it");
}
#[test]
fn a_failed_submit_says_where_its_text_went_only_when_the_draft_does_not_show_it() {
    let app = test_app();
    // what the draft held, and whether a notice names the text.
    for (held, notice) in [("", false), ("sent", false), ("next line", true)] {
        let mut ui = test_ui(&app);
        ui.draft.set(held);
        ui.failed(
            &Error::Message("Connection refused".into()),
            Failure::Input(Box::new(Input {
                id: "stable".into(),
                text: "sent".into(),
                ..Input::default()
            })),
        )
        .unwrap();
        let expected: &[&str] = if notice {
            &["  ev: not confirmed, and Up recalls it: \"sent\""]
        } else {
            &[]
        };
        assert_eq!(ui.replay.take_text("abc"), expected, "{held}");
    }
    // a long paste shows only its start, and claims nothing about the session.
    let text = format!("x{}", "é".repeat(10_000));
    let mut ui = test_ui(&app);
    ui.draft.set("next line");
    ui.failed(
        &Error::Message("Connection refused".into()),
        Failure::Input(Box::new(Input {
            id: "stable".into(),
            text: text.clone(),
            ..Input::default()
        })),
    )
    .unwrap();
    assert_eq!(
        ui.replay.take_text("abc"),
        [format!(
            "  ev: not confirmed, and Up recalls it: {:?}...",
            &text[..239]
        )]
    );
}
#[test]
fn failed_submit_restores_draft_and_keeps_the_same_retry_identity() {
    let app = test_app();
    let mut ui = test_ui(&app);
    let input = Input {
        id: "stable".into(),
        text: "kept".into(),
        ..Input::default()
    };
    ui.failed(
        &Error::Message("response lost".into()),
        Failure::Input(Box::new(input.clone())),
    )
    .unwrap();
    assert_eq!(&*ui.draft, "kept");
    assert_eq!(ui.retry_input.as_ref().unwrap().id, "stable");
    ui.draft.set("newer user draft");
    ui.failed(
        &Error::Message("response lost".into()),
        Failure::Input(Box::new(input)),
    )
    .unwrap();
    assert_eq!(&*ui.draft, "newer user draft");
}
#[test]
fn unrelated_approval_draft_stays_local_and_control_updates_do_not_change_it() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.approval = Some(Approval {
        id: "approval".into(),
        ..Approval::default()
    });
    ui.draft.set("unrelated notes");
    ui.send_line("unrelated notes".into(), "queue").unwrap();
    assert_eq!(&*ui.draft, "unrelated notes");
    ui.event(
        serde_json::from_value(
            serde_json::json!({"type":"control","time":"2026-10-23T00:00:00Z","control":{"client":"other"}}),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(ui.controller, "other");
    assert_eq!(&*ui.draft, "unrelated notes");
}
#[test]
fn a_skill_is_a_receipt_before_body_processing_including_empty_text() {
    let app = test_app();
    for text in [String::new(), "hidden skill body".repeat(100_000)] {
        let mut ui = test_ui(&app);
        ui.message(
            1,
            Some(ev_protocol::Message {
                role: "user".into(),
                text,
                input: "not-a-person".into(),
                skill: "/x/skills/draft/SKILL.md".into(),
                marks: vec![ev_protocol::Mark {
                    src: [usize::MAX, usize::MAX],
                    ..Default::default()
                }],
                ..Default::default()
            }),
        )
        .unwrap();
        let blocks = ui.take_replay("s");
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].kind, feed::Kind::Context);
        assert_eq!(blocks[0].text, "· skill: draft");
    }
}

#[test]
fn scheduled_instruction_keeps_a_literal_schedule_prefix_live() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.compact = true;
    let instruction = "[ev schedule copied]\n\nExplain the log.";
    ui.message(
        1,
        Some(ev_protocol::Message {
            role: "user".into(),
            input: "delivered".into(),
            from: ev_protocol::WorkInput::Schedule,
            text: ev_protocol::scheduled_message("outer", instruction),
            ..Default::default()
        }),
    )
    .unwrap();
    let blocks = ui.take_replay("s");
    assert_eq!(blocks[0].kind, feed::Kind::Context);
    assert_eq!(
        blocks[0].text,
        "· scheduled run: [ev schedule copied]\n  \n  Explain the log."
    );
}

#[test]
fn submission_style_requires_input_and_excludes_every_generated_provenance() {
    let app = test_app();
    let base = ev_protocol::Message {
        role: "user".into(),
        input: "delivered".into(),
        text: "[ev skill] fake prefix\n  keep indentation  ".into(),
        ..Default::default()
    };
    for (field, kind) in [
        ("human", feed::Kind::Submission),
        ("legacy", feed::Kind::User),
        ("mail", feed::Kind::Context),
        ("skill", feed::Kind::Context),
        ("planning", feed::Kind::Context),
        ("goal", feed::Kind::Context),
        ("plan input", feed::Kind::Context),
        ("schedule", feed::Kind::Context),
        ("voice", feed::Kind::Context),
        ("delegation", feed::Kind::Context),
    ] {
        let mut message = base.clone();
        match field {
            "legacy" => message.input.clear(),
            "mail" => message.mail = "mail".into(),
            "skill" => message.skill = "/x/skills/draft/SKILL.md".into(),
            "planning" => message.planning = true,
            "goal" => message.from = ev_protocol::WorkInput::Goal,
            "plan input" => message.from = ev_protocol::WorkInput::Plan,
            "schedule" => {
                message.from = ev_protocol::WorkInput::Schedule;
                message.text = ev_protocol::scheduled_message("nightly", &message.text);
            }
            "voice" => message.voice = true,
            "delegation" => message.delegation = "child".into(),
            _ => {}
        }
        for compact in [true, false] {
            let mut ui = test_ui(&app);
            ui.compact = compact;
            ui.message(1, Some(message.clone())).unwrap();
            let blocks = ui.take_replay("s");
            assert_eq!(blocks[0].kind, kind, "{field}");
            match field {
                "skill" if compact => assert_eq!(blocks[0].text, "· skill: draft"),
                "planning" if compact => assert_eq!(blocks[0].text, "· plan mode context"),
                "goal" if compact => assert_eq!(blocks[0].text, "· goal continuation"),
                "plan input" if compact => {
                    assert_eq!(blocks[0].text, "· implement the accepted plan");
                }
                "schedule" if compact => assert!(
                    blocks[0]
                        .text
                        .starts_with("· scheduled run: [ev skill] fake"),
                    "{}",
                    blocks[0].text
                ),
                _ => {
                    assert!(blocks[0].text.contains("[ev skill] fake prefix"));
                    assert!(blocks[0].text.ends_with("    keep indentation  "));
                }
            }
        }
    }
}

#[test]
fn ignored_roles_and_whitespace_bodies_do_not_create_blocks_or_change_grouping() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.grouping.borrow_mut().append(
        &feed::Block::new(feed::Kind::Context, "context".into()),
        false,
    );
    for (role, text) in [
        ("system", "hidden system"),
        ("other", "hidden other"),
        ("user", " \n\t"),
        ("assistant", " \n\t"),
    ] {
        ui.message(
            1,
            Some(ev_protocol::Message {
                role: role.into(),
                text: text.into(),
                ..Default::default()
            }),
        )
        .unwrap();
    }
    for role in ["user", "assistant"] {
        ui.message(
            1,
            Some(ev_protocol::Message {
                role: role.into(),
                text: " \n\t".repeat(16 << 10),
                ..Default::default()
            }),
        )
        .unwrap();
    }
    assert!(ui.take_replay("s").is_empty());
    assert_eq!(
        ui.grouping.borrow_mut().append(
            &feed::Block::new(feed::Kind::Detail, "detail".into()),
            false
        ),
        "detail"
    );
    ui.tools = compact::Tools::new(false);
    ui.message(
        2,
        Some(ev_protocol::Message {
            role: "system".into(),
            text: "hidden".into(),
            attachments: vec![ev_protocol::Attachment::default()],
            tool_calls: vec![ev_protocol::ToolCall {
                name: "shell".into(),
                arguments: serde_json::json!({"command":"true"}),
                ..Default::default()
            }],
            ..Default::default()
        }),
    )
    .unwrap();
    let blocks = ui.take_replay("s");
    assert_eq!(blocks.len(), 2);
    assert_eq!(blocks[0].text, "  [1 attachment]");
    assert!(blocks.iter().all(|block| !block.text.contains("hidden")));
}

#[test]
fn public_progress_stays_with_tool_rows_and_the_answer_stands_apart() {
    let app = test_app();
    let mut ui = test_ui(&app);
    for (phase, text) in [
        ("commentary", "**Checking** the logs."),
        ("final_answer", "All clear."),
    ] {
        ui.message(
            1,
            Some(ev_protocol::Message {
                role: "assistant".into(),
                phase: phase.into(),
                text: text.into(),
                ..Default::default()
            }),
        )
        .unwrap();
        if phase == "commentary" {
            ui.emit("· read  sample.txt".into()).unwrap();
        }
    }
    let mut group = feed::Grouping::default();
    let blocks = ui.take_replay("s");
    let rows = blocks
        .iter()
        .map(|b| group.append_at(b, false, Some(40)))
        .collect::<Vec<_>>();
    assert_eq!(
        rows,
        [
            "• Checking the logs.",
            "· read  sample.txt",
            "\n  All clear."
        ]
    );
    let mut styled = feed::Grouping::default();
    assert!(
        styled
            .append_at(&blocks[0], true, Some(40))
            .starts_with("\x1b[90m•\x1b[0m ")
    );
    let mut raw = feed::Grouping::default();
    assert_eq!(raw.append(&blocks[0], false), "  **Checking** the logs.");
    assert_eq!(raw.append(&blocks[1], false), "\n· read  sample.txt");
}

#[test]
fn direct_notices_update_grouping_without_composer_redraw_reset() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.grouping.borrow_mut().append(
        &feed::Block::new(feed::Kind::Submission, "> human".into()),
        false,
    );
    ui.print("question").unwrap();
    assert_eq!(
        ui.grouping.borrow_mut().append(
            &feed::Block::new(feed::Kind::Detail, "option".into()),
            false
        ),
        "option"
    );
    // ordinary draft changes and redraw bookkeeping do not touch grouping.
    ui.draft.set("draft");
    ui.composer.replace(None);
    assert_eq!(
        ui.grouping.borrow_mut().append(
            &feed::Block::new(
                feed::Kind::Assistant {
                    source_bytes: 6,
                    commentary: false
                },
                "answer".into()
            ),
            false
        ),
        "\n  answer"
    );
    ui.update(Update::Follow(Signal::Reset)).unwrap();
    assert_eq!(
        ui.grouping
            .borrow_mut()
            .append(&feed::Block::new(feed::Kind::Detail, "next".into()), false),
        "next"
    );
}

#[test]
fn peer_mail_is_not_shown_as_the_persons_input() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.message(
        1,
        Some(ev_protocol::Message {
            role: "user".into(),
            mail: "m".into(),
            text: "[ev peer message m from session s on this machine]\nupdate".into(),
            ..ev_protocol::Message::default()
        }),
    )
    .unwrap();
    let replay = ui.replay.take_text("s");
    assert_eq!(replay.len(), 1);
    assert!(replay[0].starts_with("~ [ev peer message"), "{replay:?}");
}

#[test]
fn assistant_replay_formats_at_print_width_and_keeps_notices_outside_code() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.message(
        1,
        Some(ev_protocol::Message {
            role: "assistant".into(),
            text: format!("**ready** to test\n\n```rs\n{}", "a\n".repeat(9000)),
            attachments: vec![ev_protocol::Attachment::default()],
            ..Default::default()
        }),
    )
    .unwrap();
    let blocks = ui.take_replay("s");
    assert_eq!(blocks.len(), 1);
    let block = &blocks[0];
    let mut group = feed::Grouping::default();
    let printed = group.append_at(block, false, Some(14));
    assert!(printed.starts_with("  ready to\n  test\n\n  ┌ rs\n  │ a"));
    assert!(printed.ends_with("\n  [truncated]\n  [1\n  attachment]"));
    let raw = feed::Grouping::default().append(block, false);
    assert!(raw.starts_with("  **ready** to test\n  \n  ```rs\n  a"));
}

#[test]
fn expanded_replay_preserves_tool_payloads() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.tools = compact::Tools::new(false);
    ui.message(
        1,
        Some(ev_protocol::Message {
            role: "assistant".into(),
            text: "A short explanation.\nNext line.".into(),
            tool_calls: vec![ev_protocol::ToolCall {
                name: "shell".into(),
                arguments: serde_json::json!({"action":"run","command":"cargo test"}),
                ..ev_protocol::ToolCall::default()
            }],
            ..ev_protocol::Message::default()
        }),
    )
    .unwrap();
    ui.message(
        2,
        Some(ev_protocol::Message {
            role: "tool".into(),
            text: "test passed".into(),
            ..ev_protocol::Message::default()
        }),
    )
    .unwrap();
    assert_eq!(
        ui.replay.take_text("s"),
        vec![
            "A short explanation.\nNext line.",
            "$ cargo test",
            "  │ test passed"
        ]
    );
}

#[test]
fn compact_replay_keeps_nested_results_attachments_and_attention() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.message(
        1,
        Some(ev_protocol::Message {
            role: "assistant".into(),
            text: "Checking the file.".into(),
            tool_calls: vec![ev_protocol::ToolCall {
                id: "direct".into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path":"sample.txt"}),
            }],
            ..ev_protocol::Message::default()
        }),
    )
    .unwrap();
    ui.message(
        2,
        Some(ev_protocol::Message {
            role: "tool".into(),
            tool_call_id: "direct".into(),
            text: "private payload".into(),
            attachments: vec![ev_protocol::Attachment::default()],
            ..ev_protocol::Message::default()
        }),
    )
    .unwrap();
    for value in [
        serde_json::json!({"type":"codemode.call","codemode_call":{"parent":"program","call":{"id":"nested","name":"read_file","arguments":{"path":"nested.txt"}}}}),
        serde_json::json!({"type":"codemode.result","codemode_result":{"parent":"program","call":"nested","text":"private nested payload","interrupted":true,"attachments":[{}]}}),
    ] {
        let mut value = value;
        value["time"] = serde_json::json!("2026-10-30T00:00:00Z");
        ui.nested(serde_json::from_value(value).unwrap()).unwrap();
    }
    let replay = ui.replay.take_text("s");
    assert_eq!(replay.len(), 3, "{replay:?}");
    assert_eq!(replay[0], "Checking the file.");
    assert!(replay[1].contains("read") && replay[1].contains("sample.txt"));
    assert!(replay[1].ends_with("\n  [1 attachment]"));
    assert!(replay[2].starts_with("  ! read"), "{replay:?}");
    assert!(replay[2].contains("interrupted; outcome unknown"));
    assert!(replay[2].ends_with("  [1 attachment]"));
    assert!(!replay.join("\n").contains("private"));
    assert!(ui.approval.is_none() && ui.question.is_none());
}

#[test]
fn compact_program_rows_read_parent_first_in_replay() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.message(
        1,
        Some(ev_protocol::Message {
            role: "assistant".into(),
            tool_calls: vec![ev_protocol::ToolCall {
                id: "program".into(),
                name: ev_protocol::CODEMODE_TOOL.into(),
                arguments: serde_json::json!({"source":"(call \"read_file\" {\"path\":\"private\"})"}),
            }],
            ..ev_protocol::Message::default()
        }),
    )
    .unwrap();
    for mut value in [
        serde_json::json!({"type":"codemode.call","codemode_call":{"parent":"program","call":{"id":"nested","name":"read_file","arguments":{"path":"nested.txt"}}}}),
        serde_json::json!({"type":"codemode.result","codemode_result":{"parent":"program","call":"nested","text":"payload"}}),
    ] {
        value["time"] = serde_json::json!("2026-10-30T00:00:00Z");
        ui.nested(serde_json::from_value(value).unwrap()).unwrap();
    }
    ui.message(
        2,
        Some(ev_protocol::Message {
            role: "tool".into(),
            tool_call_id: "program".into(),
            text: "value".into(),
            ..ev_protocol::Message::default()
        }),
    )
    .unwrap();
    let replay = ui.replay.take_text("s");
    assert_eq!(replay.len(), 3, "{replay:?}");
    assert_eq!(replay[0], "λ program");
    assert!(replay[1].starts_with("  · read"), "{replay:?}");
    assert!(replay[2].starts_with("· program"), "{replay:?}");
    assert!(replay[2].ends_with("1 call"), "{replay:?}");
    assert!(!replay.join("\n").contains("private"), "{replay:?}");
}

#[test]
fn action_arguments_are_sanitized_after_layout() {
    let call = ev_protocol::ToolCall {
        name: "shell".into(),
        arguments: serde_json::json!({"command":"echo hi\u{1b}[2J\rspoof"}),
        ..ev_protocol::ToolCall::default()
    };
    assert_eq!(
        display_text(&feed::action(&call)),
        "$ echo hi\\u{1b}[2J\\u{d}spoof"
    );
}

#[test]
fn untrusted_output_cannot_insert_terminal_control_sequences() {
    assert_eq!(
        display_text("answer\x1b[2J\rnext\nline\u{202e}x\u{2028}y"),
        "answer\\u{1b}[2J\\u{d}next\nline\\u{202e}x\\u{2028}y"
    );
}

#[test]
fn a_burst_of_updates_paints_once_and_a_flood_still_paints() {
    let app = test_app();
    let mut ui = test_ui(&app);
    let (sender, queue) = mpsc::sync_channel(4 * BATCH);
    let status = |generation| {
        Envelope {
        generation,
        update: Update::Follow(Signal::Event(Box::new(
            serde_json::from_value(serde_json::json!({"type":"status","time":"2026-10-23T00:00:00Z","status":{"activity":"reading"}}))
                .unwrap(),
        ))),
    }
    };
    for _ in 0..2 * BATCH {
        sender.send(status(0)).unwrap();
    }
    assert_eq!(ui.batch(status(0), &queue).unwrap(), Paint::Soon);
    assert_eq!(ui.activity, "reading");
    assert_eq!(queue.try_iter().count(), BATCH + 1);
    // an earlier session's update changes nothing to paint.
    assert_eq!(ui.batch(status(7), &queue).unwrap(), Paint::Unchanged);
}

#[test]
fn a_new_turn_starts_without_activity_from_the_previous_turn_or_idle_children() {
    let app = test_app();
    for idle_child in [false, true] {
        let mut ui = test_ui(&app);
        ui.live = true;
        recorded_turn_endings(&mut ui, &[("interrupted", "")]);
        // the server can finish a turn without sending an empty status.
        ui.activity = "compacting".into();
        if idle_child {
            ui.event(serde_json::from_value(serde_json::json!({
                "time":"2026-10-23T00:00:00Z", "type":"child.activity",
                "child_activity":{"child":"worker","machine":"remote","tool":"read_file","hint":"old"}
            })).unwrap()).unwrap();
            assert!(ui.activity.contains("read_file"));
        }

        ui.event(
            serde_json::from_value(serde_json::json!({
                "seq":4,"time":"2026-10-23T00:00:00Z","type":TYPE_TURN_START,
                "turn_start":{"id":"next"}
            }))
            .unwrap(),
        )
        .unwrap();
        assert_eq!(ui.activity, "");

        ui.event(
            serde_json::from_value(serde_json::json!({
                "time":"2026-10-23T00:00:00Z","type":"status","status":{"activity":"reading"}
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(ui.status(90).contains("reading"));
    }
}

#[test]
fn streamed_changes_paint_once_a_frame_and_input_paints_at_once() {
    let start = Instant::now();
    let at = |millis| start + Duration::from_millis(millis);
    let mut pacer = Pacer::default();
    assert_eq!(pacer.wait(at(0)), None);
    assert!(pacer.paint(Paint::Soon, at(0)));
    // changes inside the frame wait for its end.
    assert!(!pacer.paint(Paint::Soon, at(5)));
    assert!(!pacer.paint(Paint::Soon, at(9)));
    assert_eq!(pacer.wait(at(10)), Some(Duration::from_millis(6)));
    assert!(!pacer.paint(Paint::Unchanged, at(15)));
    assert!(pacer.paint(Paint::Unchanged, at(16)));
    assert_eq!(pacer.wait(at(16)), None);
    assert!(!pacer.paint(Paint::Unchanged, at(40)));
    // input paints at once and starts a new frame.
    assert!(!pacer.paint(Paint::Soon, at(20)));
    assert!(pacer.paint(Paint::Now, at(21)));
    assert_eq!(pacer.wait(at(21)), None);
    assert!(!pacer.paint(Paint::Soon, at(30)));
    assert!(pacer.paint(Paint::Soon, at(37)));
}

#[test]
fn the_terminal_reader_stops_while_the_queue_is_full() {
    let (sender, _queue) = mpsc::sync_channel(1);
    sender
        .send(Envelope {
            generation: 0,
            update: Update::Closed,
        })
        .unwrap();
    let reader = Reader::start(sender, Arc::default());
    std::thread::sleep(READ_POLL);
    let started = std::time::Instant::now();
    drop(reader);
    assert!(started.elapsed() < 10 * READ_POLL);
}

#[test]
fn a_long_command_leaves_what_is_pending_in_the_status() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    accepted_input(&mut ui, "pending steer");
    ui.turn = "turn".into();
    ui.planning = true;
    ui.tools.start(
        "",
        &ev_protocol::ToolCall {
            id: "call".into(),
            name: "shell".into(),
            arguments: serde_json::json!({"action":"run","command":"sleep 25; echo ".to_owned() + &"long".repeat(40)}),
        },
        80,
    );
    let at_80 = |ui: &Ui<'_>| editor::Layout::new(&ui.draft, "> ", &ui.status(80), 80, 24).status;
    let status = at_80(&ui);
    assert!(status.contains("1 queued"), "{status}");
    assert!(status.contains("planning"), "{status}");
    assert!(status.contains("run sleep 25"), "{status}");
    // a subagent's activity names its hint, which is as long as a command.
    ui.tools.clear();
    ui.activity = format!(
        "subagent on this machine: shell (done) {}",
        "long".repeat(40)
    );
    let status = at_80(&ui);
    assert!(status.contains("1 queued"), "{status}");
}

#[test]
fn streamed_prose_starts_on_a_word_when_the_preview_scrolls() {
    let line = "explaining the next step";
    for columns in 18..=24 {
        assert_eq!(stream_preview(line, columns, false, 0), "[the next step] ");
    }
    assert_eq!(
        stream_preview(line, 39, false, 1),
        "[1 queued; explaining the next step] "
    );
    let tail = "last few words ".repeat(4);
    let long = format!("{} {tail}", "introductory".repeat(2));
    assert_eq!(
        stream_preview(&long, 90, false, 0),
        format!("[{}] ", tail.trim_end())
    );
    // keep useful context when the only boundary is near the right edge.
    assert_eq!(
        stream_preview("some/long/unbroken/path.rs ok", 20, false, 0),
        "[oken/path.rs ok] "
    );
}

#[test]
fn streamed_preview_is_bounded_by_characters_and_last_line() {
    let preview = |text: &str| stream_preview(text, 80, false, 0);
    assert_eq!(preview(&format!("e{}", "\u{301}".repeat(72))), "");
    assert_eq!(preview(&format!("e{}old", "\u{301}".repeat(72))), "[old] ");
    let controls = format!("{}tail", "\0".repeat(72));
    let status = stream_preview(&controls, 400, false, 0);
    let layout = editor::Layout::new(&editor::Draft::default(), "> ", &status, 400, 24);
    assert!(layout.status.ends_with("tail]"), "{}", layout.status);
    assert_eq!(preview("first\nsecond"), "[second] ");
    assert_eq!(preview("first\n"), "[first] ");
    assert_eq!(preview("first\nsecond\n  "), "[second] ");
    assert_eq!(preview(&" ".repeat(500)), "");
    assert_eq!(preview(""), "");
    assert_eq!(preview(&"é".repeat(100)), format!("[{}] ", "é".repeat(72)));
    assert_eq!(stream_preview("old 界new", 10, false, 0), "[界new] ");
    assert_eq!(
        stream_preview("old 界new", 21, true, 0),
        "[observing; 界new] "
    );
}

fn planning_client() -> (Client, std::thread::JoinHandle<Input>) {
    use std::io::{BufRead as _, Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "test-client",
    );
    let worker = std::thread::spawn(move || {
        let mut posts = Vec::new();
        while posts.len() < 7 {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let response = if head.starts_with("GET ") {
                assert!(posts.is_empty(), "retry must not fetch a newer snapshot");
                Some((
                    "200 OK",
                    r##"{"path":".ev.local/plans/abc.md","content":"# Accepted","version":"v1"}"##,
                ))
            } else {
                assert!(head.starts_with("POST /v1/sessions/abc/commands "));
                posts.push(body);
                // Two uncertain attempts exhaust their transport retries.
                match posts.len() {
                    4..=6 => Some((
                        "503 Service Unavailable",
                        r#"{"code":"unavailable","error":"storage outcome unresolved"}"#,
                    )),
                    7 => Some((
                        "409 Conflict",
                        r#"{"code":"conflict","error":"review again"}"#,
                    )),
                    _ => None,
                }
            };
            if let Some((status, body)) = response {
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        }
        assert!(posts.iter().all(|p| p == &posts[0]));
        let command: serde_json::Value = serde_json::from_slice(&posts[0]).unwrap();
        assert_eq!(command["expected_incarnation"], "fixture");
        serde_json::from_slice::<Input>(&posts[0]).unwrap()
    });
    (client, worker)
}

#[test]
fn planning_command_retries_exact_snapshot_then_releases_definitive_refusal() {
    for legacy in [false, true] {
        let (client, worker) = planning_client();
        let app = test_app();
        let (sender, updates) = mpsc::sync_channel(64);
        let mut ui = Ui::new(
            &app,
            client,
            test_session(),
            Args::default(),
            String::new(),
            sender,
        );
        ui.state.planning = Some(ev_protocol::PlanningState {
            enabled: true,
            path: ".ev.local/plans/abc.md".into(),
            proposal: Some(ev_protocol::PlanProposal {
                version: "v1".into(),
            }),
        });
        ui.live = true;
        ui.controller = "test-client".into();
        if legacy {
            ui.retry_input = Some(Input {
                id: ev_client::new_input_id(),
                text: ev_protocol::IMPLEMENT_PLAN_TEXT.into(),
                mode: "steer".into(),
                implementation: Some(ev_protocol::PlanImplementation {
                    goal: false,
                    version: "v1".into(),
                    content: "# Accepted".into(),
                }),
                ..Default::default()
            });
        }
        ui.send_line("/plan implement".into(), "steer").unwrap();
        ui.draft.set("revise this instead");
        ui.send_line("revise this instead".into(), "steer").unwrap();
        assert_eq!(
            &*ui.draft, "revise this instead",
            "pending handoff must block ordinary input"
        );
        while ui.implementation_pending {
            ui.receive(updates.recv_timeout(Duration::from_secs(5)).unwrap())
                .unwrap();
        }
        assert_eq!(
            ui.retry_input
                .as_ref()
                .unwrap()
                .implementation
                .as_ref()
                .unwrap()
                .version,
            "v1"
        );
        let attempted = ui.retry_input.clone().unwrap();
        assert_eq!(attempted.implementation.as_ref().unwrap().goal, !legacy);
        ui.send_line("revise this instead".into(), "steer").unwrap();
        assert_eq!(
            &*ui.draft, "revise this instead",
            "uncertain handoff must block ordinary input"
        );
        assert_eq!(ui.retry_input.as_ref(), Some(&attempted));
        ui.draft.clear();
        ui.state
            .planning
            .as_mut()
            .unwrap()
            .proposal
            .as_mut()
            .unwrap()
            .version = "v2".into();
        ui.send_line("/plan implement".into(), "steer").unwrap();
        while ui.implementation_pending {
            ui.receive(updates.recv_timeout(Duration::from_secs(5)).unwrap())
                .unwrap();
        }
        assert_eq!(
            ui.retry_input.as_ref(),
            Some(&attempted),
            "unavailable is not a definitive refusal"
        );
        ui.send_line("/plan implement".into(), "steer").unwrap();
        while ui.implementation_pending {
            ui.receive(updates.recv_timeout(Duration::from_secs(5)).unwrap())
                .unwrap();
        }
        assert_eq!(
            ui.retry_input.as_ref(),
            Some(&attempted),
            "a later refusal cannot resolve an earlier lost reply"
        );
        assert_implementation_forget(&mut ui, &attempted);
        assert_eq!(
            worker.join().unwrap().implementation.unwrap().content,
            "# Accepted"
        );
    }
}

fn assert_implementation_forget(ui: &mut Ui<'_>, attempted: &Input) {
    ui.send_line("/plan implement forget".into(), "steer")
        .unwrap();
    assert_eq!(
        ui.retry_input.as_ref(),
        Some(attempted),
        "first forget warns before abandoning"
    );
    ui.send_line("/status".into(), "steer").unwrap();
    ui.send_line("/plan implement forget".into(), "steer")
        .unwrap();
    assert_eq!(
        ui.retry_input.as_ref(),
        Some(attempted),
        "another action cancels confirmation"
    );
    ui.send_line("/plan implement forget".into(), "steer")
        .unwrap();
    assert!(
        ui.retry_input.is_none(),
        "second forget deliberately abandons the retry"
    );
}

/// A server that answers one command and optionally a catalog lookup.
fn one_command(
    status: &'static str,
    body: &'static str,
    catalog: Option<&'static str>,
) -> (Client, std::thread::JoinHandle<serde_json::Value>) {
    use std::io::{BufRead as _, Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "test-client",
    );
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = n.trim().parse().unwrap();
            }
        }
        let mut command = vec![0; length];
        reader.read_exact(&mut command).unwrap();
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        if let Some(catalog) = catalog {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("GET /v1/models "), "{line}");
            while line != "\r\n" {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{catalog}",
                catalog.len()
            )
            .unwrap();
        }
        serde_json::from_slice(&command).unwrap()
    });
    (client, worker)
}

#[test]
fn settings_acknowledgement_waits_for_the_journal() {
    let app = test_app();
    let (client, worker) = one_command(
        "200 OK",
        r#"{"seq":2}"#,
        Some(r#"{"models":["fixture-model"]}"#),
    );
    let (sender, updates) = mpsc::sync_channel(64);
    let mut ui = Ui::new(
        &app,
        client,
        test_session(),
        Args::default(),
        String::new(),
        sender,
    );
    ui.event(
        serde_json::from_value(serde_json::json!({
            "seq":1,"time":"2026-10-23T00:00:00Z","type":"session",
            "session":{"id":"abc","cwd":"/tmp","settings":{"model":"fixture-model"}}
        }))
        .unwrap(),
    )
    .unwrap();
    ui.live = true;
    ui.controller = "test-client".into();
    ui.send_line("/model bogus-model".into(), "steer").unwrap();

    // the request completed, but the test still holds back the settings record.
    let notice = updates.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        !matches!(notice.update, Update::Print(_)),
        "printed the acknowledgement before applying the settings record"
    );
    ui.receive(notice).unwrap();
    assert_eq!(ui.state.session.settings.model, "fixture-model");
    let notice = ui.settings_notices.front().unwrap();
    assert_eq!(notice.seq, 2);
    assert!(notice.applies.contains("model bogus-model applies"));
    assert!(notice.applies.contains("the catalog lists fixture-model"));
    let command = worker.join().unwrap();
    assert_eq!(command["type"], "settings.change");
    assert_eq!(command["model"], "bogus-model");
    ui.update(Update::Follow(Signal::Event(
        serde_json::from_value(serde_json::json!({
            "seq":2,"time":"2026-10-23T00:00:00Z","type":"settings",
            "settings":{"model":"bogus-model"}
        }))
        .unwrap(),
    )))
    .unwrap();
    assert_eq!(ui.state.session.settings.model, "bogus-model");
    assert!(ui.settings_notices.is_empty());
}

#[test]
fn a_late_settings_receipt_reports_supersession() {
    const CHILD: &str = "EV_SETTINGS_RECEIPT_TEST_CHILD";
    if std::env::var_os(CHILD).is_none() {
        // keep using the loaded test image if a concurrent build replaces its path.
        #[cfg(target_os = "linux")]
        let executable = std::path::PathBuf::from("/proc/self/exe");
        #[cfg(not(target_os = "linux"))]
        let executable = std::env::current_exe().unwrap();
        let output = std::process::Command::new(&executable)
            .args([
                "--exact",
                "terminal::tests::a_late_settings_receipt_reports_supersession",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()
            .unwrap_or_else(|error| panic!("could not run {}: {error}", executable.display()));
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}\n{:?}", output.stderr);
        assert!(!stdout.contains("model chosen applies"), "{stdout}");
        assert!(stdout.contains("superseded by newer settings"), "{stdout}");
        assert!(stdout.contains("ev: model: later"), "{stdout}");
        assert!(
            stdout.contains("check the current settings after replay"),
            "{stdout}"
        );
        assert!(!stdout.contains("pre-reset receipt applies"), "{stdout}");
        return;
    }

    let app = test_app();
    let (client, worker) = one_command("200 OK", r#"{"seq":2}"#, Some("{}"));
    let (sender, updates) = mpsc::sync_channel(64);
    let mut ui = Ui::new(
        &app,
        client,
        test_session(),
        Args::default(),
        String::new(),
        sender,
    );
    let session = serde_json::json!({
        "seq":1,"time":"2026-10-23T00:00:00Z","type":"session",
        "session":{"id":"abc","cwd":"/tmp","settings":{}}
    });
    let chosen = serde_json::json!({
        "seq":2,"time":"2026-10-23T00:00:00Z","type":"settings","settings":{"model":"chosen"}
    });
    let later = serde_json::json!({
        "seq":3,"time":"2026-10-23T00:00:00Z","type":"settings","settings":{"model":"later"}
    });
    ui.event(serde_json::from_value(session.clone()).unwrap())
        .unwrap();
    ui.live = true;
    ui.send_line("/model chosen".into(), "steer").unwrap();
    let receipt = updates.recv_timeout(Duration::from_secs(5)).unwrap();
    // keep the receipt off the terminal loop until both journal records land.
    for event in [chosen.clone(), later] {
        ui.event(serde_json::from_value(event).unwrap()).unwrap();
    }
    ui.receive(receipt).unwrap();
    assert_eq!(worker.join().unwrap()["model"], "chosen");
    ui.send_line("/model".into(), "steer").unwrap();

    let old_history = ui.settings_history;
    ui.update(Update::Follow(Signal::Reset)).unwrap();
    for event in [session, chosen] {
        ui.event(serde_json::from_value(event).unwrap()).unwrap();
    }
    // the same sequence and value in the replay cannot confirm an old receipt.
    ui.update(Update::SettingsAccepted {
        history: old_history,
        notice: SettingsNotice {
            seq: 2,
            change: ev_protocol::command::Configure {
                model: "chosen".into(),
                ..Default::default()
            },
            applies: "pre-reset receipt applies".into(),
        },
    })
    .unwrap();
}

#[test]
fn settings_notices_compare_the_requested_fields() {
    let settings = ev_protocol::Settings {
        provider: "current-provider".into(),
        model: "current-model".into(),
        effort: "high".into(),
        ..Default::default()
    };
    for (change, applies) in [
        (serde_json::json!({"provider":"old-provider"}), false),
        (serde_json::json!({"model":"old-model"}), false),
        (serde_json::json!({"effort":"low"}), false),
        (
            serde_json::json!({"provider":"current-provider","model":"old-model"}),
            false,
        ),
        (serde_json::json!({"provider":"current-provider"}), true),
        (serde_json::json!({"model":"current-model"}), true),
        (serde_json::json!({"effort":"high"}), true),
    ] {
        let notice = SettingsNotice {
            seq: 1,
            change: serde_json::from_value(change.clone()).unwrap(),
            applies: "applies with catalog warning".into(),
        };
        assert_eq!(
            notice.message(&settings),
            if applies {
                "applies with catalog warning"
            } else {
                "ev: settings change accepted and superseded by newer settings"
            },
            "{change}"
        );
    }
}

#[test]
fn compact_sends_a_compaction_request_and_prints_a_refusal() {
    let app = test_app();
    let (client, worker) = one_command(
        "409 Conflict",
        r#"{"code":"conflict","error":"the conversation is too short to compact yet"}"#,
        None,
    );
    let (sender, updates) = mpsc::sync_channel(64);
    let mut ui = Ui::new(
        &app,
        client,
        test_session(),
        Args::default(),
        String::new(),
        sender,
    );
    ui.live = true;
    ui.controller = "test-client".into();
    ui.draft.set("/compact");
    ui.send_line("/compact".into(), "steer").unwrap();
    assert_eq!(&*ui.draft, "");
    let command = worker.join().unwrap();
    assert_eq!(command["type"], "input.submit");
    assert_eq!(command["compact"], true);
    assert_eq!(command["mode"], "queue");
    assert!(command.get("text").is_none_or(|text| text == ""));
    ui.receive(updates.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    // a refusal is said; nothing waits to be retried.
    assert!(ui.retry_input.is_none());
}

#[test]
fn a_compaction_request_is_shown_as_compaction_not_a_discard() {
    let app = test_app();
    let mut ui = test_ui(&app);
    let first: Event = serde_json::from_value(serde_json::json!({"seq":1,"time":"2026-10-23T00:00:00Z","type":"session","session":{"id":"abc","cwd":"/tmp","settings":{}}})).unwrap();
    ui.apply_history(&first).unwrap();
    for event in [
        serde_json::json!({"seq":2,"time":"2026-10-23T00:00:00Z","type":"input","input":{"id":"stable","mode":"queue","compact":true}}),
        serde_json::json!({"seq":3,"time":"2026-10-23T00:00:00Z","type":"turn.start","turn_start":{"id":"t"}}),
        serde_json::json!({"seq":4,"time":"2026-10-23T00:00:00Z","type":"discard","discard":{"input":"stable","reason":"compaction requested"}}),
        serde_json::json!({"seq":5,"time":"2026-10-23T00:00:00Z","type":"compact","compact":{"start":0,"summary":"earlier"}}),
    ] {
        ui.event(serde_json::from_value(event).unwrap()).unwrap();
    }
    let shown = ui.replay.take_text("abc").join("\n");
    assert!(
        shown.contains("ev: compacting earlier messages for the model"),
        "{shown}"
    );
    assert!(
        shown.contains("ev: earlier messages compacted for the model"),
        "{shown}"
    );
    assert!(!shown.contains("discarded"), "{shown}");
}

#[test]
fn a_compaction_request_that_never_ran_is_said_as_a_discard() {
    let app = test_app();
    let mut ui = test_ui(&app);
    let first: Event = serde_json::from_value(serde_json::json!({"seq":1,"time":"2026-10-23T00:00:00Z","type":"session","session":{"id":"abc","cwd":"/tmp","settings":{}}})).unwrap();
    ui.apply_history(&first).unwrap();
    for event in [
        serde_json::json!({"seq":2,"time":"2026-10-23T00:00:00Z","type":"input","input":{"id":"stable","mode":"queue","compact":true}}),
        serde_json::json!({"seq":3,"time":"2026-10-23T00:00:00Z","type":"discard","discard":{"input":"stable","reason":"discarded by user"}}),
    ] {
        ui.event(serde_json::from_value(event).unwrap()).unwrap();
    }
    let shown = ui.replay.take_text("abc").join("\n");
    assert!(
        shown.contains("ev: discarded \"/compact\": discarded by user"),
        "{shown}"
    );
    assert!(!shown.contains("compacting"), "{shown}");
}

#[test]
fn a_recorded_direct_shell_command_shows_its_stdout_once_in_the_compact_feed() {
    use serde_json::json;
    let app = test_app();
    let mut ui = test_ui(&app);
    let input = "1234567890abcdef1234567890abcdef";
    let call = format!("human-shell-{input}");
    let command = "printf 'value-%s\\n' 270";
    for (seq, mut event) in [
        json!({"type":"session","session":{"id":"abc","cwd":"/work"}}),
        json!({"type":"input","input":{"id":input,"text":command,"mode":"queue","from":"human_shell"}}),
        json!({"type":"turn.start","turn_start":{"id":"turn","human_shell":true}}),
        json!({"type":"discard","discard":{"input":input,"reason":ev_protocol::HUMAN_SHELL_CONSUMED}}),
        json!({"type":"message","message":{"role":"assistant","human_shell":true,"tool_calls":[{"id":call,"name":"shell","arguments":{"action":"run","command":command}}]}}),
        json!({"type":"message","message":{"role":"tool","human_shell":true,"tool_call_id":call,
            "text":json!({"id":"sh1","output":"value-270\n","exit_code":0,"running":false}).to_string(),
            "facts":{"shell":{"id":"sh1","exit_code":0,"output_bytes":10,"output_lines":1}}}}),
    ].into_iter().enumerate() {
        event["seq"] = json!(seq + 1);
        event["time"] = json!("2026-10-23T00:00:00Z");
        ui.event(serde_json::from_value(event).unwrap()).unwrap();
    }
    let feed = ui.replay.take_text("abc").join("\n");
    assert_eq!(feed.matches("value-270").count(), 1, "{feed}");
    assert!(feed.contains(command), "{feed}");
    assert!(!feed.contains("discarded"), "{feed}");
}

#[test]
fn an_unstarted_human_shell_and_an_ordinary_discard_remain_visible() {
    use serde_json::json;
    let app = test_app();
    for (from, reason) in [
        (
            ev_protocol::INPUT_FROM_HUMAN_SHELL,
            ev_protocol::HUMAN_SHELL_UNSTARTED,
        ),
        ("", ev_protocol::HUMAN_SHELL_CONSUMED),
    ] {
        let mut ui = test_ui(&app);
        for (seq, mut event) in [
            json!({"type":"session","session":{"id":"abc","cwd":"/work"}}),
            json!({"type":"input","input":{"id":"i","text":"example","mode":"queue","from":from}}),
            json!({"type":"discard","discard":{"input":"i","reason":reason}}),
        ]
        .into_iter()
        .enumerate()
        {
            event["seq"] = json!(seq + 1);
            event["time"] = json!("2026-10-23T00:00:00Z");
            ui.event(serde_json::from_value(event).unwrap()).unwrap();
        }
        let shown = ui.replay.take_text("abc").join("\n");
        assert!(
            shown.contains(&format!("ev: discarded \"example\": {reason}")),
            "{shown}"
        );
    }
}

#[test]
fn guarded_input_retries_the_selected_incarnation_and_keeps_the_draft() {
    let (_dir, listener, client) = socket_client();
    let app = test_app();
    let (sender, received) = mpsc::sync_channel(16);
    let mut ui = Ui::new(
        &app,
        client,
        serde_json::from_value(serde_json::json!({"id":"abc","cwd":"/tmp","status":"idle","updated":"2026-10-23T00:00:00Z","incarnation":"old"})).unwrap(),
        Args::default(), String::new(), sender,
    );
    ui.draft.set("keep me");
    ui.submit("keep me", Delivery::Queue).unwrap();
    let (mut first, body) = request_json(&listener, "POST /v1/sessions/abc/commands");
    assert_eq!(body["expected_incarnation"], "old");
    let reply =
        r#"{"code":"conflict","reason":"input_incarnation_mismatch","error":"session changed"}"#;
    respond(&mut first, "409 Conflict", reply);
    drop(first);
    ui.receive(received.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    assert_eq!(&*ui.draft, "keep me");
    ui.session.incarnation = Some("replacement".into());
    ui.submit("keep me", Delivery::Queue).unwrap();
    let (mut second, retried) = request_json(&listener, "POST /v1/sessions/abc/commands");
    assert_eq!(retried, body);
    respond(&mut second, "409 Conflict", reply);
    drop(second);
    ui.receive(received.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    assert_eq!(&*ui.draft, "keep me");
}

#[test]
fn a_session_without_an_incarnation_cannot_borrow_one_from_replay() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.session.incarnation = None;
    ui.draft.set("my draft");
    ui.submit("my draft", Delivery::Queue).unwrap();
    assert_eq!(&*ui.draft, "my draft");
    assert_eq!(ui.unconfirmed, []);
    ui.draft.clear();
    assert!(!ui.queue_message("initial prompt", Delivery::Queue).unwrap());
    assert_eq!(&*ui.draft, "initial prompt");
    ui.state.session.incarnation = Some("replayed".into());
    assert!(ui.input_guard(None).is_err());
}

#[test]
fn a_reconnected_peer_must_advertise_guarded_input_before_writes_resume() {
    let (_dir, listener, client) = socket_client();
    let app = test_app();
    let (sender, updates) = mpsc::sync_channel(16);
    let mut ui = Ui::new(
        &app,
        client,
        test_session(),
        Args::default(),
        String::new(),
        sender,
    );
    ui.live = true;
    ui.last_message = 1;
    ui.update(Update::Follow(Signal::Lost("cut".into())))
        .unwrap();
    ui.update(Update::Follow(Signal::Connected)).unwrap();
    ui.update(Update::InputCapabilities(0, Ok(()))).unwrap();
    assert!(!ui.input_capability_ready);
    let mut request = crate::test_http::accept(&listener, "GET /v1/info");
    let response = r#"{"api":10}"#;
    respond(&mut request, "200 OK", response);
    drop(request);
    let failed = updates.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(
        &failed.update,
        Update::InputCapabilities(_, Err(_))
    ));
    ui.receive(failed).unwrap();
    ui.go_live(None).unwrap();
    for line in [
        "keep me",
        "/compact",
        "/plan on",
        "/model next",
        "/fork test",
        "/new",
    ] {
        ui.draft.set(line);
        ui.send_line(line.into(), "queue").unwrap();
        assert_eq!(&*ui.draft, line);
    }
    assert!(!ui.transition && ui.unconfirmed.is_empty());
    let report = ui.reporter();
    ui.action(Lane::Normal, move |_, _| {
        report(Update::Print("done".into()));
        Ok(None)
    });
    assert!(matches!(
        drained(&ui, &listener, &updates).update,
        Update::Print(_)
    ));
}

#[test]
fn guarded_fork_retry_refuses_a_replaced_target() {
    let (_dir, listener, client) = socket_client();
    let app = test_app();
    let (sender, received) = mpsc::sync_channel(16);
    let mut ui = Ui::new(&app, client,
        serde_json::from_value(serde_json::json!({"id":"abc","cwd":"/tmp","status":"idle","updated":"2026-10-23T00:00:00Z","incarnation":"source"})).unwrap(),
        Args::default(), String::new(), sender);
    ui.live = true;
    ui.last_message = 1;
    ui.send_line("/fork hello".into(), "queue").unwrap();
    let (mut fork, body) = request_json(&listener, "POST /v1/sessions/abc/forks");
    assert_eq!(body["expected_incarnation"], "source");
    let target = body["id"].as_str().unwrap().to_owned();
    let fork_info = |incarnation| {
        serde_json::json!({"id":target,"cwd":"/tmp","status":"idle","updated":"2026-10-23T00:00:00Z","incarnation":incarnation}).to_string()
    };
    respond(&mut fork, "200 OK", &fork_info("first"));
    drop(fork);
    let route = format!("POST /v1/sessions/{target}/commands");
    let (mut claim, claim_body) = request_json(&listener, &route);
    assert_eq!(claim_body["expected_incarnation"], "first");
    respond(
        &mut claim,
        "409 Conflict",
        r#"{"code":"conflict","error":"changed"}"#,
    );
    drop(claim);
    ui.receive(received.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    ui.session.incarnation = Some("replacement-source".into());
    ui.send_line("/fork hello".into(), "queue").unwrap();
    let (mut retry, body) = request_json(&listener, "POST /v1/sessions/abc/forks");
    assert_eq!(body["id"], target);
    assert_eq!(body["expected_incarnation"], "source");
    respond(&mut retry, "200 OK", &fork_info("replacement"));
    drop(retry);
    ui.receive(received.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    assert!(ui.fork_attempt.is_some());
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn setup_commands_use_the_selected_incarnation() {
    for (line, kind, observer, models) in [
        ("hello", "control.claim", true, false),
        ("/plan on", "planning.set", false, false),
        ("/model chosen", "settings.change", false, true),
        ("/effort high", "settings.change", false, true),
        ("/provider test model", "settings.change", false, true),
    ] {
        let app = test_app();
        let (client, worker) = one_command("200 OK", "{}", models.then_some("{}"));
        let (sender, _updates) = mpsc::sync_channel(8);
        let info = serde_json::from_value(serde_json::json!({"id":"abc","cwd":"/tmp","status":"idle","updated":"2026-10-23T00:00:00Z","incarnation":"selected"})).unwrap();
        let mut ui = Ui::new(&app, client, info, Args::default(), String::new(), sender);
        ui.live = true;
        ui.controller = if observer { "other" } else { "test-client" }.into();
        ui.draft.set(line);
        ui.send_line(line.into(), "queue").unwrap();
        let body = worker.join().unwrap();
        assert_eq!(body["type"], kind, "{line}");
        assert_eq!(
            body.get("expected_incarnation")
                .and_then(serde_json::Value::as_str),
            Some("selected"),
            "{line}"
        );
        if observer {
            assert_eq!(&*ui.draft, line);
        }
    }
}

#[test]
fn setup_target_claims_use_the_returned_incarnation() {
    let app = test_app();
    let (client, worker) = one_command("200 OK", "{}", None);
    let (sender, received) = mpsc::sync_channel(8);
    let mut ui = Ui::new(&app, client, serde_json::from_value(serde_json::json!({"id":"old","cwd":"/","status":"idle","updated":"2026-10-23T00:00:00Z","incarnation":"old"})).unwrap(), Args::default(), String::new(), sender);
    let target: SessionInfo = serde_json::from_value(serde_json::json!({"id":"new","cwd":"/","status":"idle","updated":"2026-10-23T00:00:00Z","incarnation":"target"})).unwrap();
    ui.navigate(move |_, _| Ok(Some(target))).unwrap();
    let body = worker.join().unwrap();
    assert_eq!(body["type"], "control.claim");
    assert_eq!(
        body.get("expected_incarnation")
            .and_then(serde_json::Value::as_str),
        Some("target")
    );
    assert!(matches!(
        received
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .update,
        Update::Finished(_)
    ));
}

#[test]
fn stale_input_guards_are_pruned_but_uncertain_inputs_remain() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.unconfirmed.push(("uncertain".into(), "text".into()));
    ui.input_guards.insert("uncertain".into(), "old".into());
    for index in 0..100 {
        let id = format!("refused-{index}");
        ui.input_guards.insert(id.clone(), "old".into());
        ui.failed(
            &Error::Client(ev_client::Error::Refused {
                status: 409,
                code: "conflict".into(),
                text: "refused".into(),
                reason: None,
            }),
            Failure::Input(Box::new(Input {
                id,
                text: "text".into(),
                ..Default::default()
            })),
        )
        .unwrap();
    }
    assert_eq!(ui.input_guards.len(), 2);
    assert_eq!(ui.input_guards["uncertain"], "old");
}

#[test]
fn queued_setup_does_not_run_after_connection_loss() {
    let (_dir, listener, client) = socket_client();
    let app = test_app();
    let (sender, received) = mpsc::sync_channel(8);
    let mut ui = Ui::new(
        &app,
        client,
        test_session(),
        Args::default(),
        String::new(),
        sender,
    );
    ui.live = true;
    let (started, wait) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    assert!(
        ui.schedule(Lane::Normal, Failure::Report, move |_, _| {
            started.send(()).unwrap();
            gate.recv().unwrap();
            Ok(None)
        })
        .is_ok()
    );
    wait.recv_timeout(Duration::from_secs(5)).unwrap();
    let queued = ["/plan on", "/goal first"];
    for line in queued {
        ui.send_line(line.into(), "queue").unwrap();
    }
    ui.update(Update::Follow(Signal::Lost("fixture".into())))
        .unwrap();
    release.send(()).unwrap();
    let _ = received.recv_timeout(Duration::from_secs(5)).unwrap();
    for line in queued {
        let completion = received.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(
                completion.update,
                Update::Finished(Completion {
                    result: Err(Error::Message(_)),
                    ..
                })
            ),
            "{line}"
        );
    }
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn newer_plan_selection_cannot_release_draft_on_older_receipt() {
    for outcome in ["refused", "lost", "accepted"] {
        let app = test_app();
        let mut ui = test_ui(&app);
        let (reports, updates) = mpsc::sync_channel(8);
        ui.requests = Requests::new(reports, ui.current_generation.clone());
        for (seq, kind, payload) in [
            (1, "session", serde_json::json!({"id":"abc","cwd":"/tmp"})),
            (2, "turn.start", serde_json::json!({"id":"turn-a"})),
        ] {
            let mut event =
                serde_json::json!({"seq":seq,"time":"2026-10-23T00:00:00Z","type":kind});
            event[kind.replace('.', "_")] = payload;
            ui.event(serde_json::from_value(event).unwrap()).unwrap();
        }
        ui.live = true;
        ui.lineage = Some("journal".into());
        ui.update(Update::PlanningAccepted(
            ev_protocol::command::Accepted {
                seq: 3,
                lineage: Some("journal".into()),
                ..Default::default()
            },
            true,
        ))
        .unwrap();
        assert!(ui.planning_receipt.is_some());
        ui.send_line("/plan off".into(), "steer").unwrap();
        assert!(ui.planning_waiting);
        ui.recover_draft("draft");
        ui.send_line("draft".into(), "steer").unwrap();
        ui.update(Update::Follow(Signal::Event(Box::new(serde_json::from_str(r#"{"seq":3,"time":"2026-10-23T00:00:00Z","type":"planning","planning":{"enabled":true}}"#).unwrap())))).unwrap();
        assert!(
            ui.unconfirmed.is_empty(),
            "older receipt must not release the draft"
        );
        assert_eq!(&*ui.draft, "draft");
        if outcome == "accepted" {
            ui.update(Update::PlanningAccepted(
                ev_protocol::command::Accepted {
                    seq: 4,
                    lineage: Some("journal".into()),
                    ..Default::default()
                },
                false,
            ))
            .unwrap();
            assert_eq!(ui.unconfirmed.len(), 1);
            assert_eq!(&*ui.draft, "");
        } else {
            let error = if outcome == "refused" {
                Error::Client(ev_client::Error::Refused {
                    status: 409,
                    code: "conflict".into(),
                    text: "refused".into(),
                    reason: None,
                })
            } else {
                Error::Message("reply lost".into())
            };
            ui.failed(&error, Failure::Planning).unwrap();
            assert_eq!(ui.unconfirmed, []);
            assert_eq!(&*ui.draft, "draft");
        }
        drop(ui);
        drop(updates);
    }
}

#[test]
fn uncertain_input_never_changes_intent_under_a_fresh_id() {
    for (original_mode, turn, requested) in [
        ("queue", None, Delivery::Steer),
        ("steer", Some("turn-a"), Delivery::Queue),
    ] {
        let app = test_app();
        let mut ui = test_ui(&app);
        let (reports, updates) = mpsc::sync_channel(8);
        ui.requests = Requests::new(reports, ui.current_generation.clone());
        ui.turn = "turn-a".into();
        let original = Input {
            id: "old-id".into(),
            text: "draft".into(),
            mode: original_mode.into(),
            turn: turn.map(Into::into),
            ..Default::default()
        };
        ui.unconfirmed
            .push((original.id.clone(), original.text.clone()));
        ui.failed(
            &Error::Message("reply lost".into()),
            Failure::Input(Box::new(original.clone())),
        )
        .unwrap();
        assert!(
            !ui.queue_message("draft", requested.clone()).unwrap(),
            "cross-intent send must be held"
        );
        assert_eq!(ui.retry_input.as_ref(), Some(&original));
        assert_eq!(ui.unconfirmed.len(), 1);
        let retry_mode = if turn.is_some() {
            Delivery::Steer
        } else {
            Delivery::Queue
        };
        assert!(ui.queue_message("draft", retry_mode).unwrap());
        let Update::Finished(Completion {
            failure: Failure::Input(input),
            ..
        }) = updates.recv_timeout(Duration::from_secs(5)).unwrap().update
        else {
            panic!("expected original input retry");
        };
        assert_eq!(*input, original);
        ui.failed(
            &Error::Client(ev_client::Error::Refused {
                status: 409,
                code: "conflict".into(),
                text: "later refusal".into(),
                reason: None,
            }),
            Failure::Input(input),
        )
        .unwrap();
        assert_eq!(
            ui.unconfirmed.len(),
            1,
            "a later refusal cannot settle an earlier lost reply"
        );
        assert!(!ui.queue_message("draft", requested.clone()).unwrap());
        assert_eq!(ui.retry_input.as_ref(), Some(&original));
        drop(ui);
        drop(updates);

        definitive_refusal_permits_new_intent(&app, &original, requested);
    }
}

fn definitive_refusal_permits_new_intent(app: &App, original: &Input, requested: Delivery) {
    let mut ui = test_ui(app);
    let (reports, updates) = mpsc::sync_channel(8);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    ui.turn = "turn-a".into();
    ui.unconfirmed
        .push((original.id.clone(), original.text.clone()));
    ui.failed(
        &Error::Client(ev_client::Error::Refused {
            status: 409,
            code: "conflict".into(),
            text: "refused".into(),
            reason: None,
        }),
        Failure::Input(Box::new(original.clone())),
    )
    .unwrap();
    let mode = if matches!(requested, Delivery::Queue) {
        "queue"
    } else {
        "steer"
    };
    assert!(
        ui.queue_message("draft", requested).unwrap(),
        "a definitive refusal permits a new intent"
    );
    let Update::Finished(Completion {
        failure: Failure::Input(input),
        ..
    }) = updates.recv_timeout(Duration::from_secs(5)).unwrap().update
    else {
        panic!("expected fresh input");
    };
    assert_ne!(input.id, original.id);
    assert_eq!(input.mode, mode);
    drop(ui);
    drop(updates);
}

#[test]
fn first_definitive_plan_queue_refusal_drops_guard() {
    let app = test_app();
    let mut ui = test_ui(&app);
    let (reports, updates) = mpsc::sync_channel(8);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    let input = Input {
        id: "old-id".into(),
        text: "draft".into(),
        mode: "queue".into(),
        ..Default::default()
    };
    ui.unconfirmed.push((input.id.clone(), input.text.clone()));
    ui.failed(
        &Error::Client(ev_client::Error::Refused {
            status: 409,
            code: "conflict".into(),
            text: "refused".into(),
            reason: None,
        }),
        Failure::PlanInput(Box::new(input), "journal".into(), true),
    )
    .unwrap();
    assert!(ui.retry_input.is_none());
    assert!(ui.retry_plan_input.is_none());
    assert_eq!(ui.unconfirmed, []);
    assert!(ui.queue_message("draft", Delivery::Queue).unwrap());
    let Update::Finished(Completion {
        failure: Failure::Input(input),
        ..
    }) = updates.recv_timeout(Duration::from_secs(5)).unwrap().update
    else {
        panic!("expected new ordinary input");
    };
    assert_ne!(input.id, "old-id");
    drop(ui);
    drop(updates);
}

#[test]
fn first_definitive_implementation_refusal_releases_retry() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.implementation_pending = true;
    ui.retry_input = Some(Input {
        id: "plan-id".into(),
        text: ev_protocol::IMPLEMENT_PLAN_TEXT.into(),
        mode: "steer".into(),
        implementation: Some(ev_protocol::PlanImplementation {
            version: "v1".into(),
            content: "plan".into(),
            goal: true,
        }),
        ..Default::default()
    });
    ui.failed(
        &Error::Client(ev_client::Error::Refused {
            status: 409,
            code: "conflict".into(),
            text: "refused".into(),
            reason: None,
        }),
        Failure::Implementation,
    )
    .unwrap();
    assert!(ui.retry_input.is_none());
    assert!(!ui.retry_input_uncertain);
}

#[test]
fn staged_plan_submission_keeps_incarnation_lineage_and_selection() {
    for selected in [false, true] {
        let (_dir, listener, client) = socket_client();
        let app = test_app();
        let (sender, updates) = mpsc::sync_channel(8);
        let mut ui = Ui::new(
            &app,
            client,
            test_session(),
            Args::default(),
            String::new(),
            sender,
        );
        ui.submit(
            "draft",
            Delivery::PlanQueue {
                lineage: "journal".into(),
                expected_planning: selected,
            },
        )
        .unwrap();
        let id = accept_plan_input(&listener, selected, 1);
        let Update::Finished(Completion {
            result,
            failure: Failure::PlanInput(input, lineage, expected),
            ..
        }) = updates.recv_timeout(Duration::from_secs(5)).unwrap().update
        else {
            panic!("expected guarded Plan input")
        };
        result.unwrap();
        assert_eq!(input.id, id);
        assert_eq!(lineage, "journal");
        assert_eq!(expected, selected);
    }
}

#[test]
fn uncertain_ordinary_input_is_not_retried_as_a_plan_selection() {
    let app = test_app();
    let mut ui = test_ui(&app);
    let input = Input {
        id: "old-id".into(),
        text: "draft".into(),
        mode: "queue".into(),
        ..Default::default()
    };
    ui.unconfirmed.push((input.id.clone(), input.text.clone()));
    ui.failed(
        &Error::Message("reply lost".into()),
        Failure::Input(Box::new(input.clone())),
    )
    .unwrap();
    ui.recover_draft("draft");
    ui.submit(
        "draft",
        Delivery::PlanQueue {
            lineage: "journal".into(),
            expected_planning: true,
        },
    )
    .unwrap();
    assert_eq!(&*ui.draft, "draft");
    assert_eq!(ui.retry_input.as_ref(), Some(&input));
    assert_eq!(ui.unconfirmed.len(), 1);
}

#[test]
fn uncertain_fork_retry_keeps_prompt_for_review_on_returned_target() {
    let (_dir, listener, client) = socket_client();
    let app = test_app();
    let (sender, received) = mpsc::sync_channel(16);
    let mut ui = Ui::new(
        &app,
        client,
        test_session(),
        Args::default(),
        String::new(),
        sender,
    );
    ui.live = true;
    ui.last_message = 1;
    ui.send_line("/fork hello".into(), "queue").unwrap();
    let (first, original) = request_json(&listener, "POST /v1/sessions/abc/forks");
    assert_eq!(original["expected_incarnation"], "fixture");
    let target = original["id"].as_str().unwrap().to_owned();
    drop(first); // the server could have created the fork before losing its answer
    ui.receive(received.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    assert!(
        ui.fork_attempt
            .as_ref()
            .unwrap()
            .uncertain
            .load(Ordering::Acquire)
    );
    ui.send_line("/fork hello".into(), "queue").unwrap();
    let (mut retry, repeated) = request_json(&listener, "POST /v1/sessions/abc/forks");
    assert_eq!(repeated, original);
    let body = serde_json::json!({"id": target, "cwd":"/tmp", "status":"idle", "updated":"2026-10-23T00:00:00Z", "incarnation":"replacement"}).to_string();
    respond(&mut retry, "200 OK", &body);
    drop(retry);
    ui.receive(received.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    assert_eq!(ui.session.id, "abc");
    assert_eq!(&*ui.draft, "/fork hello");
    assert!(ui.fork_attempt.is_some());
    assert!(ui.initial.is_none());
    assert_eq!(ui.unconfirmed, []);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );

    // A separate explicit resume is the user's decision to review the target.
    ui.draft.clear();
    let mut selected = test_session();
    selected.id = target;
    selected.incarnation = Some("replacement".into());
    ui.switch(selected).unwrap();
    assert_eq!(&*ui.draft, "hello");
    assert!(ui.initial.is_none());
    assert_eq!(ui.unconfirmed, []);
}

#[test]
fn initial_prompt_waits_for_a_complete_matching_replay_and_lineage() {
    for scenario in ["unreadable", "replacement", "missing-lineage"] {
        let app = test_app();
        let mut ui = test_ui_with_prompt(&app, "first request");
        let incarnation = if scenario == "replacement" {
            "other"
        } else {
            "fixture"
        };
        replay_header(&mut ui, incarnation);
        if scenario == "unreadable" {
            ui.update(Update::Follow(Signal::Unreadable(2, "bad record".into())))
                .unwrap();
        }
        if scenario != "missing-lineage" {
            ui.lineage = Some("journal".into());
        }
        assert_eq!(ui.session.incarnation.as_deref(), Some("fixture"));
        ui.go_live(None).unwrap();
        assert_eq!(ui.session.incarnation.as_deref(), Some("fixture"));
        assert!(ui.unconfirmed.is_empty(), "{scenario}");
        assert_eq!(&*ui.draft, "first request", "{scenario}");
    }
}

#[test]
fn an_unresolved_fork_can_be_forgotten_explicitly() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.fork_attempt = Some(ForkAttempt {
        source: "abc".into(),
        source_incarnation: "fixture".into(),
        target: "target".into(),
        seq: 1,
        prompt: String::new(),
        guard: Arc::default(),
        uncertain: Arc::new(AtomicBool::new(true)),
    });
    ui.send_line("/fork --forget".into(), "queue").unwrap();
    assert!(ui.fork_attempt.is_none());
}

#[test]
fn initial_prompt_uses_replayed_plan_selection_and_incarnation() {
    for selected in [false, true] {
        let (_dir, listener, client) = socket_client();
        let app = test_app();
        let (sender, updates) = mpsc::sync_channel(8);
        let mut ui = Ui::new(
            &app,
            client,
            test_session(),
            Args::default(),
            "hello".into(),
            sender,
        );
        replay_header(&mut ui, "fixture");
        if selected {
            ui.event(serde_json::from_value(serde_json::json!({"seq":2,"time":"2026-10-23T00:00:01Z","type":"planning","planning":{"enabled":true}})).unwrap()).unwrap();
        }
        ui.lineage = Some("journal".into());
        assert!(listener.accept().is_err());
        ui.go_live(None).unwrap();
        accept_plan_input(&listener, selected, 3);
        let Update::Finished(Completion { result, .. }) =
            updates.recv_timeout(Duration::from_secs(5)).unwrap().update
        else {
            panic!("expected input result")
        };
        result.unwrap();
    }
}

#[test]
fn only_a_successful_verified_fork_can_arm_the_first_prompt() {
    for (confirmed, fork_request) in [(false, true), (true, false), (true, true)] {
        let app = test_app();
        let mut ui = test_ui(&app);
        ui.fork_attempt = Some(ForkAttempt {
            source: "abc".into(),
            source_incarnation: "fixture".into(),
            target: "next".into(),
            seq: 1,
            prompt: "hello".into(),
            guard: Arc::default(),
            uncertain: Arc::default(),
        });
        if confirmed {
            ui.fork_attempt
                .as_ref()
                .unwrap()
                .guard
                .set("target".to_owned())
                .unwrap();
        }
        let mut target = test_session();
        target.id = "next".into();
        target.incarnation = Some("target".into());
        let failure = if fork_request {
            Failure::Fork(Arc::default())
        } else {
            Failure::Transition
        };
        ui.finish_request(Completion {
            result: Ok(Some(Box::new(target))),
            failure,
        })
        .unwrap();
        if confirmed && fork_request {
            assert_eq!(ui.initial.as_deref(), Some("hello"));
            assert!(ui.draft.is_empty());
        } else {
            assert!(ui.initial.is_none());
            assert_eq!(&*ui.draft, "hello");
        }
        assert_eq!(ui.unconfirmed, []);
    }
}

#[test]
fn switching_sessions_disarms_initial_prompt_and_keeps_both_drafts() {
    for occupied in [false, true] {
        let app = test_app();
        let mut ui = test_ui_with_prompt(&app, "first request");
        if occupied {
            ui.draft.set("another draft");
        }
        let mut next = test_session();
        next.id = "next".into();
        next.incarnation = Some("different".into());
        ui.switch(next).unwrap();
        assert!(ui.initial.is_none());
        if occupied {
            assert_eq!(&*ui.draft, "another draft");
            assert!(ui.history.iter().any(|entry| entry.text == "first request"));
        } else {
            assert_eq!(&*ui.draft, "first request");
        }
        replay_header(&mut ui, "different");
        ui.lineage = Some("other-journal".into());
        ui.go_live(None).unwrap();
        assert_eq!(ui.unconfirmed, []);
    }
}
