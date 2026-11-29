//! Session stream open, measured in process without sockets on
//! deterministic journals (`make server-perf`).
use crate::App;
use axum::body::Body;
use axum::http::Request;
use ev_session::perf::{self, Mix, Sample, Timer};
use http_body_util::BodyExt as _;
use serde_json::Value;
use std::hint::black_box;
use std::path::Path;
use std::time::Duration;
use tower::ServiceExt as _;

pub(crate) fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
}

pub(crate) fn app(root: &Path) -> App {
    let config = crate::Config::new(root.join("state"), root.join("home"), root.into());
    let (shutdown, _) = tokio::sync::watch::channel(false);
    crate::make_app(
        config,
        "secret".into(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap()
}

pub(crate) fn request(path: &str, gzip: bool) -> Request<Body> {
    let mut request = Request::builder().uri(path).header("X-Ev-Client", "perf");
    if gzip {
        request = request.header("Accept-Encoding", "gzip");
    }
    request.body(Body::empty()).unwrap()
}

/// Read the stream until the replay and its live frame arrived: the
/// replay's last bytes and the live frame share the last replay chunk.
async fn replayed(body: Body, journal: usize) -> usize {
    let mut body = body;
    let mut received = 0;
    while received <= journal {
        let frame = body.frame().await.unwrap().unwrap();
        if let Ok(data) = frame.into_data() {
            received += black_box(data).len();
        }
    }
    received
}

/// Read a gzip stream until replay ends with its sync flush; the
/// compressor closes there, and live frames follow as stored blocks.
async fn compressed(body: Body) -> Vec<u8> {
    let mut body = body;
    let mut received = Vec::new();
    while !received.ends_with(&[0, 0, 0xff, 0xff]) {
        let frame = body.frame().await.unwrap().unwrap();
        if let Ok(data) = frame.into_data() {
            received.extend_from_slice(&data);
        }
    }
    received
}

fn inflate(gzip: &[u8], capacity: usize) -> usize {
    let mut output = Vec::with_capacity(capacity);
    flate2::Decompress::new(false)
        .decompress_vec(&gzip[10..], &mut output, flate2::FlushDecompress::Sync)
        .unwrap();
    output.len()
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_stream_open() {
    perf::header("session stream open from seq 0 on a loaded session, read through the replay");
    let rt = runtime();
    let _context = rt.enter();
    let root = perf::scratch("stream");
    let directory = root.join("state").join("sessions");
    std::fs::create_dir_all(&directory).unwrap();
    let cases = [
        (Mix::Real, 1000),
        (Mix::Real, 10_000),
        (Mix::Small, 10_000),
        (Mix::Small, 100_000),
    ];
    for (n, (mix, events)) in cases.into_iter().enumerate() {
        let id = perf::id(n as u64 + 1);
        let records = perf::journal(&id, root.to_str().unwrap(), events, mix);
        let bytes = perf::encode(&records);
        perf::write(&directory, &id, &bytes);
        println!("-- {mix:?} {}: {}", records.len(), perf::describe(&records));
        let case = format!("{mix:?} {}", records.len());
        let (count, size) = (records.len() as u64, bytes.len() as u64);
        // the HTTP replay may be shorter than the private journal.
        let matchers = super::Matchers::new();
        let wire_bytes = super::project_lines(&bytes, super::EventView::Full, &matchers)
            .unwrap()
            .map_or(bytes.len(), |projected| projected.len());
        drop(records);
        let app = app(&root);
        let session = app.sessions.get(&id).unwrap();
        let budget = Duration::from_secs(2);

        let samples = perf::repeat(2, 5, budget, || {
            let timer = Timer::start();
            let subscription = session.subscribe(0).unwrap();
            let sample = timer.stop();
            assert_eq!(
                subscription
                    .replay
                    .iter()
                    .map(axum::body::Bytes::len)
                    .sum::<usize>(),
                bytes.len()
            );
            sample
        });
        perf::report(
            "stream.subscribe",
            &format!("{case} replay_bytes"),
            count,
            size,
            &samples,
        );

        let samples = perf::repeat(2, 5, budget, || {
            let timer = Timer::start();
            let received = rt.block_on(async {
                let response = super::events(app.clone(), id.clone(), 0, super::EventView::Full)
                    .await
                    .unwrap();
                replayed(response.into_body(), wire_bytes).await
            });
            let sample = timer.stop();
            assert!(received > wire_bytes);
            sample
        });
        perf::report(
            "stream.open",
            &format!("{case} local"),
            count,
            size,
            &samples,
        );

        compact(&rt, &app, &id, &bytes, (&case, count, size), budget);

        let samples = network(&rt, &app, &id, wire_bytes, budget);
        perf::report(
            "stream.open",
            &format!("{case} network gzip"),
            count,
            size,
            &samples,
        );

        // reference: encoding each record again, as streams did before they
        // forwarded the journal's bytes.
        let samples = reencode(&session.events(), budget);
        perf::report(
            "stream.encode",
            &format!("{case} line per record"),
            count,
            size,
            &samples,
        );
        drop(session);
        // a viewer opening a session idle long enough to have unloaded.
        let samples = unloaded(&rt, &app, &id, wire_bytes, budget);
        perf::report(
            "stream.open",
            &format!("{case} local, unloaded"),
            count,
            size,
            &samples,
        );
        app.sessions.shutdown().unwrap();
        drop(app);
        std::fs::remove_file(directory.join(format!("{id}.jsonl"))).unwrap();
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// Times and reports the phone's view of a loaded session: the replay
/// without what only a model reads back.
fn compact(
    rt: &tokio::runtime::Runtime,
    app: &App,
    id: &str,
    journal: &[u8],
    (case, count, size): (&str, u64, u64),
    budget: Duration,
) {
    let wire = super::project_lines(journal, super::EventView::Compact, &super::Matchers::new())
        .unwrap()
        .map_or(journal.len(), |projected| projected.len());
    let samples = perf::repeat(2, 5, budget, || {
        let timer = Timer::start();
        let received = rt.block_on(async {
            let response = super::events(app.clone(), id.to_owned(), 0, super::EventView::Compact)
                .await
                .unwrap();
            replayed(response.into_body(), wire).await
        });
        let sample = timer.stop();
        assert!(received > wire);
        sample
    });
    perf::report(
        "stream.open",
        &format!("{case} local, compact"),
        count,
        size,
        &samples,
    );
}

/// Open after unloading the session each time, as a viewer opens one
/// idle long enough to have unloaded.
fn unloaded(
    rt: &tokio::runtime::Runtime,
    app: &App,
    id: &str,
    journal: usize,
    budget: Duration,
) -> Vec<Sample> {
    let samples = perf::repeat(1, 5, budget, || {
        while !app.sessions.loaded_infos().is_empty() {
            app.sessions.unload_idle(Duration::ZERO);
        }
        let timer = Timer::start();
        let received = rt.block_on(async {
            let response = super::events(app.clone(), id.to_owned(), 0, super::EventView::Full)
                .await
                .unwrap();
            replayed(response.into_body(), journal).await
        });
        let sample = timer.stop();
        assert!(received > journal);
        sample
    });
    assert!(
        app.sessions.loaded_infos().is_empty(),
        "the viewer loaded it"
    );
    samples
}

/// Open through the network router with gzip, as a remote viewer does.
fn network(
    rt: &tokio::runtime::Runtime,
    app: &App,
    id: &str,
    journal: usize,
    budget: Duration,
) -> Vec<Sample> {
    let path = format!("/v1/sessions/{id}/events?after=0");
    let gzip = rt.block_on(async {
        let response = crate::network_router(app.clone())
            .oneshot(request(&path, true))
            .await
            .unwrap();
        assert_eq!(response.headers()["Content-Encoding"], "gzip");
        compressed(response.into_body()).await
    });
    assert!(inflate(&gzip, journal + (1 << 20)) > journal);
    perf::repeat(1, 5, budget, || {
        let timer = Timer::start();
        rt.block_on(async {
            let response = crate::network_router(app.clone())
                .oneshot(request(&path, true))
                .await
                .unwrap();
            black_box(compressed(response.into_body()).await);
        });
        timer.stop()
    })
}

/// Encode every record with the stream's `line` into 64 KiB chunks.
fn reencode(values: &[Value], budget: Duration) -> Vec<Sample> {
    perf::repeat(1, 5, budget, || {
        let timer = Timer::start();
        let mut chunks = Vec::new();
        let mut buffer = Vec::with_capacity(64 << 10);
        for event in values {
            buffer.extend_from_slice(&super::line(event).unwrap());
            if buffer.len() >= 64 << 10 {
                chunks.push(std::mem::replace(&mut buffer, Vec::with_capacity(64 << 10)));
            }
        }
        chunks.push(buffer);
        let sample = timer.stop();
        drop(black_box(chunks));
        sample
    })
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_memory_watch() {
    use super::tests::memory::{journal, replay_bytes, versions};
    perf::header("memory watch open from seq 0, read through ready");
    let rt = runtime();
    let _context = rt.enter();
    let budget = Duration::from_secs(2);
    let text = "a synthetic fact that changes with each version of the fixture.";
    // 200 machine facts and their revisions, as a long-lived store holds.
    for count in [128, 4000] {
        let root = perf::scratch("memory-watch");
        let stored = versions(count, 200, text);
        let size = replay_bytes(&stored);
        journal(&root, &stored);
        drop(stored);
        let app = app(&root);
        let samples = perf::repeat(2, 5, budget, || {
            let timer = Timer::start();
            let received = rt.block_on(async {
                let response = super::memory(app.clone(), 0).await.unwrap();
                ready(response.into_body()).await
            });
            let sample = timer.stop();
            assert_eq!(received, size);
            sample
        });
        let case = format!("{count} versions");
        perf::report(
            "memory.watch",
            &format!("{case} local"),
            count as u64,
            size as u64,
            &samples,
        );
        let path = "/v1/memory/watch?after=0";
        let samples = perf::repeat(2, 5, budget, || {
            let timer = Timer::start();
            let gzip = rt.block_on(async {
                let response = crate::network_router(app.clone())
                    .oneshot(request(path, true))
                    .await
                    .unwrap();
                assert_eq!(response.headers()["Content-Encoding"], "gzip");
                compressed(response.into_body()).await
            });
            let sample = timer.stop();
            assert_eq!(inflate(&gzip, size + (1 << 20)), size);
            sample
        });
        perf::report(
            "memory.watch",
            &format!("{case} network gzip"),
            count as u64,
            size as u64,
            &samples,
        );
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
#[ignore = "process-wide live allocations; run alone with --ignored --test-threads=1"]
fn paused_memory_watch_retention_is_bounded() {
    use super::tests::memory::{journal, versions};
    use perf::alloc::live;

    // hold production response bodies without polling them again, so even
    // on a fast local socket the reader cannot drain the replay queue.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let path = "/v1/memory/watch?after=0";
        let text = "a synthetic memory fact with a long revision history. ".repeat(20);
        let mut samples = Vec::new();
        for count in [128, 4000, 12_000] {
            let root = tempfile::tempdir().unwrap();
            journal(root.path(), &versions(count, 128, &text));
            let app = app(root.path());
            let router = crate::network_router(app);
            let open = |path: &str| router.clone().oneshot(request(path, false));
            let warm = open(&format!("/v1/memory/watch?after={count}"))
                .await
                .unwrap();
            assert_eq!(ready(warm.into_body()).await, 17);
            tokio::task::yield_now().await;
            let baseline = live();
            let mut bodies = Vec::with_capacity(3);
            for watches in 1..=3 {
                let response = open(path).await.unwrap();
                assert_eq!(response.status(), 200);
                assert!(!response.headers().contains_key("Content-Encoding"));
                let mut body = response.into_body();
                assert!(body.frame().await.unwrap().unwrap().is_data());
                bodies.push(body);
                if watches != 2 {
                    // give producers time to reach the full output queue;
                    // the first body frame can arrive before that happens.
                    let mut bytes = live() - baseline;
                    for _ in 0..14 {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        bytes = bytes.max(live() - baseline);
                    }
                    println!("{count:>5} versions, {watches} paused: {bytes:>9} live bytes");
                    samples.push((count, watches, bytes));
                }
            }
            drop(bodies);
            tokio::time::timeout(Duration::from_secs(2), async {
                while live() - baseline > 256 << 10 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("closing unread bodies releases their allocations without another write");
        }
        for (count, watches, bytes) in samples {
            assert!(
                bytes <= watches * (2 << 20),
                "{count} versions, {watches} paused: retained {bytes} live bytes"
            );
        }
    });
}

/// Read an unencoded memory watch through its ready line.
async fn ready(body: Body) -> usize {
    let mut body = body;
    let mut received = Vec::new();
    while !received.ends_with(b"{\"type\":\"ready\"}\n") {
        let frame = body.frame().await.unwrap().unwrap();
        if let Ok(data) = frame.into_data() {
            received.extend_from_slice(&data);
        }
    }
    black_box(received).len()
}
