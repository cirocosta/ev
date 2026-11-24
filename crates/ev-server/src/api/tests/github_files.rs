use super::*;
use axum::{Json, Router, body::Bytes, extract::Query, routing::get};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

const FILES: &str = "/v1/github/repos/o/r/pulls/3/files";
const LATER: &str = "/v1/github/repos/o/r/pulls/3/files?page=2";
const PIN: &str = "/repos/o/r/pulls/3";
const UPSTREAM_FILES: &str = "/repos/o/r/pulls/3/files";

#[derive(Clone)]
struct Upstream {
    delay: Duration,
    body: Bytes,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Upstream {
    async fn record(&self, name: &str) {
        self.requests.lock().unwrap().push(name.to_owned());
        tokio::time::sleep(self.delay).await;
    }

    fn router(self) -> Router {
        Router::new()
            .route(
                "/user",
                get(
                    |axum::extract::State(state): axum::extract::State<Self>| async move {
                        state.record("/user").await;
                        Json(json!({"login": "owner"}))
                    },
                ),
            )
            .route(
                PIN,
                get(
                    |axum::extract::State(state): axum::extract::State<Self>| async move {
                        state.record(PIN).await;
                        Json(
                            json!({"head": {"sha": "1".repeat(40)}, "base": {"sha": "2".repeat(40)},
                    "changed_files": 40, "additions": 40, "deletions": 40}),
                        )
                    },
                ),
            )
            .route(
                UPSTREAM_FILES,
                get(
                    |axum::extract::State(state): axum::extract::State<Self>,
                     Query(q): Query<HashMap<String, String>>| async move {
                        assert_eq!(q["per_page"], "20");
                        state
                            .record(&format!("{UPSTREAM_FILES}?page={}", q["page"]))
                            .await;
                        let link = if q["page"] == "1" {
                            "<https://example.invalid/?page=2>; rel=\"next\""
                        } else {
                            ""
                        };
                        ([("link", link)], state.body)
                    },
                ),
            )
            .with_state(self)
    }
}

async fn large_files(
    delay: Duration,
) -> (
    tempfile::TempDir,
    App,
    tokio::task::JoinHandle<()>,
    Upstream,
) {
    let patch = "+0123456789\n".repeat(43_690);
    let rows: Vec<_> = (0..20)
        .map(|i| {
            json!({"filename":format!("large-{i}.txt"),
        "status":"modified", "additions":1, "deletions":1, "patch":patch})
        })
        .collect();
    let state = Upstream {
        delay,
        body: Bytes::from(serde_json::to_vec(&rows).unwrap()),
        requests: Arc::default(),
    };
    assert!(state.body.len() > 10 << 20);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let router = state.clone().router();
    let server = tokio::spawn(async { axum::serve(listener, router).await.unwrap() });
    let (root, app) = fixture(true);
    std::fs::create_dir_all(root.path().join("home")).unwrap();
    std::fs::write(
        root.path().join("home/github.json"),
        json!({
            "api_url": api_url, "token": "fixture-token", "repositories": ["o/r"]
        })
        .to_string(),
    )
    .unwrap();
    (root, app, server, state)
}

async fn read_large_page(app: App, path: &str) -> Duration {
    let now = Instant::now();
    let response = request(app, "GET", path, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    let elapsed = now.elapsed();
    let page: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        page["next"],
        if path == FILES { json!(2) } else { Value::Null }
    );
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 20);
    for item in items {
        assert_eq!(item["patch_state"], "too_large");
        assert!(item["patch"].is_null());
    }
    elapsed
}

#[tokio::test]
async fn github_file_pages_drop_all_large_patches_in_three_reads() {
    let (_root, app, upstream, state) = large_files(Duration::ZERO).await;
    read_large_page(app.clone(), FILES).await;
    read_large_page(app.clone(), LATER).await;
    assert_eq!(
        *state.requests.lock().unwrap(),
        [
            "/user",
            PIN,
            "/repos/o/r/pulls/3/files?page=1",
            PIN,
            PIN,
            "/repos/o/r/pulls/3/files?page=2",
            PIN
        ]
    );
    upstream.abort();
    app.sessions.shutdown().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "opt-in latency measurement under eight large diff reads"]
async fn github_diff_latency() {
    let (_root, app, upstream, _) = large_files(Duration::from_millis(50)).await;
    let first = read_large_page(app.clone(), FILES).await;
    let later = read_large_page(app.clone(), LATER).await;
    eprintln!(
        "50 ms simulated RTT per upstream request: cold page 1={} ms, warm page 2={} ms",
        first.as_millis(),
        later.as_millis()
    );
    for concurrency in [0, 8] {
        let end = Instant::now() + Duration::from_secs(5);
        let mut jobs = tokio::task::JoinSet::new();
        for _ in 0..concurrency {
            let app = app.clone();
            jobs.spawn(async move {
                let mut pages = Vec::new();
                while Instant::now() < end {
                    pages.push(read_large_page(app.clone(), LATER).await.as_micros());
                }
                pages
            });
        }
        let mut ticker = tokio::time::interval(Duration::from_millis(2));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut probes = Vec::new();
        while Instant::now() < end {
            let scheduled = ticker.tick().await;
            let response = request(app.clone(), "GET", "/v1/server/timing", "").await;
            assert_eq!(response.status(), StatusCode::OK);
            probes.push(scheduled.elapsed().as_micros());
        }
        let mut pages = Vec::new();
        while let Some(done) = jobs.join_next().await {
            pages.extend(done.unwrap());
        }
        eprintln!(
            "diff_reads={concurrency} probes={} p95_us={} p99_us={} pages={} page_p95_us={}",
            probes.len(),
            percentile(&mut probes, 95),
            percentile(&mut probes, 99),
            pages.len(),
            percentile(&mut pages, 95)
        );
    }
    upstream.abort();
    app.sessions.shutdown().unwrap();
}

fn percentile(samples: &mut [u128], p: usize) -> u128 {
    samples.sort_unstable();
    if samples.is_empty() {
        0
    } else {
        samples[(samples.len() * p).div_ceil(100) - 1]
    }
}
