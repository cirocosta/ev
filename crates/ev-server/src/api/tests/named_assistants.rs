use super::*;

async fn profiles(app: &App) -> Value {
    let response = request(app.clone(), "GET", "/v1/assistants", "").await;
    assert_eq!(response.status(), StatusCode::OK);
    value(response).await
}

async fn put_labels(app: &App, path: &str, body: &Value, expected: StatusCode) -> Value {
    let response = request(app.clone(), "PUT", path, &body.to_string()).await;
    let status = response.status();
    let result = value(response).await;
    assert_eq!(status, expected, "{path}: {result}");
    result
}

#[tokio::test]
async fn labels_edit_profiles_without_opening_chapters() {
    let (root, app) = fixture(true);
    let empty = profiles(&app).await;
    let revision = &empty["primary"]["revision"];
    assert!(revision.as_str().is_some_and(|s| !s.is_empty()));
    assert_eq!(empty["primary"]["labels"], json!([]));
    assert_eq!(empty["named"], json!([]));
    assert!(!root.path().join("home/assistants").exists());

    let primary = "/v1/assistant/labels";
    let area = json!({"key":"area","value":"Delivery"});
    let project = json!({"key":"project","value":"ev"});
    let edit = json!({"revision":revision,"labels":[project, area]});
    let saved = put_labels(&app, primary, &edit, StatusCode::OK).await;
    assert_ne!(saved["revision"], *revision);
    assert_eq!(saved["labels"], json!([area, project]));
    let stale = put_labels(&app, primary, &edit, StatusCode::CONFLICT).await;
    assert_eq!(stale["reason"], "assistant_revision_mismatch");

    let id = "a".repeat(32);
    let create =
        json!({"id":id,"name":"A","project":root.path(),"labels":[project,area]}).to_string();
    let post = || request(app.clone(), "POST", "/v1/assistants", &create);
    let initial = value(post().await).await;
    assert_eq!(initial["labels"], saved["labels"]);
    let named = format!("/v1/assistants/{id}/labels");
    let edit = json!({"revision":initial["revision"],"labels":[area]});
    let updated = put_labels(&app, &named, &edit, StatusCode::OK).await;
    assert_ne!(updated["revision"], initial["revision"]);
    assert_eq!(updated["labels"], json!([area]));
    assert_eq!(updated["project"], initial["project"]);
    let stale = put_labels(&app, &named, &edit, StatusCode::CONFLICT).await;
    assert_eq!(stale["reason"], "assistant_revision_mismatch");
    assert_eq!(value(post().await).await, updated);
    let catalog = json!({"primary":saved,"named":[{"config":updated,"current":null}]});
    assert_eq!(profiles(&app).await, catalog);
    assert_eq!(app.sessions.list_shared().unwrap(), [] as [Arc<Value>; 0]);
    assert_eq!(app.sessions.loaded_infos(), [] as [Value; 0]);
    let app = reopen(app);
    assert_eq!(profiles(&app).await, catalog);
    assert_eq!(app.sessions.list_shared().unwrap(), [] as [Arc<Value>; 0]);
    for (path, revision) in [
        (primary, &saved["revision"]),
        (&named, &updated["revision"]),
    ] {
        let cleared = put_labels(
            &app,
            path,
            &json!({"revision":revision,"labels":[]}),
            StatusCode::OK,
        )
        .await;
        assert_eq!(cleared["labels"], json!([]));
    }
    let empty = profiles(&app).await;
    assert_eq!(empty["primary"]["labels"], json!([]));
    assert_eq!(empty["named"][0]["config"]["labels"], json!([]));
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn invalid_label_requests_leave_profiles_untouched() {
    let (root, app) = fixture(true);
    let empty = profiles(&app).await;
    let revision = &empty["primary"]["revision"];
    let path = "/v1/assistant/labels";
    let stale = json!({"revision":"stale","labels":[]});
    put_labels(&app, path, &stale, StatusCode::CONFLICT).await;
    let area = json!({"key":"area","value":"Delivery"});
    let duplicate = json!([area, area]);
    let mut edit = json!({"revision":revision,"labels":duplicate});
    put_labels(&app, path, &edit, StatusCode::BAD_REQUEST).await;
    let id = "b".repeat(32);
    let create = json!({"id":id,"name":"A","labels":duplicate}).to_string();
    let response = request(app.clone(), "POST", "/v1/assistants", &create).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(!root.path().join("home/assistants").exists());

    let create = json!({"id":id,"name":"A"}).to_string();
    let config = value(request(app.clone(), "POST", "/v1/assistants", &create).await).await;
    let catalog = profiles(&app).await;
    let named = format!("/v1/assistants/{id}/labels");
    edit["revision"] = config["revision"].clone();
    put_labels(&app, &named, &edit, StatusCode::BAD_REQUEST).await;
    edit["labels"] = json!([]);
    edit["project"] = json!(root.path());
    put_labels(&app, &named, &edit, StatusCode::BAD_REQUEST).await;
    assert_eq!(profiles(&app).await, catalog);
    assert_eq!(app.sessions.list_shared().unwrap(), [] as [Arc<Value>; 0]);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn malformed_assistant_ownership_does_not_become_default_or_discoverable() {
    let (root, app) = fixture(true);
    let id = "e".repeat(32);
    let file = root
        .path()
        .join("state/sessions")
        .join(format!("{id}.jsonl"));
    let fixture = json!({"type":"session","seq":1,"time":"2026-10-18T10:00:00Z","session": {
        "id":id,"general":true,"cwd":root.path(),"assistant":{"chapter":11,"owner":null}
    }});
    std::fs::write(&file, format!("{fixture}\n")).unwrap();
    assert_eq!(
        value(request(app.clone(), "GET", "/v1/sessions", "").await).await,
        json!([])
    );
    assert_eq!(profiles(&app).await["named"], json!([]));
    let response = request(app.clone(), "GET", &format!("/v1/sessions/{id}"), "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let damaged = value(response).await;
    assert_eq!(damaged["status"], "closed");
    assert!(damaged["damaged"].is_string());
    assert!(app.sessions.get(&id).is_err());
    let default = value(request(app.clone(), "PUT", "/v1/assistant", "{}").await).await;
    assert_eq!(default["assistant"]["chapter"], 1);
    assert_ne!(default["id"], id);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one catalog seen by old and new clients
async fn named_assistants_opt_into_discovery_and_cannot_schedule() {
    let (root, app) = fixture(true);
    let catalog = "/v1/assistants";
    assert_eq!(profiles(&app).await["named"], json!([]));
    assert!(!root.path().join("home/assistants").exists());
    assert_eq!(
        app.sessions.list_shared().unwrap(),
        [] as [std::sync::Arc<Value>; 0]
    );

    let default = value(request(app.clone(), "PUT", "/v1/assistant", "{}").await).await;
    assert!(default["assistant"].get("owner").is_none());
    let legacy = request(app.clone(), "GET", "/v1/sessions", "").await;
    let tag = legacy.headers()[header::ETAG].clone();
    let legacy = value(legacy).await;
    let id = "a".repeat(32);
    let create =
        json!({"id":id,"name":"First","project":root.path(),"instructions":"one"}).to_string();
    let initial = value(request(app.clone(), "POST", catalog, &create).await).await;
    assert_eq!(initial["id"], id);
    assert_eq!(initial["labels"], json!([]));
    assert_eq!(
        profiles(&app).await["named"],
        json!([{"config":initial,"current":null}])
    );
    assert_eq!(app.sessions.list_shared().unwrap().len(), 1);

    let open = format!("{catalog}/{id}/open");
    let chapter = value(request(app.clone(), "PUT", &open, "").await).await;
    assert_eq!(chapter["assistant"]["owner"], id);
    assert_eq!(chapter["assistant"]["chapter"], 1);
    assert_ne!(chapter["id"], default["id"]);
    let path = format!("/v1/sessions/{}", chapter["id"].as_str().unwrap());
    let shown = value(request(app.clone(), "GET", &path, "").await).await;
    assert_eq!(shown["incarnation"], chapter["incarnation"]);
    assert_eq!(shown["assistant"]["owner"], id);
    let rows = profiles(&app).await;
    assert_eq!(rows["named"][0]["current"]["id"], chapter["id"]);

    assert_eq!(
        value(request(app.clone(), "GET", "/v1/sessions", "").await).await,
        legacy
    );
    let hints = value(
        request(
            app.clone(),
            "GET",
            "/v1/sessions?last=1&top_level=true&status=idle",
            "",
        )
        .await,
    )
    .await;
    assert_eq!(hints, legacy);
    let page = value(request(app.clone(), "GET", "/v1/session-page?limit=1", "").await).await;
    assert_eq!(page["sessions"], legacy);
    let conditional = Request::get("/v1/sessions")
        .header("X-Ev-Client", "test")
        .header(header::IF_NONE_MATCH, tag)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        crate::router(app.clone())
            .oneshot(conditional)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_MODIFIED
    );

    let name = format!("{catalog}/{id}/name");
    let saved = value(
        request(
            app.clone(),
            "PUT",
            &name,
            &json!({"revision":initial["revision"],"name":"Renamed"}).to_string(),
        )
        .await,
    )
    .await;
    assert_eq!(saved["name"], "Renamed");
    assert_ne!(saved["revision"], initial["revision"]);
    let instructions = format!("{catalog}/{id}/instructions");
    let stale = request(
        app.clone(),
        "PUT",
        &instructions,
        &json!({"revision":initial["revision"],"instructions":"draft"}).to_string(),
    )
    .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(value(stale).await["reason"], "assistant_revision_mismatch");
    let edited = value(
        request(
            app.clone(),
            "PUT",
            &instructions,
            &json!({"revision":saved["revision"],"instructions":"two"}).to_string(),
        )
        .await,
    )
    .await;
    assert_eq!(edited["instructions"], "two");
    assert_eq!(
        value(request(app.clone(), "POST", catalog, &create).await).await,
        edited
    );
    let now = unix_now();
    let schedule = json!({"id":"b".repeat(32),"session":chapter["id"],"incarnation":chapter["incarnation"],"first_due":now+60,"interval":60,"revision":1,"instruction":"say hello","expires":now+120});
    let refused = request(app.clone(), "POST", "/v1/schedules", &schedule.to_string()).await;
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    assert!(!root.path().join("state/schedules").exists());
    assert_eq!(app.sessions.list_shared().unwrap().len(), 2);
    app.sessions.shutdown().unwrap();
}
