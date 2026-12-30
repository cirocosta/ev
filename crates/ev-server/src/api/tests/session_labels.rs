use super::{App, Body, Request, StatusCode, Value, fixture, journal_events, json, request, value};
use std::time::Duration;
use tower::ServiceExt as _;

async fn get(app: &App, path: &str) -> Value {
    let response = request(app.clone(), "GET", path, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    value(response).await
}

async fn write(app: &App, method: &str, path: &str, body: &Value, status: StatusCode) -> Value {
    let response = request(app.clone(), method, path, &body.to_string()).await;
    let actual = response.status();
    let body = value(response).await;
    assert_eq!(actual, status, "{method} {path}: {body}");
    body
}

fn edit(id: char, row: &Value, labels: &Value) -> Value {
    json!({"request_id": id.to_string().repeat(32), "expected_incarnation": row["incarnation"],
        "expected_revision": row["label_revision"], "labels": labels})
}

#[tokio::test]
async fn create_replace_filter_and_replay_without_loading() {
    let (_root, app) = fixture(true);
    let id = "1".repeat(32);
    let path = format!("/v1/sessions/{id}");
    let labels_path = format!("{path}/labels");
    let release = json!({"key":"stage","value":"release"});
    let backend = json!({"key":"team","value":"backend"});
    let mut create = json!({"id":id,"general":true,"labels":[backend,release]});
    let row = write(&app, "POST", "/v1/sessions", &create, StatusCode::OK).await;
    assert_eq!(row["labels"], json!([release, backend]));
    assert_eq!(row["label_revision"], 0);
    assert_eq!(app.sessions.unload_idle(Duration::ZERO), [id.as_str()]);

    let first = edit('c', &row, &json!([release]));
    let ack = write(&app, "PUT", &labels_path, &first, StatusCode::OK).await;
    assert_eq!(ack["revision"], 1);
    assert_eq!(app.sessions.loaded_infos(), [] as [Value; 0]);
    let stale = edit('d', &row, &json!([backend]));
    let second_client = Request::put(&labels_path)
        .header("X-Ev-Client", "other")
        .body(Body::from(stale.to_string()))
        .unwrap();
    let response = crate::router(app.clone())
        .oneshot(second_client)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let changed = get(&app, &path).await;
    assert_eq!(changed["labels"], json!([release]));
    assert_eq!(changed["cwd"], row["cwd"]);
    for field in ["provider", "model", "effort", "permissions", "controller"] {
        assert_eq!(changed[field], row[field], "{field}");
    }
    for (label, len) in [
        ("stage=release", 1),
        ("team=backend", 0),
        ("stage=Release", 0),
        ("Stage=release", 0),
        ("team=release", 0),
        ("unlabeled", 0),
    ] {
        let page = get(&app, &format!("/v1/session-page?label={label}")).await;
        assert_eq!(page["sessions"].as_array().unwrap().len(), len);
    }

    let clear = edit('d', &changed, &json!([]));
    write(&app, "PUT", &labels_path, &clear, StatusCode::OK).await;
    let replay = write(&app, "PUT", &labels_path, &first, StatusCode::OK).await;
    assert_eq!(replay["revision"], 1);
    assert_eq!(replay["current_revision"], 2);
    assert_eq!(replay["labels"], json!([release]));
    let unlabeled = get(&app, "/v1/session-page?label=unlabeled").await;
    assert_eq!(unlabeled["sessions"][0]["id"], id);
    let mut reused = first;
    reused["labels"] = json!([backend]);
    write(&app, "PUT", &labels_path, &reused, StatusCode::CONFLICT).await;
    assert_eq!(journal_events(&app, &id).len(), 3);

    create["labels"] = json!([release, backend]);
    let retry = write(&app, "POST", "/v1/sessions", &create, StatusCode::OK).await;
    assert_eq!(retry["incarnation"], row["incarnation"]);
    assert_eq!(retry["labels"], json!([]));
    create["labels"] = json!([]);
    write(&app, "POST", "/v1/sessions", &create, StatusCode::CONFLICT).await;
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn invalid_labels_are_rejected_before_creation_or_edit() {
    let (_root, app) = fixture(true);
    let id = "1".repeat(32);
    let path = format!("/v1/sessions/{id}/labels");
    let row = write(
        &app,
        "POST",
        "/v1/sessions",
        &json!({"id":id,"general":true}),
        StatusCode::OK,
    )
    .await;
    for labels in [
        json!([{"id":"a".repeat(32),"name":"release"}]),
        json!([{"key":"project","value":"old"},{"key":"project","value":"new"}]),
        json!([{"key":"stage","value":"two,values"}]),
        json!([{"key":"bad key","value":"good"}]),
        json!([{"key":"stage","value":" trailing "}]),
        json!([{"key":"stage","value":"ok","extra":true}]),
    ] {
        let create = json!({"id":"2".repeat(32),"general":true,"labels":labels});
        write(
            &app,
            "POST",
            "/v1/sessions",
            &create,
            StatusCode::BAD_REQUEST,
        )
        .await;
        write(
            &app,
            "PUT",
            &path,
            &edit('a', &row, &labels),
            StatusCode::BAD_REQUEST,
        )
        .await;
    }
    assert_eq!(app.sessions.list().unwrap().len(), 1);
    assert_eq!(journal_events(&app, &id).len(), 1);
    for filter in [
        "",
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "a=",
        "empty",
        "a=x,y",
        "k=%20v",
    ] {
        let response = request(
            app.clone(),
            "GET",
            &format!("/v1/session-page?label={filter}"),
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{filter}");
    }
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn filtered_cursors_bind_the_entire_pair_and_fit_the_json_envelope() {
    let (_root, app) = fixture(true);
    let key = "k".repeat(128);
    let prefix = r#"révision="a\b" / #?+&% "#;
    let value = format!("{prefix}{}", "v".repeat(256 - prefix.len()));
    let labels = json!([{"key":key,"value":value}]);
    for n in 1..=2 {
        let create = json!({"id":n.to_string().repeat(32),"general":true,"labels":labels});
        write(&app, "POST", "/v1/sessions", &create, StatusCode::OK).await;
    }
    let path = |value: &str| {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("label", &format!("{key}={value}"))
            .finish();
        format!("/v1/session-page?limit=1&{query}")
    };
    let first = get(&app, &path(&value)).await;
    let cursor = first["next_cursor"].as_str().unwrap();
    assert!(cursor.len() < 100);
    assert!(cursor.bytes().all(|b| b.is_ascii_hexdigit() || b == b'.'));
    let second = get(&app, &format!("{}&cursor={cursor}", path(&value))).await;
    for page in [&first, &second] {
        assert_eq!(page["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(page["sessions"][0]["labels"], labels);
    }
    assert_ne!(first["sessions"][0]["id"], second["sessions"][0]["id"]);
    assert!(second.get("next_cursor").is_none());
    let mut changed = value;
    changed.pop();
    changed.push('x');
    for base in [
        path(&changed),
        "/v1/session-page?limit=1&label=unlabeled".into(),
        "/v1/session-page?limit=1".into(),
    ] {
        let wrong = request(app.clone(), "GET", &format!("{base}&cursor={cursor}"), "").await;
        assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);
    }
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn archive_rejects_new_edits_but_preserves_committed_receipts() {
    let (_root, app) = fixture(true);
    let id = "1".repeat(32);
    let path = format!("/v1/sessions/{id}");
    let labels_path = format!("{path}/labels");
    let create = json!({"id":id,"cwd":app.config.cwd});
    let row = write(&app, "POST", "/v1/sessions", &create, StatusCode::OK).await;
    let labels = json!([{"key":"project","value":"release"}]);
    let original = edit('a', &row, &labels);
    let receipt = write(&app, "PUT", &labels_path, &original, StatusCode::OK).await;
    app.sessions.archive(&id, "test", true).unwrap();
    for unload in [false, true] {
        if unload {
            app.sessions.unload_idle(Duration::ZERO);
        }
        let archived = get(&app, &path).await;
        assert_eq!(archived["status"], "closed");
        assert_eq!(archived["labels"], labels);
        assert_eq!(archived["cwd"], row["cwd"]);
        let clear = edit('b', &archived, &json!([]));
        write(&app, "PUT", &labels_path, &clear, StatusCode::GONE).await;
        assert_eq!(
            write(&app, "PUT", &labels_path, &original, StatusCode::OK).await,
            receipt
        );
    }
    assert_eq!(
        journal_events(&app, &id)
            .iter()
            .filter(|e| e["type"] == "labels.set")
            .count(),
        1
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn a_chapter_cannot_acquire_session_labels() {
    let (_root, app) = fixture(true);
    let row = write(&app, "PUT", "/v1/assistant", &json!({}), StatusCode::OK).await;
    let id = row["id"].as_str().unwrap();
    let path = format!("/v1/sessions/{id}/labels");
    let before = journal_events(&app, id);
    let change = edit('b', &row, &json!([{"key":"project","value":"release"}]));
    let error = write(&app, "PUT", &path, &change, StatusCode::CONFLICT).await;
    assert!(
        error["error"]
            .as_str()
            .unwrap()
            .contains("assistant profile")
    );
    assert_eq!(journal_events(&app, id), before);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn volume_retry_uses_original_labels_and_preserves_workspace() {
    let (root, app) = fixture(true);
    let source = root.path().join("input");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("file"), "source").unwrap();
    let id = "1".repeat(32);
    let label = json!({"key":"stage","value":"release"});
    let mut create =
        json!({"id":id,"labels":[label],"inputs":[{"name":"notes","directory":source}]});
    let terminal = async |create: &Value| {
        let response = request(
            app.clone(),
            "POST",
            "/v1/volume-sessions",
            &create.to_string(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = super::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let last = bytes
            .split(|byte| *byte == b'\n')
            .rfind(|line| !line.is_empty())
            .unwrap();
        serde_json::from_slice::<Value>(last).unwrap()
    };
    let result = terminal(&create).await;
    assert_eq!(result["type"], "result", "{result}");
    let row = &result["result"];
    assert_eq!(row["labels"], json!([label]));
    let copied = std::path::Path::new(row["cwd"].as_str().unwrap()).join("notes/file");
    std::fs::write(&copied, "keep my edits").unwrap();
    write(
        &app,
        "PUT",
        &format!("/v1/sessions/{id}/labels"),
        &edit('c', row, &json!([])),
        StatusCode::OK,
    )
    .await;
    let retry = terminal(&create).await;
    assert_eq!(retry["result"]["volume"], row["volume"]);
    assert_eq!(retry["result"]["labels"], json!([]));
    assert_eq!(std::fs::read_to_string(&copied).unwrap(), "keep my edits");
    create["labels"] = json!([]);
    let different = terminal(&create).await;
    assert_eq!(different["type"], "error", "{different}");
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn children_and_forks_keep_their_snapshot_and_explicit_overrides() {
    let (root, app) = fixture(true);
    let parent = "1".repeat(32);
    let seq = super::fork_source(&app, root.path(), &parent).await;
    let path = format!("/v1/sessions/{parent}");
    let row = get(&app, &path).await;
    let snapshot = json!([{"key":"stage","value":"snapshot"}]);
    let labels_path = format!("{path}/labels");
    write(
        &app,
        "PUT",
        &labels_path,
        &edit('b', &row, &snapshot.clone()),
        StatusCode::OK,
    )
    .await;
    let child =
        json!({"id":"2".repeat(32),"parent":{"session":parent,"call":"child"},"cwd":root.path()});
    let create = |body| write(&app, "POST", "/v1/sessions", body, StatusCode::OK);
    let inherited = create(&child).await;
    assert_eq!(inherited["labels"], snapshot);
    let mut override_child = child.clone();
    override_child["id"] = json!("3".repeat(32));
    override_child["labels"] = json!([]);
    assert_eq!(create(&override_child).await["labels"], json!([]));

    let current = get(&app, &path).await;
    write(
        &app,
        "PUT",
        &labels_path,
        &edit('c', &current, &json!([])),
        StatusCode::OK,
    )
    .await;
    assert_eq!(create(&child).await["labels"], snapshot);
    let forks = format!("{path}/forks");
    let mut fork = json!({"id":"4".repeat(32),"seq":seq,"expected_incarnation":row["incarnation"]});
    let before_edit = write(&app, "POST", &forks, &fork, StatusCode::OK).await;
    assert_eq!(before_edit["labels"], json!([]));
    fork["labels"] = snapshot.clone();
    write(&app, "POST", &forks, &fork, StatusCode::CONFLICT).await;
    fork["id"] = json!("5".repeat(32));
    let custom = write(&app, "POST", &forks, &fork, StatusCode::OK).await;
    assert_eq!(custom["labels"], snapshot);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn a_project_on_an_old_child_does_not_become_a_label_on_its_fork() {
    let (root, app) = fixture(true);
    let source = "1".repeat(32);
    let project = "a".repeat(32);
    // A pre-label child with a recorded association and missing ancestry.
    let child = app
        .sessions
        .create_raw(
            json!({
                "id":source,"cwd":root.path(),"project_id":project,
                "parent":{"session":"2".repeat(32),"machine":"missing","call":"legacy"},
                "settings":{"provider":"unconfigured-fork-test"}
            }),
            Vec::new(),
        )
        .unwrap();
    assert!(child.events()[0]["session"].get("labels").is_none());
    let path = format!("/v1/sessions/{source}");
    write(
        &app,
        "POST",
        &format!("{path}/commands"),
        &json!({
            "type":"input.submit","id":"b".repeat(32),"mode":"queue","text":"fork point"
        }),
        StatusCode::OK,
    )
    .await;
    let seq = child
        .events()
        .iter()
        .find(|e| e["type"] == "message")
        .unwrap()["seq"]
        .clone();
    let fork = write(
        &app,
        "POST",
        &format!("{path}/forks"),
        &json!({
            "id":"3".repeat(32),"seq":seq
        }),
        StatusCode::OK,
    )
    .await;
    assert_eq!(fork["labels"], child.info()["labels"]);
    assert_eq!(fork["labels"], json!([]));
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn private_socket_restart_replays_the_original_receipt() {
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let mut config = crate::Config::new(
        root.path().join("state"),
        root.path().join("home"),
        root.path().into(),
    );
    config.tailscale = Some(false);
    config.tailscale_announce = Some(false);
    config.mdns = Some(false);
    let socket = config.state_dir.join("ev.sock");
    let id = "a".repeat(32);
    let path = format!("/v1/sessions/{id}");
    let mut retry = None;
    for _ in 0..2 {
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let mut task = tokio::spawn(crate::run_until(config.clone(), async move {
            let _ = stopped.await;
        }));
        tokio::time::timeout(Duration::from_secs(5), async {
            while !socket.exists() {
                assert!(!task.is_finished(), "{:?}", (&mut task).await);
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        if retry.is_none() {
            let labels = json!([{"key":"team","value":"release"}]);
            let create = json!({"id":id,"general":true,"labels":labels});
            let row = socket_json(&socket, "POST", "/v1/sessions", &create).await;
            assert_eq!(row["labels"], labels);
            retry = Some(edit('c', &row, &json!([])));
        } else {
            let row = socket_json(&socket, "GET", &path, &Value::Null).await;
            assert_eq!(row["labels"], json!([]));
        }
        let receipt = socket_json(
            &socket,
            "PUT",
            &format!("{path}/labels"),
            retry.as_ref().unwrap(),
        )
        .await;
        assert_eq!(receipt["revision"], 1);
        assert_eq!(receipt["current_revision"], 1);
        stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(!socket.exists());
    }
}

async fn socket_json(socket: &std::path::Path, method: &str, path: &str, body: &Value) -> Value {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nX-Ev-Client: labels-test\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_string(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert!(
        response.starts_with("HTTP/1.1 200 "),
        "{request}: {response}"
    );
    serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[tokio::test]
async fn a_session_without_an_incarnation_can_be_labelled() {
    let (_root, app) = fixture(true);
    let id = "1".repeat(32);
    let other = "2".repeat(32);
    for id in [&id, &other] {
        let create = json!({"id":id,"general":true});
        write(&app, "POST", "/v1/sessions", &create, StatusCode::OK).await;
    }
    app.sessions.unload_idle(Duration::ZERO);
    // as journals were before incarnations were recorded.
    let journal = app.config.state_dir.join(format!("sessions/{id}.jsonl"));
    let mut events = journal_events(&app, &id);
    events[0]["session"]
        .as_object_mut()
        .unwrap()
        .remove("incarnation");
    let lines = events.iter().map(|event| format!("{event}\n"));
    std::fs::write(&journal, lines.collect::<String>()).unwrap();

    let release = json!([{"key":"stage","value":"release"}]);
    let path = format!("/v1/sessions/{id}");
    let labels_path = format!("{path}/labels");
    let mut edit = json!({"request_id":"c".repeat(32),"expected_incarnation":"d".repeat(32),
        "expected_revision":0,"labels":release});
    write(&app, "PUT", &labels_path, &edit, StatusCode::CONFLICT).await;
    edit["expected_incarnation"] = json!("");
    write(&app, "PUT", &labels_path, &edit, StatusCode::OK).await;
    // the journal replays and the retry is recognized.
    write(&app, "PUT", &labels_path, &edit, StatusCode::OK).await;
    assert_eq!(get(&app, &path).await["labels"], release);
    // a recorded incarnation is still required.
    edit["expected_revision"] = json!(0);
    let path = format!("/v1/sessions/{other}/labels");
    write(&app, "PUT", &path, &edit, StatusCode::CONFLICT).await;
    app.sessions.shutdown().unwrap();
}
