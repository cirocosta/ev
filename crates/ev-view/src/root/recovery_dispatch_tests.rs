//! Loopback only: positive controls prove that the obscured actions have real effects.
use super::{Root, recovery_tests::setup_with_client};
use ev_gui::TestAppContext;
use std::io::{BufRead as _, Read as _, Write as _};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

struct Mock {
    client: ev_client::Client,
    requests: Arc<Mutex<Vec<String>>>,
    stop: mpsc::Sender<()>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Mock {
    fn new() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let (stop, stopped) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            while std::time::Instant::now() < deadline {
                let (mut stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        if stopped.try_recv().is_ok() {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(error) => panic!("{error}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let is_file = request.contains("/file ") || request.contains("/file?");
                let posting = request.starts_with("POST ");
                seen.lock().unwrap().push(request);
                let response = if is_file {
                    serde_json::json!({"path":"note.md", "content":"original file", "version":"v1"})
                        .to_string()
                } else {
                    "{}".to_owned()
                };
                let status = if posting || is_file {
                    "200 OK"
                } else {
                    "404 Not Found"
                };
                // Event followers may cancel their GET before the response.
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                    response.len()
                );
            }
        });
        Self {
            client,
            requests,
            stop,
            worker: Some(worker),
        }
    }

    fn writes(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|line| !line.starts_with("GET "))
            .cloned()
            .collect()
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        let result = self.worker.take().unwrap().join();
        if !std::thread::panicking() {
            result.unwrap();
        }
    }
}

#[ev_gui::test]
fn recovery_blocks_paste_bound_send_and_explicit_send(cx: &mut TestAppContext) {
    let mock = Mock::new();
    let (root, cx) = setup_with_client(cx, Some(mock.client.clone()));
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    cx.update(|_, cx| cx.write_to_clipboard(ev_gui::ClipboardItem::new_string("pasted".into())));
    cx.simulate_keystrokes("cmd-v enter cmd-enter");
    // Even stale descendant focus cannot bypass the action capture phase.
    cx.update(|window, cx| {
        root.read(cx)
            .session
            .as_ref()
            .unwrap()
            .read(cx)
            .focus_box(window, cx);
    });
    cx.simulate_keystrokes("enter cmd-enter");
    cx.dispatch_action(crate::editor::Send);
    cx.dispatch_action(crate::editor::Queue);
    cx.run_until_parked();
    assert_eq!(mock.writes(), Vec::<String>::new());
    root.read_with(cx, |root, cx| {
        assert_eq!(
            root.session.as_ref().unwrap().read(cx).box_text(cx),
            "draft 7"
        );
    });
    cx.simulate_keystrokes("cmd-alt-shift-r");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        mock.writes().len(),
        1,
        "positive bound Send must reach loopback: {:?}",
        mock.writes()
    );
    assert!(mock.writes()[0].contains("/commands "));
}

#[ev_gui::test]
fn recovery_blocks_file_save_and_restores_actual_editor_focus(cx: &mut TestAppContext) {
    let mock = Mock::new();
    let (root, cx) = setup_with_client(cx, Some(mock.client.clone()));
    let session = root.read_with(cx, |root, _| root.session.clone().unwrap());
    session.update(cx, |view, cx| view.open_workspace_file("note.md", cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        session
            .read(cx)
            .file_editor()
            .unwrap()
            .read(cx)
            .focus(window, cx);
    });
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("unsaved file");
    session.read_with(cx, |view, cx| assert!(view.dirty_file(cx)));
    let focus = cx.update(|window, cx| window.focused(cx).unwrap());
    root.update(cx, Root::show_recovery_drafts);
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-s x cmd-v");
    cx.dispatch_action(crate::file_editor::Save);
    cx.update(|window, _| window.activate_window());
    cx.cx
        .update(|cx| cx.dispatch_action(&crate::file_editor::Save));
    cx.run_until_parked();
    assert_eq!(mock.writes(), Vec::<String>::new());
    session.read_with(cx, |view, cx| {
        assert!(view.dirty_file(cx));
        assert_eq!(view.file_editor().unwrap().read(cx).text(), "unsaved file");
        assert_eq!(view.file_tab(cx).unwrap().path, "note.md");
    });
    cx.simulate_keystrokes("escape");
    cx.update(|window, _| assert!(focus.is_focused(window)));
    cx.simulate_keystrokes("cmd-s");
    cx.run_until_parked();
    assert_eq!(
        mock.writes().len(),
        1,
        "positive file Save must reach loopback"
    );
    assert!(mock.writes()[0].contains("/file "));
}
