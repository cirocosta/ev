//! One request through the router, measured in process without sockets
//! (`make server-perf`): what dispatch and each hot route cost in time and
//! allocations, apart from the session work behind them.
use crate::App;
use crate::stream::perf::{app, runtime};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use ev_session::perf::{self, Mix, Timer};
use http_body_util::BodyExt as _;
use std::hint::black_box;
use std::time::Duration;
use tower::ServiceExt as _;

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_requests() {
    perf::header("one request through the router (dispatch, handler, response)");
    let rt = runtime();
    let _context = rt.enter();
    let root = perf::scratch("requests");
    let directory = root.join("state").join("sessions");
    std::fs::create_dir_all(&directory).unwrap();
    let id = perf::id(1);
    let records = perf::journal(&id, root.to_str().unwrap(), 24, Mix::Real);
    perf::write(&directory, &id, &perf::encode(&records));
    let local = app(&root);
    let mut network = local.clone();
    network.trusted = false;
    let session = format!("/v1/sessions/{id}");
    let commands = format!("{session}/commands");
    // a directory at the row cap, as the files pane lists it.
    let rows = root.join("rows");
    std::fs::create_dir(&rows).unwrap();
    for i in 0..2000 {
        std::fs::write(rows.join(format!("f{i:04}")), "").unwrap();
    }
    // a pane lists a directory that settled: one changed within the
    // last two seconds is read again on every request.
    std::thread::sleep(Duration::from_secs(2));
    let files = format!("{session}/files?path=rows");
    let listed = rt.block_on(send(&local, "GET", "/v1/sessions", "", &[]));
    let tag = listed.1;
    let claim = r#"{"type":"control.claim"}"#;
    let bearer = [("Authorization", "Bearer secret")];
    let unchanged = [("If-None-Match", tag.as_str())];
    #[rustfmt::skip]
    let cases = [
        Case { name: "unknown route", app: &local, method: "GET", path: "/v1/nothing", body: "", headers: &[], status: StatusCode::NOT_FOUND },
        Case { name: "listing, unchanged", app: &local, method: "GET", path: "/v1/sessions", body: "", headers: &unchanged, status: StatusCode::NOT_MODIFIED },
        Case { name: "one session", app: &local, method: "GET", path: &session, body: "", headers: &[], status: StatusCode::OK },
        Case { name: "one session, network", app: &network, method: "GET", path: &session, body: "", headers: &bearer, status: StatusCode::OK },
        Case { name: "command, claim", app: &local, method: "POST", path: &commands, body: claim, headers: &[], status: StatusCode::OK },
        Case { name: "command, unknown type", app: &local, method: "POST", path: &commands, body: r#"{"type":"x"}"#, headers: &[], status: StatusCode::BAD_REQUEST },
        Case { name: "info", app: &local, method: "GET", path: "/v1/info", body: "", headers: &[], status: StatusCode::OK },
        Case { name: "files, 2000 rows", app: &local, method: "GET", path: &files, body: "", headers: &[], status: StatusCode::OK },
    ];
    for case in cases {
        let samples = perf::repeat(50, 2000, Duration::from_secs(1), || {
            let timer = Timer::start();
            let (status, _) = rt.block_on(send(
                case.app,
                case.method,
                case.path,
                case.body,
                case.headers,
            ));
            let sample = timer.stop();
            assert_eq!(status, case.status, "{}", case.name);
            sample
        });
        perf::report("request", case.name, 1, case.body.len() as u64, &samples);
        // timed inside a task, as the listener runs each connection on a
        // runtime worker; the caller thread above wakes from outside.
        let samples = perf::repeat(50, 2000, Duration::from_secs(1), || {
            let app = case.app.clone();
            let owned = |s: &str| s.to_owned();
            let (method, path, body) = (owned(case.method), owned(case.path), owned(case.body));
            let headers: Vec<_> = case
                .headers
                .iter()
                .map(|(n, v)| (owned(n), owned(v)))
                .collect();
            let (sample, status) = rt
                .block_on(rt.spawn(async move {
                    let headers: Vec<_> = headers
                        .iter()
                        .map(|(n, v)| (n.as_str(), v.as_str()))
                        .collect();
                    let timer = Timer::start();
                    let (status, _) = send(&app, &method, &path, &body, &headers).await;
                    (timer.stop(), status)
                }))
                .unwrap();
            assert_eq!(status, case.status, "{}", case.name);
            sample
        });
        let name = format!("{}, on a worker", case.name);
        perf::report("request", &name, 1, case.body.len() as u64, &samples);
    }
    // the same listing with the directory changed before each request,
    // outside the timing: every request reads it, as a cold pane does.
    let samples = perf::repeat(50, 2000, Duration::from_secs(1), || {
        std::fs::write(rows.join("changed"), "").unwrap();
        std::fs::remove_file(rows.join("changed")).unwrap();
        let timer = Timer::start();
        let (status, _) = rt.block_on(send(&local, "GET", &files, "", &[]));
        let sample = timer.stop();
        assert_eq!(status, StatusCode::OK);
        sample
    });
    perf::report("request", "files, 2000 rows, changed", 1, 0, &samples);
    local.sessions.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

/// One request and the status it must answer.
struct Case<'a> {
    name: &'a str,
    app: &'a App,
    method: &'a str,
    path: &'a str,
    body: &'a str,
    headers: &'a [(&'a str, &'a str)],
    status: StatusCode,
}

/// Sends one request and reads its whole answer: the status and the `ETag`.
async fn send(
    app: &App,
    method: &str,
    path: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> (StatusCode, String) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("X-Ev-Client", "perf");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let request = request.body(Body::from(body.to_owned())).unwrap();
    let response = crate::router(app.clone()).oneshot(request).await.unwrap();
    let status = response.status();
    let tag = response
        .headers()
        .get("ETag")
        .and_then(|tag| tag.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    black_box(response.into_body().collect().await.unwrap().to_bytes());
    (status, tag)
}
