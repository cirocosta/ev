//! The session listing route, measured in process without sockets on
//! deterministic journals (`make server-perf`).
use crate::App;
use crate::stream::perf::{app, request, runtime};
use ev_session::perf::{self, Mix, Timer};
use http_body_util::BodyExt as _;
use std::hint::black_box;
use std::time::Duration;
use tower::ServiceExt as _;

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_session_listing() {
    perf::header("GET /v1/sessions through the router (listing, decoration, JSON, ETag)");
    let rt = runtime();
    let _context = rt.enter();
    let root = perf::scratch("listing");
    let directory = root.join("state").join("sessions");
    std::fs::create_dir_all(&directory).unwrap();
    let cwd = root.to_str().unwrap();
    // one short turn per session; only the session record differs.
    let mut records = perf::journal(&perf::id(0), cwd, 24, Mix::Real);
    println!("-- each session: {}", perf::describe(&records));
    let tail = perf::encode(&records[1..]);
    let each = (perf::encode(&records[..1]).len() + tail.len()) as u64;
    let mut written = 0;
    let get = |app: &App| {
        rt.block_on(async {
            let response = crate::router(app.clone())
                .oneshot(request("/v1/sessions", false))
                .await
                .unwrap();
            assert!(response.status().is_success());
            response.into_body().collect().await.unwrap().to_bytes()
        })
    };
    for sessions in [100, 1000] {
        while written < sessions {
            written += 1;
            let id = perf::id(written);
            records[0]["session"]["id"] = serde_json::json!(id);
            let mut bytes = perf::encode(&records[..1]);
            bytes.extend_from_slice(&tail);
            perf::write(&directory, &id, &bytes);
        }
        let size = sessions * each;
        let summaries = directory.join(".summaries.json");
        let budget = Duration::from_secs(2);

        let samples = perf::repeat(0, 5, budget, || {
            let _ = std::fs::remove_file(&summaries);
            let app = app(&root);
            let timer = Timer::start();
            let body = get(&app);
            let sample = timer.stop();
            let listed: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(listed.as_array().unwrap().len() as u64, sessions);
            sample
        });
        perf::report(
            "listing.route",
            &format!("{sessions} cold"),
            sessions,
            size,
            &samples,
        );

        let samples = perf::repeat(0, 5, budget, || {
            let app = app(&root);
            let timer = Timer::start();
            black_box(get(&app));
            timer.stop()
        });
        perf::report(
            "listing.route",
            &format!("{sessions} restart, cached"),
            sessions,
            size,
            &samples,
        );

        let app = app(&root);
        get(&app);
        let samples = perf::repeat(2, 10, budget, || {
            let timer = Timer::start();
            black_box(get(&app));
            timer.stop()
        });
        perf::report(
            "listing.route",
            &format!("{sessions} warm"),
            sessions,
            size,
            &samples,
        );
        let samples = perf::repeat(2, 10, budget, || {
            let timer = Timer::start();
            black_box(app.sessions.list().unwrap());
            timer.stop()
        });
        perf::report(
            "listing.manager",
            &format!("{sessions} warm Manager::list"),
            sessions,
            size,
            &samples,
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}
