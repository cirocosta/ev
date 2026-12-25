//! The session listing route, measured in process without sockets on
//! deterministic journals (`make server-perf`).
use crate::App;
use crate::stream::perf::{app, request, runtime};
use axum::http::StatusCode;
use ev_session::perf::{self, Mix, Timer};
use http_body_util::BodyExt as _;
use std::hint::black_box;
use std::time::Duration;
use tower::ServiceExt as _;

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_legacy_label_decoration() {
    const ROWS: u64 = 1024;
    perf::header("listing row decoration, with and without a resolved legacy label");
    let rt = runtime();
    let _context = rt.enter();
    let root = perf::scratch("listing-label");
    let app = app(&root);
    let now = chrono::Utc::now().fixed_offset();
    let started = std::time::Instant::now();
    let info = serde_json::json!({
        "id": perf::id(1), "incarnation": perf::id(2), "status": "idle",
        "cwd": root.join("work"), "title": "check the release notes",
        "description": "Review changes and note what remains. ".repeat(12),
        "legacy_label_project": perf::id(3),
        "labels": [{"id": format!("project:{}", perf::id(3)), "name": perf::id(3)}],
        "ended": {"time": now, "status": "done", "turn": "t"},
        "settings": {"provider": "fixture", "model": "fixture", "permissions": "ask"}
    });
    for (case, name) in [
        ("no override", None),
        ("legacy override", Some("Release notes")),
    ] {
        let samples = perf::repeat(3, 30, Duration::ZERO, || {
            let timer = Timer::start();
            for _ in 0..ROWS {
                black_box(super::decorate(&app, &info, None, false, now, started, name).unwrap());
            }
            timer.stop()
        });
        perf::report(
            "listing.decorate",
            case,
            ROWS,
            info.to_string().len() as u64 * ROWS,
            &samples,
        );
    }
    app.sessions.shutdown().unwrap();
}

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
    for sessions in [100, 1000] {
        while written < sessions {
            written += 1;
            let id = perf::id(written);
            records[0]["session"]["id"] = serde_json::json!(id);
            let mut bytes = perf::encode(&records[..1]);
            bytes.extend_from_slice(&perf::retarget(&tail, &perf::id(0), &id));
            perf::write(&directory, &id, &bytes);
        }
        let size = sessions * each;
        let summaries = directory.join(perf::SESSION_CATALOG_FILE);
        let budget = Duration::from_secs(2);

        let samples = perf::repeat(0, 5, budget, || {
            let _ = std::fs::remove_file(&summaries);
            let app = app(&root);
            let timer = Timer::start();
            let body = get(&rt, &app);
            let sample = timer.stop();
            let listed: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(listed.as_array().unwrap().len() as u64, sessions);
            app.sessions.shutdown().unwrap();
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
            black_box(get(&rt, &app));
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
        get(&rt, &app);
        let samples = perf::repeat(2, 10, budget, || {
            let timer = Timer::start();
            black_box(get(&rt, &app));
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
        mixed(&app, &directory, sessions, size, budget);
        conditional(&rt, &app, sessions, size, budget);
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// `Manager::list` with one journal in a hundred changed since its
/// summary was kept.
fn mixed(app: &App, directory: &std::path::Path, sessions: u64, size: u64, budget: Duration) {
    let mut round = 0;
    let samples = perf::repeat(2, 10, budget, || {
        round += 1;
        let changed = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000 + round);
        for n in (1..=sessions).filter(|n| n % 100 == round % 100) {
            let path = directory.join(format!("{}.jsonl", perf::id(n)));
            let file = std::fs::File::options().write(true).open(path).unwrap();
            file.set_modified(changed).unwrap();
        }
        let timer = Timer::start();
        black_box(app.sessions.list().unwrap());
        timer.stop()
    });
    perf::report(
        "listing.manager",
        &format!("{sessions} mixed Manager::list"),
        sessions,
        size,
        &samples,
    );
}

fn get(rt: &tokio::runtime::Runtime, app: &App) -> axum::body::Bytes {
    rt.block_on(async {
        let response = crate::router(app.clone())
            .oneshot(request("/v1/sessions", false))
            .await
            .unwrap();
        assert!(response.status().is_success());
        response.into_body().collect().await.unwrap().to_bytes()
    })
}

/// A viewer's poll: the status and the tag it gets back.
fn poll(rt: &tokio::runtime::Runtime, app: &App, tag: &str) -> (StatusCode, String) {
    rt.block_on(async {
        let mut request = request("/v1/sessions", false);
        request
            .headers_mut()
            .insert("If-None-Match", tag.parse().unwrap());
        let response = crate::router(app.clone()).oneshot(request).await.unwrap();
        let status = response.status();
        let tag = response.headers()["ETag"].to_str().unwrap().to_owned();
        black_box(response.into_body().collect().await.unwrap().to_bytes());
        (status, tag)
    })
}

/// Polls with the tag of the last listing: unchanged, with every
/// session loaded, and with one changing between polls.
fn conditional(
    rt: &tokio::runtime::Runtime,
    app: &App,
    sessions: u64,
    size: u64,
    budget: Duration,
) {
    let (_, tag) = poll(rt, app, "\"none\"");
    let samples = perf::repeat(2, 10, budget, || {
        let timer = Timer::start();
        let (status, _) = poll(rt, app, &tag);
        let sample = timer.stop();
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        sample
    });
    perf::report(
        "listing.route",
        &format!("{sessions} unchanged, 304"),
        sessions,
        size,
        &samples,
    );

    // every session loaded, as while viewers follow them.
    let loaded: Vec<_> = (1..=sessions)
        .map(|n| app.sessions.get(&perf::id(n)).unwrap())
        .collect();
    get(rt, app);
    let samples = perf::repeat(2, 10, budget, || {
        let timer = Timer::start();
        black_box(get(rt, app));
        timer.stop()
    });
    perf::report(
        "listing.route",
        &format!("{sessions} loaded"),
        sessions,
        size,
        &samples,
    );
    let (_, tag) = poll(rt, app, "\"none\"");
    let samples = perf::repeat(2, 10, budget, || {
        let timer = Timer::start();
        let (status, _) = poll(rt, app, &tag);
        let sample = timer.stop();
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        sample
    });
    perf::report(
        "listing.route",
        &format!("{sessions} loaded, 304"),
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
        &format!("{sessions} loaded Manager::list"),
        sessions,
        size,
        &samples,
    );
    // one session changes between polls, as one active session does.
    let mut tag = poll(rt, app, "\"none\"").1;
    let mut client = 0;
    let samples = perf::repeat(2, 10, budget, || {
        client += 1;
        loaded[0].claim(&format!("perf-{}", client % 2)).unwrap();
        let timer = Timer::start();
        let (status, next) = poll(rt, app, &tag);
        let sample = timer.stop();
        assert_eq!(status, StatusCode::OK);
        tag = next;
        sample
    });
    perf::report(
        "listing.route",
        &format!("{sessions} loaded, one changed"),
        sessions,
        size,
        &samples,
    );
    drop(loaded);
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_startup() {
    perf::header("make_app until it serves, and the bug report scan, on N journals");
    let rt = runtime();
    let _context = rt.enter();
    let root = perf::scratch("startup");
    let directory = root.join("state").join("sessions");
    std::fs::create_dir_all(&directory).unwrap();
    let cwd = root.to_str().unwrap();
    let mut records = perf::journal(&perf::id(0), cwd, 24, Mix::Real);
    let tail = perf::encode(&records[1..]);
    let each = (perf::encode(&records[..1]).len() + tail.len()) as u64;
    let sessions = 1000;
    for n in 1..=sessions {
        let id = perf::id(n);
        records[0]["session"]["id"] = serde_json::json!(id);
        let mut bytes = perf::encode(&records[..1]);
        bytes.extend_from_slice(&perf::retarget(&tail, &perf::id(0), &id));
        perf::write(&directory, &id, &bytes);
    }
    let size = sessions * each;
    let summaries = directory.join(perf::SESSION_CATALOG_FILE);
    let budget = Duration::from_secs(2);
    for cold in [true, false] {
        let state = if cold { "cold" } else { "kept" };
        if !cold {
            let seeded = app(&root);
            seeded.sessions.list().unwrap();
            seeded.sessions.shutdown().unwrap();
        }
        let samples = perf::repeat(0, 5, budget, || {
            if cold {
                let _ = std::fs::remove_file(&summaries);
            }
            let timer = Timer::start();
            black_box(app(&root));
            timer.stop()
        });
        perf::report(
            "startup.make_app",
            &format!("{sessions}, {state} summaries"),
            sessions,
            size,
            &samples,
        );
        let samples = perf::repeat(0, 5, budget, || {
            if cold {
                let _ = std::fs::remove_file(&summaries);
            }
            let timer = Timer::start();
            let app = app(&root);
            app.sessions.resume_bug_reports().unwrap();
            black_box(app);
            timer.stop()
        });
        perf::report(
            "startup.bug_scan",
            &format!("{sessions}, {state} summaries"),
            sessions,
            size,
            &samples,
        );
        // a listing at startup, as notifications and viewers run, shares
        // the folds of a scan driven by summaries.
        let samples = perf::repeat(0, 5, budget, || {
            if cold {
                let _ = std::fs::remove_file(&summaries);
            }
            let timer = Timer::start();
            let app = app(&root);
            app.sessions.resume_bug_reports().unwrap();
            black_box(app.sessions.list().unwrap());
            timer.stop()
        });
        perf::report(
            "startup.bug_scan_list",
            &format!("{sessions}, {state} summaries"),
            sessions,
            size,
            &samples,
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// The notification refresh of every session the server runs at start,
/// on N journals with no routine results.
#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_notifications() {
    perf::header("notification refresh of every session at start, on N journals");
    let rt = runtime();
    let _context = rt.enter();
    let sessions = 1000;
    // one session in eight ran a turn and notifies, within the 200 the
    // center keeps; then all do, past it.
    for (every, case) in [(8, "1 in 8 notify"), (1, "all notify")] {
        let root = perf::scratch("notifications");
        let directory = root.join("state").join("sessions");
        std::fs::create_dir_all(&directory).unwrap();
        // the notification file's directory must be private.
        std::fs::set_permissions(
            root.join("state"),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        let cwd = root.to_str().unwrap();
        let mut records = perf::journal(&perf::id(0), cwd, 24, Mix::Real);
        let tail = perf::encode(&records[1..]);
        let mut size = 0;
        for n in 1..=sessions {
            let id = perf::id(n);
            records[0]["session"]["id"] = serde_json::json!(id);
            let mut bytes = perf::encode(&records[..1]);
            if n % every == 0 {
                bytes.extend_from_slice(&perf::retarget(&tail, &perf::id(0), &id));
            }
            size += bytes.len() as u64;
            perf::write(&directory, &id, &bytes);
        }
        let budget = Duration::from_secs(2);
        // the first start writes the notifications; later ones find them.
        let first = app(&root);
        crate::notifications::refresh_all(&first);
        println!(
            "-- {case}: {} notifications",
            first.notifications.list().unwrap().notifications.len()
        );
        drop(first);
        let samples = perf::repeat(0, 5, budget, || {
            let app = app(&root);
            app.sessions.list().unwrap();
            let timer = Timer::start();
            black_box(crate::notifications::refresh_all(&app));
            timer.stop()
        });
        perf::report(
            "notifications.refresh",
            &format!("{sessions} restart, {case}"),
            sessions,
            size,
            &samples,
        );
        let app = app(&root);
        crate::notifications::refresh_all(&app);
        let samples = perf::repeat(1, 5, budget, || {
            let timer = Timer::start();
            black_box(crate::notifications::refresh_all(&app));
            timer.stop()
        });
        perf::report(
            "notifications.refresh",
            &format!("{sessions} warm, {case}"),
            sessions,
            size,
            &samples,
        );
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_activity() {
    perf::header("GET /v1/activity?since=1h, as the machine page polls it");
    let rt = runtime();
    let _context = rt.enter();
    let root = perf::scratch("activity");
    let directory = root.join("state").join("sessions");
    std::fs::create_dir_all(&directory).unwrap();
    let cwd = root.to_str().unwrap();
    // 10 turns per session: about 1.2 MB and 250 records each.
    let mut records = perf::journal(&perf::id(0), cwd, 250, Mix::Real);
    println!("-- each session: {}", perf::describe(&records));
    let tail = perf::encode(&records[1..]);
    let each = (perf::encode(&records[..1]).len() + tail.len()) as u64;
    let get = |app: &App| {
        rt.block_on(async {
            let response = crate::router(app.clone())
                .oneshot(request("/v1/activity?since=1h", false))
                .await
                .unwrap();
            assert!(response.status().is_success());
            response.into_body().collect().await.unwrap().to_bytes()
        })
    };
    let mut written = 0;
    for sessions in [100, 400] {
        while written < sessions {
            written += 1;
            let id = perf::id(written);
            records[0]["session"]["id"] = serde_json::json!(id);
            let mut bytes = perf::encode(&records[..1]);
            bytes.extend_from_slice(&perf::retarget(&tail, &perf::id(0), &id));
            perf::write(&directory, &id, &bytes);
        }
        let size = sessions * each;
        let budget = Duration::from_secs(2);
        let samples = perf::repeat(0, 1, budget, || {
            let app = app(&root);
            let timer = Timer::start();
            black_box(get(&app));
            timer.stop()
        });
        perf::report(
            "activity.route",
            &format!("{sessions} first"),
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
            "activity.route",
            &format!("{sessions} unchanged"),
            sessions,
            size,
            &samples,
        );
        // one loaded session appends between polls.
        let session = app.sessions.get(&perf::id(1)).unwrap();
        get(&app);
        let mut n = 0;
        let samples = perf::repeat(2, 10, budget, || {
            n += 1;
            let change = ev_protocol::MetaChange {
                title: Some(format!("title {n}")),
                ..ev_protocol::MetaChange::default()
            };
            session.set_meta("perf", change).unwrap();
            let timer = Timer::start();
            black_box(get(&app));
            timer.stop()
        });
        perf::report(
            "activity.route",
            &format!("{sessions} one appended"),
            sessions,
            size,
            &samples,
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// A narrow activity poll over 4 sessions with long closed histories: one
/// late span among old ones and an open turn per session.
#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_activity_history() {
    perf::header("GET /v1/activity over long histories, a narrow window");
    let rt = runtime();
    let _context = rt.enter();
    let root = perf::scratch("activity-history");
    let directory = root.join("state").join("sessions");
    std::fs::create_dir_all(&directory).unwrap();
    let cwd = root.to_str().unwrap();
    let (old, recent) = ("2026-11-20T00:00:00Z", "2026-11-20T01:02:00Z");
    let get = |app: &App| {
        rt.block_on(async {
            let response = crate::router(app.clone())
                .oneshot(request("/v1/activity?since=2026-11-20T01:00:00Z", false))
                .await
                .unwrap();
            assert!(response.status().is_success());
            response.into_body().collect().await.unwrap().to_bytes()
        })
    };
    for turns in [10_000, 100_000] {
        let mut size = 0;
        for session in 1..=4 {
            let id = perf::id(session);
            // the session record alone.
            let mut records = perf::journal(&id, cwd, 1, Mix::Small);
            for turn in 0..=turns {
                let time = if turn == turns / 2 || turn == turns {
                    recent
                } else {
                    old
                };
                let turn_id = format!("{turn:032x}");
                let seq = records.len() + 1;
                records.push(serde_json::json!({"seq":seq,"time":time,"type":"turn.start","turn_start":{"id":turn_id}}));
                if turn < turns {
                    records.push(serde_json::json!({"seq":seq+1,"time":time,"type":"turn.end","turn_end":{"id":turn_id,"status":"done"}}));
                }
            }
            let bytes = perf::encode(&records);
            size += bytes.len() as u64;
            perf::write(&directory, &id, &bytes);
        }
        // a new server's first poll tracks every journal whole.
        let budget = Duration::from_secs(2);
        let samples = perf::repeat(0, 3, budget, || {
            let app = app(&root);
            let timer = Timer::start();
            let body = get(&app);
            let sample = timer.stop();
            let shown: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let shown = shown["sessions"].as_array().unwrap();
            assert_eq!(shown.len(), 4);
            assert!(
                shown
                    .iter()
                    .all(|row| row["spans"].as_array().unwrap().len() == 2)
            );
            sample
        });
        let case = format!("{turns} spans first");
        perf::report("activity.history", &case, 4, size, &samples);
        let app = app(&root);
        get(&app);
        let samples = perf::repeat(2, 10, budget, || {
            let timer = Timer::start();
            black_box(get(&app));
            timer.stop()
        });
        let case = format!("{turns} spans unchanged");
        perf::report("activity.history", &case, 4, size, &samples);
        // one loaded session appends a record that changes no span.
        let session = app.sessions.get(&perf::id(1)).unwrap();
        get(&app);
        let mut n = 0;
        let samples = perf::repeat(2, 10, budget, || {
            n += 1;
            let change = ev_protocol::MetaChange {
                title: Some(format!("title {n}")),
                ..ev_protocol::MetaChange::default()
            };
            session.set_meta("perf", change).unwrap();
            let timer = Timer::start();
            black_box(get(&app));
            timer.stop()
        });
        let case = format!("{turns} spans one appended");
        perf::report("activity.history", &case, 4, size, &samples);
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// The listing over tens of thousands of short journals
/// (`EV_LISTING_SESSIONS`, default 10000,50000): the first listing that
/// folds every journal, a restart that keeps the summaries, a warm
/// listing, an unchanged poll, and a poll after one session changed.
#[test]
#[ignore = "manual scoped performance comparison"]
fn bench_server_listing_scale() {
    perf::header("GET /v1/sessions over tens of thousands of sessions");
    let rt = runtime();
    let _context = rt.enter();
    let counts: Vec<u64> = std::env::var("EV_LISTING_SESSIONS")
        .unwrap_or_else(|_| "10000,50000".into())
        .split(',')
        .map(|n| n.trim().parse().unwrap())
        .collect();
    let root = perf::scratch("listing-scale");
    let directory = root.join("state").join("sessions");
    std::fs::create_dir_all(&directory).unwrap();
    let cwd = root.to_str().unwrap();
    let mut records = perf::journal(&perf::id(0), cwd, 8, Mix::Small);
    let tail = perf::encode(&records[1..]);
    let each = (perf::encode(&records[..1]).len() + tail.len()) as u64;
    let summaries = directory.join(perf::SESSION_CATALOG_FILE);
    let budget = Duration::from_secs(1);
    let mut written = 0;
    for sessions in counts {
        while written < sessions {
            written += 1;
            let id = perf::id(written);
            records[0]["session"]["id"] = serde_json::json!(id);
            let mut bytes = perf::encode(&records[..1]);
            bytes.extend_from_slice(&perf::retarget(&tail, &perf::id(0), &id));
            perf::write(&directory, &id, &bytes);
        }
        let size = sessions * each;
        let _ = std::fs::remove_file(&summaries);
        let samples = perf::repeat(0, 1, Duration::ZERO, || {
            let app = app(&root);
            let timer = Timer::start();
            black_box(get(&rt, &app));
            let sample = timer.stop();
            app.sessions.shutdown().unwrap();
            sample
        });
        perf::report(
            "listing.scale",
            &format!("{sessions} cold"),
            sessions,
            size,
            &samples,
        );
        let kept = std::fs::metadata(&summaries).map_or(0, |m| m.len());
        println!("-- {sessions}: summaries file {} KB", kept / 1024);
        let samples = perf::repeat(0, 2, budget, || {
            let app = app(&root);
            let timer = Timer::start();
            black_box(get(&rt, &app));
            timer.stop()
        });
        perf::report(
            "listing.scale",
            &format!("{sessions} restart"),
            sessions,
            size,
            &samples,
        );
        let app = app(&root);
        let body = get(&rt, &app);
        println!("-- {sessions}: body {} KB", body.len() / 1024);
        client_decode(sessions, &body, budget);
        let samples = perf::repeat(1, 5, budget, || {
            let timer = Timer::start();
            black_box(get(&rt, &app));
            timer.stop()
        });
        perf::report(
            "listing.scale",
            &format!("{sessions} warm"),
            sessions,
            size,
            &samples,
        );
        network(&rt, &app, sessions, size, budget);
        let (_, tag) = poll(&rt, &app, "\"none\"");
        let samples = perf::repeat(1, 5, budget, || {
            let timer = Timer::start();
            let (status, _) = poll(&rt, &app, &tag);
            assert_eq!(status, StatusCode::NOT_MODIFIED);
            timer.stop()
        });
        perf::report(
            "listing.scale",
            &format!("{sessions} unchanged, 304"),
            sessions,
            size,
            &samples,
        );
        one_changed(&rt, &app, sessions, size, budget);
        // what the process keeps resident once it listed and relisted.
        let rss = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
            .unwrap_or_default();
        println!("-- {sessions}: rss {rss} KB");
    }
    std::fs::remove_dir_all(root).unwrap();
}

/// A remote viewer's listing: the warm one, compressed.
fn network(rt: &tokio::runtime::Runtime, app: &App, sessions: u64, size: u64, budget: Duration) {
    let samples = perf::repeat(1, 5, budget, || {
        let timer = Timer::start();
        rt.block_on(async {
            let response = crate::network_router(app.clone())
                .oneshot(request("/v1/sessions", true))
                .await
                .unwrap();
            assert_eq!(response.headers()["Content-Encoding"], "gzip");
            black_box(response.into_body().collect().await.unwrap().to_bytes());
        });
        timer.stop()
    });
    perf::report(
        "listing.scale",
        &format!("{sessions} warm, network gzip"),
        sessions,
        size,
        &samples,
    );
}

/// What a viewer pays to decode the listing on a poll that changed.
fn client_decode(sessions: u64, body: &[u8], budget: Duration) {
    let samples = perf::repeat(1, 5, budget, || {
        let timer = Timer::start();
        let decoded: Vec<ev_client::SessionInfo> = serde_json::from_slice(body).unwrap();
        black_box(decoded);
        timer.stop()
    });
    perf::report(
        "listing.scale",
        &format!("{sessions} client decode"),
        sessions,
        body.len() as u64,
        &samples,
    );
}

/// Polls with the last tag while one session changes between them, as
/// while one session runs.
fn one_changed(
    rt: &tokio::runtime::Runtime,
    app: &App,
    sessions: u64,
    size: u64,
    budget: Duration,
) {
    let one = app.sessions.get(&perf::id(1)).unwrap();
    let mut tag = poll(rt, app, "\"none\"").1;
    let mut client = 0;
    let rounds = std::env::var("EV_LISTING_CHANGES").map_or(3, |n| n.parse().unwrap());
    let samples = perf::repeat(1, rounds, budget, || {
        client += 1;
        one.claim(&format!("perf-{}", client % 2)).unwrap();
        let timer = Timer::start();
        let (status, next) = poll(rt, app, &tag);
        let sample = timer.stop();
        assert_eq!(status, StatusCode::OK);
        tag = next;
        sample
    });
    perf::report(
        "listing.scale",
        &format!("{sessions} one changed"),
        sessions,
        size,
        &samples,
    );
    // the same poll from a remote viewer: the rebuilt body, compressed.
    let samples = perf::repeat(1, rounds, budget, || {
        client += 1;
        one.claim(&format!("perf-{}", client % 2)).unwrap();
        let timer = Timer::start();
        rt.block_on(async {
            let response = crate::network_router(app.clone())
                .oneshot(request("/v1/sessions", true))
                .await
                .unwrap();
            assert_eq!(response.headers()["Content-Encoding"], "gzip");
            black_box(response.into_body().collect().await.unwrap().to_bytes());
        });
        timer.stop()
    });
    perf::report(
        "listing.scale",
        &format!("{sessions} one changed, network gzip"),
        sessions,
        size,
        &samples,
    );
    // one session read while it changes, as a client waiting on it does.
    let path = format!("/v1/sessions/{}", perf::id(1));
    let samples = perf::repeat(1, rounds, budget, || {
        client += 1;
        one.claim(&format!("perf-{}", client % 2)).unwrap();
        let timer = Timer::start();
        rt.block_on(async {
            let response = crate::router(app.clone())
                .oneshot(request(&path, false))
                .await
                .unwrap();
            assert!(response.status().is_success());
            black_box(response.into_body().collect().await.unwrap().to_bytes());
        });
        timer.stop()
    });
    perf::report(
        "listing.scale",
        &format!("{sessions} one changed, its row"),
        sessions,
        size,
        &samples,
    );
}

/// Writes a store of `EV_SYNTH_SESSIONS` short sessions (default 10000)
/// into `EV_SYNTH_DIR`, a third of them subagents of others, across a
/// few dozen directories: a server pointed at it lists them, for live
/// checks of the viewer at scale.
#[test]
#[ignore = "manual: writes a synthetic session store"]
fn write_synthetic_store() {
    let Some(directory) = std::env::var_os("EV_SYNTH_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    let sessions: u64 = std::env::var("EV_SYNTH_SESSIONS").map_or(10_000, |n| n.parse().unwrap());
    std::fs::create_dir_all(&directory).unwrap();
    for n in 1..=sessions {
        let id = perf::id(1_000_000 + n);
        let cwd = format!("/tmp/ev-synth/project-{}", n % 24);
        let mut records = perf::journal(&id, &cwd, 8, Mix::Small);
        if n % 10 < 3 && n > 1 {
            let parent = perf::id(1_000_000 + n / 2);
            records[0]["session"]["parent"] =
                serde_json::json!({"session": parent, "machine": "", "call": format!("c{n}")});
        }
        perf::write(&directory, &id, &perf::encode(&records));
    }
}
