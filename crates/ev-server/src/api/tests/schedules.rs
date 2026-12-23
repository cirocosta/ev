use super::*;

const INSTRUCTION: &str = "Report on the detached schedule fixture";
const REPORT: &str = "The detached schedule ran";

#[derive(Clone)]
struct ReportModel;

impl ev_session::RuntimeFactory for ReportModel {
    fn provider(&self, _: &Settings) -> Result<Box<dyn ev_provider::Provider>, ev_provider::Error> {
        Ok(Box::new(self.clone()))
    }
}

impl ev_provider::Provider for ReportModel {
    fn model(&self) -> &'static str {
        "schedule-fixture"
    }

    fn complete(
        &self,
        request: &ev_provider::Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(ev_provider::Progress),
    ) -> Result<ev_provider::Response, ev_provider::Error> {
        assert!(
            request
                .messages
                .iter()
                .any(|m| m.text.contains(INSTRUCTION))
        );
        Ok(ev_provider::Response {
            message: ev_protocol::model::Message {
                role: "assistant".into(),
                text: REPORT.into(),
                ..Default::default()
            },
            usage: ev_protocol::model::Usage::default(),
            stats: ev_provider::Stats::default(),
        })
    }
}

#[tokio::test]
async fn schedule_delivers_a_report_without_a_connected_client() {
    let (root, mut app) = fixture(true);
    let mut config = ev_session::Config::new(app.config.state_dir.join("sessions"));
    config.user_home = root.path().into();
    config.config_directory = root.path().into();
    config.runtime = Some(Arc::new(ReportModel));
    app.shared_mut().sessions = Arc::new(ev_session::Manager::open(config).unwrap());

    let assistant = value(request(app.clone(), "PUT", "/v1/assistant", "{}").await).await;
    let id = "a".repeat(32);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let body = json!({"id":id,"session":assistant["id"],"incarnation":assistant["incarnation"],
        "first_due":now+2,"interval":60,"revision":1,"instruction":INSTRUCTION,
        "expires":now+30});
    let response = request(app.clone(), "POST", "/v1/schedules", &body.to_string()).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(value(response).await["id"], id);

    // no request or event stream stays open while the worker delivers the turn
    let chapter = app.sessions.current_assistant_chapter().unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if chapter.info()["ended"]["status"] == "done" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("owner worker should run without a client");

    let reconnect = async |path: &str| {
        crate::router(app.clone())
            .oneshot(
                Request::get(path)
                    .header("X-Ev-Client", "reconnected-desk")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    };
    let response = reconnect(&format!("/v1/schedules/{id}")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let status = value(response).await;
    let history = status["history"].as_array().unwrap();
    assert_eq!(history.len(), 1, "{status}");
    let run = &history[0];
    assert_eq!(run["run"]["session"], assistant["id"]);
    assert_eq!(run["observation"]["delivery"], "delivered");
    assert_eq!(run["observation"]["outcome"]["status"], "done");
    let chapter_id = assistant["id"].as_str().unwrap();
    let incarnation = assistant["incarnation"].as_str().unwrap();
    let response = reconnect(&format!(
        "/v1/sessions/{chapter_id}/incarnations/{incarnation}/records?after=0"
    ))
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let records = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let records = std::str::from_utf8(&records).unwrap();
    let events: Vec<Value> = records
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(events.iter().any(|e| e["type"] == "input"
        && e["input"]["id"] == run["run"]["input_id"]
        && e["input"]["from"] == ev_protocol::INPUT_FROM_SCHEDULE));
    assert!(events.iter().any(|e| e["type"] == "message"
        && e["message"]["role"] == "assistant"
        && e["message"]["text"] == REPORT));
    app.schedule_runners.shutdown();
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn schedule_rows_say_what_runs_until_when_and_where() {
    let (_root, app) = fixture(true);
    let (cancelled, expired, corrupt) = ("1".repeat(32), "2".repeat(32), "3".repeat(32));
    for (id, expires) in [(&cancelled, i64::MAX), (&expired, 100)] {
        let store = crate::schedules::store(&app.config.state_dir, id).unwrap();
        store.create(50, 60, 1).unwrap();
        store
            .grant(
                &store.read().unwrap().unwrap(),
                "check the build".into(),
                "a".repeat(32),
                "b".repeat(32),
                expires,
                0,
            )
            .unwrap();
    }
    let store = crate::schedules::store(&app.config.state_dir, &cancelled).unwrap();
    store.revoke(&store.read().unwrap().unwrap()).unwrap();
    let path = app
        .config
        .state_dir
        .join(format!("schedules/{corrupt}.json"));
    ev_store::fs::replace(&path, b"{").unwrap();

    let response = request(app.clone(), "GET", "/v1/schedules", "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let rows = value(response).await["schedules"].clone();
    for (row, id, state) in [
        (&rows[0], &cancelled, "cancelled"),
        (&rows[1], &expired, "expired"),
    ] {
        assert_eq!(row["id"], *id);
        assert_eq!(row["state"], state, "{row}");
        assert_eq!(row["instruction"], "check the build");
        assert_eq!(row["session"], "a".repeat(32));
        assert!(row["expires"].is_i64());
    }
    assert_eq!(rows[2]["id"], corrupt);
    assert_eq!(rows[2]["state"], "unreadable");
    assert!(
        rows[2]["error"]
            .as_str()
            .unwrap()
            .contains("cannot be read")
    );
    let _: ev_client::SchedulePage =
        serde_json::from_value(json!({"schedules": rows, "next_after": null})).unwrap();

    let response = request(app.clone(), "GET", &format!("/v1/schedules/{expired}"), "").await;
    assert_eq!(value(response).await["instruction"], "check the build");
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn schedules_have_bounded_terms_and_number() {
    let (_root, app) = fixture(true);
    let assistant = value(request(app.clone(), "PUT", "/v1/assistant", "{}").await).await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let now = i64::try_from(now).unwrap();
    let post = |app: App, path: String, body: Value| async move {
        let response = request(app, "POST", &path, &body.to_string()).await;
        let status = response.status();
        (status, value(response).await.to_string())
    };
    let terms = |id: &str, every: i64, expires: i64| {
        json!({"id":id,"session":assistant["id"],"incarnation":assistant["incarnation"],
            "first_due":now+3600,"interval":every,"revision":1,"instruction":"x",
            "expires":expires})
    };
    let create = |id: &str, every, expires| {
        post(
            app.clone(),
            "/v1/schedules".into(),
            terms(id, every, expires),
        )
    };
    let day = 86400;
    let first = "f".repeat(32);
    for (every, expires, needle) in [
        (59, now + day, "at least 60 seconds"),
        (60, now + 367 * day, "366 days"),
        (60, i64::MAX, "366 days"),
    ] {
        let (status, error) = create(&first, every, expires).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert!(error.contains(needle), "{error}");
    }
    // it could never run, and would still use one of the places.
    let (status, error) = create(&first, 60, now + 3600).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert!(error.contains("before expiry"), "{error}");
    let (status, error) = create(&first, 60, now + 366 * day).await;
    assert_eq!(status, StatusCode::OK, "{error}");
    let revise = |every: i64| {
        post(
            app.clone(),
            format!("/v1/schedules/{first}/revise"),
            json!({"revision":1,"first_due":now+3600,"interval":every,
                "expires":now+day,"instruction":"y"}),
        )
    };
    let (status, error) = revise(1).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");

    for n in 1..32 {
        let store = crate::schedules::store(&app.config.state_dir, &format!("{n:032x}")).unwrap();
        store.create(now + 3600, 60, 1).unwrap();
        store
            .grant(
                &store.read().unwrap().unwrap(),
                "x".into(),
                "a".repeat(32),
                "b".repeat(32),
                now + day,
                now,
            )
            .unwrap();
    }
    let (status, error) = create(&"e".repeat(32), 60, now + day).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert!(error.contains("32 active schedules"), "{error}");
    // the limit is on new ones: an exact retry still gets its receipt.
    let (status, error) = create(&first, 60, now + 366 * day).await;
    assert_eq!(status, StatusCode::OK, "{error}");
    app.schedule_runners.shutdown();
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn a_finished_or_cancelled_schedule_can_be_deleted() {
    let (_root, app) = fixture(true);
    let (live, expired) = ("4".repeat(32), "5".repeat(32));
    for (id, expires) in [(&live, i64::MAX), (&expired, 100)] {
        let store = crate::schedules::store(&app.config.state_dir, id).unwrap();
        store.create(50, 60, 1).unwrap();
        let record = store.read().unwrap().unwrap();
        store
            .grant(
                &record,
                "x".into(),
                "a".repeat(32),
                "b".repeat(32),
                expires,
                0,
            )
            .unwrap();
    }
    let status = |method: &'static str, path: String, body: &'static str| {
        let app = app.clone();
        async move { request(app, method, &path, body).await.status() }
    };
    let path = |id: &str| format!("/v1/schedules/{id}");
    assert_eq!(
        status("DELETE", path(&live), "").await,
        StatusCode::CONFLICT
    );
    let cancel = format!("{}/cancel", path(&live));
    assert_eq!(
        status("POST", cancel, r#"{"revision":1}"#).await,
        StatusCode::OK
    );
    for id in [&live, &expired] {
        assert_eq!(status("DELETE", path(id), "").await, StatusCode::OK);
        assert_eq!(status("GET", path(id), "").await, StatusCode::NOT_FOUND);
        assert_eq!(status("DELETE", path(id), "").await, StatusCode::NOT_FOUND);
    }
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn delayed_create_cannot_resurrect_deleted_schedule() {
    let (_root, app) = fixture(true);
    let assistant = value(request(app.clone(), "PUT", "/v1/assistant", "{}").await).await;
    let id = "a".repeat(32);
    let base = unix_now() + 3600;
    let mut body = json!({"id":id,"session":assistant["id"],"incarnation":assistant["incarnation"],
        "first_due":base,"interval":60,"revision":1,"instruction":"private fixture instruction",
        "expires":base + 86400});
    let path = format!("/v1/schedules/{id}");
    let create = |app: App, body: Value| async move {
        request(app, "POST", "/v1/schedules", &body.to_string())
            .await
            .status()
    };
    assert_eq!(create(app.clone(), body.clone()).await, StatusCode::OK);
    assert_eq!(
        request(
            app.clone(),
            "POST",
            &format!("{path}/cancel"),
            r#"{"revision":1}"#
        )
        .await
        .status(),
        StatusCode::OK
    );
    // Exact replay before delete must return the receipt without reinstating the grant.
    assert_eq!(create(app.clone(), body.clone()).await, StatusCode::OK);
    assert_eq!(
        value(request(app.clone(), "GET", &path, "").await).await["state"],
        "cancelled"
    );
    assert_eq!(
        request(app.clone(), "DELETE", &path, "").await.status(),
        StatusCode::OK
    );
    assert_eq!(
        create(app.clone(), body.clone()).await,
        StatusCode::CONFLICT
    );

    app.schedule_runners.shutdown();
    let config = (*app.config).clone();
    app.sessions.shutdown().unwrap();
    drop(app);
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let mut app = crate::make_app(
        config,
        "secret".into(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap();
    app.trusted = true;
    assert_eq!(app.schedule_runners.count(), 0);
    let chapter = app.sessions.current_assistant_chapter().unwrap().unwrap();
    let before = chapter.info()["last_seq"].clone();
    assert_eq!(
        create(app.clone(), body.clone()).await,
        StatusCode::CONFLICT
    );
    body["instruction"] = json!("different terms");
    assert_eq!(
        create(app.clone(), body.clone()).await,
        StatusCode::CONFLICT
    );
    assert_eq!(
        request(app.clone(), "GET", &path, "").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        value(request(app.clone(), "GET", "/v1/schedules", "").await).await["schedules"],
        json!([])
    );
    assert_eq!(app.schedule_runners.count(), 0);
    assert_eq!(chapter.info()["last_seq"], before);
    body["id"] = json!("b".repeat(32));
    assert_eq!(create(app.clone(), body).await, StatusCode::OK);
    assert_eq!(app.schedule_runners.count(), 1);
    app.schedule_runners.shutdown();
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn deleted_schedules_do_not_consume_visible_page_slots() {
    let (_root, app) = fixture(true);
    let directory = app.config.state_dir.join("schedules");
    let id = |n: u32| format!("{n:032x}");
    let path = |n| directory.join(format!("{}.json", id(n)));
    let template = crate::schedules::store(&app.config.state_dir, &id(0)).unwrap();
    template.create(100, 60, 1).unwrap();
    let visible_record = std::fs::read(path(0)).unwrap();
    assert!(template.delete(20).unwrap());
    let erased_record = std::fs::read(path(0)).unwrap();

    // Long runs of tombstones before and between visible records. Copy
    // fixtures with the store's actual private permissions regardless of umask.
    let write = |n, bytes: &[u8]| {
        use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _};
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path(n))
            .unwrap()
            .write_all(bytes)
            .unwrap();
    };
    for n in (1..65).chain(200..265) {
        write(n, &erased_record);
    }
    for n in (100..164).chain(std::iter::once(301)) {
        write(n, &visible_record);
    }
    write(300, b"bad json");

    let page = value(request(app.clone(), "GET", "/v1/schedules", "").await).await;
    let rows = page["schedules"].as_array().unwrap();
    let expected = (100..164).map(id).collect::<Vec<_>>();
    assert_eq!(
        rows.iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(page["next_after"], id(163));
    let after = format!("/v1/schedules?after={}", id(163));
    let final_page = value(request(app.clone(), "GET", &after, "").await).await;
    assert_eq!(final_page["schedules"].as_array().unwrap().len(), 2);
    assert_eq!(final_page["schedules"][0]["id"], id(300));
    assert_eq!(final_page["schedules"][0]["state"], "unreadable");
    assert_eq!(final_page["schedules"][1]["id"], id(301));
    assert!(final_page["next_after"].is_null());
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn discovery_leaves_a_missing_schedules_directory_alone() {
    use std::os::unix::fs::PermissionsExt;
    let (root, app) = fixture(true);
    let state = root.path().join("not-private");
    std::fs::create_dir(&state).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o755)).unwrap();
    crate::schedules::Runners::new(&state)
        .discover(&app.sessions, unix_now())
        .unwrap();
    assert!(!state.join("schedules").exists());
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn asking_about_an_unknown_schedule_leaves_no_storage() {
    let (_root, app) = fixture(true);
    let path = format!("/v1/schedules/{}", "a".repeat(32));
    let edit = r#"{"revision":1,"first_due":1,"interval":60,"expires":2,"instruction":"x"}"#;
    for (method, action, body) in [
        ("GET", "", ""),
        ("DELETE", "", ""),
        ("POST", "/cancel", r#"{"revision":1}"#),
        ("POST", "/pause", r#"{"revision":1}"#),
        ("POST", "/resume", r#"{"revision":1}"#),
        ("POST", "/revise", edit),
    ] {
        let response = request(app.clone(), method, &format!("{path}{action}"), body).await;
        assert_eq!(
            response.status(),
            StatusCode::NOT_FOUND,
            "{method} {action}"
        );
        assert!(
            !app.config.state_dir.join("schedules").exists(),
            "{method} {action}"
        );
    }
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn every_schedule_route_asks_who_is_calling() {
    let (_root, app) = fixture(false);
    let path = format!("/v1/schedules/{}", "a".repeat(32));
    for (method, path) in [
        ("GET", "/v1/schedules".into()),
        ("POST", "/v1/schedules".into()),
        ("GET", path.clone()),
        ("DELETE", path.clone()),
        ("POST", format!("{path}/cancel")),
        ("POST", format!("{path}/pause")),
        ("POST", format!("{path}/resume")),
        ("POST", format!("{path}/revise")),
    ] {
        let denied = crate::router(app.clone())
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(&path)
                    .header("X-Ev-Client", "schedule-test")
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::UNAUTHORIZED, "{method} {path}");
    }
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn an_ordinary_session_lists_and_runs_its_own_timers_and_tickers() {
    let (root, mut app) = fixture(true);
    let mut config = ev_session::Config::new(app.config.state_dir.join("sessions"));
    config.user_home = root.path().into();
    config.config_directory = root.path().into();
    config.runtime = Some(Arc::new(ReportModel));
    app.shared_mut().sessions = Arc::new(ev_session::Manager::open(config).unwrap());
    let assistant = value(request(app.clone(), "PUT", "/v1/assistant", "{}").await).await;
    let open = || {
        app.sessions
            .create(
                &ev_session::new_id(),
                root.path().to_str().unwrap(),
                Vec::new(),
                Settings {
                    provider: "test".into(),
                    model: "schedule-fixture".into(),
                    permissions: "ask".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap()
    };
    let (session, other) = (open(), open());
    let id = |session: &ev_session::Session| session.info()["id"].as_str().unwrap().to_owned();
    let now = unix_now();
    let create = async |id: &str, on: &Value, terms: Value| {
        let mut body = json!({"id":id.repeat(32),"session":on["id"],"incarnation":on["incarnation"],
            "revision":1,"instruction":INSTRUCTION});
        body.as_object_mut()
            .unwrap()
            .extend(terms.as_object().unwrap().clone());
        request(app.clone(), "POST", "/v1/schedules", &body.to_string())
            .await
            .status()
    };
    let info = session.info();
    let timer = json!({"first_due":now,"expires":now + 600});
    let ticker = json!({"first_due":now + 300,"interval":60,"expires":now + 600});
    let often = json!({"first_due":now + 300,"interval":59,"expires":now + 600});
    assert_eq!(create("a", &info, timer).await, StatusCode::OK);
    assert_eq!(create("b", &info, ticker.clone()).await, StatusCode::OK);
    assert_eq!(create("c", &assistant, ticker).await, StatusCode::OK);
    assert_eq!(create("d", &info, often).await, StatusCode::BAD_REQUEST);
    let list = async |of: &str| {
        let path = format!("/v1/schedules?session={of}");
        value(request(app.clone(), "GET", &path, "").await).await["schedules"].clone()
    };
    let rows = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let rows = list(&id(&session)).await;
            if rows[0]["history"][0]["observation"]["outcome"]["status"] == "done" {
                break rows;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the timer should run in its session");
    assert_eq!(rows.as_array().unwrap().len(), 2, "{rows}");
    assert_eq!(
        (&rows[0]["kind"], &rows[0]["state"], &rows[0]["next_run"]),
        (&json!("timer"), &json!("done"), &Value::Null)
    );
    assert_eq!(
        (&rows[1]["kind"], &rows[1]["state"], &rows[1]["next_run"]),
        (&json!("ticker"), &json!("active"), &json!(now + 300))
    );
    assert_eq!(list(&id(&other)).await, json!([]));
    let of_assistant = list(assistant["id"].as_str().unwrap()).await;
    assert_eq!(of_assistant[0]["id"], "c".repeat(32));

    // archived: the ticker ends and says why. it never runs elsewhere.
    session.close("desk").unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let row = list(&id(&session)).await[1].clone();
            if row["state"] == "cancelled" {
                break row;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("archiving should end the ticker");
    assert_eq!(ended["error"], "its session was archived");
    assert!(ended["next_run"].is_null());
    assert!(other.info()["ended"].is_null(), "{}", other.info());
    app.schedule_runners.shutdown();
    app.sessions.shutdown().unwrap();
}
