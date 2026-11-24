use super::*;
use axum::{
    Json, Router,
    extract::Path,
    routing::{get, post},
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[tokio::test]
async fn github_pull_discussion_checks_revision() {
    let moved = Arc::new(AtomicBool::new(false));
    let upstream = Router::new()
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
        .route("/repos/o/r/pulls/{number}/comments", get(|| async {
            Json(json!([{"id": 17, "path": "src.rs", "side": "RIGHT", "line": 3}]))
        }))
        .route("/graphql", post({
            let moved = moved.clone();
            move |Json(query): Json<Value>| async move {
                // the base moves during the last discussion read, after REST.
                if query["variables"]["number"] == 2 {
                    moved.store(true, Ordering::Relaxed);
                }
                Json(json!({"data": {"repository": {"pullRequest": {"reviewThreads": {
                    "nodes": [{"isResolved": true, "comments": {"nodes": [{"databaseId": 17}]}}],
                    "pageInfo": {"hasNextPage": false}
                }}}}}))
            }
        }));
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
    }
    upstream.abort();
    app.sessions.shutdown().unwrap();
}
