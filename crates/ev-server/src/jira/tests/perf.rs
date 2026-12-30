use std::time::Duration;

use axum::body::{Body, Bytes, to_bytes};
use axum::http::Request;
use tokio::time::{Instant, MissedTickBehavior};

use super::*;

#[tokio::test]
#[ignore = "opt-in latency measurement under eight large Jira reads"]
async fn large_jira_reads_and_independent_requests() {
    let (_root, app) = fixture(true);
    let mut row = issue("PAY-4");
    // adjacent bold nodes share delimiters, so the text alone must exceed 200 KB.
    let text = json!({"type":"text","text":"Investigate now","marks":[{"type":"strong"}]});
    row["fields"]["description"] = json!({"type":"doc","content":[
        {"type":"paragraph","content":vec![text; 16_000]}
    ]});
    row["fields"]["created"] = json!("2026-10-01T00:00:00.000+0000");
    row["fields"]["labels"] = json!([]);
    let body = Bytes::from(serde_json::to_vec(&row).unwrap());
    assert!(body.len() > 900_000);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    configure_site(&app, &format!("http://{address}"), TOKEN, 0o600);
    let upstream = Router::new()
        .route(
            "/rest/api/3/issue/PAY-4",
            routing::get(move || async move { body }),
        )
        .route(
            "/rest/api/3/search/jql",
            routing::get(|| async { Json(json!({"issues":[],"isLast":true})) }),
        );
    let upstream = tokio::spawn(async move { axum::serve(listener, upstream).await.unwrap() });
    let server = crate::router(app);
    for concurrency in [0, 8] {
        let end = Instant::now() + Duration::from_secs(5);
        let mut jobs = tokio::task::JoinSet::new();
        for _ in 0..concurrency {
            let server = server.clone();
            jobs.spawn(async move {
                let mut count = 0;
                while Instant::now() < end {
                    let response = server
                        .clone()
                        .oneshot(request("/v1/jira/issues/PAY-4"))
                        .await
                        .unwrap();
                    assert_eq!(response.status(), StatusCode::OK);
                    assert!(to_bytes(response.into_body(), 1 << 20).await.unwrap().len() > 200_000);
                    count += 1;
                }
                count
            });
        }
        let mut ticker = tokio::time::interval(Duration::from_millis(2));
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut samples = Vec::new();
        while Instant::now() < end {
            let scheduled = ticker.tick().await;
            let response = server
                .clone()
                .oneshot(request("/v1/server/timing"))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            samples.push(scheduled.elapsed().as_micros());
        }
        let mut details = 0;
        while let Some(count) = jobs.join_next().await {
            details += count.unwrap();
        }
        samples.sort_unstable();
        let percentile = |p: usize| samples[(samples.len() * p).div_ceil(100_usize) - 1];
        eprintln!(
            "jira_reads={concurrency} details={details} probes={} p95_us={} p99_us={}",
            samples.len(),
            percentile(95),
            percentile(99)
        );
    }
    upstream.abort();
}

fn request(path: &str) -> Request<Body> {
    Request::builder()
        .uri(path)
        .header("X-Ev-Client", "test")
        .body(Body::empty())
        .unwrap()
}
