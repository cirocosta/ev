//! Exercise both /resume routes against one private server as an observer.
use super::*;
use crate::test_http::accept;
use serde_json::{Value, json};
use std::os::unix::net::UnixListener;

fn catalog() -> Vec<Value> {
    let mut rows: Vec<_> = (1..=9)
        .map(|n| {
            json!({
                "id": format!("{n:08x}aaaaaaaaaaaaaaaaaaaaaaaa"),
                "updated": format!("2026-11-14T09:15:0{n}Z"),
                "status": "idle", "title": "Blue roads", "cwd": "/work"
            })
        })
        .collect();
    rows[6]["status"] = json!("closed");
    rows[8]["parent"] = json!({"session": rows[7]["id"], "call": "call"});
    rows[8]["cwd"] = json!("/work/blue roads");
    rows[8]["title"] = json!("child");
    rows[8]["incarnation"] = json!("selected");
    let mut other = rows[7].clone();
    other["id"] = json!("00000008bbbbbbbbbbbbbbbbbbbbbbbb");
    other["title"] = json!("unrelated");
    rows.push(other);
    rows
}

fn answer(listener: &UnixListener, request: &str, response: &Value) {
    let mut socket = accept(listener, request);
    if request.starts_with("POST ") {
        let body = serde_json::Deserializer::from_reader(&mut socket)
            .into_iter::<Value>()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(
            body,
            json!({"type":"control.claim", "expected_incarnation":"selected"})
        );
    }
    let body = response.to_string();
    write!(
        socket.get_mut(),
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

#[test]
fn observer_search_lists_only_this_server_and_resume_claims_the_displayed_target() {
    let root = tempfile::tempdir().unwrap();
    let mut app = test_app();
    app.paths.state = root.path().into();
    let listener = UnixListener::bind(root.path().join("ev.sock")).unwrap();
    listener.set_nonblocking(true).unwrap();
    let rows = catalog();
    let current = serde_json::from_value(rows[7].clone()).unwrap();
    let target = rows[8]["id"].as_str().unwrap().to_owned();
    let catalog = Value::Array(rows);
    let (sender, receiver) = mpsc::sync_channel(16);
    let mut ui = Ui::new(
        &app,
        app.paths.client(&app.client_id),
        current,
        Args::default(),
        String::new(),
        sender,
    );
    ui.live = true;
    ui.controller = "other".into();

    let search = "/resume --search BLUE ROADS";
    ui.draft.set(search);
    ui.send_line(search.into(), "queue").unwrap();
    answer(&listener, "GET /v1/sessions", &catalog);
    assert!(!ui.transition);
    assert_eq!(ui.controller, "other");
    let Update::Sessions(list) = drained(&ui, &listener, &receiver).update else {
        panic!("expected a listing")
    };
    assert_eq!(
        list.render(80),
        [
            "9 matching sessions",
            "00000009  idle  /work/blue roads",
            "00000008a (here)  idle  Blue roads",
            "00000007  closed  Blue roads",
            "00000006  idle  Blue roads",
            "00000005  idle  Blue roads",
            "00000004  idle  Blue roads",
            "00000003  idle  Blue roads",
            "00000002  idle  Blue roads",
            "8 of 9 matches · add --all before --search",
        ]
        .join("\n")
    );

    let resume = "/resume 00000009";
    ui.draft.set(resume);
    ui.send_line(resume.into(), "queue").unwrap();
    assert!(ui.transition);
    answer(
        &listener,
        "GET /v1/info",
        &json!({"api": ev_protocol::API, "build": crate::BUILD}),
    );
    answer(&listener, "GET /v1/sessions", &catalog);
    answer(
        &listener,
        "GET /v1/info",
        &json!({"api": ev_protocol::API, "build": crate::BUILD, "capabilities":[ev_protocol::SESSION_INPUTS_CAPABILITY]}),
    );
    answer(
        &listener,
        &format!("POST /v1/sessions/{target}/commands"),
        &json!({}),
    );
    let Update::Located(located) = drained(&ui, &listener, &receiver).update else {
        panic!("expected a located session")
    };
    assert_eq!(located.0.1.id, target);
}
