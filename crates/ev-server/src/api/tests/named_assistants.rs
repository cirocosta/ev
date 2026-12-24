use super::*;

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
    assert_eq!(
        value(request(app.clone(), "GET", "/v1/assistants", "").await).await,
        json!([])
    );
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
    let info = value(request(app.clone(), "GET", "/v1/info", "").await).await;
    assert!(
        info["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!(ev_protocol::NAMED_ASSISTANTS_CAPABILITY))
    );
    assert_eq!(
        value(request(app.clone(), "GET", catalog, "").await).await,
        json!([])
    );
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
    assert_eq!(
        value(request(app.clone(), "GET", catalog, "").await).await,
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
    let rows = value(request(app.clone(), "GET", catalog, "").await).await;
    assert_eq!(rows[0]["current"]["id"], chapter["id"]);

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
