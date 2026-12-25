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
    let release = json!({"id":"a".repeat(32),"name":"release"});
    let backend = json!({"id":"b".repeat(32),"name":"backend"});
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
    for (label, len) in [(&release, 1), (&backend, 0)] {
        let page = get(
            &app,
            &format!("/v1/session-page?label={}", label["id"].as_str().unwrap()),
        )
        .await;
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

/// What a server from before labels left: the catalog of work projects,
/// by id and name.
fn catalog(app: &App, projects: &[(&str, &str)]) {
    let directory = app.config.state_dir.join("project-catalog");
    ev_store::fs::private_dir(&directory).unwrap();
    let projects: serde_json::Map<_, _> = projects
        .iter()
        .map(|(id, name)| ((*id).to_owned(), json!({"id":id,"name":name})))
        .collect();
    let bytes = json!({ "projects": projects }).to_string();
    ev_store::fs::replace(&directory.join("catalog.json"), bytes.as_bytes()).unwrap();
}

/// A session such a server created in a directory, in `project`.
fn recorded_in_project(app: &App, id: &str, project: &str) {
    let description = json!({"id":id,"cwd":app.config.cwd,"project_id":project,
        "settings":{"provider":"codex","model":"m","permissions":"full-access"}});
    app.sessions.create_raw(description, Vec::new()).unwrap();
}

#[tokio::test]
async fn legacy_moves_and_missing_catalog_survive_archive_and_replay() {
    let (_root, app) = fixture(true);
    let (first, moved) = ("a".repeat(32), "b".repeat(32));
    catalog(&app, &[(&first, "Same name"), (&moved, "Same name")]);
    let cwd = app.config.cwd.clone();
    // one for each choice about the workspace at archive.
    for (digit, keep) in [("1", true), ("2", false)] {
        let id = digit.repeat(32);
        let path = format!("/v1/sessions/{id}");
        catalog(&app, &[(&first, "Same name"), (&moved, "Same name")]);
        recorded_in_project(&app, &id, &first);
        let old = get(&app, &path).await;
        assert_eq!(old["labels"][0]["name"], "Same name");
        assert_eq!(app.sessions.unload_idle(Duration::ZERO), [id.as_str()]);
        let journal = app.config.state_dir.join(format!("sessions/{id}.jsonl"));
        let change = json!({"seq":2,"time":"2026-10-18T10:00:00Z","type":"project.association",
            "project_association":{"request_id":"c".repeat(32),"expected_revision":0,
                "project_id":moved}});
        let mut recorded = std::fs::read_to_string(&journal).unwrap();
        recorded = format!("{recorded}{change}\n");
        std::fs::write(&journal, &recorded).unwrap();

        let row = get(&app, &path).await;
        assert_eq!(
            row["labels"],
            json!([{"id":format!("project:{moved}"),"name":"Same name"}])
        );
        assert_ne!(old["labels"][0]["id"], row["labels"][0]["id"]);
        let labels_path = format!("{path}/labels");
        let stale = edit('d', &old, &json!([]));
        write(&app, "PUT", &labels_path, &stale, StatusCode::CONFLICT).await;
        catalog(&app, &[(&first, "Same name")]);
        let choice = json!({ "keep_workspace": keep });
        let archive = format!("{path}/archive");
        write(&app, "PUT", &archive, &choice, StatusCode::OK).await;
        app.sessions.unload_idle(Duration::ZERO);
        let archived = get(&app, &path).await;
        assert_eq!(archived["labels"][0]["name"], moved);
        assert_eq!(archived["status"], "closed");
        let clear = edit('d', &archived, &json!([]));
        for _ in 0..2 {
            write(&app, "PUT", &labels_path, &clear, StatusCode::OK).await;
            let row = get(&app, &path).await;
            assert_eq!(row["labels"], json!([]));
            assert_eq!(row["cwd"], json!(cwd));
        }
        let now = std::fs::read_to_string(&journal).unwrap();
        assert!(now.starts_with(&recorded), "a journal is never rewritten");
        assert_eq!(
            journal_events(&app, &id)
                .iter()
                .filter(|e| e["type"] == "labels.set")
                .count(),
            1
        );
        let deleted = request(app.clone(), "DELETE", &path, "").await;
        assert_eq!(deleted.status(), StatusCode::OK);
        assert!(!journal.exists());
    }
    assert!(cwd.is_dir());
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn volume_retry_uses_original_labels_and_preserves_workspace() {
    let (root, app) = fixture(true);
    let source = root.path().join("input");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("file"), "source").unwrap();
    let id = "1".repeat(32);
    let label = json!({"id":"a".repeat(32),"name":"release"});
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
    let snapshot = json!([{"id":"a".repeat(32),"name":"snapshot"}]);
    let labels_path = format!("{path}/labels");
    write(
        &app,
        "PUT",
        &labels_path,
        &edit('b', &row, &snapshot.clone()),
        StatusCode::OK,
    )
    .await;
    let child = json!({"id":"2".repeat(32),"parent":{"session":parent,"call":"child"},"cwd":root.path(),"permissions":"read-only"});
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
async fn legacy_child_fork_uses_its_own_project_even_without_ancestor() {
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
                "settings":{"provider":"unconfigured-fork-test","permissions":"read-only"}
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
    assert_eq!(fork["labels"][0]["id"], format!("project:{project}"));
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn private_socket_restart_does_not_restore_removed_legacy_label() {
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
    let project = "b".repeat(32);
    let path = format!("/v1/sessions/{id}");
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let app = crate::make_app(
        config.clone(),
        "secret".into(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap();
    catalog(&app, &[(&project, "release")]);
    recorded_in_project(&app, &id, &project);
    app.sessions.shutdown().unwrap();
    drop(app);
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
            let row = socket_json(&socket, "GET", &path, &Value::Null).await;
            assert_eq!(row["labels"][0]["name"], "release");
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
async fn a_migrated_label_is_committed_under_its_project_name() {
    let (_root, app) = fixture(true);
    let project = "a".repeat(32);
    catalog(&app, &[(&project, "release")]);
    let cwd = app.config.cwd.clone();
    let parent = "1".repeat(32);
    let dormant = "2".repeat(32);
    let child = "3".repeat(32);
    for id in [&parent, &dormant] {
        recorded_in_project(&app, id, &project);
    }
    let committed = json!([{"id":format!("project:{project}"),"name":"release"}]);
    let create = json!({"id":child,"cwd":cwd,"parent":{"session":parent,"call":"child"}});
    write(&app, "POST", "/v1/sessions", &create, StatusCode::OK).await;
    assert_eq!(
        journal_events(&app, &child)[0]["session"]["labels"],
        committed
    );

    // what a client that folds the journal alone sends back.
    let raw = json!([{"id":format!("project:{project}"),"name":project}]);
    let mut edits = Vec::new();
    for id in [&parent, &dormant] {
        let row = get(&app, &format!("/v1/sessions/{id}")).await;
        if *id == dormant {
            app.sessions.unload_idle(Duration::ZERO);
        }
        let path = format!("/v1/sessions/{id}/labels");
        let edit = edit('c', &row, &raw.clone());
        let receipt = write(&app, "PUT", &path, &edit, StatusCode::OK).await;
        assert_eq!(receipt["labels"], committed);
        edits.push((id, path, edit));
    }
    // a retry is the same request whatever the catalog says by then.
    catalog(&app, &[(&project, "shipped")]);
    for (id, path, edit) in edits {
        let retry = write(&app, "PUT", &path, &edit, StatusCode::OK).await;
        assert_eq!(retry["labels"], committed);
        let events = journal_events(&app, id);
        let set = events
            .iter()
            .filter(|e| e["type"] == "labels.set")
            .collect::<Vec<_>>();
        assert_eq!(set.len(), 1);
        assert_eq!(set[0]["labels_set"]["labels"], committed);
    }
    app.sessions.shutdown().unwrap();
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

    let release = json!([{"id":"a".repeat(32),"name":"release"}]);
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
