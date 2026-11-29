use super::*;
use axum::{
    Json, Router,
    extract::Path,
    routing::{get, post},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

fn discussion_upstream(moved: &Arc<AtomicBool>, resolution_reads: &Arc<AtomicUsize>) -> Router {
    Router::new()
        .route("/user", get(|| async { Json(json!({"login": "owner"})) }))
        .route("/repos/o/r", get(|| async { Json(json!({"permissions": {"pull": true}})) }))
        .route("/repos/o/r/pulls/{number}", get({
            let moved = moved.clone();
            move |Path(number): Path<u64>| {
                let moved = moved.load(Ordering::Relaxed);
                async move {
                    let head = if moved && number == 1 { "3" } else { "1" };
                    let base = if moved && number == 2 { "4" } else { "2" };
                    Json(json!({"number": number, "head": {"sha": head.repeat(40)}, "base": {"sha": base.repeat(40)}}))
                }
            }
        }))
        .route("/repos/o/r/issues/{number}/comments", get({
            let moved = moved.clone();
            move |Path(number): Path<u64>| async move {
                // a push arrives during the REST discussion reads.
                if number == 1 {
                    moved.store(true, Ordering::Relaxed);
                }
                Json(json!([]))
            }
        }))
        .route("/repos/o/r/pulls/{number}/reviews", get(|| async { Json(json!([])) }))
        .route("/repos/o/r/pulls/{number}/comments", get(|Path(number): Path<u64>| async move {
            Json(json!([{"id": if number == 3 {17} else {3_123_456_789u64}, "path": "src.rs", "side": "RIGHT", "line": 3}]))
        }))
        .route("/graphql", post({
            let moved = moved.clone();
            let resolution_reads = resolution_reads.clone();
            move |Json(query): Json<Value>| {
                let reads = resolution_reads.clone();
                async move {
                reads.fetch_add(1, Ordering::Relaxed);
                let number = query["variables"]["number"].as_u64().unwrap();
                let document = query["query"].as_str().unwrap();
                if number == 3 && document.contains("fullDatabaseId") {
                    return Json(json!({"errors":[{"extensions":{"code":"undefinedField","typeName":"PullRequestReviewComment","fieldName":"fullDatabaseId"}}]}));
                }
                if number == 4 {
                    assert!(document.contains("fullDatabaseId"));
                    return Json(json!({"errors":[{"message":"temporary error"}]}));
                }
                let node = if number == 3 {
                    assert!(!document.contains("fullDatabaseId"));
                    assert!(query["variables"]["after"].is_null());
                    json!({"isResolved":true,"comments":{"nodes":[{"databaseId":17}]}})
                } else {
                    assert!(document.contains("first:100"));
                    json!({"id":"thread-17","viewerCanUnresolve":true,"isResolved":true,"comments":{"nodes":[{"fullDatabaseId":"3123456789"}]}})
                };
                // the base moves during the last discussion read, after REST.
                if query["variables"]["number"] == 2 {
                    moved.store(true, Ordering::Relaxed);
                }
                let page_info = match number {
                    6 => json!({}),
                    7 => json!({"hasNextPage":"false"}),
                    8 => json!({"hasNextPage":true,"endCursor":42}),
                    9 => json!({"hasNextPage":true,"endCursor":"repeat"}),
                    10 => json!({"hasNextPage":true,"endCursor":" "}),
                    _ => json!({"hasNextPage":number == 5,"endCursor":reads.load(Ordering::Relaxed).to_string()}),
                };
                Json(json!({"data": {"repository": {"pullRequest": {"reviewThreads": {
                    "nodes": [node],
                    "pageInfo": page_info
                }}}}}))
                }
            }
        }))
}

#[tokio::test]
async fn github_pull_discussion_checks_revision() {
    let moved = Arc::new(AtomicBool::new(false));
    let resolution_reads = Arc::new(AtomicUsize::new(0));
    let upstream = discussion_upstream(&moved, &resolution_reads);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let upstream = tokio::spawn(async { axum::serve(listener, upstream).await.unwrap() });
    let (root, app) = fixture(true);
    std::fs::create_dir_all(root.path().join("home")).unwrap();
    std::fs::write(
        root.path().join("home/github.json"),
        json!({"api_url": api_url, "token": "fixture-token", "repositories": ["o/r"]}).to_string(),
    )
    .unwrap();

    for number in [1, 2] {
        let path = format!("/v1/github/repos/o/r/pulls/{number}");
        moved.store(false, Ordering::Relaxed);
        let response = request(app.clone(), "GET", &path, "").await;
        assert_eq!(response.status(), StatusCode::CONFLICT, "PR {number}");

        let response = request(app.clone(), "GET", &path, "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let detail = value(response).await;
        let (head, base) = if number == 1 { ("3", "2") } else { ("1", "4") };
        assert_eq!(detail["head_sha"], head.repeat(40));
        assert_eq!(detail["base_sha"], base.repeat(40));
        assert_eq!(detail["head_sha"], detail["item"]["head"]["sha"]);
        assert_eq!(detail["base_sha"], detail["item"]["base"]["sha"]);
        assert_eq!(detail["threads"][0]["line"], 3);
        assert_eq!(detail["threads"][0]["resolved"], true);
        assert_eq!(detail["threads"][0]["id"], 3_123_456_789u64);
        assert_eq!(
            detail["threads"][0]["resolution_target"],
            json!({"thread_id":"thread-17", "viewer_can_resolve":false,"viewer_can_unresolve":true})
        );
    }
    for (number, reads, state) in [
        (3, 2, json!(true)),
        (4, 1, Value::Null),
        (5, 10, Value::Null),
        (6, 1, Value::Null),
        (7, 1, Value::Null),
        (8, 1, Value::Null),
        (9, 2, Value::Null),
        (10, 1, Value::Null),
    ] {
        resolution_reads.store(0, Ordering::Relaxed);
        let response = request(
            app.clone(),
            "GET",
            &format!("/v1/github/repos/o/r/pulls/{number}"),
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let detail = value(response).await;
        assert_eq!(detail["threads"][0]["resolved"], state);
        assert!(detail["threads"][0].get("resolution_target").is_none());
        assert_eq!(resolution_reads.load(Ordering::Relaxed), reads);
    }
    upstream.abort();
    app.sessions.shutdown().unwrap();
}
