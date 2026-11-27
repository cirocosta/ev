use super::*;
use crossterm::event::KeyCode;

#[test]
fn fresh_enter_on_shell_posts_the_literal_command() {
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("server.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut ui = test_ui(&app);
    ui.client = Client::new(ev_client::Endpoint::Socket(socket), &app.client_id);
    ui.go_live(Some(&ev_protocol::Live {
        controller: app.client_id.clone(),
        ..Default::default()
    }))
    .unwrap();
    let command = "printf '%s\\n' '字'  ";
    ui.draft.set(&format!("/shell {command}"));
    let token = ui.paint_prompt();
    ui.key_read(KeyCode::Enter.into(), token).unwrap();

    let mut request = crate::test_http::accept(&listener, "POST /v1/sessions/abc/commands");
    let body = serde_json::Deserializer::from_reader(&mut request)
        .into_iter::<serde_json::Value>()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(body["type"], "shell.run");
    assert_eq!(body["command"], command);
    assert!(body["id"].as_str().is_some_and(|id| !id.is_empty()));
    request
        .get_mut()
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
        .unwrap();
}
