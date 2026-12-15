use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[test]
fn cancelling_a_workspace_path_search_keeps_the_draft_and_caret() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.controller = "other".into();
    ui.draft.set("Compare\n before 界");
    ui.key(KeyCode::Home.into()).unwrap();
    let prompt = ui.paint_prompt();
    ui.key_read(
        KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL),
        prompt,
    )
    .unwrap();
    let query = ui.paint_prompt();
    ui.update(Update::Terminal(
        TerminalEvent::Paste("basil".into()),
        query,
    ))
    .unwrap();
    assert_eq!(&*ui.draft, "Compare\n before 界");
    ui.key_read(KeyCode::Esc.into(), query).unwrap();
    ui.paint_prompt();
    ui.paste("here");
    assert_eq!(&*ui.draft, "Compare\nhere before 界");
    assert_eq!(ui.history, Vec::<String>::new());
    assert_eq!(ui.controller, "other");
}

fn key(ui: &mut Ui<'_>, key: impl Into<KeyEvent>) {
    let token = ui.paint_prompt();
    ui.key_read(key.into(), token).unwrap();
}

fn open(ui: &mut Ui<'_>) {
    key(ui, KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
}

fn fixture<'a>(
    app: &'a App,
    dir: &std::path::Path,
) -> (
    Ui<'a>,
    std::os::unix::net::UnixListener,
    mpsc::Receiver<Envelope>,
) {
    let socket = dir.join("files.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut ui = test_ui(app);
    let (sender, replies) = mpsc::sync_channel(16);
    ui.requests = Requests::new(sender.clone(), ui.current_generation.clone());
    ui.sender = sender;
    ui.client = Client::new(ev_client::Endpoint::Socket(socket), &app.client_id);
    ui.live = true;
    ui.controller = "other".into();
    (ui, listener, replies)
}

fn query(
    ui: &mut Ui<'_>,
    listener: &std::os::unix::net::UnixListener,
) -> io::BufReader<std::os::unix::net::UnixStream> {
    open(ui);
    ui.paste("bASil");
    key(ui, KeyCode::Enter);
    crate::test_http::accept(listener, "GET /v1/sessions/abc/files/all")
}

fn respond(mut request: io::BufReader<std::os::unix::net::UnixStream>, status: &str, body: &str) {
    write!(
        request.get_mut(),
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

#[test]
fn refining_a_match_restores_the_query_and_caret_and_requires_a_new_enter() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, replies) = fixture(&app, dir.path());
    ui.draft.set("parked");
    open(&mut ui);
    ui.paste(" basil ");
    key(&mut ui, KeyCode::Left);
    key(&mut ui, KeyCode::Enter);
    let req = crate::test_http::accept(&listener, "GET /v1/sessions/abc/files/all");
    respond(req, "200 OK", r#"{"files":["basil.rs","basil.md"]}"#);
    ui.receive(drained(&ui, &listener, &replies)).unwrap();
    let result = ui.paint_prompt();
    assert_eq!(&*ui.file_picker.as_ref().unwrap().line, "basil.md");
    assert!(ui.status(52).contains("↑/↓ select"));
    open(&mut ui);
    ui.key_read(KeyCode::Enter.into(), result).unwrap();
    ui.paste(".rs");
    let row = ui.file_picker.as_ref().unwrap().layout(50, 4);
    assert_eq!(row.prompt, "file> ");
    assert_eq!(row.draft, " basil.rs ");
    ui.paste(&"long".repeat(30));
    let row = ui.file_picker.as_ref().unwrap().layout(32, 4);
    assert_eq!(row.prompt, "file« ");
    assert_eq!(&*ui.draft, "parked");
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    key(&mut ui, KeyCode::Esc);
    assert_eq!(&*ui.draft, "parked");
}

#[test]
fn revising_a_pending_query_discards_its_late_reply() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, replies) = fixture(&app, dir.path());
    let first = query(&mut ui, &listener);
    open(&mut ui);
    ui.paste(".rs");
    assert_eq!(&*ui.file_picker.as_ref().unwrap().line, "bASil.rs");
    key(&mut ui, KeyCode::Enter);
    respond(first, "200 OK", r#"{"files":["basil.md"]}"#);
    ui.receive(replies.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    assert_eq!(&*ui.file_picker.as_ref().unwrap().line, "searching…");
    let second = crate::test_http::accept(&listener, "GET /v1/sessions/abc/files/all");
    respond(second, "200 OK", r#"{"files":["basil.rs","basil.md"]}"#);
    ui.receive(drained(&ui, &listener, &replies)).unwrap();
    for width in [36, 52, 80] {
        let hint = ui.status(width);
        assert!(!hint.contains("↑/↓"), "{hint}");
        assert!(hint.contains("Ctrl-T edit query"), "{hint}");
    }
    key(&mut ui, KeyCode::Enter);
    assert_eq!(&*ui.draft, "basil.rs");
}

#[test]
fn an_observer_inserts_only_the_painted_match_into_the_recalled_draft() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, replies) = fixture(&app, dir.path());
    ui.remember("Compare\n before 雪");
    ui.draft.set("parked unsent draft");
    key(&mut ui, KeyCode::Up);
    key(&mut ui, KeyCode::Home);
    let req = query(&mut ui, &listener);
    let waiting = ui.paint_prompt();
    respond(
        req,
        "200 OK",
        r#"{"files":["src/Basil 雪\u202e.txt","a/basil","unrelated"],"truncated":true}"#,
    );
    ui.receive(drained(&ui, &listener, &replies)).unwrap();
    ui.key_read(KeyCode::Enter.into(), waiting).unwrap();
    let first = ui.paint_prompt();
    ui.key_read(KeyCode::Down.into(), first).unwrap();
    for code in [KeyCode::Esc, KeyCode::Tab, KeyCode::Enter] {
        ui.key_read(code.into(), first).unwrap();
    }
    let picker = ui.file_picker.as_ref().unwrap();
    let line = picker.layout(40, 1);
    assert_eq!(line.prompt, "2/2 partial> ");
    assert_eq!(line.draft, r"src/Basil 雪\u{202e}.txt");
    assert_eq!(line.status, "");
    let selected = ui.paint_prompt();
    ui.key_read(KeyCode::Enter.into(), selected).unwrap();
    ui.paint_prompt();
    ui.key_read(KeyCode::Tab.into(), selected).unwrap();
    ui.paste("!");
    assert_eq!(&*ui.draft, "Compare\nsrc/Basil 雪\\u{202e}.txt! before 雪");
    assert_eq!(ui.controller, "other");
    assert_eq!(ui.history, ["Compare\n before 雪"]);
    key(&mut ui, KeyCode::Down);
    assert_eq!(&*ui.draft, "parked unsent draft");
    ui.reporter()(Update::Print("done".into()));
    assert!(
        matches!(drained(&ui, &listener, &replies).update, Update::Print(text) if text == "done")
    );
}

#[test]
fn late_workspace_success_or_error_cannot_change_a_reopened_picker() {
    let app = test_app();
    for (status, body) in [
        ("200 OK", r#"{"files":["basil"],"truncated":false}"#),
        ("404 Not Found", "{}"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (mut ui, listener, replies) = fixture(&app, dir.path());
        ui.args.set_remote("vm:".into());
        ui.draft.set("left  right");
        key(&mut ui, KeyCode::Home);
        for _ in 0..5 {
            key(&mut ui, KeyCode::Right);
        }
        let first = query(&mut ui, &listener);
        key(&mut ui, KeyCode::Esc);
        ui.paste("new ");
        let parked = ui.draft.display(60);
        open(&mut ui);
        ui.paste("second");
        key(&mut ui, KeyCode::Enter);
        let loading = ui.paint_prompt();
        assert_eq!(&*ui.file_picker.as_ref().unwrap().line, "searching…");
        // B is admitted, but the normal worker is still reading A's response.
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        respond(first, status, body);
        let late = replies.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(late.update, Update::FileMatches(_, _)));
        ui.receive(late).unwrap();
        assert_eq!(ui.paint_prompt(), loading);
        assert_eq!(&*ui.file_picker.as_ref().unwrap().line, "searching…");
        assert_eq!(ui.draft.display(60), parked);

        let second = crate::test_http::accept(&listener, "GET /v1/sessions/abc/files/all");
        let path = format!("{}second café 雪.txt", "長い/".repeat(84));
        respond(
            second,
            "200 OK",
            &serde_json::json!({"files":[path],"truncated":false}).to_string(),
        );
        ui.receive(drained(&ui, &listener, &replies)).unwrap();
        let row = ui.file_picker.as_ref().unwrap().layout(36, 1);
        assert!(row.draft.ends_with("second café 雪.txt"));
        assert!(row.draft.len() < path.len());
        key(&mut ui, KeyCode::Enter);
        ui.paste("!");
        assert_eq!(&*ui.draft, format!("left new {path}! right"));
        assert_eq!(ui.controller, "other");
        ui.reporter()(Update::Print("done".into()));
        assert!(
            matches!(drained(&ui, &listener, &replies).update, Update::Print(text) if text == "done")
        );
    }
}

#[test]
fn a_new_approval_drops_picker_keys_and_paste_until_the_next_paint() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    ui.draft.set("y");
    open(&mut ui);
    let query = ui.paint_prompt();
    let event = serde_json::from_value(serde_json::json!({
        "type":"approval","time":"2026-10-23T00:00:00Z","approval":{"id":"new"}
    }))
    .unwrap();
    ui.update(Update::Follow(Signal::Event(Box::new(event))))
        .unwrap();
    assert!(ui.file_picker.is_none());
    ui.paint_prompt();
    ui.update(Update::Terminal(TerminalEvent::Paste("late".into()), query))
        .unwrap();
    for k in [
        KeyCode::Char('x'),
        KeyCode::Enter,
        KeyCode::Tab,
        KeyCode::Esc,
    ] {
        ui.key_read(k.into(), query).unwrap();
    }
    assert_eq!(&*ui.draft, "y");
    assert!(ui.deciding.is_none());
}

#[test]
fn partial_pod_no_match_and_server_failure_stay_in_the_composer() {
    let app = test_app();
    for (status, body, expected) in [
        (
            "200 OK",
            r#"{"files":[],"truncated":true}"#,
            "no matches in partial workspace listing",
        ),
        ("404 Not Found", "{}", "workspace files unavailable"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (mut ui, listener, replies) = fixture(&app, dir.path());
        ui.session.pod = Some(ev_protocol::SessionPod::default());
        ui.draft.set("before after");
        key(&mut ui, KeyCode::Left);
        let req = query(&mut ui, &listener);
        respond(req, status, body);
        ui.receive(drained(&ui, &listener, &replies)).unwrap();
        let picker = ui.file_picker.as_ref().unwrap();
        let row = picker.layout(56, 1);
        assert!(row.prompt.contains("pod"));
        assert!(row.draft.starts_with(expected), "{}", row.draft);
        assert_eq!(row.status, "");
        key(&mut ui, KeyCode::Enter);
        open(&mut ui);
        let row = ui.file_picker.as_ref().unwrap().layout(56, 4);
        assert_eq!(row.prompt, "file (pod)> ");
        assert_eq!(row.draft, "bASil");
        key(&mut ui, KeyCode::Esc);
        ui.paste("!");
        assert_eq!(&*ui.draft, "before afte!r");
    }
}

#[test]
fn recovering_text_during_a_picker_keeps_late_query_paste_out_of_the_draft() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    open(&mut ui);
    let entry = ui.paint_prompt();
    ui.recover_draft("restored by the server");
    ui.paint_prompt();
    ui.update(Update::Terminal(
        TerminalEvent::Paste("old query".into()),
        entry,
    ))
    .unwrap();
    ui.key_read(KeyCode::Enter.into(), entry).unwrap();
    assert!(ui.file_picker.is_none());
    assert_eq!(&*ui.draft, "restored by the server");
}

#[test]
fn a_one_row_pod_picker_keeps_the_position_and_partial_listing_visible() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, replies) = fixture(&app, dir.path());
    ui.session.pod = Some(ev_protocol::SessionPod::default());
    let req = query(&mut ui, &listener);
    let files = (0..12)
        .map(|i| format!("a/basil-{i}界"))
        .collect::<Vec<_>>();
    respond(
        req,
        "200 OK",
        &serde_json::json!({"files":files,"truncated":true}).to_string(),
    );
    ui.receive(drained(&ui, &listener, &replies)).unwrap();
    let picker = ui.file_picker.as_ref().unwrap();
    let row = picker.layout(36, 1);
    assert_eq!(row.prompt, "1/8+ partial pod> ");
    assert_eq!(row.draft, "a/basil-0界");
    assert_eq!(picker.layout(14, 1).prompt, "1/8+« ");
    assert_eq!(picker.layout(3, 1).prompt, "1");
    assert_eq!(row.status, "");
}

#[test]
fn a_narrow_picker_can_reveal_which_directory_a_matching_name_belongs_to() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let (mut ui, listener, replies) = fixture(&app, dir.path());
    ui.draft.set("my draft");
    key(&mut ui, KeyCode::Left);
    let parked = ui.draft.display(50);
    let req = query(&mut ui, &listener);
    let suffix = "components/basil/shared/very-long-directory/settings.json";
    let paths = [format!("ios/{suffix}"), format!("web/{suffix}")];
    respond(
        req,
        "200 OK",
        &serde_json::json!({"files":paths,"truncated":false}).to_string(),
    );
    ui.receive(drained(&ui, &listener, &replies)).unwrap();
    let view = |ui: &Ui<'_>| ui.file_picker.as_ref().unwrap().layout(36, 1).draft;
    let tail = view(&ui);
    assert!(tail.ends_with("settings.json"));
    let label = |ui: &Ui<'_>| ui.file_picker.as_ref().unwrap().layout(36, 1).prompt;
    assert_eq!(label(&ui), "1/2« ");
    key(&mut ui, KeyCode::Down);
    assert_eq!(view(&ui), tail);
    let tail_token = ui.paint_prompt();
    ui.key_read(KeyCode::Home.into(), tail_token).unwrap();
    ui.key_read(KeyCode::Enter.into(), tail_token).unwrap();
    assert!(view(&ui).starts_with("web/"));
    assert_eq!(label(&ui), "2/2» ");
    for _ in 0..25 {
        key(&mut ui, KeyCode::Right);
    }
    assert_eq!(label(&ui), "2/2↔ ");
    assert_eq!(ui.draft.display(50), parked);
    key(&mut ui, KeyCode::Up);
    key(&mut ui, KeyCode::Home);
    assert!(view(&ui).starts_with("ios/"));
    key(&mut ui, KeyCode::Right);
    key(&mut ui, KeyCode::Char('X'));
    ui.paste("extra");
    key(&mut ui, KeyCode::Left);
    key(&mut ui, KeyCode::End);
    assert_eq!(view(&ui), tail);
    key(&mut ui, KeyCode::Home);
    key(&mut ui, KeyCode::Enter);
    assert_eq!(&*ui.draft, format!("my draf{}t", paths[0]));
}
