use super::super::page::{MAX_PAGE_BYTES, PAGE_OVERHEAD};
use super::*;
use axum::http::StatusCode;

async fn page_json(app: &App, path: &str, status: StatusCode) -> Value {
    let response = get(app, path).await.unwrap();
    assert_eq!(response.status(), status, "{path}");
    let bytes = axum::body::to_bytes(response.into_body(), MAX_PAGE_BYTES)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn a_page_scan_leaves_catalogue_turn_and_workers_for_listings() {
    let (_root, mut app) = finished(2);
    app.shared_mut().handlers = Arc::new(tokio::sync::Semaphore::new(2));
    let (entered, paused) = tokio::sync::oneshot::channel();
    let (release, resume) = std::sync::mpsc::channel::<()>();
    *app.listing.before_scan.lock().unwrap() = Some(Box::new(move || {
        entered.send(()).unwrap();
        let _ = resume.recv();
    }));
    let held = tokio::spawn(get(&app, "/v1/session-page?limit=1"));
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        paused.await.unwrap();
        let mut queued = get(&app, "/v1/session-page?limit=1");
        let polled =
            std::future::poll_fn(|cx| std::task::Poll::Ready(queued.as_mut().poll(cx))).await;
        assert!(polled.is_pending());
        assert_eq!(app.handlers.available_permits(), 1);
        assert_eq!(
            get(&app, "/v1/sessions").await.unwrap().status(),
            axum::http::StatusCode::OK
        );
    })
    .await;
    drop(release);
    held.await.unwrap().unwrap();
    result.expect("listing completed while page scan was held");
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn session_pages_order_instants_and_break_ties_by_id() {
    let (root, app) = finished(0);
    for (number, time) in [
        (0, "2025-01-02T02:00:00+02:00"),
        (1, "2025-01-02T01:30:00Z"),
        (2, "2025-01-02T05:30:00+04:00"),
    ] {
        let id = finished_id(number);
        let event =
            json!({"seq":1,"time":time,"type":"session","session":{"id":id,"cwd":root.path()}});
        std::fs::write(
            root.path().join(format!("state/sessions/{id}.jsonl")),
            format!("{event}\n"),
        )
        .unwrap();
    }
    let mut ids = Vec::new();
    let mut path = "/v1/session-page?limit=1".to_owned();
    loop {
        let page = page_json(&app, &path, StatusCode::OK).await;
        ids.push(page["sessions"][0]["id"].as_str().unwrap().to_owned());
        let Some(cursor) = page["next_cursor"].as_str() else {
            break;
        };
        path = format!("/v1/session-page?limit=1&cursor={cursor}");
    }
    assert_eq!(ids, [finished_id(1), finished_id(2), finished_id(0)]);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn session_page_enforces_byte_limit_and_rejects_oversized_row() {
    let (_root, app) = finished(2);
    for i in 0..2 {
        put(&app, "jev", &finished_id(i), &"x".repeat(1_100_000));
    }
    let first = page_json(&app, "/v1/session-page?limit=2", StatusCode::OK).await;
    assert_eq!(first["sessions"].as_array().unwrap().len(), 1);
    let cursor = first["next_cursor"].as_str().unwrap();
    let second = page_json(
        &app,
        &format!("/v1/session-page?limit=2&cursor={cursor}"),
        StatusCode::OK,
    )
    .await;
    assert_eq!(second["sessions"].as_array().unwrap().len(), 1);
    assert!(second.get("next_cursor").is_none());
    // a valid prefix must be returned even when its next row is too large.
    put(&app, "jev", &finished_id(0), "x");
    put(&app, "jev", &finished_id(1), &"x".repeat(MAX_PAGE_BYTES));
    let prefix = page_json(&app, "/v1/session-page?limit=2", StatusCode::OK).await;
    assert_eq!(prefix["sessions"][0]["id"], finished_id(0));
    let cursor = prefix["next_cursor"].as_str().unwrap();
    let error = page_json(
        &app,
        &format!("/v1/session-page?limit=2&cursor={cursor}"),
        StatusCode::INTERNAL_SERVER_ERROR,
    )
    .await;
    assert_eq!(error["error"], "session row exceeds page byte limit");
    assert_eq!(error["reason"], "session_page_row_too_large");

    // include the envelope when deciding whether a row can fit alone.
    put(&app, "jev", &finished_id(0), "x");
    let full = get(&app, "/v1/sessions").await.unwrap();
    let bytes = axum::body::to_bytes(full.into_body(), usize::MAX)
        .await
        .unwrap();
    let rows: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
    let row = rows.iter().find(|row| row["id"] == finished_id(0)).unwrap();
    let base = serde_json::to_vec(row).unwrap().len();
    let target = MAX_PAGE_BYTES - PAGE_OVERHEAD - b"{\"sessions\":[".len() + 1;
    put(&app, "jev", &finished_id(0), &"x".repeat(target - base + 1));
    let response = get(&app, "/v1/session-page?limit=2").await.unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn cursors_survive_refresh_but_reject_a_changed_listing() {
    let (root, app) = finished(7);
    for (number, parent, closed) in [
        (7, json!({"session":finished_id(0),"call":"child"}), false),
        (8, Value::Null, true),
    ] {
        let id = finished_id(number);
        let time = "2025-01-01T00:00:00Z";
        let event = json!({"seq":1,"time":time,"type":"session","session":{"id":id,"cwd":root.path(),"parent":parent}});
        let mut journal = format!("{event}\n");
        if closed {
            journal.push_str(&format!(
                "{}\n",
                json!({"seq":2,"time":time,"type":"close"})
            ));
        }
        std::fs::write(
            root.path().join(format!("state/sessions/{id}.jsonl")),
            journal,
        )
        .unwrap();
    }
    let now = Instant::now();
    let wall = chrono::Utc::now().fixed_offset();
    app.listing.set_time(now, wall);
    let full = get(&app, "/v1/sessions").await.unwrap();
    let bytes = axum::body::to_bytes(full.into_body(), usize::MAX)
        .await
        .unwrap();
    let full: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
    let mut expected: Vec<_> = full
        .iter()
        .filter(|row| row["status"] == "idle" && row["parent"].is_null())
        .cloned()
        .collect();
    expected.sort_unstable_by_key(|row| {
        (
            Reverse(row["updated"].as_str().unwrap().parse::<Time>().unwrap()),
            row["id"].as_str().unwrap().to_owned(),
        )
    });
    assert_eq!(expected.len(), 7);
    let mut actual = Vec::new();
    let mut cursor = None;
    loop {
        let path = match &cursor {
            Some(cursor) => {
                format!("/v1/session-page?status=idle&top_level=true&limit=3&cursor={cursor}")
            }
            None => "/v1/session-page?status=idle&top_level=true&limit=3".to_owned(),
        };
        let value = page_json(&app, &path, StatusCode::OK).await;
        actual.extend(value["sessions"].as_array().unwrap().iter().cloned());
        cursor = value["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(actual, expected);
    let value = page_json(&app, "/v1/session-page?limit=1", StatusCode::OK).await;
    let cursor = value["next_cursor"].as_str().unwrap();
    let projection = || {
        app.listing
            .kept
            .lock()
            .unwrap()
            .listed
            .as_ref()
            .unwrap()
            .projection
            .clone()
    };
    let original = projection();
    assert!(original.page_order.get().is_some());
    assert_eq!(
        get(&app, &format!("/v1/session-page?limit=2&cursor={cursor}"))
            .await
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    app.listing
        .set_time(now + MAX_AGE + Duration::from_secs(1), wall);
    let continuation = format!("/v1/session-page?limit=1&cursor={cursor}");
    assert_eq!(
        get(&app, &continuation).await.unwrap().status(),
        StatusCode::OK
    );
    assert!(Arc::ptr_eq(&original, &projection()));
    put(&app, "jev", &finished_id(0), "verified");
    let error = page_json(&app, &continuation, StatusCode::CONFLICT).await;
    assert_eq!(error["reason"], "session_page_changed");
    let changed = projection();
    assert!(!Arc::ptr_eq(&original, &changed));
    assert!(changed.page_order.get().is_none());
    page_json(&app, "/v1/session-page?limit=1", StatusCode::OK).await;
    assert!(changed.page_order.get().is_some());
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn page_index_reuse_checks_bytes_and_spans_even_if_tag_is_unchanged() {
    let (_root, app) = finished(2);
    let wall = chrono::Utc::now().fixed_offset();
    let mut tick = Instant::now();
    app.listing.set_time(tick, wall);
    for change_bytes in [true, false] {
        page_json(&app, "/v1/session-page?limit=1", StatusCode::OK).await;
        let old = {
            let mut kept = app.listing.kept.lock().unwrap();
            let listed = kept.listed.as_mut().unwrap();
            if change_bytes {
                let mut body = listed.body.to_vec();
                body[1] ^= 1;
                listed.body = body.into();
            } else {
                Arc::get_mut(&mut listed.projection).unwrap().rows[0].len += 1;
            }
            listed.projection.clone()
        };
        tick += MAX_AGE + Duration::from_secs(1);
        app.listing.set_time(tick, wall);
        get(&app, "/v1/sessions").await.unwrap();
        let kept = app.listing.kept.lock().unwrap();
        let listed = kept.listed.as_ref().unwrap();
        assert!(!Arc::ptr_eq(&old, &listed.projection));
    }
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn page_query_rejects_malformed_filters_and_limits() {
    let (_root, app) = finished(1);
    for query in [
        "status=unknown",
        "status=idle,",
        "top_level=yes",
        "limit=0",
        "limit=101",
        "limit=",
        "cursor=bad",
        "extra=1",
        "limit=1&limit=2",
        "status=%zz",
    ] {
        let response = get(&app, &format!("/v1/session-page?{query}"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{query}");
    }
    let value = page_json(&app, "/v1/session-page?status=question", StatusCode::OK).await;
    assert_eq!(value, json!({"sessions":[]}));
    app.sessions.shutdown().unwrap();
}
