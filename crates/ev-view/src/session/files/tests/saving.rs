use super::*;
use std::io::{BufRead, Read, Write};

const SENTINEL: &str =
    "Last paragraph; this sentinel must remain reachable after the diagram modal closes.";
const DRAFT: &str = "# café β\n\nunsaved 世界\n\n```mermaid\nflowchart LR\nA --> B\n```\n\nLast paragraph; this sentinel must remain reachable after the diagram modal closes.\n";

// observe the real HTTP boundary, including no-op dispatch, without hanging on accept.
fn save_server(
    conflict: bool,
) -> (
    Client,
    std::sync::mpsc::Sender<()>,
    std::thread::JoinHandle<Vec<String>>,
) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = Client::new(
        ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "test",
    );
    let (stop, stopped) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut requests = Vec::new();
        while std::time::Instant::now() < deadline {
            let (mut stream, _) = match listener.accept() {
                Ok(connection) => connection,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if stopped.try_recv().is_ok() {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    continue;
                }
                Err(error) => panic!("{error}"),
            };
            let mut reader = request_reader(&stream);
            let mut request = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert_ne!(
                    reader.read_line(&mut line).unwrap(),
                    0,
                    "incomplete request"
                );
                if line == "\r\n" {
                    request.push_str(&line);
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    length = value.trim().parse().unwrap();
                }
                request.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            request.push_str(&String::from_utf8(body).unwrap());
            let saving = request.starts_with("PUT ");
            let (status, response) = if saving && conflict {
                (
                    "409 Conflict",
                    serde_json::json!({"error": "file changed", "code": "file_conflict"})
                        .to_string(),
                )
            } else if saving {
                (
                    "200 OK",
                    serde_json::to_string(&FileContent {
                        path: "note.md".into(),
                        content: DRAFT.into(),
                        version: "v2".into(),
                        git_head: None,
                    })
                    .unwrap(),
                )
            } else {
                ("404 Not Found", "{}".into())
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                response.len()
            )
            .unwrap();
            requests.push(request);
        }
        requests
    });
    (client, stop, worker)
}

fn request_reader(stream: &std::net::TcpStream) -> std::io::BufReader<std::net::TcpStream> {
    // accepted sockets may inherit the listener's nonblocking mode on macOS.
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .unwrap();
    std::io::BufReader::new(stream.try_clone().unwrap())
}

#[test]
fn save_mock_waits_for_remaining_request_bytes() {
    use std::{sync::mpsc, time::Duration};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    client
        .set_write_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let (stream, _) = listener.accept().unwrap();
    // model inherited macOS accept mode explicitly, including on other platforms.
    stream.set_nonblocking(true).unwrap();
    client.write_all(b"POST /partial").unwrap();
    let mut reader = request_reader(&stream);
    let (started, reading) = mpsc::sync_channel(1);
    let (send, received) = mpsc::sync_channel(1);
    let worker = std::thread::spawn(move || {
        started.send(()).unwrap();
        let mut line = String::new();
        send.send(reader.read_line(&mut line).map(|_| line))
            .unwrap();
    });
    reading.recv_timeout(Duration::from_secs(2)).unwrap();
    let early = received.recv_timeout(Duration::from_millis(100));
    let pending = matches!(&early, Err(mpsc::RecvTimeoutError::Timeout));
    let written = client.write_all(b" HTTP/1.1\r\n");
    let result = match early {
        Ok(result) => Ok(result),
        Err(mpsc::RecvTimeoutError::Timeout) => received.recv_timeout(Duration::from_secs(3)),
        Err(error) => Err(error),
    };
    worker.join().unwrap();
    written.unwrap();
    let result = result.unwrap();
    assert!(
        pending,
        "read completed before remaining bytes arrived: {result:?}"
    );
    assert_eq!(result.unwrap(), "POST /partial HTTP/1.1\r\n");
}

fn setup(cx: &mut ev_gui::TestAppContext, client: Client) -> Entity<SessionView> {
    cx.update(|cx| {
        cx.bind_keys(crate::shortcuts::bindings(
            &std::collections::BTreeMap::default(),
        ));
    });
    let view = view(cx);
    view.update(cx, |v, cx| {
        v.surface_mode(true, true, cx);
        let target = v.files.target.as_mut().unwrap();
        target.path = "note.md".into();
        target.client = client;
        v.files.editor.as_ref().unwrap().update(cx, |e, cx| {
            e.replace(DRAFT.into(), 1, cx);
            e.saved("original".into(), cx);
        });
    });
    view
}

fn select_sentinel(cx: &mut ev_gui::VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear());
    let bounds = cx.debug_bounds("preview-block-3").unwrap();
    cx.simulate_mouse_down(
        bounds.origin + ev_gui::point(ev_gui::px(0.5), ev_gui::px(15.)),
        ev_gui::MouseButton::Left,
        ev_gui::Modifiers::default(),
    );
    let end = ev_gui::point(bounds.right(), bounds.bottom() + ev_gui::px(4.));
    cx.simulate_mouse_move(
        end,
        Some(ev_gui::MouseButton::Left),
        ev_gui::Modifiers::default(),
    );
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, ev_gui::Modifiers::default());
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(SENTINEL),
    );
}

fn dispatch_save(cx: &mut ev_gui::TestAppContext, preview: bool, conflict: bool) {
    dispatch_save_selected(cx, preview, conflict, false);
}

fn dispatch_save_selected(
    cx: &mut ev_gui::TestAppContext,
    preview: bool,
    conflict: bool,
    selected: bool,
) {
    let (client, stop, worker) = save_server(conflict);
    let view = setup(cx, client);
    let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
    cx.run_until_parked();
    cx.update(|window, cx| view.read(cx).focus_open_file(window, cx));
    if preview {
        cx.simulate_keystrokes("cmd-shift-v");
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.files.preview));
    }
    if selected {
        select_sentinel(cx);
    }
    cx.simulate_keystrokes("cmd-s");
    cx.run_until_parked();
    stop.send(()).unwrap();
    let requests = worker.join().unwrap();
    let saves: Vec<_> = requests.iter().filter(|r| r.starts_with("PUT ")).collect();
    assert_eq!(
        saves.len(),
        1,
        "Cmd-S must issue exactly one save: {requests:?}"
    );
    assert!(saves[0].starts_with("PUT /v1/sessions/session/file "));
    let body: serde_json::Value =
        serde_json::from_str(saves[0].split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(body["content"], DRAFT);
    assert_eq!(body["version"], "v1");
    assert_eq!(body["path"], "note.md");
    view.read_with(cx, |v, cx| {
        assert!(v.files.visible);
        assert_eq!(v.files.preview, preview);
        assert_eq!(v.files.version, if conflict { "v1" } else { "v2" });
        assert_eq!(v.dirty_file(cx), conflict);
        assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), DRAFT);
        if conflict {
            assert!(
                v.files.notice.contains("file_conflict"),
                "{}",
                v.files.notice
            );
        } else {
            assert_eq!(v.files.notice, "File saved");
        }
    });
}

#[ev_gui::test]
fn editor_command_s_saves_current_draft(cx: &mut ev_gui::TestAppContext) {
    dispatch_save(cx, false, false);
}

#[ev_gui::test]
fn preview_command_s_saves_current_draft(cx: &mut ev_gui::TestAppContext) {
    dispatch_save(cx, true, false);
}

#[ev_gui::test]
fn preview_command_s_conflict_keeps_draft(cx: &mut ev_gui::TestAppContext) {
    dispatch_save(cx, true, true);
}

#[ev_gui::test]
fn selected_preview_command_s_saves_current_draft(cx: &mut ev_gui::TestAppContext) {
    dispatch_save_selected(cx, true, false, true);
}

#[ev_gui::test]
fn selected_preview_command_s_conflict_keeps_draft(cx: &mut ev_gui::TestAppContext) {
    dispatch_save_selected(cx, true, true, true);
}

#[ev_gui::test]
fn preview_command_s_does_not_save_from_expanded_diagram(cx: &mut ev_gui::TestAppContext) {
    let (client, stop, worker) = save_server(false);
    let view = setup(cx, client);
    let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
    cx.run_until_parked();
    cx.update(|window, cx| view.read(cx).focus_open_file(window, cx));
    cx.simulate_keystrokes("cmd-shift-v");
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    select_sentinel(cx);
    let diagram = cx.debug_bounds("preview-block-2").unwrap();
    cx.simulate_click(
        diagram.origin + ev_gui::point(ev_gui::px(100.), ev_gui::px(60.)),
        ev_gui::Modifiers::default(),
    );
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(
            !view
                .read(cx)
                .files
                .rendered
                .as_ref()
                .unwrap()
                .read(cx)
                .is_focused(window)
        );
    });
    cx.simulate_keystrokes("cmd-s");
    cx.run_until_parked();
    stop.send(()).unwrap();
    assert_eq!(worker.join().unwrap(), [] as [String; 0]);
    view.read_with(cx, |v, cx| {
        assert!(v.dirty_file(cx));
        assert_eq!(v.files.version, "v1");
        assert_eq!(v.files.notice, "");
    });
    // dismissing the modal restores the ordinary viewport, not a new save scope.
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        assert!(
            view.read(cx)
                .files
                .rendered
                .as_ref()
                .unwrap()
                .read(cx)
                .is_focused(window)
        );
    });
}

#[ev_gui::test]
fn hidden_preview_command_s_does_not_save_composer_or_search(cx: &mut ev_gui::TestAppContext) {
    use ev_gui::Focusable as _;
    let (client, stop, worker) = save_server(false);
    let view = setup(cx, client);
    let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
    cx.run_until_parked();
    cx.update(|window, cx| view.read(cx).focus_open_file(window, cx));
    cx.simulate_keystrokes("cmd-shift-v");
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        v.files.visible = false;
        v.files.focus = false;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.read(cx).editor.read(cx).focus_handle(cx).focus(window);
    });
    cx.simulate_input("composer stays local");
    cx.simulate_keystrokes("cmd-s");
    cx.run_until_parked();
    cx.update(|window, cx| view.update(cx, |v, cx| v.start_feed_search(window, cx)));
    cx.run_until_parked();
    cx.simulate_input("search query");
    cx.simulate_keystrokes("cmd-s");
    cx.run_until_parked();
    stop.send(()).unwrap();
    assert_eq!(worker.join().unwrap(), [] as [String; 0]);
    view.read_with(cx, |v, cx| {
        assert!(v.dirty_file(cx));
        assert_eq!(v.files.version, "v1");
        assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), DRAFT);
        assert!(v.files.preview);
        assert!(!v.files.visible);
    });
}

// a sibling input models an application overlay while the preview stays rendered.
struct OverlayInput {
    session: Entity<SessionView>,
    input: Entity<crate::editor::Editor>,
}

impl ev_gui::Render for OverlayInput {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .size_full()
            .child(self.session.clone())
            .child(self.input.clone())
            .child(
                div()
                    .absolute()
                    .top(ev_gui::px(100.))
                    .right_0()
                    .w(ev_gui::px(200.))
                    .h(ev_gui::px(60.))
                    .id("foreign-selection")
                    .debug_selector(|| "foreign-selection".into())
                    .child(crate::selection::plain("foreign text")),
            )
    }
}

#[ev_gui::test]
fn visible_preview_command_s_does_not_save_from_another_input(cx: &mut ev_gui::TestAppContext) {
    use ev_gui::Focusable as _;
    let (client, stop, worker) = save_server(false);
    let view = setup(cx, client);
    let input = cx.new(|cx| crate::editor::Editor::new("Overlay query", cx));
    let (_, cx) = cx.add_window_view(|_, _| OverlayInput {
        session: view.clone(),
        input: input.clone(),
    });
    cx.run_until_parked();
    cx.update(|window, cx| view.read(cx).focus_open_file(window, cx));
    cx.simulate_keystrokes("cmd-shift-v");
    cx.run_until_parked();
    select_sentinel(cx);
    cx.update(|window, cx| window.draw(cx).clear());
    let foreign = cx.debug_bounds("foreign-selection").unwrap();
    cx.simulate_mouse_down(
        foreign.origin + ev_gui::point(ev_gui::px(0.5), ev_gui::px(10.)),
        ev_gui::MouseButton::Left,
        ev_gui::Modifiers::default(),
    );
    let end = ev_gui::point(foreign.right(), foreign.top() + ev_gui::px(10.));
    cx.simulate_mouse_move(
        end,
        Some(ev_gui::MouseButton::Left),
        ev_gui::Modifiers::default(),
    );
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, ev_gui::Modifiers::default());
    cx.simulate_keystrokes("cmd-c");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("foreign text")
    );
    cx.update(|window, cx| {
        assert!(
            !view
                .read(cx)
                .files
                .rendered
                .as_ref()
                .unwrap()
                .read(cx)
                .is_focused(window)
        );
    });
    cx.simulate_keystrokes("cmd-s");
    cx.run_until_parked();
    cx.update(|window, cx| input.read(cx).focus_handle(cx).focus(window));
    cx.simulate_input("local query");
    cx.simulate_keystrokes("cmd-s");
    cx.run_until_parked();
    stop.send(()).unwrap();
    assert_eq!(worker.join().unwrap(), [] as [String; 0]);
    view.read_with(cx, |v, cx| {
        assert!(v.files.visible && v.files.preview);
        assert!(v.dirty_file(cx));
        assert_eq!(v.files.version, "v1");
        assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), DRAFT);
    });
    input.read_with(cx, |input, _| assert_eq!(input.text(), "local query"));
}

#[ev_gui::test]
fn save_failure_recovery_keeps_draft_and_only_offers_control_when_needed(
    cx: &mut ev_gui::TestAppContext,
) {
    let view = view(cx);
    view.update(cx, |v, cx| {
        v.surface_mode(true, true, cx);
        v.files.editor.as_ref().unwrap().update(cx, |e, cx| {
            e.replace(DRAFT.into(), 1, cx);
            e.saved("original".into(), cx);
        });
    });
    let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
    for (code, advice, control) in [
        (Some("conflict"), "conflicted", false),
        (Some("not_controller"), "Take control", true),
        (Some("saved_uncertain"), "do not blindly save again", false),
        (None, "outcome is unknown", false),
        (Some("invalid"), "Resolve the error", false),
    ] {
        view.update(cx, |v, cx| {
            v.file_save_failed(code, "fixture error");
            assert!(v.dirty_file(cx));
            assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), DRAFT);
            assert_eq!(v.files.version, "v1");
            assert!(v.files.notice.contains(advice), "{}", v.files.notice);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("file-copy-draft").is_some());
        assert_eq!(cx.debug_bounds("file-claim").is_some(), control);
        // recovery reload still asks before destroying the dirty draft.
        view.update(cx, |v, cx| {
            v.finish_file(Discard::Reload, false, cx);
            assert!(matches!(v.files.discard, Some(Discard::Reload)));
            assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), DRAFT);
            v.files.discard = None;
        });
    }
}
