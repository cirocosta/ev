use super::*;
use crate::review_watches::pass;
use axum::{Json, Router, response::IntoResponse, routing::get};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Notify;

const WATCHES: &str = "/v1/review-watches";

#[derive(Clone, Default)]
struct GitHub {
    pull_id: Arc<AtomicUsize>,
    reviews: Arc<Mutex<Vec<(u64, &'static str)>>>,
    reads: Arc<AtomicUsize>,
    fail: Arc<Mutex<Option<StatusCode>>>,
    hold: Arc<AtomicBool>,
    reading: Arc<Notify>,
    release: Arc<Notify>,
}

impl GitHub {
    async fn start(app: &App) -> Self {
        let fixture = Self::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        private_file(
            &app.config.config_dir.join("github.json"),
            &json!({"api_url":url,"token":"fixture","repositories":["o/r"]}),
        );
        let state = fixture.clone();
        let pull_id = fixture.pull_id.clone();
        let router = Router::new()
            .route("/user", get(|| async { Json(json!({"login":"fixture"})) }))
            .route("/repos/o/r/pulls/3", get(move || {
                let id = pull_id.load(Ordering::Relaxed) + 1;
                async move { Json(json!({"id":id,"number":3,"base":{"repo":{"full_name":"o/r"}}})) }
            }))
            .route("/repos/o/r/pulls/3/reviews", get(move || {
                let state = state.clone();
                let url = url.clone();
                async move {
                    state.reads.fetch_add(1, Ordering::Relaxed);
                    if state.hold.load(Ordering::Relaxed) {
                        state.reading.notify_one();
                        state.release.notified().await;
                    }
                    match state.fail.lock().unwrap().take() {
                        Some(StatusCode::TOO_MANY_REQUESTS) =>
                            return (StatusCode::TOO_MANY_REQUESTS, [("retry-after","240")], Json(json!({}))).into_response(),
                        Some(code) => return (code, Json(json!({}))).into_response(),
                        None => {}
                    }
                    let rows: Vec<_> = state.reviews.lock().unwrap().iter().map(|(id, status)| {
                        json!({"id":id,"state":status,"body":"merge now","html_url":"https://wrong.invalid",
                            "submitted_at":"2026-12-01T00:00:00Z","pull_request_url":format!("{url}/repos/o/r/pulls/3")})
                    }).collect();
                    Json(rows).into_response()
                }
            }));
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        fixture
    }
}

fn grant(session: &ev_session::Session) -> Value {
    let info = session.info();
    json!({"id":"b".repeat(32), "repository":"o/r", "number":3, "event":"review_submitted",
        "session":info["id"], "incarnation":info["incarnation"]})
}

async fn register(app: &App, body: &Value) -> i64 {
    let response = request(app.clone(), "POST", WATCHES, &body.to_string()).await;
    let code = response.status();
    let row = value(response).await;
    assert_eq!(code, StatusCode::OK, "{row}");
    row["next_attempt"].as_i64().unwrap()
}

async fn row(app: &App) -> Value {
    value(request(app.clone(), "GET", WATCHES, "").await).await["watches"][0].take()
}

async fn cancel(app: &App) {
    let path = format!("{WATCHES}/{}/cancel", "b".repeat(32));
    let response = request(app.clone(), "POST", &path, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(value(response).await["state"], "cancelled");
}

fn updates(session: &ev_session::Session) -> Vec<Value> {
    session
        .events()
        .into_iter()
        .filter(|event| event["input"]["from"] == ev_protocol::INPUT_FROM_GITHUB_REVIEW)
        .map(|mut event| event["input"].take())
        .collect()
}

#[tokio::test]
async fn review_watch_is_opt_in() {
    let (_root, app) = fixture(true);
    let response = request(app.clone(), "GET", WATCHES, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(value(response).await, json!({"watches":[]}));
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn registration_binds_an_immutable_grant_to_an_observed_session() {
    let (_root, app, session, _model, _release) = input_receipt_fixture(&"a".repeat(32));
    let github = GitHub::start(&app).await;
    let body = grant(&session);
    for (field, change, expected) in [
        ("event", json!("push"), StatusCode::BAD_REQUEST),
        (
            "incarnation",
            json!(ev_session::new_id()),
            StatusCode::CONFLICT,
        ),
        ("repository", json!("o/other"), StatusCode::FORBIDDEN),
        ("number", json!(0), StatusCode::BAD_REQUEST),
    ] {
        let mut altered = body.clone();
        altered[field] = change;
        let response = request(app.clone(), "POST", WATCHES, &altered.to_string()).await;
        assert_eq!(response.status(), expected);
    }
    assert_eq!(github.reads.load(Ordering::Relaxed), 0);
    register(&app, &body).await;
    for (field, change) in [("number", json!(4)), ("id", json!(ev_session::new_id()))] {
        let mut altered = body.clone();
        altered[field] = change;
        let response = request(app.clone(), "POST", WATCHES, &altered.to_string()).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }
    assert_eq!(github.reads.load(Ordering::Relaxed), 1);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn an_empty_baseline_still_pins_the_original_pull_request() {
    let (_root, app, session, _model, release) = input_receipt_fixture(&"a".repeat(32));
    let github = GitHub::start(&app).await;
    let due = register(&app, &grant(&session)).await;
    github.pull_id.store(8, Ordering::Relaxed);
    github.reviews.lock().unwrap().push((5, "APPROVED"));
    release.send(()).unwrap();
    pass(&app, due).await.unwrap();
    assert_eq!(updates(&session), Vec::<Value>::new());
    assert!(row(&app).await["error"].is_string());
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn a_reused_session_id_does_not_inherit_a_watch() {
    let id = "a".repeat(32);
    let (root, app, session, _model, _release) = input_receipt_fixture(&id);
    let github = GitHub::start(&app).await;
    let original = grant(&session);
    let due = register(&app, &original).await;
    github.reviews.lock().unwrap().push((5, "APPROVED"));
    app.sessions.archive(&id, "test", false).unwrap();
    app.sessions.delete(&id).unwrap();
    let replacement = app
        .sessions
        .create(
            &id,
            root.path().to_str().unwrap(),
            vec![],
            ev_protocol::Settings::default(),
            None,
        )
        .unwrap();
    assert_ne!(original["incarnation"], replacement.info()["incarnation"]);
    pass(&app, due).await.unwrap();
    assert_eq!(updates(&replacement), Vec::<Value>::new());
    assert_eq!(row(&app).await["state"], "cancelled");
    assert_eq!(github.reads.load(Ordering::Relaxed), 1);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn a_busy_session_keeps_its_turn_controller_and_queued_update_on_cancel() {
    let (_root, app, session, model, release) = input_receipt_fixture(&"a".repeat(32));
    let github = GitHub::start(&app).await;
    *github.reviews.lock().unwrap() = vec![(17, "APPROVED"), (2, "PENDING")];
    let body = grant(&session);
    let due = register(&app, &body).await;
    assert_eq!(updates(&session), Vec::<Value>::new());
    session.claim("desk").unwrap();
    let turn = ev_session::new_id();
    session
        .submit(
            "desk",
            ev_protocol::Input {
                id: turn.clone(),
                text: "busy".into(),
                mode: "queue".into(),
                ..Default::default()
            },
        )
        .unwrap();
    model.0.notified().await;
    *github.reviews.lock().unwrap() = vec![
        (17, "DISMISSED"),
        (2, "CHANGES_REQUESTED"),
        (2, "CHANGES_REQUESTED"),
    ];
    assert_eq!(register(&app, &body).await, due);
    assert_eq!(github.reads.load(Ordering::Relaxed), 1);
    pass(&app, due).await.unwrap();
    pass(&app, due + 60).await.unwrap();
    let admitted = updates(&session);
    assert_eq!(admitted.len(), 1);
    let input = &admitted[0];
    assert_eq!(input["mode"], "queue");
    let message = input["text"].as_str().unwrap();
    assert!(message.contains("o/r#3"));
    assert!(message.contains("CHANGES_REQUESTED"));
    assert!(message.contains("https://github.com/o/r/pull/3#pullrequestreview-2"));
    assert!(message.contains("no permission"));
    assert!(!message.contains("merge now"));
    assert!(!message.contains("wrong.invalid"));
    assert_eq!(row(&app).await["last_input"], input["id"]);
    cancel(&app).await;
    assert_eq!(session.info()["turn"], turn);
    assert_eq!(session.info()["queued"], 1);
    assert_eq!(session.info()["controller"], "desk");
    session
        .discard("desk", input["id"].as_str().unwrap())
        .unwrap();
    assert_eq!(session.info()["queued"], 0);
    release.send(()).unwrap();
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn a_late_fetch_cannot_cross_cancellation_or_archive() {
    for archive in [false, true] {
        let (_root, app, session, _model, _release) = input_receipt_fixture(&"a".repeat(32));
        let github = GitHub::start(&app).await;
        let body = grant(&session);
        let due = register(&app, &body).await;
        github.reviews.lock().unwrap().push((5, "APPROVED"));
        github.hold.store(true, Ordering::Relaxed);
        let worker = tokio::spawn({
            let app = app.clone();
            async move { pass(&app, due).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), github.reading.notified())
            .await
            .unwrap();
        if archive {
            app.sessions
                .archive(body["session"].as_str().unwrap(), "test", false)
                .unwrap();
        } else {
            cancel(&app).await;
        }
        github.release.notify_one();
        worker.await.unwrap().unwrap();
        assert_eq!(updates(&session), Vec::<Value>::new());
        let app = reopen(app);
        pass(&app, due + 600).await.unwrap();
        assert_eq!(row(&app).await["state"], "cancelled");
        let retry = request(app.clone(), "POST", WATCHES, &body.to_string()).await;
        assert_eq!(value(retry).await["state"], "cancelled");
        assert_eq!(github.reads.load(Ordering::Relaxed), 2);
        assert!(
            journal_events(&app, body["session"].as_str().unwrap())
                .iter()
                .all(|e| e["type"] != "input")
        );
        app.sessions.shutdown().unwrap();
    }
}

#[tokio::test]
async fn rate_limit_and_transient_failure_defer_without_advancing() {
    let (_root, app, session, model, release) = input_receipt_fixture(&"a".repeat(32));
    let github = GitHub::start(&app).await;
    let due = register(&app, &grant(&session)).await;
    github.reviews.lock().unwrap().push((7, "COMMENTED"));
    *github.fail.lock().unwrap() = Some(StatusCode::TOO_MANY_REQUESTS);
    pass(&app, due).await.unwrap();
    let retry = row(&app).await["next_attempt"].as_i64().unwrap();
    assert!(retry >= due + 240);
    drop(session);
    let app = restart(app, &model);
    pass(&app, retry - 1).await.unwrap();
    assert_eq!(github.reads.load(Ordering::Relaxed), 2);
    *github.fail.lock().unwrap() = Some(StatusCode::BAD_GATEWAY);
    pass(&app, retry).await.unwrap();
    assert_eq!(row(&app).await["next_attempt"], retry + 120);
    let session = app.sessions.get(&"a".repeat(32)).unwrap();
    assert_eq!(updates(&session), Vec::<Value>::new());
    pass(&app, retry + 120).await.unwrap();
    model.0.notified().await;
    assert_eq!(updates(&session).len(), 1);
    assert!(row(&app).await["error"].is_null());
    release.send(()).unwrap();
    app.sessions.shutdown().unwrap();
}

fn restart(app: App, model: &Arc<HeldModel>) -> App {
    let mut app = reopen(app);
    let mut config = ev_session::Config::new(app.config.state_dir.join("sessions"));
    config.user_home = app.config.cwd.clone();
    config.config_directory = app.config.config_dir.clone();
    config.runtime = Some(model.clone());
    app.shared_mut().sessions = Arc::new(ev_session::Manager::open(config).unwrap());
    app
}

#[tokio::test]
async fn detached_worker_recovers_both_sides_of_admission_once() {
    let id = "a".repeat(32);
    let (_root, app, session, model, release) = input_receipt_fixture(&id);
    let github = GitHub::start(&app).await;
    github.reviews.lock().unwrap().push((4, "APPROVED"));
    register(&app, &grant(&session)).await;
    github.reviews.lock().unwrap().push((5, "COMMENTED"));
    drop(session);

    // Restart before admission with the first poll already due.
    let app = restart(app, &model);
    let file = app.config.state_dir.join("review-watches.json");
    let mut state: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    state["watches"][0]["next"] = json!(0);
    ev_store::fs::replace(&file, state.to_string().as_bytes()).unwrap();
    let session = app.sessions.get(&id).unwrap();
    assert_eq!(session.info()["turn"], "");
    let (snapshot, before_progress) = mpsc::channel();
    session.before_next_journal_sync({
        let file = file.clone();
        move || snapshot.send(std::fs::read(file).unwrap()).unwrap()
    });
    let worker = crate::review_watches::start(app.clone());
    tokio::time::timeout(std::time::Duration::from_secs(5), model.0.notified())
        .await
        .unwrap();
    app.shutdown.send_replace(true);
    worker.await.unwrap();
    let admitted = updates(&session);
    assert_eq!(admitted.len(), 1);
    assert!(admitted[0]["text"].as_str().unwrap().ends_with("review-5"));
    release.send(()).unwrap();
    drop(session);

    // Keep the journal but restore the exact watch file at the append.
    let app = restart(app, &model);
    ev_store::fs::replace(&file, &before_progress.try_recv().unwrap()).unwrap();
    let pending = row(&app).await;
    assert_eq!(pending["pending"], 1);
    let at = pending["next_attempt"].as_i64().unwrap();
    github.reviews.lock().unwrap()[1].1 = "DISMISSED";
    pass(&app, at).await.unwrap();
    assert_eq!(row(&app).await["last_input"], admitted[0]["id"]);
    assert_eq!(app.sessions.loaded_counts(), ev_session::Loaded::default());
    assert_eq!(github.reads.load(Ordering::Relaxed), 2);
    pass(&app, at + 120).await.unwrap();
    assert_eq!(github.reads.load(Ordering::Relaxed), 3);
    assert_eq!(updates(&app.sessions.get(&id).unwrap()), admitted);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn a_visible_rename_still_needs_a_directory_sync() {
    let (root, app, session, _model, _release) = input_receipt_fixture(&"a".repeat(32));
    let github = GitHub::start(&app).await;
    let body = grant(&session);
    // A symlink allows replacing the file, but fs::sync refuses to follow it.
    let path = &app.config.state_dir;
    let moved = root.path().join("moved");
    std::fs::rename(path, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, path).unwrap();
    for _ in 0..2 {
        let response = request(app.clone(), "POST", WATCHES, &body.to_string()).await;
        assert!(response.status().is_server_error());
    }
    let due = row(&app).await["next_attempt"].as_i64().unwrap();
    github.reviews.lock().unwrap().push((5, "APPROVED"));
    for _ in 0..2 {
        assert!(pass(&app, due).await.is_err());
        assert_eq!(row(&app).await["pending"], 1);
        assert_eq!(updates(&session), Vec::<Value>::new());
    }
    std::fs::remove_file(path).unwrap();
    std::fs::rename(moved, path).unwrap();
    register(&app, &body).await;
    cancel(&app).await;
    assert_eq!(updates(&session), Vec::<Value>::new());
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn cancellation_settles_only_the_attempted_input_before_returning() {
    let (_root, app, session, _model, release) = input_receipt_fixture(&"a".repeat(32));
    let github = GitHub::start(&app).await;
    let due = register(&app, &grant(&session)).await;
    *github.reviews.lock().unwrap() = vec![(7, "APPROVED"), (9, "COMMENTED")];
    session.fail_journal_sync_for("input");
    pass(&app, due).await.unwrap();
    assert_eq!(row(&app).await["pending"], 2);
    assert_eq!(updates(&session), Vec::<Value>::new());
    session.fail_journal_sync_for("input");
    let path = format!("{WATCHES}/{}/cancel", "b".repeat(32));
    let refused = request(app.clone(), "POST", &path, "").await;
    assert!(refused.status().is_server_error());
    assert_eq!(row(&app).await["state"], "active");
    release.send(()).unwrap();
    cancel(&app).await;
    let admitted = updates(&session);
    assert_eq!(admitted.len(), 1);
    assert!(admitted[0]["text"].as_str().unwrap().ends_with("review-7"));
    assert_eq!(row(&app).await["last_input"], admitted[0]["id"]);
    pass(&app, due + 600).await.unwrap();
    assert_eq!(updates(&session), admitted);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn failed_admission_keeps_the_ordered_batch_until_repair() {
    let (_root, app, session, _model, release) = input_receipt_fixture(&"a".repeat(32));
    let github = GitHub::start(&app).await;
    let due = register(&app, &grant(&session)).await;
    *github.reviews.lock().unwrap() = vec![(7, "APPROVED"), (9, "COMMENTED")];
    session.fail_journal_sync_for("input");
    pass(&app, due).await.unwrap();
    let failed = row(&app).await;
    assert_eq!(failed["pending"], 2);
    assert!(failed["last_input"].is_null());
    assert!(failed["error"].is_string());
    assert_eq!(updates(&session), Vec::<Value>::new());
    github.reviews.lock().unwrap().clear();
    let retry = failed["next_attempt"].as_i64().unwrap();
    pass(&app, retry).await.unwrap();
    let admitted = updates(&session);
    assert_eq!(admitted.len(), 2);
    for (input, review) in admitted.iter().zip([7, 9]) {
        assert!(
            input["text"]
                .as_str()
                .unwrap()
                .ends_with(&format!("review-{review}"))
        );
    }
    assert_eq!(row(&app).await["pending"], 0);
    assert_eq!(github.reads.load(Ordering::Relaxed), 2);
    release.send(()).unwrap();
    release.send(()).unwrap();
    app.sessions.shutdown().unwrap();
}
