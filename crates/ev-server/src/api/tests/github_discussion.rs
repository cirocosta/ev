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
    private_file(
        &root.path().join("home/github.json"),
        &json!({"api_url": api_url, "token": "fixture-token", "repositories": ["o/r"]}),
    );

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
        // asked once more without the facts, which might be at fault
        (4, 2, Value::Null),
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

/// Answers the thread query with commits and checks beside it: whole for
/// pull 1, with the checks refused for 2, from a server without those
/// fields for 3, of a commit that is no longer the head for 4, and over a
/// limit with those fields for 5.
fn facts_upstream(reads: &Arc<AtomicUsize>) -> Router {
    Router::new()
        .route("/user", get(|| async { Json(json!({"login": "owner"})) }))
        .route("/repos/o/r", get(|| async { Json(json!({"permissions": {"pull": true}})) }))
        .route("/repos/o/r/pulls/{number}", get(|Path(number): Path<u64>| async move {
            Json(json!({
                "number": number, "head": {"sha": "1".repeat(40)}, "base": {"sha": "2".repeat(40)},
                "additions": 3, "deletions": 1,
                "requested_reviewers": [{"login": "maya"}], "requested_teams": [{"name": "core"}],
            }))
        }))
        .route("/repos/o/r/issues/{number}/comments", get(|| async { Json(json!([])) }))
        .route("/repos/o/r/pulls/{number}/reviews", get(|| async { Json(json!([])) }))
        .route("/repos/o/r/pulls/{number}/comments", get(|| async {
            Json(json!([{"id": 17, "path": "src.rs", "side": "RIGHT", "line": 3}]))
        }))
        .route("/graphql", post({
            let reads = reads.clone();
            move |Json(query): Json<Value>| {
                let reads = reads.clone();
                async move {
                    reads.fetch_add(1, Ordering::Relaxed);
                    let number = query["variables"]["number"].as_u64().unwrap();
                    let asked = query["query"].as_str().unwrap().contains("statusCheckRollup");
                    if number == 3 && asked {
                        return Json(json!({"errors":[{"extensions":{"code":"undefinedField","typeName":"Commit","fieldName":"statusCheckRollup"}}]}));
                    }
                    if number == 5 && asked {
                        return Json(json!({"errors":[{"type":"RESOURCE_LIMITS_EXCEEDED","message":"too much"}]}));
                    }
                    let commit = if number == 4 { "9" } else { "1" }.repeat(40);
                    let mut pull = json!({
                        "reviewThreads": {
                            "nodes": [{"isResolved": true, "comments": {"nodes": [{"fullDatabaseId": "17"}]}}],
                            "pageInfo": {"hasNextPage": false, "endCursor": null},
                        },
                    });
                    if asked {
                        pull["history"] = json!({"totalCount": 1, "nodes": [{"commit": {
                            "oid": "1".repeat(40), "messageHeadline": "fix it",
                            "committedDate": "2026-10-18T10:00:00Z",
                            "author": {"name": "Maya", "user": {"login": "maya"}},
                        }}]});
                        pull["tip"] = json!({"nodes": [{"commit": {"oid": commit, "statusCheckRollup": {"contexts": {
                            "totalCount": 2,
                            "nodes": [
                                {"__typename": "CheckRun", "name": "unit", "status": "COMPLETED", "conclusion": "SUCCESS", "detailsUrl": "https://example.com/1"},
                                {"__typename": "StatusContext", "context": "ci", "state": "FAILURE", "targetUrl": null},
                            ],
                        }}}}]});
                    }
                    let mut body = json!({"data": {"repository": {"pullRequest": pull}}});
                    if number == 2 {
                        body["data"]["repository"]["pullRequest"]["tip"] = Value::Null;
                        body["errors"] = json!([{"message": "refused", "path": ["repository", "pullRequest", "tip"]}]);
                    }
                    Json(body)
                }
            }
        }))
}

#[tokio::test]
async fn github_pull_facts_ride_on_the_thread_query() {
    let reads = Arc::new(AtomicUsize::new(0));
    let upstream = facts_upstream(&reads);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let upstream = tokio::spawn(async { axum::serve(listener, upstream).await.unwrap() });
    let (root, app) = fixture(true);
    private_file(
        &root.path().join("home/github.json"),
        &json!({"api_url": api_url, "token": "fixture-token", "repositories": ["o/r"]}),
    );

    for (number, asked, commits, checks) in [
        (1, 1, true, true),
        (2, 1, true, false),
        (3, 2, false, false),
        (4, 1, true, false),
        (5, 2, false, false),
    ] {
        reads.store(0, Ordering::Relaxed);
        let path = format!("/v1/github/repos/o/r/pulls/{number}");
        let response = request(app.clone(), "GET", &path, "").await;
        assert_eq!(response.status(), StatusCode::OK, "PR {number}");
        let detail = value(response).await;
        assert_eq!(reads.load(Ordering::Relaxed), asked, "PR {number}");
        assert_eq!(detail["threads"][0]["resolved"], true, "PR {number}");
        assert_eq!(detail.get("commits").is_some(), commits, "PR {number}");
        assert_eq!(detail.get("checks").is_some(), checks, "PR {number}");
        assert_eq!(detail["item"]["additions"], 3);
        assert_eq!(
            detail["item"]["requested_reviewers"],
            json!(["maya", "core"])
        );
        if number == 1 {
            assert_eq!(detail["commits"]["items"][0]["subject"], "fix it");
            assert_eq!(detail["commits"]["items"][0]["author"], "maya");
            assert_eq!(detail["checks"]["total"], 2);
            assert_eq!(detail["checks"]["items"][0]["outcome"], "passed");
            assert_eq!(detail["checks"]["items"][1]["outcome"], "failed");
        }
    }
    upstream.abort();
    app.sessions.shutdown().unwrap();
}
