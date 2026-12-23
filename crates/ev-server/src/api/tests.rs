use super::*;
use crate::files::GIT_CALLS;
use crate::sessions::expand_home;

mod github_discussion;
mod github_files;
mod schedules;
mod session_labels;
#[cfg(target_os = "linux")]
mod target_dns;
use axum::body::{Bytes, to_bytes};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use ev_protocol::Settings;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tower::ServiceExt;

// An unconfigured provider lets the real runtime journal the user message
// without calling a model. The source and its fork use only the test workspace.
async fn fork_source(app: &App, workspace: &std::path::Path, id: &str) -> u64 {
    let source = app
        .sessions
        .create(
            id,
            workspace.to_str().unwrap(),
            vec![],
            Settings {
                provider: "unconfigured-fork-test".into(),
                permissions: "read-only".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    let response = request(
        app.clone(),
        "POST",
        &format!("/v1/sessions/{id}/commands"),
        &json!({"type":"input.submit","id":"c".repeat(32),"mode":"queue","text":"source message"})
            .to_string(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    source
        .events()
        .iter()
        .find(|event| event["type"] == "message")
        .unwrap()["seq"]
        .as_u64()
        .unwrap()
}

fn journal_events(app: &App, id: &str) -> Vec<Value> {
    let path = app.config.state_dir.join(format!("sessions/{id}.jsonl"));
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

use std::sync::{Arc, Mutex, atomic::AtomicBool, mpsc};

#[derive(Clone)]
struct HeldModel(Arc<tokio::sync::Notify>, Arc<Mutex<mpsc::Receiver<()>>>);
impl ev_session::RuntimeFactory for HeldModel {
    fn provider(
        &self,
        _: &ev_protocol::Settings,
    ) -> Result<Box<dyn ev_provider::Provider>, ev_provider::Error> {
        Ok(Box::new(self.clone()))
    }
}
impl ev_provider::Provider for HeldModel {
    fn model(&self) -> &'static str {
        "held-fixture"
    }

    fn complete(
        &self,
        _: &ev_provider::Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(ev_provider::Progress),
    ) -> Result<ev_provider::Response, ev_provider::Error> {
        self.0.notify_one();
        self.1
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10))
            .unwrap();
        Err(ev_provider::Error::Transport("fixture disconnected".into()))
    }
}

fn input_receipt_fixture(
    id: &str,
) -> (
    tempfile::TempDir,
    App,
    Arc<ev_session::Session>,
    Arc<HeldModel>,
    mpsc::Sender<()>,
) {
    let (root, mut app) = fixture(true);
    let (release, gate) = mpsc::channel();
    let model = Arc::new(HeldModel(
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(Mutex::new(gate)),
    ));
    let mut config = ev_session::Config::new(app.config.state_dir.join("sessions"));
    config.user_home = root.path().into();
    config.config_directory = root.path().into();
    config.runtime = Some(model.clone());
    app.shared_mut().sessions = Arc::new(ev_session::Manager::open(config).unwrap());
    let session = app
        .sessions
        .create(
            id,
            root.path().to_str().unwrap(),
            vec![],
            ev_protocol::Settings {
                provider: "fixture".into(),
                model: "held-fixture".into(),
                permissions: "ask".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    (root, app, session, model, release)
}

#[tokio::test]
async fn guarded_input_takeover_rejects_stale_guards_and_replay_does_not_claim() {
    for plan in [false, true] {
        let id = "a".repeat(32);
        let (_root, app, session, model, release) = input_receipt_fixture(&id);
        let path = format!("/v1/sessions/{id}/commands");
        let route = crate::router(app.clone());
        let command = |client: &str, body: Value| {
            route.clone().oneshot(
                Request::post(&path)
                    .header("X-Ev-Client", client)
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
        };
        let claim = || command("desk", json!({"type":"control.claim"}));
        let setup = command("desk", json!({"type":"planning.set","enabled":false}))
            .await
            .unwrap();
        assert_eq!(setup.status(), StatusCode::OK);
        let lineage = value(setup).await["lineage"].clone();
        assert_eq!(claim().await.unwrap().status(), StatusCode::OK);
        let incarnation = session.info()["incarnation"].clone();
        let input = json!({"id":"b".repeat(32),"mode":"queue","text":"work",
            "expected_incarnation":incarnation,"take_control":true});
        let body = if plan {
            json!({"type":"input.submit_plan","lineage":lineage,"expected_planning":false,"input":input})
        } else {
            let mut body = input.clone();
            body["type"] = json!("input.submit");
            body
        };
        let before = session.last_seq();
        for field in ["expected_incarnation", "text"] {
            let mut invalid = body.clone();
            let fields = if plan {
                &mut invalid["input"]
            } else {
                &mut invalid
            };
            if field == "text" {
                fields[field] = json!("  ");
            } else {
                fields.as_object_mut().unwrap().remove(field);
            }
            assert_eq!(
                command("phone", invalid).await.unwrap().status(),
                StatusCode::BAD_REQUEST
            );
        }
        let mut stale = body.clone();
        let fields = if plan {
            &mut stale["input"]
        } else {
            &mut stale
        };
        fields["expected_incarnation"] = json!("other");
        let refused = command("phone", stale).await.unwrap();
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        assert_eq!(value(refused).await["reason"], "input_incarnation_mismatch");
        if plan {
            let mut stale_plan = body.clone();
            stale_plan["expected_planning"] = json!(true);
            assert_eq!(
                command("phone", stale_plan).await.unwrap().status(),
                StatusCode::CONFLICT
            );
        }
        assert_eq!(session.info()["controller"], "desk");
        assert_eq!(session.last_seq(), before);

        let accepted = command("phone", body.clone()).await.unwrap();
        assert_eq!(accepted.status(), StatusCode::OK);
        let receipt = value(accepted).await;
        assert_eq!(receipt["input"]["id"], "b".repeat(32));
        assert_eq!(session.info()["controller"], "phone");
        tokio::time::timeout(Duration::from_secs(5), model.0.notified())
            .await
            .unwrap();
        assert_eq!(claim().await.unwrap().status(), StatusCode::OK);
        let before_replay = session.last_seq();
        let replay = command("phone", body).await.unwrap();
        assert_eq!(replay.status(), StatusCode::OK);
        let replay = value(replay).await;
        assert_eq!(replay["input"], receipt["input"]);
        assert_eq!(replay["lineage"], receipt["lineage"]);
        assert_eq!(session.info()["controller"], "desk");
        assert_eq!(session.last_seq(), before_replay);
        let inputs: Vec<_> = session
            .events()
            .into_iter()
            .filter(|e| e["type"] == "input")
            .collect();
        assert_eq!(inputs.len(), 1);
        assert!(inputs[0]["input"].get("take_control").is_none());
        release.send(()).unwrap();
        app.sessions.shutdown().unwrap();
    }
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "receipt recovery spans admission, delivery, unload and replay"
)]
async fn input_receipt_recovery_uses_durable_input_ids() {
    let id = "a".repeat(32);
    let (_root, app, session, model, release) = input_receipt_fixture(&id);
    let commands = format!("/v1/sessions/{id}/commands");
    let send = async |body: &str| request(app.clone(), "POST", &commands, body).await;

    let status = async |input: &str| {
        request(
            app.clone(),
            "GET",
            &format!("/v1/sessions/{id}/inputs/{input}"),
            "",
        )
        .await
    };
    let blank_id = "b".repeat(32);
    let incarnation = session.info()["incarnation"].clone();
    let blank = json!({"type":"input.submit","id":blank_id,"mode":"queue","text":" \t\n","expected_incarnation":incarnation});
    let before = session.last_seq();
    let response = send(&blank.to_string()).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(value(response).await, json!({"seq":before}));
    assert_eq!(session.last_seq(), before);
    assert_eq!(status(&blank_id).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(status("bad").await.status(), StatusCode::BAD_REQUEST);

    let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    let upload = Request::post(format!("/v1/sessions/{id}/blobs"))
        .header("X-Ev-Client", "test")
        .body(Body::from(gif.as_slice()))
        .unwrap();
    let response = crate::router(app.clone()).oneshot(upload).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let blob_ref = value(response).await["ref"].clone();
    assert!(blob_ref.is_string());
    let input_id = "c".repeat(32);
    let mut input = json!({"type":"input.submit","id":input_id,"mode":"queue","text":"inspect","attachments":[{"ref":blob_ref,"name":"pixel.gif"}]});
    input["expected_incarnation"] = incarnation.clone();
    let frozen = input.to_string();
    let first = value(send(&frozen).await).await;
    assert_eq!(first["input"], json!({"id":input_id,"seq":before+1}));
    assert!(first["lineage"].as_str().is_some_and(|v| !v.is_empty()));
    tokio::time::timeout(Duration::from_secs(5), model.0.notified())
        .await
        .unwrap();
    let meta = send(r#"{"type":"meta.change","description":"independent record"}"#).await;
    assert_eq!(meta.status(), StatusCode::OK);
    let later = value(meta).await["seq"].clone();
    let retry = send(&frozen).await;
    assert_eq!(retry.status(), StatusCode::OK);
    let retry = value(retry).await;
    assert_eq!(retry["input"], first["input"]);
    assert_eq!(retry["lineage"], first["lineage"]);
    let retry_seq = retry["seq"].as_u64().unwrap();
    assert!(retry_seq >= later.as_u64().unwrap());
    for text in ["changed", ""] {
        input["text"] = json!(text);
        input["attachments"] = json!([]);
        assert_eq!(
            send(&input.to_string()).await.status(),
            StatusCode::CONFLICT
        );
    }

    // The provider is in flight and will fail before it can read this steer.
    let turn = session.info()["turn"].clone();
    assert_ne!(turn, "");
    let steer_id = "d".repeat(32);
    let steer = json!({"type":"input.submit","id":steer_id,"mode":"steer","turn":turn,"text":"unread steer"}).to_string();
    let admission = value(send(&steer).await).await;
    assert_eq!(
        value(status(&steer_id).await).await,
        json!({
            "id":steer_id, "seq":admission["input"]["seq"], "status":"queued",
            "lineage":first["lineage"], "incarnation":incarnation
        })
    );
    let events = session.subscribe(session.last_seq()).unwrap();
    release.send(()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let event = events
            .receiver
            .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
            .unwrap();
        if event["type"] == "turn.end" {
            break;
        }
    }
    assert_eq!(value(send(&steer).await).await["input"], admission["input"]);
    drop(events);
    drop(session);
    crate::stream::tests::unload(&app);
    let delivered = value(status(&input_id).await).await;
    let discarded = value(status(&steer_id).await).await;
    app.sessions.shutdown().unwrap();
    let journal = journal_events(&app, &id);
    let inputs = |id: &str| {
        journal
            .iter()
            .filter(|event| event["type"] == "input" && event["input"]["id"] == id)
            .collect::<Vec<_>>()
    };
    assert_eq!(inputs(&blank_id), [] as [&Value; 0]);
    let original = inputs(&input_id);
    assert_eq!(original.len(), 1);
    assert!(original[0]["input"].get("expected_incarnation").is_none());
    assert_eq!(original[0]["input"]["attachments"][0]["ref"], blob_ref);
    let delivery = journal
        .iter()
        .find(|e| e["message"]["input"] == input_id)
        .unwrap();
    assert_eq!(
        delivered,
        json!({
            "id":input_id, "seq":original[0]["seq"], "status":"delivered",
            "lineage":first["lineage"], "incarnation":incarnation,
            "resolved_seq":delivery["seq"], "turn":turn
        })
    );
    assert!(retry_seq > original[0]["seq"].as_u64().unwrap());
    let admitted = inputs(&steer_id);
    assert_eq!(admitted.len(), 1);
    let discard = journal
        .iter()
        .find(|e| e["type"] == "discard" && e["discard"]["input"] == steer_id)
        .unwrap();
    let end = journal
        .iter()
        .find(|e| e["type"] == "turn.end" && e["turn_end"]["id"] == turn)
        .unwrap();
    let seq = |event: &Value| event["seq"].as_u64().unwrap();
    assert_eq!(
        discarded,
        json!({
            "id":steer_id, "seq":admitted[0]["seq"], "status":"discarded",
            "lineage":first["lineage"], "incarnation":incarnation, "resolved_seq":discard["seq"]
        })
    );
    assert!(seq(admitted[0]) < seq(discard) && seq(discard) < seq(end));
    assert_eq!(end["turn_end"]["status"], "error");
    assert!(
        !journal
            .iter()
            .any(|e| e["type"] == "message" && e["message"]["input"] == steer_id)
    );
}

#[tokio::test]
async fn fork_first_input_retry_after_a_lost_response() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::Duration;

    let (root, app) = fixture(true);
    let source = "a".repeat(32);
    let target = "b".repeat(32);
    let seq = fork_source(&app, root.path(), &source).await;
    let path = format!("/v1/sessions/{target}/commands");
    let attempts = Arc::new(AtomicUsize::new(0));
    let router = crate::router(app.clone());
    let seen = attempts.clone();
    let service = tower::service_fn(move |req: Request<Body>| {
        let commands = req.method() == "POST" && req.uri().path() == path;
        let router = router.clone();
        let seen = seen.clone();
        async move {
            let response = router.oneshot(req).await?;
            if commands
                && seen.fetch_add(1, Ordering::SeqCst) == 0
                && response.status().is_success()
            {
                // The real handler has admitted the input. Fail the write
                // before the client can read its acceptance.
                return Ok(Response::new(Body::from_stream(tokio_stream::once(Err::<
                    axum::body::Bytes,
                    _,
                >(
                    std::io::Error::other("lost first input response"),
                )))));
            }
            Ok(response)
        }
    });
    let socket = root.path().join("fork.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(crate::transport::serve(listener, service, stopped, |_| {
        None
    }));
    let client = ev_client::Client::new(ev_client::Endpoint::Socket(socket), "test");
    let input = ev_protocol::Input {
        id: "d".repeat(32),
        text: "first input after the fork".into(),
        mode: ev_protocol::QUEUE.into(),
        ..Default::default()
    };
    let send = |create| {
        let (client, source, target, input) = (
            client.clone(),
            source.clone(),
            target.clone(),
            input.clone(),
        );
        tokio::task::spawn_blocking(move || {
            if create {
                assert_eq!(client.fork(&source, &target, seq).unwrap().id, target);
            }
            client.submit_with_timeout(&target, &input, Duration::from_secs(5))
        })
    };
    let check_input = |events: &[Value]| {
        let inputs: Vec<_> = events
            .iter()
            .skip_while(|event| event["type"] != "fork.origin")
            .filter(|event| event["type"] == "input")
            .collect();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0]["input"]["id"], input.id);
        assert_eq!(inputs[0]["input"]["text"], input.text);
    };
    let lost = send(true).await.unwrap().unwrap_err();
    assert!(matches!(lost, ev_client::Error::Io(_)), "{lost}");
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    check_input(&app.sessions.get(&target).unwrap().events());
    // Creation was confirmed, so composer retry sends only the frozen input.
    send(false).await.unwrap().unwrap();
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    stop.send(true).unwrap();
    server.await.unwrap().unwrap();
    app.sessions.shutdown().unwrap();
    let source_events = journal_events(&app, &source);
    let receipts: Vec<_> = source_events
        .iter()
        .filter(|event| event["type"] == "fork.created")
        .collect();
    assert_eq!(receipts.len(), 1);
    assert_eq!(receipts[0]["fork_created"]["session"], target);
    assert_eq!(receipts[0]["fork_created"]["seq"], seq);
    let target_events = journal_events(&app, &target);
    check_input(&target_events);
    let origins: Vec<_> = target_events
        .iter()
        .filter(|event| event["type"] == "fork.origin")
        .collect();
    assert_eq!(origins.len(), 1);
    assert_eq!(origins[0]["fork_origin"]["session"], source);
    assert_eq!(origins[0]["fork_origin"]["seq"], seq);
}

#[tokio::test]
async fn guarded_fork_retry_rejects_reused_source_without_receipt() {
    let (root, app) = fixture(true);
    let source = "a".repeat(32);
    let target = "b".repeat(32);
    let seq = fork_source(&app, root.path(), &source).await;
    let session_path = format!("/v1/sessions/{source}");
    let path = format!("{session_path}/forks");
    let incarnation = app.sessions.get(&source).unwrap().info()["incarnation"].clone();
    let body = json!({"id":target,"seq":seq,"expected_incarnation":incarnation}).to_string();
    assert_eq!(
        request(app.clone(), "POST", &path, &body).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        request(app.clone(), "PUT", &format!("{session_path}/archive"), "")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        request(app.clone(), "DELETE", &session_path, "")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        request(app.clone(), "POST", &path, &body).await.status(),
        StatusCode::OK
    );

    fork_source(&app, root.path(), &source).await;
    let replacement = app.sessions.get(&source).unwrap();
    assert_ne!(replacement.info()["incarnation"], incarnation);
    let new_target =
        json!({"id":"d".repeat(32),"seq":seq,"expected_incarnation":incarnation}).to_string();
    let refused = request(app.clone(), "POST", &path, &new_target).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(
        value(refused).await["reason"],
        "session_incarnation_mismatch"
    );
    assert_eq!(
        request(app.clone(), "POST", &path, &body).await.status(),
        StatusCode::OK
    );
    let unguarded = json!({"id":target,"seq":seq}).to_string();
    assert_eq!(
        request(app.clone(), "POST", &path, &unguarded)
            .await
            .status(),
        StatusCode::OK
    );
    assert!(
        !replacement
            .events()
            .iter()
            .any(|event| event["type"] == "fork.created")
    );
    let wrong_target =
        json!({"id":target,"seq":seq,"expected_incarnation":replacement.info()["incarnation"]})
            .to_string();
    assert_eq!(
        request(app.clone(), "POST", &path, &wrong_target)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    for invalid in [
        json!({"seq":seq}),
        json!({"id":"bad","seq":seq}),
        json!({"id":target,"seq":0}),
        json!({"id":target,"seq":seq,"expected_incarnation":"  "}),
        json!({"id":target,"seq":seq,"expected_incarnation":null}),
        json!({"id":target,"seq":seq,"expected_incarnation":3}),
    ] {
        let response = request(app.clone(), "POST", &path, &invalid.to_string()).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{invalid}");
    }
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn fork_retry_after_source_deletion_still_requires_admission() {
    let (root, app) = fixture(true);
    let source = "a".repeat(32);
    let target = "b".repeat(32);
    let seq = fork_source(&app, root.path(), &source).await;
    let source_path = format!("/v1/sessions/{source}");
    let path = format!("{source_path}/forks");
    let body = json!({"id":target,"seq":seq}).to_string();
    assert_eq!(
        request(app.clone(), "POST", &path, &body).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        request(app.clone(), "PUT", &format!("{source_path}/archive"), "")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        request(app.clone(), "DELETE", &source_path, "")
            .await
            .status(),
        StatusCode::OK
    );
    assert!(app.sessions.get(&source).is_err());

    let mut network = app.clone();
    network.trusted = false;
    let retry = |token, client| {
        let mut req = Request::builder().method("POST").uri(&path);
        if token {
            req = req.header("Authorization", "Bearer secret");
        }
        if client {
            req = req.header("X-Ev-Client", "test");
        }
        crate::router(network.clone()).oneshot(req.body(Body::from(body.clone())).unwrap())
    };
    assert_eq!(
        retry(false, true).await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        retry(true, false).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    let response = retry(true, true).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(value(response).await["id"], target);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "exercise the whole preview contract at the HTTP boundary"
)]
async fn visual_preview_addresses_recorded_fences_and_repair_sequences() {
    let (root, app) = fixture(true);
    let id = "a".repeat(32);
    let markdown = include_str!("../../tests/fixtures/visual-preview.md");
    let replacement = "```mermaid\nflowchart LR\nFixed --> Now\n```";
    let seq = 3;
    let replacement_seq = 5;
    let mut repair = json!({"turn":"turn","block":3,"message_seq":seq,"language":"mermaid","attempt":1,"status":"requested","source":"pie","target":format!("{:x}", Sha256::digest(markdown))});
    let start = json!({"type":"diagram.repair","diagram_repair":repair});
    repair["status"] = json!("corrected");
    repair["replacement_seq"] = json!(replacement_seq);
    let records = [
        json!({"type":"session","session":{"id":id,"cwd":root.path(),"settings":{}}}),
        json!({"type":"turn.start","turn_start":{"id":"turn"}}),
        json!({"type":"message","message":{"role":"assistant","text":markdown}}),
        start,
        json!({"type":"message","message":{"role":"assistant","text":replacement}}),
        json!({"type":"diagram.repair","diagram_repair":repair}),
        json!({"type":"turn.end","turn_end":{"id":"turn","status":"done"}}),
    ];
    seed_preview_journal(&app, &id, records);
    drop(app.sessions.get(&id).unwrap());
    let route = format!("/v1/sessions/{id}/visual-preview");
    let svg_offset = markdown.find("~~~SVG").unwrap();
    let mermaid_offset = markdown.find("````mermaid").unwrap();
    let svg = format!("{route}?seq={seq}&block=1");
    let by_offset = format!("{route}?seq={seq}&offset={svg_offset}");
    let (first, repeat) = tokio::join!(
        request(app.clone(), "GET", &svg, ""),
        request(app.clone(), "GET", &by_offset, ""),
    );
    let first = preview_bytes(first).await;
    assert_eq!(first, preview_bytes(repeat).await);
    let (info, pixels) = preview_pixels(&first);
    assert_eq!((info.width, info.height), (512, 170));
    assert_eq!(&pixels[..4], &[255, 0, 0, 128]);
    assert_eq!(&pixels[511 * 4..512 * 4], &[0, 0, 255, 255]);

    let mermaid = format!("{route}?seq={seq}&offset={mermaid_offset}&theme=light");
    let (info, pixels) =
        preview_pixels(&preview_bytes(request(app.clone(), "GET", &mermaid, "").await).await);
    assert_eq!(info.width, 512);
    assert!(info.height < 120);
    // Both ends of the wide scene have dark label pixels, not just canvas.
    let rows = pixels.as_chunks::<{ 512 * 4 }>().0;
    let ink = |p: &[u8; 4]| p[0] < 85 && p[3] == 255;
    assert!(
        rows.iter()
            .any(|row| row[..100 * 4].as_chunks::<4>().0.iter().any(ink))
    );
    assert!(
        rows.iter()
            .any(|row| row[412 * 4..].as_chunks::<4>().0.iter().any(ink))
    );
    let detail = format!("{mermaid}&size=detail");
    let (info, pixels) =
        preview_pixels(&preview_bytes(request(app.clone(), "GET", &detail, "").await).await);
    assert_eq!(info.width, 1024);
    assert!(
        pixels
            .as_chunks::<{ 1024 * 4 }>()
            .0
            .iter()
            .any(|row| row[824 * 4..].as_chunks::<4>().0.iter().any(ink))
    );

    let repaired = format!("{route}?seq={replacement_seq}&block=1");
    let repair_offset = format!("{route}?seq={replacement_seq}&offset=0");
    assert_eq!(
        preview_bytes(request(app.clone(), "GET", &repaired, "").await).await,
        preview_bytes(request(app.clone(), "GET", &repair_offset, "").await).await,
    );
    for (query, status) in [
        (
            format!("seq={seq}&block=3"),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        (format!("seq={seq}&block=4"), StatusCode::NOT_FOUND),
        (format!("seq={seq}&offset=1"), StatusCode::NOT_FOUND),
        (
            format!(
                "seq={seq}&offset={}",
                markdown.find("\t~~~svg").unwrap() + 1
            ),
            StatusCode::NOT_FOUND,
        ),
        (
            format!("seq={seq}&block=1&size=9000"),
            StatusCode::BAD_REQUEST,
        ),
        (
            format!("seq={}&block=1", replacement_seq + 1),
            StatusCode::NOT_FOUND,
        ),
        ("seq=1&block=1".into(), StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            request(app.clone(), "GET", &format!("{route}?{query}"), "")
                .await
                .status(),
            status,
            "{query}"
        );
    }
    let mut network = app.clone();
    network.trusted = false;
    assert_eq!(
        first,
        preview_bytes(remote_request(network.clone(), "GET", &svg).await).await
    );
    assert_eq!(
        request(network, "GET", &svg, "").await.status(),
        StatusCode::UNAUTHORIZED
    );
    app.sessions.shutdown().unwrap();
}

fn seed_preview_journal(app: &App, id: &str, records: impl IntoIterator<Item = Value>) {
    use std::io::Write as _;

    let journal = app.config.state_dir.join(format!("sessions/{id}.jsonl"));
    std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
    let mut file = std::io::BufWriter::new(std::fs::File::create(journal).unwrap());
    for (index, mut event) in records.into_iter().enumerate() {
        event["seq"] = json!(index + 1);
        event["time"] = json!("2026-11-01T00:00:00Z");
        writeln!(file, "{event}").unwrap();
    }
    file.flush().unwrap();
}

#[tokio::test]
async fn visual_preview_leaves_long_parked_journal_unloaded() {
    let (root, app) = fixture(true);
    let id = "a".repeat(32);
    let message = json!({"type":"message","message":{"role":"assistant","text":"```mermaid\nflowchart LR\nA --> B\n```"}});
    seed_preview_journal(
        &app,
        &id,
        [
            json!({"type":"session","session":{"id":id,"cwd":root.path(),"settings":{}}}),
            json!({"type":"turn.start","turn_start":{"id":"turn"}}),
        ]
        .into_iter()
        .chain(std::iter::repeat_n(message, 10_000))
        .chain([json!({"type":"turn.end","turn_end":{"id":"turn","status":"done"}})]),
    );
    drop(app.sessions.get(&id).unwrap());
    // loading wakes the remote launch refill, whose pass holds every
    // loaded session for a moment; unload once it lets go.
    crate::stream::tests::unload(&app);
    let initial = app.sessions.listing_generation();
    let early = format!("/v1/sessions/{id}/visual-preview?seq=3&block=1");
    let late = format!("/v1/sessions/{id}/visual-preview?seq=10002&block=1");
    let worker = app.previews.hold_worker().await;
    let early_request = request(app.clone(), "GET", &early, "");
    let late_request = request(app.clone(), "GET", &late, "");
    tokio::pin!(early_request, late_request);
    assert!(futures_util::poll!(&mut early_request).is_pending());
    assert!(futures_util::poll!(&mut late_request).is_pending());
    assert_eq!(app.sessions.listing_generation(), initial);

    let other = "b".repeat(32);
    tokio::time::timeout(Duration::from_secs(5), async {
        // fork_source uses the live submit route with an unconfigured provider.
        let seq = fork_source(&app, root.path(), &other).await;
        assert!(seq > 1);
        let response = request(
            app.clone(),
            "GET",
            &format!("/v1/sessions/{other}/events"),
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
    })
    .await
    .expect("submit and events do not wait for the preview worker");

    drop(worker);
    for response in [early_request.await, late_request.await] {
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(value(response).await["code"], "visual_preview_dormant");
    }
    assert!(
        app.sessions
            .loaded_infos()
            .iter()
            .all(|info| info["id"] != id)
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn visual_preview_retries_after_queue_saturation() {
    let (root, app) = fixture(true);
    let id = "a".repeat(32);
    seed_preview_journal(
        &app,
        &id,
        [
            json!({"type":"session","session":{"id":id,"cwd":root.path(),"settings":{}}}),
            json!({"type":"turn.start","turn_start":{"id":"turn"}}),
            json!({"type":"message","message":{"role":"assistant","text":"```mermaid\nflowchart LR\nA --> B\n```"}}),
            json!({"type":"turn.end","turn_end":{"id":"turn","status":"done"}}),
        ],
    );
    drop(app.sessions.get(&id).unwrap());
    let route = format!("/v1/sessions/{id}/visual-preview?seq=3&block=1");
    let worker = app.previews.hold_worker().await;
    let mut waiting = Vec::new();
    for _ in 0..8 {
        let mut pending = Box::pin(request(app.clone(), "GET", &route, ""));
        assert!(futures_util::poll!(&mut pending).is_pending());
        waiting.push(pending);
    }
    let ninth = request(app.clone(), "GET", &route, "").await;
    assert_eq!(ninth.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(value(ninth).await["code"], "visual_preview_busy");

    drop(waiting.pop());
    let mut retry = Box::pin(request(app.clone(), "GET", &route, ""));
    assert!(futures_util::poll!(&mut retry).is_pending());
    drop(worker);
    let (_, response) = tokio::join!(futures_util::future::join_all(waiting), retry);
    assert!(!preview_bytes(response).await.is_empty());
    app.sessions.shutdown().unwrap();
}

const MERMAID_PREVIEW: &str = "/v1/mermaid-preview";
const MERMAID_SOURCE: &str = "flowchart LR\nA --> B";

#[tokio::test]
async fn mermaid_preview_auth_and_capability() {
    let (_root, app) = fixture(false);
    for (token, client, status, code) in [
        (None, true, 401, "unauthorized"),
        (Some("Bearer wrong"), true, 401, "unauthorized"),
        (Some("Bearer secret"), false, 400, "invalid"),
    ] {
        let mut req = Request::builder().method("POST").uri(MERMAID_PREVIEW);
        if let Some(token) = token {
            req = req.header("Authorization", token);
        }
        if client {
            req = req.header("X-Ev-Client", "test");
        }
        let response = crate::router(app.clone())
            .oneshot(req.body(Body::from(vec![b'x'; 16385])).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), status);
        assert_eq!(value(response).await["code"], code);
    }
    let response = crate::router(app.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(MERMAID_PREVIEW)
                .header("Authorization", "Bearer secret")
                .header("X-Ev-Client", "test")
                .body(Body::from(MERMAID_SOURCE))
                .unwrap(),
        )
        .await
        .unwrap();
    preview_bytes(response).await;
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn mermaid_preview_body_and_option_limits() {
    let (_root, app) = fixture(true);
    let prefix = format!("{MERMAID_SOURCE}\n%% é");
    let boundary = prefix.clone() + &"x".repeat(16384 - prefix.len());
    preview_bytes(request(app.clone(), "POST", MERMAID_PREVIEW, &boundary).await).await;
    let chunks = [Bytes::from(boundary), Bytes::from_static(b"x")];
    let body = Body::from_stream(futures_util::stream::iter(
        chunks.map(Ok::<_, std::io::Error>),
    ));
    let response = crate::router(app.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(MERMAID_PREVIEW)
                .header("X-Ev-Client", "test")
                .body(body)
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(value(response).await["code"], "invalid");
    let response = crate::router(app.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(MERMAID_PREVIEW)
                .header("X-Ev-Client", "test")
                .body(Body::from(vec![0xff]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(value(response).await["code"], "invalid");
    for query in ["size=big", "theme=auto"] {
        let path = format!("{MERMAID_PREVIEW}?{query}");
        let response = request(app.clone(), "POST", &path, MERMAID_SOURCE).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(value(response).await["code"], "invalid");
    }
    for body in ["", "flowchart LR\nA[", "pie\n\"A\": 1"] {
        let response = request(app.clone(), "POST", MERMAID_PREVIEW, body).await;
        assert_eq!(
            response.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{body:?}"
        );
        assert_eq!(value(response).await["code"], "invalid_visual");
    }
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn mermaid_preview_shares_journal_queue_and_cache() {
    let (root, app) = fixture(true);
    let id = "a".repeat(32);
    seed_preview_journal(
        &app,
        &id,
        [
            json!({"type":"session","session":{"id":id,"cwd":root.path(),"settings":{}}}),
            json!({"type":"turn.start","turn_start":{"id":"turn"}}),
            json!({"type":"message","message":{"role":"assistant","text":format!("```mermaid\n{MERMAID_SOURCE}\n```")}}),
            json!({"type":"turn.end","turn_end":{"id":"turn","status":"done"}}),
        ],
    );
    drop(app.sessions.get(&id).unwrap());
    let route = format!("/v1/sessions/{id}/visual-preview?seq=3&block=1");
    let post = |path| request(app.clone(), "POST", path, MERMAID_SOURCE);
    let png = preview_bytes(post(MERMAID_PREVIEW).await).await;
    let (feed, dark) = preview_pixels(&png);
    assert_eq!(feed.width.max(feed.height), 512);
    assert_eq!(app.previews.render_count(), 1);
    assert_eq!(
        preview_bytes(request(app.clone(), "GET", &route, "").await).await,
        png
    );
    assert_eq!(app.previews.render_count(), 1);
    let light = preview_bytes(post("/v1/mermaid-preview?size=feed&theme=light").await).await;
    let (light_feed, light) = preview_pixels(&light);
    assert_eq!(
        (light_feed.width, light_feed.height),
        (feed.width, feed.height)
    );
    assert_ne!(light, dark);
    assert_eq!(app.previews.render_count(), 2);
    let detail = preview_bytes(post("/v1/mermaid-preview?size=detail&theme=").await).await;
    let (detail, _) = preview_pixels(&detail);
    assert_eq!(detail.width.max(detail.height), 1024);
    assert_eq!(app.previews.render_count(), 3);

    let worker = app.previews.hold_worker().await;
    let mut waiting = Vec::new();
    for index in 0..8 {
        let mut pending = Box::pin(if index % 2 == 0 {
            request(app.clone(), "GET", &route, "")
        } else {
            post(MERMAID_PREVIEW)
        });
        assert!(futures_util::poll!(&mut pending).is_pending());
        waiting.push(pending);
    }
    for response in [
        post(MERMAID_PREVIEW).await,
        request(app.clone(), "GET", &route, "").await,
    ] {
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(value(response).await["code"], "visual_preview_busy");
    }
    drop(worker);
    for response in futures_util::future::join_all(waiting).await {
        assert_eq!(preview_bytes(response).await, png);
    }
    assert_eq!(preview_bytes(post(MERMAID_PREVIEW).await).await, png);
    assert_eq!(app.previews.render_count(), 3);

    crate::stream::tests::unload(&app);
    let response = request(app.clone(), "GET", &route, "").await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(value(response).await["code"], "visual_preview_dormant");
    app.sessions.shutdown().unwrap();
}

async fn preview_bytes(response: Response) -> axum::body::Bytes {
    assert!(
        response.status() == StatusCode::OK,
        "preview returned {}: {}",
        response.status(),
        value(response).await
    );
    assert_eq!(response.headers()["content-type"], "image/png");
    assert_eq!(response.headers()["cache-control"], "no-store");
    to_bytes(response.into_body(), 5 << 20).await.unwrap()
}

fn preview_pixels(bytes: &[u8]) -> (png::OutputInfo, Vec<u8>) {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgba);
    (info, pixels)
}

#[tokio::test]
async fn workspace_images_verify_the_expected_root_without_changing_legacy_reads() {
    let (root, app) = fixture(true);
    let bytes = b"\x89PNG\r\n\x1a\nfixture";
    let workspace = root.path().join("workspace");
    let alias = root.path().join("workspace-alias");
    let outside = root.path().join("outside");
    std::fs::create_dir_all(workspace.join("docs")).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(workspace.join("image.png"), bytes).unwrap();
    std::fs::write(outside.join("image.png"), bytes).unwrap();
    std::os::unix::fs::symlink(&workspace, &alias).unwrap();
    std::os::unix::fs::symlink(&outside, workspace.join("docs/linked")).unwrap();
    let id = "a".repeat(32);
    let created = request(
        app.clone(),
        "POST",
        "/v1/sessions",
        &json!({"id":id,"cwd":alias}).to_string(),
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let legacy_route = format!("/v1/sessions/{id}/image?path=image.png");
    let legacy = request(app.clone(), "GET", &legacy_route, "").await;
    assert_eq!(legacy.status(), StatusCode::OK);
    assert_eq!(legacy.headers()["content-type"], "image/png");
    assert_eq!(legacy.headers()["cache-control"], "no-store");
    assert_eq!(legacy.headers()["x-content-type-options"], "nosniff");
    assert_eq!(
        to_bytes(legacy.into_body(), 1024).await.unwrap().as_ref(),
        bytes
    );

    let cwd = app.sessions.get(&id).unwrap().cwd();
    assert_eq!(std::path::Path::new(&cwd), alias.as_path());
    let route = format!("/v1/sessions/{id}/document/image?path=image.png");
    let unscoped = request(app.clone(), "GET", &route, "").await;
    assert_eq!(unscoped.status(), StatusCode::CONFLICT);
    let checked = request(
        app.clone(),
        "GET",
        &format!("{route}&expected_root={cwd}"),
        "",
    )
    .await;
    assert_eq!(checked.status(), StatusCode::OK);
    assert_eq!(checked.headers()["content-type"], "image/png");
    assert_eq!(checked.headers()["cache-control"], "no-store");
    assert_eq!(checked.headers()["x-content-type-options"], "nosniff");
    assert_eq!(
        to_bytes(checked.into_body(), 1024).await.unwrap().as_ref(),
        bytes
    );

    let changed = request(
        app.clone(),
        "GET",
        &format!("{route}&expected_root=/wrong-workspace"),
        "",
    )
    .await;
    assert_eq!(changed.status(), StatusCode::CONFLICT);
    assert_eq!(value(changed).await["error"], "The image workspace changed");

    let linked = request(
        app.clone(),
        "GET",
        &format!("/v1/sessions/{id}/document/image?expected_root={cwd}&path=docs/linked/image.png"),
        "",
    )
    .await;
    assert!(!linked.status().is_success());
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn info_resolves_journal_for_regular_file_access() {
    let (_root, app) = fixture(true);
    let id = "a".repeat(32);
    let created = request(
        app.clone(),
        "POST",
        "/v1/sessions",
        &json!({"id":id,"general":true}).to_string(),
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let info = value(request(app.clone(), "GET", "/v1/info", "").await).await;
    let directory = info["sessions_directory"].as_str().unwrap();
    assert_eq!(
        std::path::Path::new(directory),
        app.config.state_dir.join("sessions")
    );
    let path = format!("{directory}/{id}.jsonl");
    let route = format!("/v1/sessions/{id}/file?path={path}");
    let response = request(app.clone(), "GET", &route, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let file = value(response).await;
    assert_eq!(file["path"], path);
    assert_eq!(file["content"], std::fs::read_to_string(&path).unwrap());
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn journal_editor_save_preserves_later_durable_events() {
    let (root, app) = fixture(true);
    let id = "a".repeat(32);
    let other = "b".repeat(32);
    for id in [&id, &other] {
        let created = request(
            app.clone(),
            "POST",
            "/v1/sessions",
            &json!({"id":id,"general":true}).to_string(),
        )
        .await;
        assert_eq!(created.status(), StatusCode::OK);
    }
    let claimed = claim(&app, &id).await;
    assert_eq!(claimed.status(), StatusCode::OK);
    let journals = app.config.state_dir.join("sessions");
    let path = journals.join(format!("{id}.jsonl"));
    let alias = root.path().join("journal-alias");
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    let directory_alias = root.path().join("directory-alias");
    std::os::unix::fs::symlink(&journals, &directory_alias).unwrap();
    for target in [
        path.clone(),
        alias,
        directory_alias.join(format!("{id}.jsonl")),
        journals.join(format!("{other}.jsonl")),
    ] {
        let route = format!("/v1/sessions/{id}/file?path={}", target.display());
        let read = request(app.clone(), "GET", &route, "").await;
        assert_eq!(read.status(), StatusCode::OK);
        let mut file = value(read).await;
        let before = std::fs::read_to_string(&target).unwrap();
        file["content"] = json!(format!("{before}\n"));
        let saved = request(
            app.clone(),
            "PUT",
            &format!("/v1/sessions/{id}/file"),
            &file.to_string(),
        )
        .await;
        assert_eq!(saved.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            value(saved).await["error"],
            "session journals are read-only in the file editor"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), before);
    }
    let session = app.sessions.get(&id).unwrap();
    session
        .set_meta(
            "test",
            ev_protocol::MetaChange {
                title: Some("after-save-title".into()),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(
        session
            .events()
            .iter()
            .any(|event| event.to_string().contains("after-save-title"))
    );
    app.sessions.shutdown().unwrap();
    let durable = std::fs::read_to_string(&path).unwrap();
    assert!(
        durable.contains("after-save-title"),
        "later acknowledged event missing from journal path: {durable}"
    );
}

// clients branch on these codes, so the mapping is part of the wire.
#[tokio::test]
async fn session_errors_preserve_http_status_and_wire_body() {
    use ev_session::{ErrorCode, SessionError};
    for (code, wire, status) in [
        (
            ErrorCode::ArchiveIncarnationMismatch,
            "archive_incarnation_mismatch",
            409,
        ),
        (ErrorCode::ArchiveTurnMismatch, "archive_turn_mismatch", 409),
        (ErrorCode::Cancelled, "cancelled", 400),
        (ErrorCode::Closed, "closed", 410),
        (ErrorCode::Conflict, "conflict", 409),
        (ErrorCode::Cursor, "cursor", 409),
        (ErrorCode::Forbidden, "forbidden", 403),
        (ErrorCode::Invalid, "invalid", 400),
        (ErrorCode::NotController, "not_controller", 409),
        (ErrorCode::NotFound, "not_found", 404),
        (ErrorCode::SavedUncertain, "saved_uncertain", 500),
        (ErrorCode::SourceUnavailable, "source_unavailable", 503),
        (ErrorCode::Unavailable, "unavailable", 503),
    ] {
        let response =
            ServerError::from(SessionError::new(code, "original diagnostic")).into_response();
        assert_eq!(response.status().as_u16(), status, "{code:?}");
        assert_eq!(
            value(response).await,
            json!({"code":wire,"error":"original diagnostic"}),
            "{code:?}"
        );
    }
}

#[tokio::test]
async fn turn_bound_input_reports_why_it_missed_the_turn() {
    let (root, app) = fixture(true);
    let id = "a".repeat(32);
    let create = json!({"id":id,"cwd":root.path()}).to_string();
    let made = request(app.clone(), "POST", "/v1/sessions", &create).await;
    assert_eq!(made.status(), StatusCode::OK);
    let input = json!({
        "type":"input.submit","mode":"steer","text":"hello",
        "id":"b".repeat(32),"turn":"c".repeat(32)
    });
    let response = request(
        app,
        "POST",
        &format!("/v1/sessions/{id}/commands"),
        &input.to_string(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = value(response).await;
    assert_eq!(body["code"], "conflict");
    assert_eq!(body["reason"], "steer_turn_mismatch");
}

#[tokio::test]
async fn child_conflicts_include_ids_and_verification_in_the_wire_body() {
    let id = "a".repeat(32);
    let mut error = ev_session::SessionError::new(ev_session::ErrorCode::ChildBlockers, "blocked");
    error.children = Some(vec![ev_protocol::ChildBlocker {
        id: id.clone(),
        machine: "far".into(),
        status: "unreachable".into(),
        unverified: true,
    }]);
    let response = ServerError::from(error).into_response();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        value(response).await,
        json!({
            "error": "blocked", "code": "child_blockers",
            "children": [{"id": id, "machine": "far", "status": "unreachable", "unverified": true}],
        })
    );
}

#[tokio::test]
async fn queued_activity_does_not_hold_a_shared_worker() {
    let (_root, mut app) = fixture(true);
    app.shared_mut().handlers = Arc::new(tokio::sync::Semaphore::new(1));
    let turn = app.activity_turn.clone().lock_owned().await;

    let mut waiting = Box::pin(request(app.clone(), "GET", "/v1/activity", ""));
    let polled = std::future::poll_fn(|cx| {
        std::task::Poll::Ready(std::future::Future::poll(waiting.as_mut(), cx))
    })
    .await;
    assert!(polled.is_pending());
    assert_eq!(app.handlers.available_permits(), 1);
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        request(app.clone(), "GET", "/v1/info", ""),
    )
    .await
    .expect("an unrelated route can take the shared worker");
    assert_eq!(response.status(), StatusCode::OK);

    // the queued request owns the next turn, even before another poll.
    drop(turn);
    assert!(app.activity_turn.try_lock().is_err());
    drop(waiting);
    assert!(app.activity_turn.try_lock().is_ok());
    assert_eq!(app.handlers.available_permits(), 1);
    assert_eq!(
        request(app.clone(), "GET", "/v1/activity", "")
            .await
            .status(),
        StatusCode::OK
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn blocking_handlers_wait_for_a_free_worker_and_shutdown_does_not() {
    let (_root, app) = fixture(true);
    let all = u32::try_from(BLOCKING_HANDLERS).unwrap();
    let busy = app.handlers.clone().acquire_many_owned(all).await.unwrap();
    let waiting = tokio::spawn(request(app.clone(), "GET", "/v1/sessions", ""));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!waiting.is_finished());
    // a server whose workers are all busy can still be stopped.
    let stopped = request(app.clone(), "POST", "/v1/shutdown", "").await;
    assert_eq!(stopped.status(), StatusCode::OK);
    drop(busy);
    assert_eq!(waiting.await.unwrap().status(), StatusCode::OK);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn every_local_route_refuses_a_network_caller() {
    // the table's access column is the whole defence: hold each row to it.
    let (_root, app) = fixture(false);
    let mut local = 0;
    for route in routes::all().filter(|route| route.access.local) {
        local += 1;
        let request = Request::builder()
            .method(route.method.clone())
            .uri(route.path.replace("{}", "p"))
            .header("X-Ev-Client", "test")
            .header("Authorization", "Bearer secret")
            .body(Body::empty())
            .unwrap();
        let response = crate::router(app.clone()).oneshot(request).await.unwrap();
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "{} {}",
            route.method,
            route.path
        );
    }
    assert!(local > 0);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn pairing_prefers_the_active_tailnet_and_keeps_the_tcp_token_local() {
    let (_root, mut app) = fixture(true);
    let no_listener = request(app.clone(), "GET", "/v1/pairing", "").await;
    assert_eq!(value(no_listener).await, Value::Null);

    for bind in [
        "127.0.0.1:7449",
        "0.0.0.0:7449",
        "[::1]:7449",
        "[::ffff:127.0.0.1]:7449",
        "[::ffff:0.0.0.0]:7449",
    ] {
        std::sync::Arc::make_mut(&mut app.shared_mut().config).listen = Some(bind.parse().unwrap());
        let answer = request(app.clone(), "GET", "/v1/pairing", "").await;
        assert_eq!(value(answer).await["token"], "", "{bind}");
    }
    std::sync::Arc::make_mut(&mut app.shared_mut().config).listen =
        Some("192.0.2.1:7449".parse().unwrap());
    let tcp = request(app.clone(), "GET", "/v1/pairing", "").await;
    assert_eq!(tcp.status(), StatusCode::OK);
    assert_eq!(tcp.headers()["cache-control"], "no-store");
    assert_eq!(
        value(tcp).await,
        json!({"address":"http://192.0.2.1:7449", "token":"secret"})
    );

    let mut network = app.clone();
    network.trusted = false;
    let denied = remote_request(network, "GET", "/v1/pairing").await;
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    app.tailnet_address
        .set("100.64.0.1:7448".parse().unwrap())
        .unwrap();
    let tailnet = request(app.clone(), "GET", "/v1/pairing", "").await;
    assert_eq!(
        value(tailnet).await,
        json!({"address":"http://100.64.0.1:7448"})
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn archive_checks_the_turn_the_client_observed() {
    let (root, app) = fixture(true);
    for (digit, final_body) in [("a", "matched"), ("b", "legacy"), ("c", "idle")] {
        let id = digit.repeat(32);
        let path = format!("/v1/sessions/{id}");
        let archive = format!("{path}/archive");
        let session = app
            .sessions
            .create(
                &id,
                root.path().to_str().unwrap(),
                vec!["PATH=/usr/bin:/bin".into()],
                Settings {
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap();
        let before = value(request(app.clone(), "GET", &path, "").await).await;
        assert_eq!(before["status"], "idle");
        assert_eq!(before["turn"], "");
        let body = if final_body == "idle" {
            // A nonempty turn id cannot match an idle session.
            let refused =
                request(app.clone(), "PUT", &archive, r#"{"expected_turn":"stale"}"#).await;
            assert_eq!(refused.status(), StatusCode::CONFLICT);
            assert_eq!(value(refused).await["code"], "archive_turn_mismatch");
            json!({"expected_turn": before["turn"]}).to_string()
        } else {
            // A second request starts work after the client's idle read.
            // The shell stays active until archive cancels it.
            let started = request(
                app.clone(),
                "POST",
                &format!("{path}/commands"),
                &json!({"type":"shell.run", "id":"d".repeat(32), "command":"exec sleep 60"})
                    .to_string(),
            )
            .await;
            assert_eq!(started.status(), StatusCode::OK);
            let running = value(request(app.clone(), "GET", &path, "").await).await;
            assert_eq!(running["status"], "running");
            let null = request(app.clone(), "PUT", &archive, r#"{"expected_turn":null}"#).await;
            assert_eq!(null.status(), StatusCode::BAD_REQUEST);
            for expected in [&before["turn"], &json!("stale")] {
                let refused = request(
                    app.clone(), "PUT", &archive,
                    &json!({"expected_turn": expected, "force": true, "review": {"summary":"not approved"}}).to_string(),
                ).await;
                assert_eq!(refused.status(), StatusCode::CONFLICT);
                assert_eq!(value(refused).await["code"], "archive_turn_mismatch");
                let still_running = value(request(app.clone(), "GET", &path, "").await).await;
                assert_eq!(still_running["status"], "running");
                assert_eq!(still_running["turn"], running["turn"]);
                assert!(!session.events().iter().any(|event| matches!(
                    event["type"].as_str(),
                    Some("archive.review" | "archive" | "close")
                )));
            }
            if final_body == "matched" {
                json!({"expected_turn": running["turn"], "review":{"summary":"confirmed"}})
                    .to_string()
            } else {
                String::new()
            }
        };
        let archived = request(app.clone(), "PUT", &archive, &body).await;
        assert_eq!(archived.status(), StatusCode::OK);
        let after = value(request(app.clone(), "GET", &path, "").await).await;
        assert_eq!(after["status"], "closed");
        assert_eq!(after["archive"]["complete"], true);
    }
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn archive_repairs_prior_metadata_failure_on_the_same_loaded_session() {
    let (_root, app) = fixture(true);
    let id = "a".repeat(32);
    let (_, intent) = seed_archive_workspace(&app, &id);
    let session = app.sessions.get(&id).unwrap();
    session.claim("test").unwrap();
    let seq = session.last_seq();
    session.fail_next_journal_sync();
    session
        .set_meta(
            "test",
            serde_json::from_value(json!({"title":"prior activity"})).unwrap(),
        )
        .unwrap_err();
    assert_eq!(session.last_seq(), seq);
    assert!(!session.is_closed());

    let archive = format!("/v1/sessions/{id}/archive");
    let body = r#"{"expected_incarnation":"workspace-test","expected_turn":"","force":true}"#;
    let retry = request(app.clone(), "PUT", &archive, body).await;
    assert_eq!(retry.status(), StatusCode::OK, "{}", value(retry).await);
    assert!(Arc::ptr_eq(&session, &app.sessions.get(&id).unwrap()));
    assert!(!std::path::Path::new(&intent.path).exists());
    let events = journal_events(&app, &id);
    let suffix = &events[usize::try_from(seq).unwrap()..];
    assert_eq!(suffix[0]["meta"]["title"], "prior activity");
    assert_eq!(suffix[1]["type"], "close");
    assert_eq!(suffix[2]["archive"]["complete"], false);
    assert_eq!(suffix[3]["archive"]["complete"], true);
    assert_eq!(suffix.len(), 4);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn archive_retries_a_failed_close_on_the_same_loaded_session() {
    let (_root, app) = fixture(true);
    let id = "a".repeat(32);
    let (_, intent) = seed_archive_workspace(&app, &id);
    let workspace = std::path::Path::new(&intent.path);
    let session = app.sessions.get(&id).unwrap();
    session.claim("test").unwrap();
    let path = format!("/v1/sessions/{id}");
    let archive = format!("{path}/archive");
    let before = value(request(app.clone(), "GET", &path, "").await).await;
    let body =
        json!({"expected_incarnation":before["incarnation"],"expected_turn":"","force":true})
            .to_string();
    let seq = session.last_seq();
    session.fail_next_journal_sync();
    let failed = request(app.clone(), "PUT", &archive, &body).await;
    assert_eq!(
        failed.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        value(failed).await
    );
    let after = value(request(app.clone(), "GET", &path, "").await).await;
    assert_eq!(after["status"], "idle");
    assert!(!session.is_closed());
    assert_eq!(session.last_seq(), seq);
    assert!(workspace.exists());

    let other = Request::builder()
        .method("PUT")
        .uri(&archive)
        .header("X-Ev-Client", "other")
        .body(Body::from(body.clone()))
        .unwrap();
    let refused = crate::router(app.clone()).oneshot(other).await.unwrap();
    assert_eq!(value(refused).await["code"], "not_controller");
    for (field, wrong, code) in [
        (
            "expected_incarnation",
            "wrong",
            "archive_incarnation_mismatch",
        ),
        ("expected_turn", "wrong", "archive_turn_mismatch"),
    ] {
        let mut stale: Value = serde_json::from_str(&body).unwrap();
        stale[field] = json!(wrong);
        let refused = request(app.clone(), "PUT", &archive, &stale.to_string()).await;
        assert_eq!(value(refused).await["code"], code);
    }
    let mut cascade: Value = serde_json::from_str(&body).unwrap();
    cascade["stop_children"] = json!({"incarnation":"wrong","children":[]});
    let refused = request(app.clone(), "PUT", &archive, &cascade.to_string()).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(session.last_seq(), seq);

    cascade["stop_children"]["incarnation"] = before["incarnation"].clone();
    let body = cascade.to_string();
    session.fail_next_journal_sync();
    let still_failed = request(app.clone(), "PUT", &archive, &body).await;
    assert_eq!(still_failed.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(session.last_seq(), seq);
    assert!(workspace.exists());
    for _ in 0..2 {
        let retry = request(app.clone(), "PUT", &archive, &body).await;
        assert_eq!(retry.status(), StatusCode::OK, "{}", value(retry).await);
    }
    assert!(Arc::ptr_eq(&session, &app.sessions.get(&id).unwrap()));
    assert!(!workspace.exists());
    let events = journal_events(&app, &id);
    let finalization: Vec<_> = events
        .iter()
        .filter(|event| matches!(event["type"].as_str(), Some("close" | "archive")))
        .collect();
    assert_eq!(finalization.len(), 3);
    assert_eq!(finalization[0]["type"], "close");
    assert_eq!(finalization[1]["archive"]["complete"], false);
    assert_eq!(finalization[2]["archive"]["complete"], true);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn delayed_archive_and_input_leave_a_replacement_session_untouched() {
    let (root, app) = fixture(true);
    let id = "a".repeat(32);
    let create = json!({"id":id,"cwd":root.path()}).to_string();
    let path = format!("/v1/sessions/{id}");
    let archive = format!("{path}/archive");

    let created = request(app.clone(), "POST", "/v1/sessions", &create).await;
    assert_eq!(created.status(), StatusCode::OK);
    let a = value(request(app.clone(), "GET", &path, "").await).await;
    assert_eq!(a["status"], "idle");
    assert_eq!(a["turn"], "");
    assert_ne!(a["incarnation"].as_str().unwrap(), "");
    let held = json!({"expected_turn":a["turn"], "expected_incarnation":a["incarnation"]});

    for malformed in [json!(null), json!(7), json!("")] {
        let body = json!({"expected_incarnation": malformed}).to_string();
        let refused = request(app.clone(), "PUT", &archive, &body).await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST, "{body}");
    }

    assert_eq!(
        request(app.clone(), "PUT", &archive, "").await.status(),
        StatusCode::OK
    );
    assert_eq!(
        request(app.clone(), "DELETE", &path, "").await.status(),
        StatusCode::OK
    );
    let created = request(app.clone(), "POST", "/v1/sessions", &create).await;
    assert_eq!(created.status(), StatusCode::OK);
    let b = value(request(app.clone(), "GET", &path, "").await).await;
    assert_eq!(b["status"], "idle");
    assert_eq!(b["turn"], a["turn"]);
    assert_ne!(b["incarnation"], a["incarnation"]);

    let mut input =
        json!({"type":"input.submit","id":"b".repeat(32),"mode":"queue","text":"old owner"});
    let commands = format!("{path}/commands");
    for invalid in [json!(null), json!("")] {
        input["expected_incarnation"] = invalid;
        assert_eq!(
            request(app.clone(), "POST", &commands, &input.to_string())
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    input["expected_incarnation"] = a["incarnation"].clone();
    let refused = request(app.clone(), "POST", &commands, &input.to_string()).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(value(refused).await["reason"], "input_incarnation_mismatch");
    assert_eq!(app.sessions.get(&id).unwrap().last_seq(), b["last_seq"]);
    let delayed = request(app.clone(), "PUT", &archive, &held.to_string()).await;
    let after = value(request(app.clone(), "GET", &path, "").await).await;
    assert_eq!(
        (delayed.status(), after["status"].as_str()),
        (StatusCode::CONFLICT, Some("idle"))
    );
    assert_eq!(value(delayed).await["code"], "archive_incarnation_mismatch");
    assert_eq!(after["incarnation"], b["incarnation"]);

    let current = json!({"expected_turn":b["turn"], "expected_incarnation":b["incarnation"]});
    let archived = request(app.clone(), "PUT", &archive, &current.to_string()).await;
    assert_eq!(archived.status(), StatusCode::OK);
    let after = value(request(app.clone(), "GET", &path, "").await).await;
    assert_eq!(after["status"], "closed");
    app.sessions.shutdown().unwrap();
}

async fn check_archive_fences(
    app: &App,
    archive: &str,
    refreshed: &Value,
    session: &ev_session::Session,
    workspace: &std::path::Path,
    digit: &str,
) {
    let seq = session.last_seq();
    let closed = session.is_closed();
    for (field, wrong, code) in [
        (
            "expected_turn",
            json!("other-turn"),
            "archive_turn_mismatch",
        ),
        (
            "expected_incarnation",
            json!("other-incarnation"),
            "archive_incarnation_mismatch",
        ),
        (
            "keep_workspace",
            json!(!refreshed["keep_workspace"].as_bool().unwrap_or(false)),
            "invalid",
        ),
    ] {
        let mut stale = refreshed.clone();
        stale[field] = wrong;
        let refused = request(app.clone(), "PUT", archive, &stale.to_string()).await;
        assert_eq!(value(refused).await["code"], code, "case {digit}: {field}");
        assert_eq!(session.last_seq(), seq);
        assert_eq!(session.is_closed(), closed);
        assert!(workspace.exists());
    }
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "archive retry cases share one durable lifecycle"
)]
async fn archive_retries_close_after_refresh_observes_durable_turn_end() {
    let (_root, app) = fixture(true);
    for (digit, refresh, cascade, fail_completion) in [
        ("a", false, false, false),
        ("b", true, false, false),
        ("c", true, true, false),
        ("d", true, false, true),
        ("e", true, true, true),
    ] {
        let id = digit.repeat(32);
        let (_, intent) = seed_archive_workspace(&app, &id);
        let workspace = std::path::Path::new(&intent.path);
        let session = app.sessions.get(&id).unwrap();
        session.claim("test").unwrap();
        let path = format!("/v1/sessions/{id}");
        let archive = format!("{path}/archive");
        let started = request(
            app.clone(),
            "POST",
            &format!("{path}/commands"),
            &json!({"type":"shell.run", "id":"d".repeat(32), "command":"exec /bin/sleep 60"})
                .to_string(),
        )
        .await;
        assert_eq!(started.status(), StatusCode::OK, "{}", value(started).await);
        let running = value(request(app.clone(), "GET", &path, "").await).await;
        assert_eq!(running["status"], "running");
        assert_ne!(running["turn"].as_str().unwrap(), "");
        let mut body = json!({"expected_incarnation":running["incarnation"],
            "expected_turn":running["turn"], "force":true});
        if fail_completion {
            // Keeping the workspace makes the first archive record the completion.
            body["keep_workspace"] = json!(true);
        }
        if cascade {
            body["stop_children"] = json!({"incarnation":running["incarnation"],"children":[]});
        }
        session.fail_journal_sync_for("close");
        let failed = request(app.clone(), "PUT", &archive, &body.to_string()).await;
        assert_eq!(failed.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            value(failed).await["error"]
                .as_str()
                .unwrap()
                .contains("injected sync failure")
        );
        let after = value(request(app.clone(), "GET", &path, "").await).await;
        assert_eq!(after["status"], "idle");
        assert_eq!(after["incarnation"], running["incarnation"]);
        assert_eq!(after["turn"], "");
        let seq = session.last_seq();
        assert!(
            session
                .events()
                .iter()
                .any(|event| event["type"] == "turn.end")
        );
        assert!(workspace.exists());

        assert!(!session.is_closed());
        let mut refreshed = body.clone();
        refreshed["expected_turn"] = after["turn"].clone();
        refreshed["expected_incarnation"] = after["incarnation"].clone();
        check_archive_fences(&app, &archive, &refreshed, &session, workspace, digit).await;
        let mut unfenced = refreshed.clone();
        unfenced
            .as_object_mut()
            .unwrap()
            .remove("expected_incarnation");
        let refused = request(app.clone(), "PUT", &archive, &unfenced.to_string()).await;
        assert_eq!(value(refused).await["code"], "archive_turn_mismatch");
        if cascade {
            let mut stale = refreshed.clone();
            stale["stop_children"]["incarnation"] = json!("other-incarnation");
            let refused = request(app.clone(), "PUT", &archive, &stale.to_string()).await;
            assert_eq!(refused.status(), StatusCode::CONFLICT);
        }
        assert_eq!(session.last_seq(), seq);
        assert!(!session.is_closed());
        assert!(workspace.exists());
        let retry = if refresh { &refreshed } else { &body };
        if fail_completion {
            session.fail_journal_sync_for("archive");
            let failed = request(app.clone(), "PUT", &archive, &retry.to_string()).await;
            assert_eq!(failed.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert!(
                value(failed).await["error"]
                    .as_str()
                    .unwrap()
                    .contains("injected sync failure")
            );
            assert!(session.is_closed());
            assert_eq!(session.last_seq(), seq + 1);
            assert_ne!(session.info()["archive"]["complete"], true);
            assert!(workspace.exists());
            let other = Request::builder()
                .method("PUT")
                .uri(&archive)
                .header("X-Ev-Client", "other")
                .body(Body::from(refreshed.to_string()))
                .unwrap();
            let refused = crate::router(app.clone()).oneshot(other).await.unwrap();
            assert_eq!(value(refused).await["code"], "not_controller");
            assert_eq!(session.last_seq(), seq + 1);
            check_archive_fences(&app, &archive, &refreshed, &session, workspace, digit).await;
            let refused = request(app.clone(), "PUT", &archive, &unfenced.to_string()).await;
            assert_eq!(value(refused).await["code"], "archive_turn_mismatch");
            assert_eq!(session.last_seq(), seq + 1);
        }
        let archived = request(app.clone(), "PUT", &archive, &retry.to_string()).await;
        assert_eq!(
            archived.status(),
            StatusCode::OK,
            "case {digit}: {}",
            value(archived).await
        );
        assert_eq!(workspace.exists(), fail_completion);
        let events = journal_events(&app, &id);
        let closes: Vec<_> = events
            .iter()
            .filter(|event| event["type"] == "close")
            .collect();
        assert_eq!(closes.len(), 1);
        assert_eq!(
            closes[0]["close"]["archive"],
            json!({"expected_turn": running["turn"], "keep_workspace": fail_completion})
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event["archive"]["complete"] == true)
                .count(),
            1
        );

        // A later request cannot use a mismatched durable close receipt.
        let refused = request(app.clone(), "PUT", &archive, &refreshed.to_string()).await;
        assert_eq!(value(refused).await["code"], "archive_turn_mismatch");
    }
    app.sessions.shutdown().unwrap();
}

fn seed_archive_workspace(
    app: &App,
    id: &str,
) -> (
    ev_store::project::Provisioner,
    ev_store::project::WorkspaceIntent,
) {
    use ev_store::project::{Definition, Provisioner, recipe_key};
    use std::{fs, path::Path};

    let managed = Provisioner::new(app.config.state_dir.join("managed")).unwrap();
    let definition = Definition {
        repository: "https://example.invalid/repo".into(),
        base_branch: "main".into(),
    };
    let intent = managed
        .intent(id, "test", &definition, &"f".repeat(64), None)
        .unwrap();
    let commit = "b".repeat(40);
    let recipe = recipe_key(&intent, &commit);
    let git = Path::new(&intent.path).join(".git");
    fs::create_dir_all(git.join("objects")).unwrap();
    fs::create_dir_all(git.join("refs")).unwrap();
    private_file(
        &git.join("ev-owner.json"),
        &json!({"kind":"workspace", "id":id, "request":intent.request_hash, "endpoint":intent.endpoint, "commit":commit, "recipe":recipe}),
    );
    seed_preview_journal(
        app,
        id,
        [
            json!({"type":"session","session":{"id":id,"incarnation":"workspace-test","cwd":intent.path,"workspace":intent,"settings":{"permissions":"full-access"}}}),
            json!({"type":"workspace_base","workspace_base":{"commit":commit,"recipe_key":recipe}}),
            json!({"type":"workspace_ready","workspace_ready":{"id":id,"path":intent.path,"branch":intent.branch,"commit":commit}}),
        ],
    );
    (managed, intent)
}

#[tokio::test]
async fn archive_retries_failed_completion_after_workspace_removal() {
    let (_root, app) = fixture(true);
    let id = "a".repeat(32);
    let (managed, intent) = seed_archive_workspace(&app, &id);
    let workspace = std::path::Path::new(&intent.path);
    let session = app.sessions.get(&id).unwrap();
    let archive = format!("/v1/sessions/{id}/archive");
    let body = r#"{"expected_turn":"","force":true}"#;

    // pause after durable close and removal intent, before removing files.
    let obstruction = managed.root().join("staging").join(format!("remove-{id}"));
    std::fs::write(&obstruction, "unowned").unwrap();
    let blocked = request(app.clone(), "PUT", &archive, body).await;
    assert_eq!(value(blocked).await["reason"], "archive_closed");
    assert!(session.is_closed());
    assert!(workspace.exists());
    std::fs::remove_file(&obstruction).unwrap();

    let seq = session.last_seq();
    session.fail_next_journal_sync();
    let failed = request(app.clone(), "PUT", &archive, body).await;
    assert_eq!(failed.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(value(failed).await["reason"], "archive_closed");
    assert!(!workspace.exists());
    assert_eq!(session.last_seq(), seq);
    let stale = request(app.clone(), "PUT", &archive, r#"{"expected_turn":"wrong"}"#).await;
    assert_eq!(value(stale).await["code"], "archive_turn_mismatch");
    assert_eq!(session.last_seq(), seq);

    // repair the completion before deciding whether cleanup needs to run again.
    for _ in 0..2 {
        let retry = request(app.clone(), "PUT", &archive, body).await;
        assert_eq!(retry.status(), StatusCode::OK, "{}", value(retry).await);
        assert_eq!(session.last_seq(), seq + 1);
    }
    let events = journal_events(&app, &id);
    assert_eq!(events.last().unwrap()["archive"]["complete"], true);
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "close")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event["archive"]["complete"] == true)
            .count(),
        1
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn idle_sweep_preserves_a_refreshed_archive_retry_until_workspace_cleanup() {
    use std::fs;
    let (_root, app) = fixture(true);
    let id = "a".repeat(32);
    let (managed, intent) = seed_archive_workspace(&app, &id);
    let workspace = std::path::Path::new(&intent.path);
    let path = format!("/v1/sessions/{id}");
    let archive = format!("{path}/archive");
    let started = request(
        app.clone(),
        "POST",
        &format!("{path}/commands"),
        &json!({"type":"shell.run", "id":"d".repeat(32), "command":"exec /bin/sleep 60"})
            .to_string(),
    )
    .await;
    assert_eq!(started.status(), StatusCode::OK, "{}", value(started).await);
    let running = value(request(app.clone(), "GET", &path, "").await).await;
    let mut body = json!({"expected_incarnation":running["incarnation"],
        "expected_turn":running["turn"], "force":true});
    let session = app.sessions.get(&id).unwrap();
    session.fail_journal_sync_for("close");
    let interrupted = request(app.clone(), "PUT", &archive, &body.to_string()).await;
    assert_eq!(interrupted.status(), StatusCode::SERVICE_UNAVAILABLE);

    let refreshed = value(request(app.clone(), "GET", &path, "").await).await;
    assert_eq!(refreshed["turn"], "");
    body["expected_turn"] = refreshed["turn"].clone();
    let body = body.to_string();
    let obstruction = managed.root().join("staging").join(format!("remove-{id}"));
    fs::write(&obstruction, "unowned").unwrap();
    let blocked = request(app.clone(), "PUT", &archive, &body).await;
    assert_eq!(value(blocked).await["reason"], "archive_closed");
    assert!(session.is_closed());
    assert!(workspace.exists());

    // Prove a worker reference cannot accidentally keep this object loaded.
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while Arc::strong_count(&session) != 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop(session);
    let during_cleanup = app.sessions.unload_idle(std::time::Duration::ZERO);
    fs::remove_file(obstruction).unwrap();
    let retry = request(app.clone(), "PUT", &archive, &body).await;
    assert_eq!(
        retry.status(),
        StatusCode::OK,
        "idle sweep unloaded {during_cleanup:?}: {}",
        value(retry).await
    );
    assert_eq!(during_cleanup, Vec::<String>::new());
    assert!(!workspace.exists());
    assert_eq!(app.sessions.unload_idle(std::time::Duration::ZERO), [id]);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn confirmed_archive_retries_pending_workspace_cleanup_after_restart() {
    use std::{fs, path::Path};
    let (_root, app) = fixture(true);
    let id = "a".repeat(32);
    let (managed, intent) = seed_archive_workspace(&app, &id);
    let git = Path::new(&intent.path).join(".git");
    let path = format!("/v1/sessions/{id}");
    let archive = format!("{path}/archive");
    let started = request(
        app.clone(),
        "POST",
        &format!("{path}/commands"),
        &json!({"type":"shell.run", "id":"d".repeat(32), "command":"exec /bin/sleep 60"})
            .to_string(),
    )
    .await;
    assert_eq!(started.status(), StatusCode::OK, "{}", value(started).await);
    let running = value(request(app.clone(), "GET", &path, "").await).await;
    assert_eq!(running["status"], "running");
    let body = json!({"expected_turn":running["turn"], "force":true}).to_string();

    // collide with the removal destination after the close has committed.
    let blocker = managed.root().join("staging").join(format!("remove-{id}"));
    fs::write(&blocker, "unowned").unwrap();
    let refused = request(app.clone(), "PUT", &archive, &body).await;
    let refused_status = refused.status();
    let cleanup = value(refused).await;
    assert_eq!(refused_status, StatusCode::BAD_REQUEST, "{cleanup}");
    assert_eq!(cleanup["code"], "invalid");
    assert_eq!(cleanup["reason"], "archive_closed");
    assert_eq!(
        cleanup["error"],
        "unowned workspace removal path; inspect manually"
    );
    let closed = value(request(app.clone(), "GET", &path, "").await).await;
    assert_eq!(closed["status"], "closed");
    assert_eq!(closed["archive"]["complete"], false);
    assert!(git.exists());
    // A close that never admitted a refreshed fence cannot use one for cleanup.
    let refreshed =
        json!({"expected_turn":"", "expected_incarnation":closed["incarnation"], "force":true});
    let refused = request(app.clone(), "PUT", &archive, &refreshed.to_string()).await;
    assert_eq!(value(refused).await["code"], "archive_turn_mismatch");
    fs::remove_file(blocker).unwrap();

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
    let stale = request(
        app.clone(),
        "PUT",
        &archive,
        r#"{"expected_turn":"other-turn","force":true}"#,
    )
    .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(value(stale).await["code"], "archive_turn_mismatch");
    for _ in 0..2 {
        let retry = request(app.clone(), "PUT", &archive, &body).await;
        assert_eq!(retry.status(), StatusCode::OK, "{}", value(retry).await);
    }
    let after = value(request(app.clone(), "GET", &path, "").await).await;
    assert_eq!(after["archive"]["complete"], true);
    assert!(!Path::new(&intent.path).exists());
    assert_eq!(
        journal_events(&app, &id)
            .iter()
            .filter(|event| event["type"] == "close")
            .count(),
        1
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn archive_cleanup_only_preserves_the_existing_archive_decision() {
    let (root, app) = fixture(true);
    let id = "e".repeat(32);
    assert_eq!(
        request(
            app.clone(),
            "POST",
            "/v1/sessions",
            &json!({"id":id,"general":true}).to_string()
        )
        .await
        .status(),
        StatusCode::OK
    );
    let path = format!("/v1/sessions/{id}/archive/workspace");
    assert_eq!(
        request(app.clone(), "DELETE", &path, "").await.status(),
        StatusCode::CONFLICT
    );
    let session = app.sessions.get(&id).unwrap();
    session.claim("original-controller").unwrap();
    app.sessions
        .archive(&id, "original-controller", true, false)
        .unwrap();
    let original = session.events();
    assert_eq!(
        request(app.clone(), "DELETE", &path, "").await.status(),
        StatusCode::OK
    );
    assert_eq!(session.events(), original);
    assert_eq!(session.info()["controller"], "original-controller");
    assert_eq!(session.info()["archive"]["keep_workspace"], true);
    assert!(std::path::Path::new(&session.cwd()).is_dir());
    drop(session);
    app.sessions.shutdown().unwrap();
    drop(app);
    let config = crate::Config::new(
        root.path().join("state"),
        root.path().join("home"),
        root.path().into(),
    );
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let app = crate::make_app(
        config,
        "secret".into(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap();
    assert_eq!(
        request(app.clone(), "DELETE", &path, "").await.status(),
        StatusCode::OK
    );
    let reloaded = app.sessions.get(&id).unwrap();
    assert_eq!(reloaded.events(), original);
    assert_eq!(reloaded.info()["archive"]["keep_workspace"], true);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn schedule_status_is_authenticated_and_read_only() {
    let (_root, app) = fixture(true);
    let id = "a".repeat(32);
    let path = format!("/v1/schedules/{id}");
    let directory = app.config.state_dir.join("schedules");
    assert_eq!(
        request(app.clone(), "GET", &path, "").await.status(),
        StatusCode::NOT_FOUND
    );
    assert!(!directory.exists());
    let (_network_root, network) = fixture(false);
    let denied = crate::router(network.clone())
        .oneshot(
            Request::get(&path)
                .header("X-Ev-Client", "schedule-test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    network.sessions.shutdown().unwrap();
    let store = crate::schedules::store(&app.config.state_dir, &id).unwrap();
    store.create(2_000_000_000, 60, 1).unwrap();
    let before = store.read().unwrap();
    let response = request(app.clone(), "GET", &path, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = value(response).await;
    assert_eq!(body["id"], id);
    assert_eq!(body["interval"]["next_due"], 2_000_000_000_i64);
    assert_eq!(body["bound"], false);
    assert_eq!(store.read().unwrap(), before);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn schedule_pause_is_authenticated_and_revision_guarded() {
    let (_root, app) = fixture(true);
    let id = "c".repeat(32);
    let path = format!("/v1/schedules/{id}/pause");
    let store = crate::schedules::store(&app.config.state_dir, &id).unwrap();
    store.create(2_000_000_000, 60, 2).unwrap();
    let before = store.read().unwrap().unwrap();
    assert_eq!(
        request(app.clone(), "POST", &path, r#"{"revision":1}"#)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(store.read().unwrap().unwrap(), before);
    let (_root, network) = fixture(false);
    let denied = crate::router(network.clone())
        .oneshot(
            Request::post(&path)
                .header("X-Ev-Client", "schedule-test")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"revision":2}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        request(app.clone(), "POST", &path, r#"{"revision":2}"#)
            .await
            .status(),
        StatusCode::OK
    );
    let record = store.read().unwrap().unwrap();
    assert_eq!(
        serde_json::to_value(&record.interval).unwrap()["paused"],
        true
    );
    network.sessions.shutdown().unwrap();
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn schedule_resume_requires_current_grant_and_revision() {
    let (_root, app) = fixture(true);
    let assistant = value(request(app.clone(), "PUT", "/v1/assistant", "{}").await).await;
    let id = "d".repeat(32);
    let path = format!("/v1/schedules/{id}/resume");
    let store = crate::schedules::store(&app.config.state_dir, &id).unwrap();
    store.create(1, 60, 2).unwrap();
    let record = store.read().unwrap().unwrap();
    store
        .grant(
            &record,
            "test".into(),
            assistant["id"].as_str().unwrap().into(),
            assistant["incarnation"].as_str().unwrap().into(),
            i64::MAX,
            1,
        )
        .unwrap();
    let record = store.read().unwrap().unwrap();
    store.set_paused(&record, 2, true, 0).unwrap();
    let before = store.read().unwrap().unwrap();
    let (_root, network) = fixture(false);
    let denied = crate::router(network.clone())
        .oneshot(
            Request::post(&path)
                .header("X-Ev-Client", "schedule-test")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"revision":2}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        request(app.clone(), "POST", &path, r#"{"revision":1}"#)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(store.read().unwrap().unwrap(), before);
    assert_eq!(
        request(app.clone(), "POST", &path, r#"{"revision":2}"#)
            .await
            .status(),
        StatusCode::OK
    );
    let resumed = store.read().unwrap().unwrap();
    let interval = serde_json::to_value(&resumed.interval).unwrap();
    assert_eq!(interval["paused"], false);
    assert!(interval["next_due"].as_i64().unwrap() > 1);
    store.set_paused(&resumed, 2, true, 0).unwrap();
    let paused = store.read().unwrap().unwrap();
    app.schedule_runners.shutdown();
    assert_eq!(
        request(app.clone(), "POST", &path, r#"{"revision":2}"#)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(store.read().unwrap().unwrap(), paused);
    store.revoke(&paused).unwrap();
    let revoked = store.read().unwrap().unwrap();
    assert_eq!(
        request(app.clone(), "POST", &path, r#"{"revision":2}"#)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(store.read().unwrap().unwrap(), revoked);
    store
        .grant(
            &revoked,
            "test".into(),
            "a".repeat(32),
            "b".repeat(32),
            2,
            1,
        )
        .unwrap();
    let expired = store.read().unwrap().unwrap();
    assert_eq!(
        request(app.clone(), "POST", &path, r#"{"revision":2}"#)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(store.read().unwrap().unwrap(), expired);
    network.sessions.shutdown().unwrap();
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn schedule_cancel_checks_revision_and_revokes() {
    let (_root, app) = fixture(true);
    let id = "b".repeat(32);
    let path = format!("/v1/schedules/{id}/cancel");
    let store = crate::schedules::store(&app.config.state_dir, &id).unwrap();
    store.create(2_000_000_000, 60, 2).unwrap();
    let record = store.read().unwrap().unwrap();
    store
        .grant(
            &record,
            "test".into(),
            "a".repeat(32),
            "b".repeat(32),
            2_000_000_000,
            1,
        )
        .unwrap();
    let before = store.read().unwrap().unwrap();
    assert_eq!(
        request(app.clone(), "POST", &path, r#"{"revision":1}"#)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(store.read().unwrap().unwrap(), before);
    assert_eq!(
        request(app.clone(), "POST", &path, r#"{"revision":2}"#)
            .await
            .status(),
        StatusCode::OK
    );
    assert!(store.read().unwrap().unwrap().active_target(1).is_none());
    let (_root, network) = fixture(false);
    let denied = crate::router(network.clone())
        .oneshot(
            Request::post(&path)
                .header("X-Ev-Client", "schedule-test")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"revision":2}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    network.sessions.shutdown().unwrap();
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn schedule_revise_is_authenticated_revision_guarded_and_replayable() {
    let (_root, app) = fixture(true);
    // a schedule may last a year at most, so these follow the clock.
    let base = unix_now() + 3600;
    let assistant = value(request(app.clone(), "PUT", "/v1/assistant", "{}").await).await;
    let id = "a".repeat(32);
    let create = json!({"id":id,"session":assistant["id"],"incarnation":assistant["incarnation"],
        "first_due":base,"interval":60,"revision":1,"instruction":"before",
        "expires":base + 86400});
    assert_eq!(
        request(app.clone(), "POST", "/v1/schedules", &create.to_string())
            .await
            .status(),
        StatusCode::OK
    );
    let path = format!("/v1/schedules/{id}");
    assert_eq!(
        request(
            app.clone(),
            "POST",
            &format!("{path}/pause"),
            r#"{"revision":1}"#
        )
        .await
        .status(),
        StatusCode::OK
    );
    let revise = format!("{path}/revise");
    let edit = json!({"revision":1,"first_due":base + 10,"interval":90,"instruction":"after","expires":base + 86401});
    let (_network_root, network) = fixture(false);
    let denied = crate::router(network.clone())
        .oneshot(
            Request::post(&revise)
                .header("X-Ev-Client", "schedule-test")
                .header("Content-Type", "application/json")
                .body(Body::from(edit.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    network.sessions.shutdown().unwrap();
    let response = request(app.clone(), "POST", &revise, &edit.to_string()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let receipt = value(response).await;
    assert_eq!(receipt, json!({"id":id,"revision":2}));
    let observed = value(request(app.clone(), "GET", &path, "").await).await;
    assert_eq!(observed["interval"]["revision"], 2);
    assert_eq!(observed["interval"]["paused"], true);
    assert_eq!(observed["interval"]["next_due"], base + 10);
    assert_eq!(observed["next_run"], Value::Null);
    let replay = request(app.clone(), "POST", &revise, &edit.to_string()).await;
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(value(replay).await, receipt);
    let mut stale = edit;
    stale["instruction"] = json!("unreviewed different instruction");
    assert_eq!(
        request(app.clone(), "POST", &revise, &stale.to_string())
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        value(request(app.clone(), "GET", &path, "").await).await,
        observed
    );
    app.schedule_runners.shutdown();
    stale["revision"] = json!(2);
    assert_eq!(
        request(app.clone(), "POST", &revise, &stale.to_string())
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        value(request(app.clone(), "GET", &path, "").await).await,
        observed
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // every refusal, then the grant
async fn schedule_creation_requires_the_observed_assistant() {
    let (_root, app) = fixture(true);
    // a schedule may last a year at most, so these follow the clock.
    let base = unix_now() + 3600;
    let empty = request(app.clone(), "GET", "/v1/schedules", "").await;
    assert_eq!(empty.status(), StatusCode::OK);
    assert_eq!(
        value(empty).await,
        json!({"schedules":[],"next_after":null})
    );
    assert!(!app.config.state_dir.join("schedules").exists());
    let assistant = value(request(app.clone(), "PUT", "/v1/assistant", "{}").await).await;
    let id = "a".repeat(32);
    let mut body = json!({"id":id,"session":assistant["id"],"incarnation":assistant["incarnation"],
        "first_due":base,"interval":60,"revision":1,"instruction":"check",
        "expires":base + 86400});
    let correct = body.clone();
    let (_network_root, network) = fixture(false);
    let denied = crate::router(network.clone())
        .oneshot(
            Request::post("/v1/schedules")
                .header("X-Ev-Client", "schedule-test")
                .header("Content-Type", "application/json")
                .body(Body::from(correct.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    network.sessions.shutdown().unwrap();
    let unauthenticated = crate::router(app.clone())
        .oneshot(
            Request::post("/v1/schedules")
                .body(Body::from(correct.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauthenticated.status(), StatusCode::BAD_REQUEST);
    for field in ["instruction", "expires"] {
        let mut missing = correct.clone();
        missing.as_object_mut().unwrap().remove(field);
        assert_eq!(
            request(app.clone(), "POST", "/v1/schedules", &missing.to_string())
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    body["session"] = json!("b".repeat(32));
    assert_eq!(
        request(app.clone(), "POST", "/v1/schedules", &body.to_string())
            .await
            .status(),
        StatusCode::CONFLICT
    );
    body = correct.clone();
    body["incarnation"] = json!("b".repeat(32));
    assert_eq!(
        request(app.clone(), "POST", "/v1/schedules", &body.to_string())
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert!(
        crate::schedules::store(&app.config.state_dir, &id)
            .unwrap()
            .read()
            .unwrap()
            .is_none()
    );
    assert_eq!(app.schedule_runners.count(), 0);
    let response = request(app.clone(), "POST", "/v1/schedules", &correct.to_string()).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(app.schedule_runners.count(), 1);
    assert_eq!(value(response).await["id"], id);
    let list = value(request(app.clone(), "GET", "/v1/schedules", "").await).await;
    assert_eq!(list["schedules"].as_array().unwrap().len(), 1);
    assert_eq!(list["schedules"][0]["id"], id);
    assert_eq!(list["schedules"][0]["interval"]["next_due"], base);
    assert_eq!(list["schedules"][0]["next_run"], base);
    let after = format!("/v1/schedules?after={id}");
    assert_eq!(
        value(request(app.clone(), "GET", &after, "").await).await["schedules"],
        json!([])
    );
    let store = crate::schedules::store(&app.config.state_dir, &id).unwrap();
    let original = store.read().unwrap().unwrap();
    store.set_paused(&original, 1, true, base + 1).unwrap();
    let modified = store.read().unwrap();
    let retry = request(app.clone(), "POST", "/v1/schedules", &correct.to_string()).await;
    assert_eq!(retry.status(), StatusCode::OK);
    assert_eq!(value(retry).await["id"], id);
    assert_eq!(app.schedule_runners.count(), 1);
    for (field, replacement) in [
        ("session", json!("b".repeat(32))),
        ("incarnation", json!("b".repeat(32))),
        ("first_due", json!(base + 1_i64)),
        ("interval", json!(61)),
        ("revision", json!(2)),
        ("instruction", json!("changed")),
        ("expires", json!(base + 86401)),
    ] {
        let mut changed = correct.clone();
        changed[field] = replacement;
        assert_eq!(
            request(app.clone(), "POST", "/v1/schedules", &changed.to_string())
                .await
                .status(),
            StatusCode::CONFLICT,
            "{field}"
        );
    }
    assert_eq!(store.read().unwrap(), modified);
    assert!(
        crate::schedules::store(&app.config.state_dir, &id)
            .unwrap()
            .read()
            .unwrap()
            .is_some()
    );
    app.schedule_runners.shutdown();
    assert_eq!(app.schedule_runners.count(), 0);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn restart_discovers_active_grants_without_rewriting_targets() {
    let base = unix_now() + 3600;
    for case in [
        "active",
        "paused",
        "expired",
        "wrong-target",
        "stale-incarnation",
    ] {
        let (_root, app) = fixture(true);
        let assistant = value(request(app.clone(), "PUT", "/v1/assistant", "{}").await).await;
        let id = "a".repeat(32);
        let body = json!({"id":id,"session":assistant["id"],"incarnation":assistant["incarnation"],
            "first_due":base,"interval":60,"revision":1,"instruction":"check",
            "expires":base + 86400});
        assert_eq!(
            request(app.clone(), "POST", "/v1/schedules", &body.to_string())
                .await
                .status(),
            StatusCode::OK
        );
        app.schedule_runners.shutdown();
        let store = crate::schedules::store(&app.config.state_dir, &id).unwrap();
        if case == "paused" {
            let previous = store.read().unwrap().unwrap();
            store.set_paused(&previous, 1, true, 0).unwrap();
        } else if case != "active" {
            let previous = store.read().unwrap().unwrap();
            let target = if case == "wrong-target" {
                "b".repeat(32)
            } else {
                assistant["id"].as_str().unwrap().to_owned()
            };
            let expires = if case == "expired" { 2 } else { base + 86400 };
            store
                .grant(
                    &previous,
                    "check".into(),
                    target,
                    if case == "stale-incarnation" {
                        "d".repeat(32)
                    } else {
                        assistant["incarnation"].as_str().unwrap().into()
                    },
                    expires,
                    1,
                )
                .unwrap();
        }
        let before = store.read().unwrap();
        std::fs::write(
            app.config
                .state_dir
                .join("schedules")
                .join(format!("{}.json", "0".repeat(32))),
            b"not json",
        )
        .unwrap();
        let config = (*app.config).clone();
        app.sessions.shutdown().unwrap();
        drop(app);
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let reopened = crate::make_app(
            config,
            "secret".into(),
            shutdown,
            crate::identity::synthetic(),
        )
        .unwrap();
        assert_eq!(
            reopened
                .sessions
                .current_assistant_chapter()
                .unwrap()
                .unwrap()
                .info()["id"],
            assistant["id"]
        );
        assert_eq!(
            reopened.schedule_runners.count(),
            usize::from(case != "expired"),
            "{case}"
        );
        // Discovery restores workers, not authorization to move grants. The
        // owner must verify a successor or refuse when the occurrence is due.
        assert_eq!(store.read().unwrap(), before, "{case}");
        if case == "paused" {
            assert!(before.unwrap().interval.is_paused());
            let path = format!("/v1/schedules/{id}/resume");
            assert_eq!(
                request(reopened.clone(), "POST", &path, r#"{"revision":1}"#)
                    .await
                    .status(),
                StatusCode::OK
            );
            assert!(!store.read().unwrap().unwrap().interval.is_paused());
            assert_eq!(reopened.schedule_runners.count(), 1);
        }
        reopened.schedule_runners.shutdown();
        reopened.sessions.shutdown().unwrap();
    }
}

#[tokio::test]
async fn the_assistant_is_one_session_that_no_client_can_end() {
    let (_root, app) = fixture(true);
    let info = value(request(app.clone(), "GET", "/v1/info", "").await).await;
    let capabilities = info["capabilities"].as_array().unwrap();
    assert!(capabilities.contains(&json!("assistant-v1")), "{info}");
    assert!(
        capabilities.contains(&json!("pull-write-viewer-v1")),
        "{info}"
    );

    let first = value(request(app.clone(), "PUT", "/v1/assistant", "{}").await).await;
    assert_eq!(first["title"], "Assistant", "{first}");
    assert_eq!(first["assistant"]["chapter"], 1, "{first}");
    let again = value(request(app.clone(), "PUT", "/v1/assistant", "").await).await;
    assert_eq!(again["id"], first["id"]);
    let list = value(request(app.clone(), "GET", "/v1/sessions", "").await).await;
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list[0]["assistant"]["chapter"], 1, "{list}");

    let path = format!("/v1/sessions/{}", first["id"].as_str().unwrap());
    for (method, path) in [("PUT", format!("{path}/archive")), ("DELETE", path.clone())] {
        let refused = request(app.clone(), method, &path, "").await;
        assert_eq!(refused.status(), StatusCode::CONFLICT, "{method} {path}");
    }
    let still = value(request(app.clone(), "GET", &path, "").await).await;
    assert_eq!(still["status"], "idle", "{still}");
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn project_association_http_cas_and_controller_admission() {
    let (_root, app) = fixture(true);
    let project = ev_protocol::WorkProject {
        archived: false,
        id: "a".repeat(32),
        name: "Work".into(),
        description: None,
    };
    app.sessions
        .work_projects()
        .unwrap()
        .put(project.clone(), None)
        .unwrap();
    let id = "b".repeat(32);
    let create = json!({"id":id,"general":true}).to_string();
    assert_eq!(
        request(app.clone(), "POST", "/v1/sessions", &create)
            .await
            .status(),
        StatusCode::OK
    );
    let path = format!("/v1/sessions/{id}/commands");
    let change = json!({"type":"project.move","request_id":"c".repeat(32),"expect":{"revision":0},"project_id":project.id});
    let first = value(request(app.clone(), "POST", &path, &change.to_string()).await).await;
    assert_eq!(first["project"]["current_revision"], 1, "{first}");
    // the association is the session's second record.
    assert_eq!(first["seq"], 2);
    let meta = request(
        app.clone(),
        "POST",
        &path,
        r#"{"type":"meta.change","title":"Later"}"#,
    )
    .await;
    assert_eq!(meta.status(), StatusCode::OK);
    let later = value(meta).await;
    let repeat = request(app.clone(), "POST", &path, &change.to_string()).await;
    assert_eq!(repeat.status(), StatusCode::OK);
    let repeat = value(repeat).await;
    assert_eq!(repeat["project"], first["project"]);
    assert_eq!(repeat["seq"], later["seq"]);
    assert_eq!(repeat["seq"], 3);
    let mut stale = change.clone();
    stale["request_id"] = json!("d".repeat(32));
    assert_eq!(
        request(app.clone(), "POST", &path, &stale.to_string())
            .await
            .status(),
        StatusCode::CONFLICT
    );
    let mut unknown = change.clone();
    unknown["force"] = json!(true);
    assert_eq!(
        request(app.clone(), "POST", &path, &unknown.to_string())
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    app.sessions.get(&id).unwrap().claim("other").unwrap();
    assert_eq!(
        request(app.clone(), "POST", &path, &change.to_string())
            .await
            .status(),
        StatusCode::CONFLICT
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn organizational_project_catalog_cas_and_workspace_associations() {
    let (_root, app) = fixture(true);
    let id = "a".repeat(32);
    let project = json!({"id":id,"name":"Work","description":"independent of Git"});
    let path = format!("/v1/projects/{id}");
    let body = json!({"definition":project,"previous":null}).to_string();
    assert_eq!(
        request(app.clone(), "PUT", &path, &body).await.status(),
        StatusCode::OK
    );
    assert_eq!(
        request(app.clone(), "PUT", &path, &body).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        value(request(app.clone(), "GET", "/v1/projects", "").await).await,
        json!([project])
    );
    let create = json!({"id":"b".repeat(32),"general":true,"project_id":id}).to_string();
    let response = request(app.clone(), "POST", "/v1/sessions", &create).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(value(response).await["project_id"], id);
    let directory = json!({"id":"e".repeat(32),"cwd":app.config.cwd,"project_id":id}).to_string();
    for _ in 0..2 {
        let response = request(app.clone(), "POST", "/v1/sessions", &directory).await;
        assert_eq!(response.status(), StatusCode::OK);
        let info = value(response).await;
        assert_eq!(info["project_id"], id);
        assert_eq!(info["cwd"], json!(app.config.cwd));
        assert!(info["workspace"].is_null());
        assert!(info["volume"].is_null());
    }
    let missing =
        json!({"id":"c".repeat(32),"general":true,"project_id":"d".repeat(32)}).to_string();
    assert_eq!(
        request(app.clone(), "POST", "/v1/sessions", &missing)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    app.sessions.shutdown().unwrap();
}

#[test]
fn directory_home_is_expanded_only_by_the_server() {
    const CHILD: &str = "EV_TEST_DIRECTORY_HOME";
    if std::env::var_os(CHILD).is_none() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("Case 雪 work")).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "api::tests::directory_home_is_expanded_only_by_the_server",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("HOME", home.path())
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (_root, app) = fixture(true);
        for (index, path) in ["~", "~/Case 雪 work"].into_iter().enumerate() {
            let id = format!("{index:032x}");
            let body = json!({"id":id,"cwd":path}).to_string();
            for _ in 0..2 {
                let response = request(app.clone(), "POST", "/v1/sessions", &body).await;
                assert_eq!(response.status(), StatusCode::OK);
                let info = value(response).await;
                assert_eq!(info["id"], id);
                assert_eq!(info["cwd"], expand_home(path).unwrap());
                assert!(info["workspace"].is_null());
                assert!(info["volume"].is_null());
            }
        }
        // closing an unmanaged directory never turns it into previous-work output.
        for id in [format!("{:032x}", 0), format!("{:032x}", 1)] {
            let session = app.sessions.get(&id).unwrap();
            session.close("test").unwrap();
            assert!(session.info()["volume"].is_null());
        }
        let file = app.config.cwd.join("ordinary.txt");
        std::fs::write(&file, "file").unwrap();
        for (index, path) in [file, app.config.cwd.join("missing")]
            .into_iter()
            .enumerate()
        {
            let body = json!({"id":format!("{:032x}", index + 10),"cwd":path}).to_string();
            let response = request(app.clone(), "POST", "/v1/sessions", &body).await;
            assert!(response.status().is_client_error());
        }
        app.sessions.shutdown().unwrap();
    });
}

#[tokio::test(flavor = "multi_thread")]
#[expect(
    clippy::too_many_lines,
    reason = "volume retry spans restart and source changes"
)]
async fn organizational_project_volume_http_preserves_inputs_and_retry() {
    let (root, app) = fixture(true);
    let project = ev_protocol::WorkProject {
        archived: false,
        id: "a".repeat(32),
        name: "Research".into(),
        description: None,
    };
    app.sessions
        .work_projects()
        .unwrap()
        .put(project.clone(), None)
        .unwrap();
    let source = root.path().join("notes");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("interview.md"), "original").unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(&source)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-b", "main"]);
    git(&["add", "interview.md"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-m",
        "original",
    ]);
    let commit = git(&["rev-parse", "HEAD"]);
    let id = "b".repeat(32);
    let body = json!({"id":id,"project_id":project.id,"inputs":[{"name":"notes","directory":source},{"name":"extras","repository":source,"branch":"main"}],"settings":{"provider":"codex","model":"m","permissions":"ask"}}).to_string();
    let mut original = None;
    let mut app = app;
    for _ in 0..2 {
        let response = request(app.clone(), "POST", "/v1/volume-sessions", &body).await;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let terminal: Value = serde_json::from_slice(
            bytes
                .split(|b| *b == b'\n')
                .rfind(|line| !line.is_empty())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(terminal["type"], "result", "{terminal}");
        let info = &terminal["result"];
        assert_eq!(info["project_id"], project.id);
        assert_eq!(info["provisioning"]["ready"], true);
        assert_eq!(info["volume"]["inputs"][1]["commit"], commit);
        let copied = std::path::Path::new(info["cwd"].as_str().unwrap()).join("notes/interview.md");
        if let Some(handle) = &original {
            assert_eq!(&info["volume"]["handle"], handle);
            assert_eq!(std::fs::read_to_string(&copied).unwrap(), "edited");
        } else {
            let milestones: Vec<_> = bytes
                .split(|b| *b == b'\n')
                .filter(|line| !line.is_empty())
                .map(|line| serde_json::from_slice::<Value>(line).unwrap())
                .filter(|event| event["type"] == "progress")
                .map(|event| event["message"].as_str().unwrap().to_owned())
                .collect();
            assert_eq!(
                &milestones[2..],
                [
                    "Checking source notes",
                    "Resolving Git source extras",
                    "Creating workspace",
                    "Copying source notes",
                    "Preparing checkout extras",
                    "Finishing workspace setup",
                ]
            );
            assert_eq!(std::fs::read_to_string(&copied).unwrap(), "original");
            std::fs::write(&copied, "edited").unwrap();
            original = Some(info["volume"]["handle"].clone());
            std::fs::write(source.join("interview.md"), "new upstream").unwrap();
            git(&[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-am",
                "advance main",
            ]);
            assert_ne!(git(&["rev-parse", "HEAD"]), commit);
            app.volume_jobs.shutdown().await;
            app.sessions.shutdown().unwrap();
            let config = (*app.config).clone();
            drop(app);
            let (shutdown, _) = tokio::sync::watch::channel(false);
            app = crate::make_app(
                config,
                "secret".into(),
                shutdown,
                crate::identity::synthetic(),
            )
            .unwrap();
        }
    }
    assert_eq!(
        app.sessions.get(&id).unwrap().events()[0]["session"]["project_id"],
        project.id
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn prepared_stream_serializes_session_error_code_as_text() {
    let (_root, app) = fixture(true);
    let response = crate::stream::volumes(
        &app,
        json!({"id":"a".repeat(32),"inputs":[{"name":"invalid/path","volume":"a".repeat(32)}]}),
        Vec::new(),
        false,
    )
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        to_bytes(response.into_body(), 1 << 20),
    )
    .await
    .unwrap()
    .unwrap();
    let frames: Vec<Value> = bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect();
    assert_eq!(frames[0]["type"], "progress");
    let error = frames.last().unwrap();
    assert_eq!(error["type"], "error");
    assert_eq!(error["code"], "invalid");
    assert_ne!(error["message"].as_str().unwrap(), "");
    app.sessions.shutdown().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_retry_is_not_handed_a_volume_session_that_can_write() {
    let (_root, app) = fixture(true);
    let id = "f".repeat(32);
    let create = async |mode: &str| {
        let body = json!({"id":id,"inputs":[],"settings":{"provider":"codex","model":"m","permissions":mode}}).to_string();
        let response = request(app.clone(), "POST", "/v1/volume-sessions", &body).await;
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        let last = bytes.split(|b| *b == b'\n').rev().nth(1).unwrap();
        serde_json::from_slice::<Value>(last).unwrap()
    };
    let created = create("ask").await;
    assert_eq!(created["result"]["permissions"], "ask", "{created}");
    let refused = create("read-only").await;
    assert_eq!(refused["type"], "error", "{refused}");
    assert_eq!(refused["code"], "conflict", "{refused}");
    // the same request again still finds the session.
    assert_eq!(create("ask").await["result"]["permissions"], "ask");
    app.sessions.shutdown().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn volume_outputs_stream_out_and_back_in() {
    let (root, app) = fixture(true);
    let id = "0123456789abcdef0123456789abcdef";
    let body = json!({"id":id,"inputs":[],"settings":{"provider":"codex","model":"m","permissions":"ask"}}).to_string();
    let response = request(app.clone(), "POST", "/v1/volume-sessions", &body).await;
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let result: Value =
        serde_json::from_slice(bytes.split(|b| *b == b'\n').rev().nth(1).unwrap()).unwrap();
    assert_eq!(result["type"], "result", "{result}");
    let session = &result["result"];
    assert_eq!(session["provisioning"]["ready"], true);
    let handle = session["volume"]["handle"].as_str().unwrap().to_owned();
    let cwd = std::path::PathBuf::from(session["cwd"].as_str().unwrap());
    std::fs::write(cwd.join("notes.md"), "kept\n").unwrap();

    let stream = format!("/v1/volumes/{handle}/archive");
    let open = request(app.clone(), "GET", &stream, "").await;
    assert_eq!(open.status(), StatusCode::CONFLICT);
    let response = request(app.clone(), "DELETE", &format!("/v1/volumes/{handle}"), "").await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    claim(&app, id).await;
    let closed = request(
        app.clone(),
        "PUT",
        &format!("/v1/sessions/{id}/archive"),
        "{}",
    )
    .await;
    assert_eq!(closed.status(), StatusCode::OK, "{}", value(closed).await);

    let response = request(app.clone(), "GET", &stream, "").await;
    assert_eq!(response.headers()["Content-Type"], "application/x-tar");
    let archive = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    // another store takes the stream under the same handle.
    let copy = ev_store::volume::Volumes::open(root.path().join("copy")).unwrap();
    let spec = ev_store::volume::Spec {
        handle: "e".repeat(32),
        labels: std::collections::BTreeMap::new(),
    };
    let imported = copy.import(&spec, archive.as_ref()).unwrap();
    assert_eq!(
        std::fs::read_to_string(imported.path.join("notes.md")).unwrap(),
        "kept\n"
    );
    // a client uploads the same stream as a new volume, and again.
    let uploaded = "f".repeat(32);
    for _ in 0..2 {
        let put = Request::builder()
            .method("PUT")
            .uri(format!("/v1/volumes/{uploaded}"))
            .header("X-Ev-Client", "test")
            .body(Body::from(archive.clone()))
            .unwrap();
        let response = crate::router(app.clone()).oneshot(put).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let volume = value(response).await;
        assert_eq!(volume["labels"]["origin"], "upload");
        let path = std::path::Path::new(volume["path"].as_str().unwrap());
        assert_eq!(
            std::fs::read_to_string(path.join("notes.md")).unwrap(),
            "kept\n"
        );
    }
    let cut = Request::builder()
        .method("PUT")
        .uri(format!("/v1/volumes/{}", "d".repeat(32)))
        .header("X-Ev-Client", "test")
        .body(Body::from(archive.slice(..archive.len() - 20)))
        .unwrap();
    let response = crate::router(app.clone()).oneshot(cut).await.unwrap();
    assert_ne!(response.status(), StatusCode::OK);
    let shown =
        value(request(app.clone(), "GET", &format!("/v1/volumes/{handle}"), "").await).await;
    assert_eq!(shown["labels"]["session"], id);
    assert_eq!(shown["copy_mode"], "none");
    let pull = json!({"machine":"elsewhere","volume":handle}).to_string();
    // a network caller cannot make this server reach other machines.
    let (_other, untrusted) = fixture(false);
    let request_pull = Request::builder()
        .method("POST")
        .uri("/v1/volumes/pull")
        .header("X-Ev-Client", "test")
        .header("Authorization", "Bearer secret")
        .body(Body::from(pull))
        .unwrap();
    let refused = crate::router(untrusted)
        .oneshot(request_pull)
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    let listed = value(request(app.clone(), "GET", "/v1/volumes", "").await).await;
    assert_eq!(listed["volumes"].as_array().unwrap().len(), 2);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn identity_is_shared_and_not_client_attribution() {
    let (_root, app) = fixture(true);
    let expected = serde_json::to_value(&app.owner_domain).unwrap();
    let local = value(request(app.clone(), "GET", "/v1/info", "").await).await;
    assert_eq!(local["owner_domain"], expected);
    assert!(
        local["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| !v.as_str().unwrap().contains("fs"))
    );
    assert!(routes::find(&axum::http::Method::GET, "/v1/fs/read").is_err());
    let mut network = app.clone();
    network.trusted = false;
    for token in ["secret", "rotated"] {
        network.bearer = format!("Bearer {token}").into();
        let req = Request::builder()
            .uri("/v1/info")
            .header("Authorization", format!("Bearer {token}"))
            .header("X-Ev-Client", "spoofed-owner")
            .header("X-Ev-Owner-Domain", "spoofed")
            .body(Body::empty())
            .unwrap();
        let response = crate::router(network.clone()).oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(value(response).await["owner_domain"], expected);
    }
    assert_eq!(
        request(network.clone(), "GET", "/v1/info", "")
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let mut headers = HeaderMap::new();
    headers.insert("Authorization", HeaderValue::from_static("Bearer rotated"));
    assert_eq!(
        authenticate(&network, &headers, None).await.unwrap(),
        Admission::Bearer
    );
    // a browser marks its requests, with an origin or without one.
    for mark in ["Origin", "Sec-Fetch-Site"] {
        let mut headers = headers.clone();
        headers.insert(mark, HeaderValue::from_static("https://example.test"));
        assert_eq!(
            authenticate(&network, &headers, None)
                .await
                .unwrap_err()
                .status,
            StatusCode::FORBIDDEN,
            "{mark}"
        );
    }
    // a client's name is recorded and broadcast, so it is bounded.
    let long = Request::builder()
        .uri("/v1/sessions")
        .header("X-Ev-Client", "c".repeat(257))
        .body(Body::empty())
        .unwrap();
    let response = crate::router(app.clone()).oneshot(long).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn identity_owner_device_uses_the_same_domain() {
    use std::io::{BufRead, Write};
    let (_root, mut app) = fixture(false);
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("ts.sock");
    let unix = std::os::unix::net::UnixListener::bind(&path).unwrap();
    unix.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let responses = [
            json!({"Self":{"DNSName":"self.example.","UserID":42,"TailscaleIPs":["127.0.0.1"]},"Peer":{}}),
            json!({"Node":{"DNSName":"foreign.example."},"UserProfile":{"ID":7}}),
            json!({"Node":{"DNSName":"owner.example."},"UserProfile":{"ID":42}}),
        ];
        for response in responses {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let mut stream = loop {
                match unix.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "fake Tailscale request timeout"
                        );
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(error) => panic!("{error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                assert_ne!(
                    reader.read_line(&mut line).unwrap(),
                    0,
                    "fake Tailscale request closed before headers"
                );
                if line == "\r\n" {
                    break;
                }
            }
            let body = response.to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let daemon = std::sync::Arc::new(ev_remote::tailnet::Daemon::at_socket(path));
    let listener = ev_remote::discovery::Listener::bind(daemon).unwrap();
    app.admission = Some(std::sync::Arc::new(listener.admission));
    let remote = "127.0.0.2:12345".parse::<std::net::SocketAddr>().unwrap();
    let mut headers = HeaderMap::new();
    headers.insert("Authorization", HeaderValue::from_static("Bearer secret"));
    assert_eq!(
        authenticate(&app, &headers, Some(remote)).await.unwrap(),
        Admission::Bearer
    );
    headers.insert("Authorization", HeaderValue::from_static("Bearer wrong"));
    assert!(authenticate(&app, &headers, None).await.is_err());
    assert!(authenticate(&app, &headers, Some(remote)).await.is_err());
    assert_eq!(
        authenticate(&app, &headers, Some(remote)).await.unwrap(),
        Admission::OwnerDevice
    );
    let mut req = Request::builder()
        .uri("/v1/info")
        .header("X-Ev-Client", "spoofed")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut()
        .insert(axum::extract::ConnectInfo(remote));
    assert_eq!(
        value(crate::router(app.clone()).oneshot(req).await.unwrap()).await["owner_domain"],
        serde_json::to_value(&app.owner_domain).unwrap()
    );
    server.join().unwrap();
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "both clients share one ordered command and receipt scenario"
)]
async fn decision_take_control_is_target_bound_and_receipts_do_not_claim() {
    use ev_protocol::model::{Message, ToolCall};

    #[derive(Clone)]
    struct DecisionModel(ToolCall);
    impl ev_session::RuntimeFactory for DecisionModel {
        fn provider(
            &self,
            _: &ev_protocol::Settings,
        ) -> Result<Box<dyn ev_provider::Provider>, ev_provider::Error> {
            Ok(Box::new(self.clone()))
        }
    }
    impl ev_provider::Provider for DecisionModel {
        fn model(&self) -> &'static str {
            "decision-fixture"
        }
        fn complete(
            &self,
            request: &ev_provider::Request,
            _: &std::sync::atomic::AtomicBool,
            _: &mut dyn FnMut(ev_provider::Progress),
        ) -> Result<ev_provider::Response, ev_provider::Error> {
            let tool_calls = if request
                .messages
                .iter()
                .rev()
                .find(|m| matches!(m.role.as_str(), "user" | "tool"))
                .is_some_and(|m| m.role == "tool")
            {
                vec![]
            } else {
                vec![self.0.clone()]
            };
            Ok(ev_provider::Response {
                message: Message {
                    role: "assistant".into(),
                    text: "fixture".into(),
                    tool_calls,
                    ..Default::default()
                },
                usage: ev_protocol::model::Usage::default(),
                stats: ev_provider::Stats::default(),
            })
        }
    }

    for target in ["question", "approval"] {
        let (root, mut app) = fixture(true);
        let (name, arguments) = if target == "question" {
            (
                "ask",
                json!({"questions":[{"question":"Which scope?","options":[{"title":"small"},{"title":"large"}]}]}),
            )
        } else {
            (
                "write_file",
                json!({"path":"fixture-output","content":"fixture"}),
            )
        };
        let mut config = ev_session::Config::new(root.path().join("decision-sessions"));
        config.user_home = root.path().to_owned();
        config.config_directory = root.path().to_owned();
        config.runtime = Some(std::sync::Arc::new(DecisionModel(ToolCall {
            id: "decision-call".into(),
            name: name.into(),
            arguments,
        })));
        app.shared_mut().sessions = std::sync::Arc::new(ev_session::Manager::open(config).unwrap());
        let id = "a".repeat(32);
        let session = app
            .sessions
            .create(
                &id,
                root.path().to_str().unwrap(),
                vec![],
                ev_protocol::Settings {
                    provider: "fixture".into(),
                    model: "decision-fixture".into(),
                    permissions: "ask".into(),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        let route = crate::router(app.clone());
        let command = |client: &str, body: Value| {
            let request = Request::post(format!("/v1/sessions/{id}/commands"))
                .header("X-Ev-Client", client)
                .body(Body::from(body.to_string()))
                .unwrap();
            route.clone().oneshot(request)
        };
        let wait_for = |status| {
            let session = session.clone();
            async move {
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    loop {
                        let info = session.info();
                        if info["status"] == status {
                            return info;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap()
            }
        };
        let decision = |id: &Value, outcome, take_control| {
            let mut body = if target == "question" {
                if outcome {
                    json!({"type":"question.answer","question":id,"answers":[{"text":"small"}]})
                } else {
                    json!({"type":"question.answer","question":id,"reason":"not now"})
                }
            } else {
                json!({"type":"approval.decide","approval":id,"approved":outcome})
            };
            if take_control {
                body["take_control"] = json!(true);
            }
            body
        };

        assert_eq!(
            command("desk", json!({"type":"control.claim"}))
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let input =
            |id| json!({"type":"input.submit","id":id,"text":"request a decision","mode":"steer"});
        assert_eq!(
            command("desk", input("b".repeat(32)))
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let first = wait_for(target).await[target]["id"].clone();
        assert_eq!(
            command("desk", decision(&first, false, false))
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        wait_for("idle").await;
        assert_eq!(
            command("desk", input("c".repeat(32)))
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let second = wait_for(target).await[target]["id"].clone();
        assert_ne!(first, second);
        let sub = session.subscribe(0).unwrap();
        let control_frames = || {
            sub.receiver
                .try_iter()
                .filter(|p| p.event["type"] == "control")
                .count()
        };
        let stale = command("phone", decision(&first, true, true))
            .await
            .unwrap();
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        assert_eq!(value(stale).await["code"], "conflict");
        assert_eq!(session.info()[target]["id"], second);
        assert_eq!(session.info()["controller"], "desk");
        assert_eq!(control_frames(), 0);

        let accepted = decision(&second, true, true);
        let mut malformed = accepted.clone();
        malformed["take_control"] = json!("true");
        assert_eq!(
            command("phone", malformed).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
        let refused = command("phone", decision(&second, true, false))
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::CONFLICT);
        assert_eq!(value(refused).await["code"], "not_controller");
        if target == "question" {
            let mut invalid = accepted.clone();
            invalid["answers"] = json!([{"options":[99]}]);
            assert_eq!(
                command("phone", invalid).await.unwrap().status(),
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(session.info()["controller"], "desk");
        assert_eq!(session.info()[target]["id"], second);
        assert_eq!(control_frames(), 0);
        assert_eq!(
            command("phone", accepted.clone()).await.unwrap().status(),
            StatusCode::OK
        );
        assert_eq!(session.info()["controller"], "phone");
        assert_eq!(control_frames(), 1);
        assert_eq!(
            command("desk", json!({"type":"control.claim"}))
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(control_frames(), 1);
        assert_eq!(
            command("phone", accepted).await.unwrap().status(),
            StatusCode::OK
        );
        assert_eq!(session.info()["controller"], "desk");
        assert_eq!(control_frames(), 0);
        let record = if target == "question" {
            "answer"
        } else {
            "decision"
        };
        assert_eq!(
            session
                .events()
                .iter()
                .filter(|e| e["type"] == record)
                .count(),
            2
        );
        app.sessions.shutdown().unwrap();
    }
}

async fn claim(app: &App, id: &str) -> Response {
    let path = format!("/v1/sessions/{id}/commands");
    request(app.clone(), "POST", &path, r#"{"type":"control.claim"}"#).await
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "turn replacement and control transfer share one lifecycle"
)]
async fn stale_interrupt_takeover_leaves_the_replacement_turn_alone() {
    let (root, app) = fixture(true);
    let id = "a".repeat(32);
    let create = json!({"id":id,"cwd":root.path()}).to_string();
    let created = request(app.clone(), "POST", "/v1/sessions", &create).await;
    assert_eq!(created.status(), StatusCode::OK, "{}", value(created).await);
    let path = format!("/v1/sessions/{id}/commands");
    let router = crate::router(app.clone());
    let command = |client: &'static str, body: Value| {
        router.clone().oneshot(
            Request::builder()
                .method("POST")
                .uri(&path)
                .header("X-Ev-Client", client)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
    };
    let session = app.sessions.get(&id).unwrap();
    let start = |id: &str| {
        command(
            "desk",
            json!({"type":"shell.run","id":id,"command":"sleep 30"}),
        )
    };
    let stop = |client, turn: &Value, take_control| {
        let mut body = json!({"type":"turn.interrupt","expect":{"turn":turn}});
        if take_control {
            body["take_control"] = json!(true);
        }
        command(client, body)
    };
    let claim_desk = || command("desk", json!({"type":"control.claim"}));
    let settled = || async {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while session.info()["turn"] != "" {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("turn did not end after Stop");
    };

    assert_eq!(claim_desk().await.unwrap().status(), StatusCode::OK);
    let started = start(&"b".repeat(32)).await.unwrap();
    assert_eq!(started.status(), StatusCode::OK);
    let a = session.info()["turn"].clone();
    assert_ne!(a, "");
    let refused = stop("phone", &a, false).await.unwrap();
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(value(refused).await["code"], "not_controller");
    let stopped = stop("desk", &a, false).await.unwrap();
    assert_eq!(stopped.status(), StatusCode::OK);
    settled().await;
    // Completion clears the old cancel handle under the action lock. The
    // first attempt after observing turn.end must admit the replacement.
    let input_b = "c".repeat(32);
    let call_b = format!("human-shell-{input_b}");
    let subscription = session.subscribe(0).unwrap();
    let replacement = tokio::time::timeout(std::time::Duration::from_secs(5), start(&input_b))
        .await
        .expect("desk could not start the replacement turn")
        .unwrap();
    assert_eq!(
        replacement.status(),
        StatusCode::OK,
        "{}",
        value(replacement).await
    );
    let b = session.info()["turn"].clone();
    assert_ne!(b, "");
    assert_ne!(a, b);
    // B's opening records are written before the worker can start. Drain
    // exactly through that opening, leaving later asynchronous frames queued.
    assert!(subscription.receiver.try_iter().any(|frame| {
        assert_ne!(frame["type"], "control");
        assert_ne!(frame["type"], "turn.end");
        frame["message"]["tool_calls"][0]["id"] == call_b
    }));
    // Hold a real, independent shell lifecycle frame in the live queue,
    // even when the stale request itself does not append anything.
    let shell_b = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if let Some(event) = session.events().into_iter().find(|event| {
                event["shell_lifecycle"]["call_id"] == call_b
                    && event["shell_lifecycle"]["phase"] == "started"
            }) {
                break event["shell_lifecycle"]["id"]
                    .as_str()
                    .expect("started shell has an id")
                    .to_owned();
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("replacement shell did not publish its start");
    // Drain the live frames and report whether B's independent start was seen.
    let assert_replacement_untouched = || {
        let info = session.info();
        assert_eq!(info["controller"], "desk");
        assert_eq!(info["turn"], b);
        let mut saw_start = false;
        for frame in subscription.receiver.try_iter() {
            assert_ne!(frame["type"], "control", "{frame:?}");
            assert_ne!(frame["type"], "turn.end", "{frame:?}");
            let lifecycle = &frame["shell_lifecycle"];
            if lifecycle["id"] == shell_b {
                assert_eq!(lifecycle["phase"], "started", "{frame:?}");
                saw_start = true;
            }
        }
        saw_start
    };

    let stale_incarnation = command(
        "phone",
        json!({
            "type":"turn.interrupt", "expect":{"turn":b},
            "expected_incarnation":"stale", "take_control":true
        }),
    )
    .await
    .unwrap();
    assert_eq!(stale_incarnation.status(), StatusCode::CONFLICT);
    assert_eq!(
        value(stale_incarnation).await["reason"],
        "session_incarnation_mismatch"
    );
    assert!(
        assert_replacement_untouched(),
        "independent replacement shell start was not queued"
    );

    let stale = stop("phone", &a, true).await.unwrap();
    let status = stale.status();
    let body = value(stale).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["error"],
        "the turn changed; reload before interrupting"
    );
    assert_replacement_untouched();

    let stopped = command(
        "phone",
        json!({
            "type":"turn.interrupt", "expect":{"turn":b},
            "expected_incarnation":session.info()["incarnation"], "take_control":true
        }),
    )
    .await
    .unwrap();
    assert_eq!(stopped.status(), StatusCode::OK);
    settled().await;
    assert_eq!(session.info()["controller"], "phone");
    let controllers: Vec<_> = subscription
        .receiver
        .try_iter()
        .filter(|frame| frame["type"] == "control")
        .map(|frame| frame["control"]["client"].clone())
        .collect();
    assert_eq!(controllers, [json!("phone")]);

    assert_eq!(claim_desk().await.unwrap().status(), StatusCode::OK);
    let retry = stop("phone", &b, true).await.unwrap();
    assert_eq!(retry.status(), StatusCode::CONFLICT);
    assert_eq!(session.info()["controller"], "desk");
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn commands_check_their_preconditions_after_the_session() {
    let (_root, app) = fixture(true);
    let id = "a".repeat(32);
    let create = json!({"id":id,"general":true}).to_string();
    request(app.clone(), "POST", "/v1/sessions", &create).await;
    let commands = format!("/v1/sessions/{id}/commands");
    // a newer title fails a command that expected the one before it.
    let stale = json!({"type":"meta.change","title":"","expect":{"title":{"text":"other","client":"test"}}});
    let response = request(app.clone(), "POST", &commands, &stale.to_string()).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    // an interrupt names its turn or none: an empty one is no precondition.
    let empty = json!({"type":"turn.interrupt","expect":{"turn":""}}).to_string();
    let response = request(app.clone(), "POST", &commands, &empty).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    for invalid in [
        json!({"type":"turn.interrupt","expect":{"turn":"t","last_input":null},"expected_incarnation":"inc"}),
        json!({"type":"turn.interrupt","expect":{"turn":"t","last_input":""},"expected_incarnation":"inc"}),
        json!({"type":"turn.interrupt","expect":{"turn":"t","last_input":"i"}}),
        json!({"type":"turn.interrupt","expect":{"turn":"t","last_input":"i"},"expected_incarnation":"inc","take_control":true}),
        json!({"type":"turn.interrupt","expect":{"turn":"t","last_input":"i"},"expected_incarnation":"inc","stop_children":{"incarnation":"inc","children":[]}}),
        json!({"type":"turn.interrupt","expected_incarnation":"inc"}),
        json!({"type":"turn.interrupt","expected_incarnation":"inc","expect":{"turn":""}}),
        json!({"type":"turn.interrupt","expected_incarnation":null,"expect":{"turn":"A"}}),
        json!({"type":"turn.interrupt","expected_incarnation":"inc","expect":{"turn":"A"},
            "stop_children":{"incarnation":"inc","children":[]}}),
        json!({"type":"turn.interrupt","take_control":true}),
        json!({"type":"turn.interrupt","take_control":true,"expect":{"turn":""}}),
        json!({"type":"turn.interrupt","take_control":true,"expect":{"turn":"A"},
            "stop_children":{"incarnation":"parent","children":[]}}),
    ] {
        let response = request(app.clone(), "POST", &commands, &invalid.to_string()).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{invalid}");
    }
    let any = r#"{"type":"turn.interrupt"}"#;
    let response = request(app.clone(), "POST", &commands, any).await;
    assert_eq!(response.status(), StatusCode::OK);
    // an unknown session answers 404 before its body is read as a command.
    let unknown = format!("/v1/sessions/{}/commands", "b".repeat(32));
    let response = request(app.clone(), "POST", &unknown, "not json").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn a_guarded_title_save_returns_the_edit_it_committed() {
    let (_root, app) = fixture(true);
    let id = "a".repeat(32);
    let create = json!({"id":id,"general":true}).to_string();
    request(app.clone(), "POST", "/v1/sessions", &create).await;
    let commands = format!("/v1/sessions/{id}/commands");
    let save = |change: Value| {
        let (app, commands) = (app.clone(), commands.clone());
        async move { request(app, "POST", &commands, &change.to_string()).await }
    };

    let malformed = save(json!({"type":"meta.change","title":"ignored","expect":{}})).await;
    assert_eq!(malformed.status(), StatusCode::BAD_REQUEST);
    let first = json!({"type":"meta.change","title":"First","expect":{"title":null}});
    let accepted = save(first.clone()).await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let accepted = value(accepted).await;
    let title = &accepted["title_edit"]["title"];
    assert_eq!(accepted["title_edit"]["seq"], accepted["seq"]);
    assert_eq!(title["text"], "First");
    assert_eq!(title["client"], "test");
    assert!(!title["time"].is_null());

    let stale = save(first).await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    let listed = value(request(app.clone(), "GET", "/v1/sessions", "").await).await;
    assert_eq!(&listed[0]["meta"]["title"], title);
    assert_eq!(listed[0]["last_seq"], accepted["seq"]);

    let reset = save(json!({"type":"meta.change","title":"","expect":{"title":title}})).await;
    assert_eq!(reset.status(), StatusCode::OK);
    let reset = value(reset).await;
    assert_eq!(
        reset["title_edit"],
        json!({"seq":reset["seq"], "title":null})
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn meta_revisions_guard_only_the_fields_a_change_supplies() {
    let (_root, app) = fixture(true);
    let id = "a".repeat(32);
    let create = json!({"id":id,"general":true}).to_string();
    request(app.clone(), "POST", "/v1/sessions", &create).await;
    let commands = format!("/v1/sessions/{id}/commands");
    let save = |change: Value| {
        let (app, commands) = (app.clone(), commands.clone());
        async move { request(app, "POST", &commands, &change.to_string()).await }
    };
    let listed = || {
        let app = app.clone();
        async move { value(request(app, "GET", "/v1/sessions", "").await).await[0].clone() }
    };

    let a = value(save(json!({"type":"meta.change","title":"A"})).await).await;
    let seen = listed().await["meta"]["title_revision"].clone();
    assert_eq!(seen, a["seq"]);
    // a -> b -> a restores the text but not the revision.
    for title in ["B", "A"] {
        let other = save(json!({"type":"meta.change","title":title})).await;
        assert_eq!(other.status(), StatusCode::OK);
    }
    let stale = json!({"type":"meta.change","title":"C","expect":{"title_revision":seen}});
    let response = save(stale).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let stale_title = value(response).await;
    assert_eq!(stale_title["code"], "conflict");
    assert_eq!(stale_title["reason"], "title_revision_mismatch");
    assert_eq!(listed().await["meta"]["title"]["text"], "A");

    // a summary-only update ignores the title's revision.
    let summary = json!({"type":"meta.change","description":"S",
        "expect":{"title_revision":seen,"description_revision":0}});
    assert_eq!(save(summary.clone()).await.status(), StatusCode::OK);
    assert_eq!(save(summary).await.status(), StatusCode::CONFLICT);
    // a title-only update ignores the description's revision.
    let current = listed().await["meta"]["title_revision"].clone();
    let title = json!({"type":"meta.change","title":"A",
        "expect":{"title_revision":current,"description_revision":0}});
    let title = save(title).await;
    assert_eq!(title.status(), StatusCode::OK);
    let title = value(title).await;
    assert_eq!(listed().await["meta"]["title_revision"], title["seq"]);
    // a combined update with one stale field changes neither.
    let fresh = listed().await["meta"]["description_revision"].clone();
    let combined = json!({"type":"meta.change","title":"C","description":"T",
        "expect":{"title_revision":seen,"description_revision":fresh}});
    assert_eq!(save(combined).await.status(), StatusCode::CONFLICT);
    let meta = listed().await["meta"].clone();
    assert_eq!(
        (&meta["title"]["text"], &meta["description"]["text"]),
        (&json!("A"), &json!("S"))
    );

    // a replay returns the original receipt after a newer edit.
    let current = listed().await["meta"]["title_revision"].clone();
    let request_id = "c".repeat(32);
    let guarded = json!({"type":"meta.change","title":"E","request_id":request_id,
        "expect":{"title_revision":current}});
    let first = value(save(guarded.clone()).await).await;
    assert_eq!(first["title_edit"]["seq"], first["seq"]);
    assert_eq!(first["title_edit"]["title"]["text"], "E");
    let newer = value(save(json!({"type":"meta.change","title":"F"})).await).await;
    let replay = save(guarded).await;
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(value(replay).await, first);
    let after = listed().await;
    assert_eq!(after["last_seq"], newer["seq"]);
    assert_eq!(after["meta"]["title"]["text"], "F");
    let reused = json!({"type":"meta.change","title":"G","request_id":request_id,
        "expect":{"title_revision":current}});
    assert_eq!(save(reused).await.status(), StatusCode::CONFLICT);
    // a description-only replay answers its record's seq, its revision.
    let summary = json!({"type":"meta.change","description":"U","request_id":"d".repeat(32)});
    let first = value(save(summary.clone()).await).await;
    save(json!({"type":"meta.change","description":"V"})).await;
    assert_eq!(value(save(summary).await).await, first);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn a_compaction_request_reaches_the_session() {
    let (_root, app) = fixture(true);
    let id = "e".repeat(32);
    let create = json!({"id":id,"general":true}).to_string();
    request(app.clone(), "POST", "/v1/sessions", &create).await;
    let commands = format!("/v1/sessions/{id}/commands");
    let submit = |input: Value| {
        let mut command = json!({"type":"input.submit","id":"f".repeat(32)});
        command
            .as_object_mut()
            .unwrap()
            .extend(input.as_object().unwrap().clone());
        let (app, commands) = (app.clone(), commands.clone());
        async move { request(app, "POST", &commands, &command.to_string()).await }
    };
    // the session refuses it, which proves the flag was not dropped on
    // the way: a blank ordinary input is accepted and ignored.
    let response = submit(json!({"mode":"queue","compact":true})).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(
        value(response).await["error"]
            .as_str()
            .unwrap()
            .contains("too short to compact")
    );
    let response = submit(json!({"mode":"steer","compact":true})).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = submit(json!({"mode":"queue","text":"hi","compact":true})).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = submit(json!({"mode":"queue"})).await;
    assert_eq!(response.status(), StatusCode::OK);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn a_session_reads_as_its_listing_row_without_loading() {
    let (_root, app) = fixture(true);
    let id = "c".repeat(32);
    let create = json!({"id":id,"general":true}).to_string();
    request(app.clone(), "POST", "/v1/sessions", &create).await;
    let path = format!("/v1/sessions/{id}");
    let response = request(app.clone(), "GET", &path, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let shown = value(response).await;
    let listed = value(request(app.clone(), "GET", "/v1/sessions", "").await).await;
    assert_eq!(listed[0], shown);
    assert_eq!(shown["id"], id);
    // an unloaded session answers from what its journal holds, and stays
    // unloaded.
    crate::stream::tests::unload(&app);
    let response = request(app.clone(), "GET", &path, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(app.sessions.loaded_infos(), Vec::<Value>::new());
    let unknown = format!("/v1/sessions/{}", "d".repeat(32));
    let response = request(app.clone(), "GET", &unknown, "").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let response = request(app.clone(), "GET", "/v1/sessions/bad", "").await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    app.sessions.shutdown().unwrap();
}

fn github_files_upstream() -> axum::Router {
    use axum::{Json, Router, extract::Query, http::HeaderMap, routing::get};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let pins = std::sync::Arc::new(AtomicUsize::new(0));
    Router::new()
        .route("/user", get(|| async { Json(json!({"login": "owner"})) }))
        .route("/repos/o/r/pulls/3", get(move || {
            let pins = pins.clone();
            async move {
                let head = if pins.fetch_add(1, Ordering::Relaxed) < 5 { "1" } else { "2" };
                Json(json!({"head": {"sha": head.repeat(40)}, "base": {"sha": "3".repeat(40)},
                    "changed_files": 5, "additions": 10, "deletions": 4}))
            }
        }))
        .route("/repos/o/r/pulls/3/files", get(|headers: HeaderMap, Query(q): Query<HashMap<String, String>>| async move {
            assert_eq!(headers["authorization"], "Bearer fixture-token");
            assert_eq!(q["per_page"], "20");
            let patch = "@@ -1 +1 @@\n-old\n+new";
            if q["page"] == "1" {
                ([("link", "<https://example.invalid/?page=2>; rel=\"next\"")], Json(json!([
                    {"filename":"new.txt","previous_filename":"old.txt","status":"renamed","additions":1,"deletions":1,"patch":patch,"raw_url":"not returned"},
                    {"filename":"image.png","status":"added","additions":0,"deletions":0},
                    {"filename":"large.txt","status":"modified","additions":8,"deletions":3,"patch":"é".repeat(16_385)},
                    {"filename":"limit.txt","status":"modified","additions":1,"deletions":0,"patch":"é".repeat(16_384)}
                ])))
            } else {
                assert_eq!(q["page"], "2");
                ([("link", "<https://example.invalid/?page=1>; rel=\"prev\"")], Json(json!([
                    {"filename":"empty.txt","status":"removed","additions":0,"deletions":0,"patch":""}
                ])))
            }
        }))
}

#[tokio::test]
async fn github_label_catalog_route() {
    use axum::{Json, Router, routing::get};
    let upstream = Router::new()
        .route("/user", get(|| async { Json(json!({"login":"octo"})) }))
        .route(
            "/repos/o/r/labels",
            get(|| async { Json(json!([{"name":"bug","color":"ab1234","description":null}])) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let upstream = tokio::spawn(async { axum::serve(listener, upstream).await.unwrap() });
    let (root, mut app) = fixture(false);
    private_file(
        &root.path().join("home/github.json"),
        &json!({"api_url":api_url,"token":"fixture-token","repositories":["o/r"]}),
    );
    let path = "/v1/github/repos/o/r/labels";
    assert_eq!(
        request(app.clone(), "GET", path, "").await.status(),
        StatusCode::UNAUTHORIZED
    );
    app.trusted = true;
    for bad in ["", "0", "bad", "4294967296"] {
        assert_eq!(
            request(app.clone(), "GET", &format!("{path}?page={bad}"), "")
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        request(app.clone(), "GET", "/v1/github/repos/o/other/labels", "")
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let response = request(app, "GET", path, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        value(response).await,
        json!({"labels":[{"name":"bug","color":"ab1234","description":null}],"next_page":null})
    );
    upstream.abort();
}

#[tokio::test]
async fn github_pull_files_pages_and_bounds_patches() {
    let upstream = github_files_upstream();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let upstream = tokio::spawn(async { axum::serve(listener, upstream).await.unwrap() });
    let (root, mut app) = fixture(false);
    private_file(
        &root.path().join("home/github.json"),
        &json!({
            "api_url": api_url, "token": "fixture-token", "repositories": ["o/r"]
        }),
    );
    let path = "/v1/github/repos/o/r/pulls/3/files";
    assert_eq!(
        request(app.clone(), "GET", path, "").await.status(),
        StatusCode::UNAUTHORIZED
    );
    app.trusted = true;
    assert_eq!(
        request(
            app.clone(),
            "GET",
            "/v1/github/repos/o/other/pulls/3/files",
            ""
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    for bad in ["0", "", "bad", "4294967296"] {
        let response = request(app.clone(), "GET", &format!("{path}?page={bad}"), "").await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "page={bad}");
    }
    let response = request(app.clone(), "GET", path, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let first = value(response).await;
    assert_eq!(first["repository"], "o/r");
    assert_eq!(first["number"], 3);
    assert_eq!(first["page"], 1);
    assert_eq!(first["next"], 2);
    assert_eq!(first["head_sha"], "1".repeat(40));
    assert_eq!(first["base_sha"], "3".repeat(40));
    assert_eq!(first["changed_files"], 5);
    assert_eq!(first["additions"], 10);
    assert_eq!(first["deletions"], 4);
    assert_eq!(
        first["items"][0],
        json!({
            "path":"new.txt","previous_path":"old.txt","status":"renamed","additions":1,"deletions":1,
            "patch":"@@ -1 +1 @@\n-old\n+new","patch_state":"available"
        })
    );
    let files = first["items"].as_array().unwrap();
    assert_eq!(files.len(), 4);
    assert_eq!(files[1]["path"], "image.png");
    assert_eq!(files[1]["patch_state"], "unavailable");
    assert!(files[1]["previous_path"].is_null());
    assert!(files[1]["patch"].is_null());
    assert_eq!(files[2]["patch_state"], "too_large");
    assert!(files[2]["patch"].is_null());
    assert_eq!(files[3]["patch"].as_str().unwrap().len(), 32 << 10);
    let second = value(request(app.clone(), "GET", &format!("{path}?page=2"), "").await).await;
    assert_eq!(second["page"], 2);
    assert!(second["next"].is_null());
    assert_eq!(second["items"][0]["path"], "empty.txt");
    assert_eq!(second["items"][0]["patch_state"], "unavailable");
    let moved = request(app.clone(), "GET", path, "").await;
    assert_eq!(moved.status(), StatusCode::CONFLICT);
    upstream.abort();
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn github_warm_pulls_disabled_has_a_fallback_reason() {
    let (_root, app) = fixture(true);
    private_file(
        &app.config.config_dir.join("github.json"),
        &json!({"repositories":["o/r"], "warm_pull_requests_per_hour":0}),
    );
    let response = request(app.clone(), "GET", "/v1/github/repos/o/r/pulls?warm=1", "").await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = value(response).await;
    assert_eq!(body["code"], "unavailable");
    assert_eq!(body["reason"], "github_warm_pulls_disabled");
    app.sessions.shutdown().unwrap();
}

pub(crate) fn fixture(trusted: bool) -> (tempfile::TempDir, App) {
    fixture_for_owner(trusted, crate::identity::synthetic())
}

fn fixture_for_owner(trusted: bool, owner: ev_protocol::OwnerDomain) -> (tempfile::TempDir, App) {
    let root = tempfile::tempdir().unwrap();
    let config = crate::Config::new(
        root.path().join("state"),
        root.path().join("home"),
        root.path().into(),
    );
    let (shutdown, _) = tokio::sync::watch::channel(false);
    // the server makes its state directory private before composing an app,
    // and the notification writer requires it.
    ev_store::fs::private_dir(&config.state_dir).unwrap();
    let mut app = crate::make_app(config, "secret".into(), shutdown, owner).unwrap();
    app.trusted = trusted;
    (root, app)
}
fn unix_now() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    i64::try_from(now.as_secs()).unwrap()
}

async fn request(app: App, method: &str, path: &str, body: &str) -> Response {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("X-Ev-Client", "test")
        .body(Body::from(body.to_owned()))
        .unwrap();
    crate::router(app).oneshot(request).await.unwrap()
}
/// A request from the network, with the server's token.
async fn remote_request(app: App, method: &str, path: &str) -> Response {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header("X-Ev-Client", "test")
        .header("Authorization", "Bearer secret")
        .body(Body::empty())
        .unwrap();
    crate::router(app).oneshot(request).await.unwrap()
}
async fn value(response: Response) -> Value {
    serde_json::from_slice(&to_bytes(response.into_body(), 1 << 20).await.unwrap()).unwrap()
}
#[tokio::test(flavor = "multi_thread")]
async fn only_the_servers_own_machine_lists_its_pools() {
    // a pool whose settings fail runs no check, so nothing reaches a
    // real cluster.
    let settings =
        json!({"compute": {"old": {"provider": "podman", "context": "kind-ev"}}}).to_string();
    let (root, local) = fixture(true);
    std::fs::create_dir_all(root.path().join("home")).unwrap();
    std::fs::write(root.path().join("home/settings.json"), &settings).unwrap();
    let response = request(local.clone(), "GET", "/v1/compute-pools?refresh=1", "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let listed = value(response).await;
    assert_eq!(listed["pools"][0]["name"], "old");
    assert_eq!(listed["pools"][0]["context"], "kind-ev");
    assert_eq!(
        listed["pools"][0]["status"],
        "settings compute.old.provider must be kubernetes, docker, or ssh"
    );
    local.sessions.shutdown().unwrap();

    let (_root, remote) = fixture(false);
    let listing = Request::builder()
        .uri("/v1/compute-pools")
        .header("X-Ev-Client", "test")
        .header("Authorization", "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let response = crate::router(remote.clone())
        .oneshot(listing)
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    remote.sessions.shutdown().unwrap();
}

/// A network caller copies no server files into a volume, neither
/// as a directory nor as a Git repository at a local path.
#[tokio::test(flavor = "multi_thread")]
async fn network_callers_may_not_copy_server_repositories() {
    let (_root, remote) = fixture(false);
    for input in [
        json!({"name":"x","directory":"/etc"}),
        json!({"name":"x","repository":"/Users/someone/private","branch":"main"}),
        json!({"name":"x","repository":"FILE:///Users/someone/private","branch":"main"}),
    ] {
        let body = json!({"id":"0123456789abcdef0123456789abcdef","inputs":[input],
            "settings":{"provider":"codex","model":"m","permissions":"ask"}});
        let request = Request::builder()
            .method("POST")
            .uri("/v1/volume-sessions")
            .header("X-Ev-Client", "test")
            .header("Authorization", "Bearer secret")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = crate::router(remote.clone())
            .oneshot(request)
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{input}");
    }
    remote.sessions.shutdown().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn network_callers_may_name_or_choose_only_listed_pools() {
    let (root, app) = fixture(false);
    let home = root.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    // limits the session refuses, so a placed pod stops before it
    // reaches a cluster.
    std::fs::write(
        home.join("settings.json"),
        json!({"compute": {"kind-ev": {"cpu": "two cpus"},
            "gpu": {"context": "kind-ev", "cpu": "two cpus",
                "labels": {"accelerator": "l4"}}}})
        .to_string(),
    )
    .unwrap();
    let create = |pod: Value| {
        let body = json!({"id":"0123456789abcdef0123456789abcdef","inputs":[],
            "pod":pod,
            "settings":{"provider":"codex","model":"m","permissions":"ask"}});
        Request::builder()
            .method("POST")
            .uri("/v1/volume-sessions")
            .header("X-Ev-Client", "test")
            .header("Authorization", "Bearer secret")
            .body(Body::from(body.to_string()))
            .unwrap()
    };
    let outcome = |pod: Value| {
        let app = app.clone();
        let request = create(pod);
        async move {
            let response = crate::router(app).oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
            let last: Value = serde_json::from_slice(
                bytes
                    .split(|b| *b == b'\n')
                    .rfind(|line| !line.is_empty())
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(last["type"], "error", "{last}");
            last
        }
    };
    // a listed pool is placed from its own settings.
    for (listed, key) in [("kind-ev", "compute.kind-ev"), ("gpu", "compute.gpu")] {
        let placed = outcome(json!({"context":listed})).await;
        assert_eq!(
            placed["message"],
            format!("settings {key}.cpu must be a Kubernetes quantity such as 2 or 4Gi"),
            "{placed}"
        );
    }
    // a context only a pool names is not itself a pool.
    let refused = outcome(json!({"context":"kind-other"})).await;
    assert_eq!(refused["code"], "forbidden", "{refused}");
    assert_eq!(
        refused["message"],
        "list kind-other under compute in the server's settings to run pods there"
    );
    assert_eq!(outcome(json!({"context":""})).await["code"], "invalid");
    // labels choose among listed pools only, the first by name.
    for (on, name, key) in [
        (json!({"accelerator":"l4"}), "gpu", "compute.gpu"),
        (json!({"provider":"kubernetes"}), "gpu", "compute.gpu"),
        (json!({"pool":"kind-ev"}), "kind-ev", "compute.kind-ev"),
    ] {
        let chosen = outcome(json!({"on":on})).await;
        assert_eq!(
            chosen["message"],
            format!(
                "--on chose pool {name}: settings {key}.cpu must be a Kubernetes quantity such as 2 or 4Gi"
            ),
            "{on}"
        );
    }
    let unmatched = outcome(json!({"on":{"accelerator":"t4"}})).await;
    assert_eq!(
        unmatched["message"],
        "no pool matches --on accelerator=t4:\n  gpu: accelerator is l4, not t4\n  kind-ev: accelerator is not set"
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn info_advertises_route_capabilities() {
    let (_root, local) = fixture(true);
    let info = value(request(local.clone(), "GET", "/v1/info", "").await).await;
    let capabilities = info["capabilities"].as_array().unwrap();
    assert!(capabilities.contains(&json!("session-inputs-v3")), "{info}");
    assert!(capabilities.contains(&json!("session-page-v1")), "{info}");
    assert!(
        capabilities.contains(&json!("conditional-file-read-v1")),
        "{info}"
    );
    local.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn remote_auth_refuses_browser_and_wrong_token() {
    let (_root, app) = fixture(false);
    let response = request(app.clone(), "GET", "/v1/info", "").await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let request = Request::builder()
        .uri("/v1/info")
        .header("Authorization", "Bearer secret")
        .header("Origin", "https://example.com")
        .body(Body::empty())
        .unwrap();
    let response = crate::router(app.clone()).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let request = Request::builder()
        .method("POST")
        .uri("/v1/shutdown")
        .header("Authorization", "Bearer secret")
        .body(Body::empty())
        .unwrap();
    let response = crate::router(app).oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}
/// The lineage header survives the path the iOS client takes: the compact
/// view, compressed (#1562).
#[tokio::test]
async fn a_gzip_accepting_compact_stream_names_its_lineage() {
    let (root, app) = fixture(true);
    let id = "0123456789abcdef0123456789abcdef";
    let body = json!({"id":id,"cwd":root.path()}).to_string();
    assert_eq!(
        request(app.clone(), "POST", "/v1/sessions", &body)
            .await
            .status(),
        StatusCode::OK
    );
    let mut serve = crate::Serve {
        app: app.clone(),
        compress: true,
    };
    let request = Request::builder()
        .uri(format!("/v1/sessions/{id}/events?after=0&view=compact"))
        .header("X-Ev-Client", "test")
        .header("Accept-Encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let response = tower::Service::call(&mut serve, request).await.unwrap();
    // through the compression wrapper, which compresses only a replay
    // longer than its threshold and keeps the response's parts either way.
    assert_eq!(response.headers()["Vary"], "Accept-Encoding");
    let lineage = response.headers()["x-ev-lineage"].to_str().unwrap();
    assert_ne!(lineage, "");
    app.shutdown.send_replace(true);
}
#[tokio::test]
async fn create_claim_and_replay_preserve_cursor_contract() {
    let (root, app) = fixture(true);
    let id = "0123456789abcdef0123456789abcdef";
    let body = json!({"id":id,"cwd":root.path(),"permissions":"ask"}).to_string();
    let response = request(app.clone(), "POST", "/v1/sessions", &body).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        value(response).await
    );
    assert_eq!(claim(&app, id).await.status(), StatusCode::OK);
    let response = request(
        app.clone(),
        "GET",
        &format!("/v1/sessions/{id}/events?after=2"),
        "",
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(value(response).await["code"], "cursor");
    let response = request(
        app.clone(),
        "GET",
        &format!("/v1/sessions/{id}/events?after=0"),
        "",
    )
    .await;
    assert_eq!(response.headers()["Content-Type"], "application/x-ndjson");
    app.shutdown.send_replace(true);
    let bytes = tokio::time::timeout(
        Duration::from_secs(2),
        to_bytes(response.into_body(), 1 << 20),
    )
    .await
    .unwrap()
    .unwrap();
    let frames: Vec<Value> = bytes
        .split(|b| *b == b'\n')
        .filter(|s| !s.is_empty())
        .map(|s| serde_json::from_slice(s).unwrap())
        .collect();
    assert_eq!(frames[0]["seq"], 1);
    assert_eq!(frames[0]["type"], "session");
    assert_eq!(frames[1]["type"], "live");
    assert_eq!(frames[1]["live"]["controller"], "test");
    assert!(frames[1].get("seq").is_none());
}
#[tokio::test]
async fn create_takes_each_permission_mode_and_a_command_changes_none() {
    let (root, app) = fixture(true);
    let create = async |id: String, mode: &str| {
        let body = json!({"id":id,"cwd":root.path(),"permissions":mode}).to_string();
        request(app.clone(), "POST", "/v1/sessions", &body).await
    };
    for mode in ["", "readonly", "write"] {
        let response = create("d".repeat(32), mode).await;
        // an empty mode takes the server's default.
        if mode.is_empty() {
            assert_eq!(response.status(), StatusCode::OK);
            continue;
        }
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{mode}");
        let refusal = value(response).await;
        let error = refusal["error"].as_str().unwrap();
        assert!(error.contains("read-only"), "{error}");
    }
    // the mode is fixed when the session starts: no command sets or leaves it.
    for (index, (mode, other)) in [("read-only", "full-access"), ("ask", "read-only")]
        .into_iter()
        .enumerate()
    {
        let id = index.to_string().repeat(32);
        let response = create(id.clone(), mode).await;
        assert_eq!(response.status(), StatusCode::OK, "{mode}");
        // the row names the mode beside the model, not the settings.
        let created = value(response).await;
        assert_eq!(created["permissions"], mode, "{created}");
        assert!(created.get("settings").is_none(), "{created}");
        let listed = value(request(app.clone(), "GET", "/v1/sessions", "").await).await;
        let row = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id);
        assert_eq!(row.unwrap()["permissions"], mode, "{listed}");
        assert_eq!(claim(&app, &id).await.status(), StatusCode::OK);
        let change = json!({"type":"settings.change","permissions":other}).to_string();
        let path = format!("/v1/sessions/{id}/commands");
        let response = request(app.clone(), "POST", &path, &change).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{mode}");
        let change = json!({"type":"settings.change","effort":"high"}).to_string();
        let response = request(app.clone(), "POST", &path, &change).await;
        assert_eq!(response.status(), StatusCode::OK, "{mode}");
        let events = app.sessions.get(&id).unwrap().events();
        assert_eq!(events[0]["session"]["settings"]["permissions"], mode);
        // the change of effort is the only settings record.
        let changes: Vec<_> = events.iter().filter(|e| e["type"] == "settings").collect();
        assert_eq!(changes.len(), 1);
        assert!(changes[0]["settings"].get("permissions").is_none());
    }
    // an existing id answers with the session it names and its mode. A
    // caller that asked for read-only is never handed one that can write.
    let (read_only, asks) = ("0".repeat(32), "1".repeat(32));
    let response = create(asks.clone(), "read-only").await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(value(response).await["code"], "conflict");
    for (id, mode, kept) in [
        (&asks, "ask", "ask"),
        (&asks, "", "ask"),
        (&read_only, "read-only", "read-only"),
        (&read_only, "", "read-only"),
        (&read_only, "full-access", "read-only"),
    ] {
        let response = create(id.clone(), mode).await;
        assert_eq!(response.status(), StatusCode::OK, "{mode}");
        assert_eq!(value(response).await["permissions"], kept, "{mode}");
    }
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn unknown_provider_from_observer_is_invalid_without_appending() {
    let (root, app, _) = info_fixture(&[]);
    let id = "a".repeat(32);
    let create = json!({"id":id,"cwd":root.path()}).to_string();
    let created = request(app.clone(), "POST", "/v1/sessions", &create).await;
    assert_eq!(created.status(), StatusCode::OK, "{}", value(created).await);
    assert_eq!(claim(&app, &id).await.status(), StatusCode::OK);

    let before = journal_events(&app, &id);
    let refused = crate::router(app.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/v1/sessions/{id}/commands"))
                .header("X-Ev-Client", "observer")
                .body(Body::from(
                    r#"{"type":"settings.change","provider":"nope"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = refused.status();
    let body = value(refused).await;
    assert_eq!(journal_events(&app, &id), before);
    assert_eq!(body["code"], "invalid", "{body}");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn settings_change_ignores_a_broken_machine_work_default() {
    let (root, mut app, _) = info_fixture(&[]);
    let id = "a".repeat(32);
    app.sessions
        .create(
            &id,
            root.path().to_str().unwrap(),
            vec![],
            Settings {
                provider: "codex".into(),
                model: "gpt-6.2-sol".into(),
                effort: "medium".into(),
                permissions: "read-only".into(),
            },
            None,
        )
        .unwrap();
    app.shared_mut().providers = std::sync::Arc::new(ev_provider::config::Store::new(
        app.config.config_dir.clone(),
        root.path().join("codex"),
        [("EV_EFFORT".into(), "auto".into())].into(),
    ));
    assert!(app.providers.defaults().is_err());
    assert!(app.providers.connection("codex").is_ok());
    assert_eq!(claim(&app, &id).await.status(), StatusCode::OK);
    let before = journal_events(&app, &id);
    let path = format!("/v1/sessions/{id}/commands");
    let response = request(
        app.clone(),
        "POST",
        &path,
        r#"{"type":"settings.change","effort":"high"}"#,
    )
    .await;
    let status = response.status();
    assert_eq!(status, StatusCode::OK, "{}", value(response).await);
    let after = journal_events(&app, &id);
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(after[before.len()]["settings"], json!({"effort":"high"}));
    app.sessions.shutdown().unwrap();
}

fn settings_fixture() -> (tempfile::TempDir, App) {
    use ev_provider::config::Connection;

    let (root, app, revision) = info_fixture(&[]);
    let (mut config, _) = app.providers.config().unwrap();
    config.connections.push(Connection {
        id: "claude".into(),
        name: "claude".into(),
        adapter: "claude".into(),
        models: vec![
            "claude-sonnet-5-5".into(),
            "claude-opus-5-5".into(),
            "claude-haiku-5-5".into(),
        ],
        ..Connection::default()
    });
    app.providers.save(&revision, config).unwrap();
    (root, app)
}

#[tokio::test]
async fn settings_same_provider_preserves_custom_model() {
    let (root, app) = settings_fixture();
    for (index, provider) in ["codex", ""].into_iter().enumerate() {
        let id = format!("{index:032x}");
        app.sessions
            .create(
                &id,
                root.path().to_str().unwrap(),
                vec![],
                Settings {
                    provider: provider.into(),
                    model: "custom/model-v1".into(),
                    effort: "low".into(),
                    permissions: "read-only".into(),
                },
                None,
            )
            .unwrap();
        assert_eq!(claim(&app, &id).await.status(), StatusCode::OK);
        let response = request(
            app.clone(),
            "POST",
            &format!("/v1/sessions/{id}/commands"),
            &json!({"type":"settings.change","provider":"codex","effort":"high"}).to_string(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let events = journal_events(&app, &id);
        assert_eq!(events[0]["session"]["settings"]["model"], "custom/model-v1");
        let change = &events.last().unwrap()["settings"];
        assert!(change.get("model").is_none(), "{change}");
        assert_eq!(change["effort"], "high");
    }
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn malformed_model_is_refused_for_create_and_settings_change() {
    let (_root, app) = settings_fixture();
    let id = "f".repeat(32);
    let create = json!({"id":id,"provider":"codex","model":"custom/model-v1","effort":"low"});
    let response = request(app.clone(), "POST", "/v1/sessions", &create.to_string()).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(claim(&app, &id).await.status(), StatusCode::OK);
    let before = journal_events(&app, &id);
    for (index, model) in [" ".to_owned(), "bad\nmodel".to_owned(), "a".repeat(513)]
        .into_iter()
        .enumerate()
    {
        let body =
            json!({"id":format!("{index:032x}"),"provider":"codex","model":model,"effort":"low"});
        let response = request(app.clone(), "POST", "/v1/sessions", &body.to_string()).await;
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "create {model:?}"
        );
        let change = json!({"type":"settings.change","model":model});
        let response = request(
            app.clone(),
            "POST",
            &format!("/v1/sessions/{id}/commands"),
            &change.to_string(),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "change {model:?}"
        );
        assert_eq!(journal_events(&app, &id), before);
    }
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn create_checks_the_target_models_effort() {
    let (_root, app) = settings_fixture();
    for (index, effort, expected) in [
        (0, "minimal", StatusCode::BAD_REQUEST),
        (1, "max", StatusCode::OK),
    ] {
        let id = format!("{index:032x}");
        let body = json!({"id":id,"provider":"claude","model":"claude-sonnet-5-5","effort":effort});
        let response = request(app.clone(), "POST", "/v1/sessions", &body.to_string()).await;
        assert_eq!(response.status(), expected, "{effort}");
    }
    let alias = json!({"id":"b".repeat(32),"provider":"claude","model":"sonnet","effort":"low"});
    let response = request(app.clone(), "POST", "/v1/sessions", &alias.to_string()).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let (mut config, revision) = app.providers.config().unwrap();
    config.defaults.work.effort = "minimal".into();
    app.providers.save(&revision, config).unwrap();
    let inherited = json!({"id":"c".repeat(32),"provider":"claude"});
    let response = request(app.clone(), "POST", "/v1/sessions", &inherited.to_string()).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let custom =
        json!({"id":"d".repeat(32),"provider":"codex","model":"custom-model","effort":"high"});
    let response = request(app.clone(), "POST", "/v1/sessions", &custom.to_string()).await;
    assert_eq!(response.status(), StatusCode::OK);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn create_retry_survives_removed_provider() {
    let (_root, app) = settings_fixture();
    let project = ev_protocol::WorkProject {
        archived: false,
        id: "f".repeat(32),
        name: "retry".into(),
        description: None,
    };
    app.sessions
        .work_projects()
        .unwrap()
        .put(project.clone(), None)
        .unwrap();
    let requests = [
        json!({"id":"1".repeat(32),"provider":"claude","model":"claude-sonnet-5-5","effort":"low"}),
        json!({"id":"2".repeat(32),"provider":"claude","model":"claude-sonnet-5-5","effort":"low","general":true}),
        json!({"id":"3".repeat(32),"provider":"claude","model":"claude-sonnet-5-5","effort":"low","project_id":project.id}),
    ];
    for body in &requests {
        let response = request(app.clone(), "POST", "/v1/sessions", &body.to_string()).await;
        assert_eq!(response.status(), StatusCode::OK, "{body}");
    }
    let (mut config, revision) = app.providers.config().unwrap();
    config.connections.retain(|c| c.id != "claude");
    app.providers.save(&revision, config).unwrap();
    let unloaded = app.sessions.unload_idle(Duration::ZERO);
    for body in &requests {
        assert!(
            unloaded
                .iter()
                .any(|id| Some(id.as_str()) == body["id"].as_str())
        );
    }
    for body in &requests {
        let response = request(app.clone(), "POST", "/v1/sessions", &body.to_string()).await;
        assert_eq!(response.status(), StatusCode::OK, "{body}");
        let mut restricted = body.clone();
        restricted["permissions"] = json!("read-only");
        let response = request(app.clone(), "POST", "/v1/sessions", &restricted.to_string()).await;
        assert_eq!(response.status(), StatusCode::CONFLICT, "{restricted}");
    }
    let mut collision = requests[0].clone();
    collision["general"] = json!(true);
    let response = request(app.clone(), "POST", "/v1/sessions", &collision.to_string()).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let mut other_project = requests[2].clone();
    other_project["project_id"] = json!("e".repeat(32));
    let response = request(
        app.clone(),
        "POST",
        "/v1/sessions",
        &other_project.to_string(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the table runs every command shape through one HTTP fixture"
)]
async fn settings_change_checks_the_target_models_effort_before_appending() {
    // an offline catalog with provider fallback choices and a model override.
    let (root, app) = settings_fixture();
    let cases = [
        // a single switch can repair either legacy effort.
        (
            "codex",
            "custom",
            "",
            json!({"provider":"claude", "model":"claude-sonnet-5-5", "effort":"medium"}),
            None,
        ),
        (
            "codex",
            "custom",
            "minimal",
            json!({"provider":"claude", "model":"claude-sonnet-5-5", "effort":"medium"}),
            None,
        ),
        (
            "codex",
            "custom",
            "medium",
            json!({"model":"gpt-6.2-sol"}),
            None,
        ),
        (
            "codex",
            "custom",
            "unsupported",
            json!({"model":"gpt-6.2-sol"}),
            Some(("gpt-6.2-sol", "low, medium, high, xhigh, max")),
        ),
        (
            "codex",
            "gpt-6.2-sol",
            "medium",
            json!({"effort":"max"}),
            None,
        ),
        (
            "codex",
            "gpt-6.2-sol",
            "medium",
            json!({"effort":"unsupported"}),
            Some(("gpt-6.2-sol", "low, medium, high, xhigh, max")),
        ),
        // provider-only uses the resolved default model, not the source model.
        (
            "codex",
            "custom",
            "",
            json!({"provider":"claude"}),
            Some(("claude-sonnet-5-5", "low, medium, high, xhigh, max")),
        ),
        (
            "codex",
            "custom",
            "medium",
            json!({"provider":"claude"}),
            None,
        ),
        (
            "codex",
            "custom",
            "minimal",
            json!({"provider":"claude"}),
            Some(("claude-sonnet-5-5", "low, medium, high, xhigh, max")),
        ),
        (
            "codex",
            "custom",
            "medium",
            json!({"provider":"claude", "model":"claude-sonnet-5-5", "effort":"minimal"}),
            Some(("claude-sonnet-5-5", "low, medium, high, xhigh, max")),
        ),
        (
            "codex",
            "custom",
            "minimal",
            json!({"model":"gpt-6.2-sol"}),
            None,
        ),
        (
            "claude",
            "claude-sonnet-5-5",
            "medium",
            json!({"effort":"max"}),
            None,
        ),
    ];
    // collect mismatches so the regression run exercises all command shapes.
    let mut mismatches = Vec::new();
    for (index, (provider, model, effort, mut change, refusal)) in cases.into_iter().enumerate() {
        let id = format!("{index:032x}");
        app.sessions
            .create(
                &id,
                root.path().to_str().unwrap(),
                vec![],
                Settings {
                    provider: provider.into(),
                    model: model.into(),
                    effort: effort.into(),
                    permissions: "read-only".into(),
                },
                None,
            )
            .unwrap();
        assert_eq!(claim(&app, &id).await.status(), StatusCode::OK);
        let before = journal_events(&app, &id);
        change["type"] = json!("settings.change");
        let response = request(
            app.clone(),
            "POST",
            &format!("/v1/sessions/{id}/commands"),
            &change.to_string(),
        )
        .await;
        let status = response.status();
        let after = journal_events(&app, &id);
        if let Some((target, allowed)) = refusal {
            if status != StatusCode::BAD_REQUEST || before != after {
                mismatches.push(format!(
                    "{change}: expected 400 and no append, got {status} and {} new events",
                    after.len() - before.len()
                ));
            } else {
                let body = value(response).await;
                assert_eq!(body["code"], "invalid");
                let error = body["error"].as_str().unwrap();
                assert!(error.contains(target) && error.contains(allowed), "{error}");
            }
        } else {
            assert_eq!(status, StatusCode::OK, "{change}");
            assert_eq!(after.len(), before.len() + 1, "{change}");
            assert_eq!(after[before.len()]["type"], "settings");
            let mut change = change.as_object().unwrap().clone();
            change.remove("type");
            if change.contains_key("provider") && !change.contains_key("model") {
                change.insert("model".into(), json!("claude-sonnet-5-5"));
            }
            assert_eq!(after[before.len()]["settings"], Value::Object(change));
        }
    }
    app.sessions.shutdown().unwrap();
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[tokio::test]
async fn settings_changes_reach_the_next_claude_turn() {
    use std::{collections::BTreeMap, fs, os::unix::fs::PermissionsExt, sync::Arc, time::Duration};

    let (root, mut app) = settings_fixture();
    // use the saved catalog with a private runtime environment and auth directory.
    let mut config = ev_session::Config::new(app.config.state_dir.join("sessions"));
    config.user_home = root.path().into();
    config.config_directory.clone_from(&app.config.config_dir);
    config.provider = Arc::new(ev_provider::Factory {
        home: config.config_directory.clone(),
        codex_home: root.path().join("codex"),
        environment: BTreeMap::new(),
        version: app.config.build.clone(),
    });
    app.shared_mut().sessions = Arc::new(ev_session::Manager::open(config).unwrap());

    let claude = root.path().join("claude");
    fs::write(
        &claude,
        include_str!("../../tests/fixtures/claude-settings.sh"),
    )
    .unwrap();
    fs::set_permissions(claude, fs::Permissions::from_mode(0o700)).unwrap();
    let id = "a".repeat(32);
    let session = app
        .sessions
        .create(
            &id,
            root.path().to_str().unwrap(),
            vec![format!("PATH={}", root.path().display())],
            Settings {
                provider: "codex".into(),
                model: "gpt-6.2-sol".into(),
                effort: "low".into(),
                permissions: "read-only".into(),
            },
            None,
        )
        .unwrap();

    let path = format!("/v1/sessions/{id}/commands");
    let command = |body: Value| {
        let app = app.clone();
        let path = &path;
        async move {
            let response = request(app, "POST", path, &body.to_string()).await;
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "{}",
                value(response).await
            );
        }
    };
    let events = session.subscribe(session.last_seq()).unwrap();
    let turn_end = || async {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = events.receiver.recv_async().await.unwrap();
                if event["type"] == "turn.end" {
                    return event["turn_end"].clone();
                }
            }
        })
        .await
        .expect("Claude turn did not end")
    };
    command(json!({"type":"control.claim"})).await;
    command(json!({"type":"settings.change","provider":"claude","model":"claude-opus-5-5","effort":"high"})).await;
    command(json!({"type":"input.submit","id":"b".repeat(32),"mode":"queue","text":"first"})).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !root.path().join("started").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Claude did not start: {:?}", session.events()));
    let turn = session.info()["turn"].clone();
    assert_ne!(turn, "");

    command(json!({"type":"settings.change","model":"claude-haiku-5-5","effort":"medium"})).await;
    // a steer triggers a second Claude process in the same turn.
    command(json!({"type":"input.submit","id":"c".repeat(32),"mode":"steer","text":"continue","turn":turn})).await;
    fs::write(root.path().join("release"), "").unwrap();
    let first = turn_end().await;
    assert_eq!(first["id"], turn);
    assert_eq!(first["status"], "done", "{first}");
    let launches = || fs::read_to_string(root.path().join("launches")).unwrap();
    assert_eq!(launches(), "claude-opus-5-5 high\nclaude-opus-5-5 high\n");

    command(json!({"type":"input.submit","id":"d".repeat(32),"mode":"queue","text":"next"})).await;
    let next = turn_end().await;
    assert_ne!(next["id"], turn);
    assert_eq!(next["status"], "done", "{next}");
    assert_eq!(
        launches(),
        "claude-opus-5-5 high\nclaude-opus-5-5 high\nclaude-haiku-5-5 medium\n"
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn provider_only_change_rejects_an_invalid_claude_default_model() {
    check_invalid_default_model("claude", "sonnet", "claude-sonnet-5-5").await;
}

#[tokio::test]
async fn provider_only_change_rejects_a_blank_chat_default_model() {
    check_invalid_default_model("chat", " ", "custom").await;
}

async fn check_invalid_default_model(adapter: &str, invalid_model: &str, valid_model: &str) {
    let (root, mut app, revision) = info_fixture(&[]);
    let (mut config, _) = app.providers.config().unwrap();
    config.connections.push(ev_provider::config::Connection {
        id: adapter.into(),
        name: adapter.into(),
        adapter: adapter.into(),
        models: vec![valid_model.into()],
        base_url: if adapter == "chat" {
            "https://example.com/v1".into()
        } else {
            String::new()
        },
    });
    app.providers.save(&revision, config).unwrap();
    let id = "a".repeat(32);
    let create = json!({"id":id,"model":"gpt-6.2-sol","effort":"medium"});
    assert_eq!(
        request(app.clone(), "POST", "/v1/sessions", &create.to_string())
            .await
            .status(),
        StatusCode::OK
    );
    app.shared_mut().providers = std::sync::Arc::new(ev_provider::config::Store::new(
        app.config.config_dir.clone(),
        root.path().join("codex"),
        [
            ("EV_PROVIDER".into(), adapter.into()),
            ("EV_MODEL".into(), invalid_model.into()),
        ]
        .into(),
    ));
    assert_eq!(claim(&app, &id).await.status(), StatusCode::OK);
    let before = journal_events(&app, &id);
    let path = format!("/v1/sessions/{id}/commands");
    let implicit = json!({"type":"settings.change","provider":adapter});
    let response = request(app.clone(), "POST", &path, &implicit.to_string()).await;
    let after = journal_events(&app, &id);
    assert_eq!(
        response.status(),
        StatusCode::BAD_REQUEST,
        "implicit switch appended {} events",
        after.len() - before.len()
    );
    assert_eq!(value(response).await["code"], "invalid");
    assert_eq!(after, before);

    let explicit = json!({"type":"settings.change","provider":adapter,"model":valid_model});
    let response = request(app.clone(), "POST", &path, &explicit.to_string()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let after = journal_events(&app, &id);
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(
        after[before.len()]["settings"],
        json!({"provider":adapter,"model":valid_model})
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn delayed_effort_change_checks_the_committed_model() {
    let (_root, app, _) = info_fixture(&[]);
    let id = "a".repeat(32);
    let create = json!({"id":id,"model":"custom","effort":"medium"});
    assert_eq!(
        request(app.clone(), "POST", "/v1/sessions", &create.to_string())
            .await
            .status(),
        StatusCode::OK
    );
    let path = format!("/v1/sessions/{id}/commands");
    let send = |client, body| {
        crate::router(app.clone()).oneshot(
            Request::builder()
                .method("POST")
                .uri(&path)
                .header("X-Ev-Client", client)
                .body(Body::from(body))
                .unwrap(),
        )
    };
    let claim = r#"{"type":"control.claim"}"#;
    assert_eq!(send("phone", claim).await.unwrap().status(), StatusCode::OK);
    // the phone prepares its edit while the custom model is still selected.
    let delayed = r#"{"type":"settings.change","effort":"unsupported"}"#;
    assert_eq!(send("desk", claim).await.unwrap().status(), StatusCode::OK);
    let switch = r#"{"type":"settings.change","model":"gpt-6.2-sol"}"#;
    assert_eq!(send("desk", switch).await.unwrap().status(), StatusCode::OK);
    assert_eq!(send("phone", claim).await.unwrap().status(), StatusCode::OK);
    let before = journal_events(&app, &id);
    let response = send("phone", delayed).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = value(response).await;
    assert_eq!(body["code"], "invalid");
    assert!(body["error"].as_str().unwrap().contains("gpt-6.2-sol"));
    assert_eq!(journal_events(&app, &id), before);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn coordination_identity_route_keeps_unloaded_pending_journals_passive() {
    use std::io::Write as _;
    let (root, app) = fixture(true);
    let id = "e".repeat(32);
    let body = json!({"id":id,"cwd":root.path(),"permissions":"ask"}).to_string();
    assert_eq!(
        request(app.clone(), "POST", "/v1/sessions", &body)
            .await
            .status(),
        StatusCode::OK
    );
    app.sessions.shutdown().unwrap();
    drop(app);
    let path = root
        .path()
        .join("state/sessions")
        .join(format!("{id}.jsonl"));
    let bytes = std::fs::read(&path).unwrap();
    let last: Value = serde_json::from_slice(
        bytes
            .split(|byte| *byte == b'\n')
            .rfind(|line| !line.is_empty())
            .unwrap(),
    )
    .unwrap();
    let event = json!({"seq":last["seq"].as_u64().unwrap()+1,"time":"2026-01-01T00:00:00Z","type":"input","input":{
        "id":"f".repeat(32),"text":"pending human input","mode":"queue",
    }});
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    writeln!(file, "{event}").unwrap();
    file.sync_all().unwrap();
    let before = std::fs::read(&path).unwrap();
    let config = crate::Config::new(
        root.path().join("state"),
        root.path().join("home"),
        root.path().into(),
    );
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let mut app = crate::make_app(
        config,
        "secret".into(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap();
    app.trusted = true;
    let response = request(
        app.clone(),
        "POST",
        &format!("/v1/sessions/{id}/coordination"),
        r#"{"action":"identity"}"#,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let loaded = app.sessions.loaded_infos().len();
    let after = std::fs::read(&path).unwrap();
    app.sessions.shutdown().unwrap();
    assert_eq!(loaded, 0, "read-only coordination loaded a pending owner");
    assert_eq!(
        after, before,
        "read-only coordination recovered or wrote the journal"
    );
}

#[tokio::test]
async fn coordination_routes_validate_requests_and_never_expose_raw_ledger_mutation() {
    let (root, app) = fixture(true);
    let id = "a".repeat(32);
    let body = json!({"id":id,"cwd":root.path(),"permissions":"ask"}).to_string();
    assert_eq!(
        request(app.clone(), "POST", "/v1/sessions", &body)
            .await
            .status(),
        StatusCode::OK
    );
    let path = format!("/v1/sessions/{id}/coordination");
    let identity =
        value(request(app.clone(), "POST", &path, r#"{"action":"identity"}"#).await).await;
    assert_eq!(identity["kind"], "identity");
    assert_eq!(identity["value"]["address"]["session"], id);
    let status = json!({"action":"status","member":{"session":id,"machine":"LOCAL"}}).to_string();
    let status = value(request(app.clone(), "POST", &path, &status).await).await;
    assert_eq!(status["kind"], "status");
    assert_eq!(status["value"]["active"], 0);
    assert_eq!(status["value"]["limit"], 50);
    for body in [
        json!({"action":"admit"}),
        json!({"action":"release"}),
        json!({"action":"identity","member":{"session":id}}),
        json!({"action":"reserve","request":{"parent":{"session":id,"machine":""},"child":{"session":ev_protocol::child_id(&id,"forged"),"machine":""},"call":"forged","max_active_subagents":1}}),
    ] {
        let response = request(app.clone(), "POST", &path, &body.to_string()).await;
        assert!(response.status().is_client_error());
    }
    let status = app
        .sessions
        .get(&id)
        .unwrap()
        .coordinate(
            ev_protocol::coordination::CoordinationRequest::Status {
                member: ev_protocol::peer::PeerAddress {
                    session: id,
                    machine: String::new(),
                },
            },
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
    let ev_protocol::coordination::CoordinationResponse::Status(status) = status else {
        panic!()
    };
    assert_eq!(status.active, 0);
    assert_eq!(
        status.reservations,
        [] as [ev_protocol::SubagentReservation; 0]
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn peer_routes_read_and_mail_without_loading_the_session() {
    let root = tempfile::tempdir().unwrap();
    let config = || {
        crate::Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        )
    };
    let id = "0123456789abcdef0123456789abcdef";
    let sender = "fedcba9876543210fedcba9876543210";
    {
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let mut app = crate::make_app(
            config(),
            "secret".into(),
            shutdown,
            crate::identity::synthetic(),
        )
        .unwrap();
        app.trusted = true;
        let body = json!({"id":id,"cwd":root.path(),"permissions":"ask"}).to_string();
        let response = request(app.clone(), "POST", "/v1/sessions", &body).await;
        assert_eq!(response.status(), StatusCode::OK);
        app.sessions.shutdown().unwrap();
    }
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let mut app = crate::make_app(
        config(),
        "secret".into(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap();
    app.trusted = true;
    let mail = ev_protocol::peer::Mail {
        id: ev_protocol::peer::mail_id(sender, "k", id),
        key: "k".into(),
        from: ev_protocol::peer::PeerAddress {
            machine: "laptop".into(),
            session: sender.into(),
        },
        to: ev_protocol::peer::PeerAddress {
            machine: String::new(),
            session: id.into(),
        },
        text: "status".into(),
        evidence: Vec::new(),
    };
    let path = format!("/v1/peers/{id}/mail");
    let body = json!(mail).to_string();
    let receipt = value(request(app.clone(), "POST", &path, &body).await).await;
    assert_eq!(receipt["id"], mail.id.as_str());
    assert!(receipt.get("duplicate").is_none());
    let again = value(request(app.clone(), "POST", &path, &body).await).await;
    assert_eq!(again["duplicate"], true);
    let mut changed = json!(mail);
    changed["text"] = json!("other");
    let response = request(app.clone(), "POST", &path, &changed.to_string()).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let mut extra = json!(mail);
    extra["wake"] = json!(true);
    let response = request(app.clone(), "POST", &path, &extra.to_string()).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let other = format!("/v1/peers/{sender}/mail");
    let response = request(app.clone(), "POST", &other, &body).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let page: ev_protocol::peer::PeerPage = serde_json::from_value(
        value(request(app.clone(), "GET", &format!("/v1/peers/{id}?limit=0"), "").await).await,
    )
    .unwrap();
    assert_eq!(page.session.session, id);
    assert_eq!(page.session.status, "idle");
    let list: ev_protocol::peer::PeerList = serde_json::from_value(
        value(request(app.clone(), "GET", "/v1/peers?limit=5", "").await).await,
    )
    .unwrap();
    assert_eq!(list.sessions.len(), 1);
    let response = request(app.clone(), "GET", "/v1/peers?limit=0", "").await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = request(app.clone(), "GET", &format!("/v1/peers/{sender}"), "").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // none of these routes loaded, recovered, or woke the session.
    assert_eq!(app.sessions.loaded_infos().len(), 0);
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn rejects_unknown_fields_and_tags_unchanged_listings() {
    let (_root, app) = fixture(true);
    let response = request(
        app.clone(),
        "POST",
        "/v1/sessions",
        r#"{"id":"a","typo":true}"#,
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(value(response).await["code"], "invalid");
    let response = request(app.clone(), "GET", "/v1/sessions", "").await;
    let tag = response.headers()["ETag"].clone();
    let req = Request::builder()
        .uri("/v1/sessions")
        .header("X-Ev-Client", "test")
        .header("If-None-Match", tag)
        .body(Body::empty())
        .unwrap();
    let response = crate::router(app).oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
    assert!(
        to_bytes(response.into_body(), 100)
            .await
            .unwrap()
            .is_empty()
    );
}
#[tokio::test]
async fn volume_start_survives_disconnection_before_workspace_creation() {
    use std::time::Duration;

    let (root, mut app) = fixture(true);
    app.shared_mut().transfers = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
    let held = app.transfers.acquire().await.unwrap();
    let id = "c".repeat(32);
    let source = root.path().join("input");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("sample"), "data").unwrap();
    let setup = json!({"id":id,"inputs":[{"name":"input","directory":source}]}).to_string();
    let post = || request(app.clone(), "POST", "/v1/volume-sessions", &setup);
    let first = post().await;
    assert_eq!(first.status(), StatusCode::OK);
    drop(first);
    drop(held);

    let path = format!("/v1/sessions/{id}");
    let ready = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let response = request(app.clone(), "GET", &path, "").await;
            if response.status() == StatusCode::OK {
                let info = value(response).await;
                if info["provisioning"]["ready"] == true {
                    break info;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("accepted start finishes without an observer");
    let bytes = to_bytes(post().await.into_body(), 1 << 20).await.unwrap();
    let terminal: Value =
        serde_json::from_slice(bytes.split(|b| *b == b'\n').rev().nth(1).unwrap()).unwrap();
    assert_eq!(terminal["type"], "result", "{terminal}");
    assert_eq!(terminal["result"]["volume"], ready["volume"]);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn volume_start_joins_at_capacity_and_shutdown_drains_the_queue() {
    use std::time::Duration;
    let (_root, mut app) = fixture(true);
    app.shared_mut().transfers = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let post = async |app: App, body: Value| {
        request(app, "POST", "/v1/volume-sessions", &body.to_string()).await
    };
    let mut held = Vec::new();
    for id in 0..crate::api::LONG_WORKERS {
        let response = post(app.clone(), json!({"id":format!("{id:032x}")})).await;
        assert_eq!(response.status(), StatusCode::OK);
        held.push(response);
    }
    let id = format!("{:032x}", 0);
    let joined = post(app.clone(), json!({"id":id})).await;
    assert_eq!(joined.status(), StatusCode::OK);
    let changed = post(
        app.clone(),
        json!({"id":id,"settings":{"model":"something-else"}}),
    )
    .await;
    assert_eq!(changed.status(), StatusCode::CONFLICT);
    // Route admission is exercised separately; check that even an admitted
    // observer from another trust context cannot see this job's state.
    let mut remote = app.clone();
    remote.trusted = false;
    let mismatch = crate::stream::volumes(
        &remote,
        json!({"id":id}),
        remote.environment(Vec::new()),
        false,
    );
    assert!(matches!(mismatch, Err(error) if error.status == StatusCode::CONFLICT));
    let busy = post(app.clone(), json!({"id":"f".repeat(32)})).await;
    assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop(held);
    tokio::time::timeout(Duration::from_secs(5), app.volume_jobs.shutdown())
        .await
        .unwrap();
    let bytes = to_bytes(joined.into_body(), 1 << 20).await.unwrap();
    let terminal: Value =
        serde_json::from_slice(bytes.split(|b| *b == b'\n').rev().nth(1).unwrap()).unwrap();
    assert_eq!(terminal["type"], "error", "{terminal}");
    assert_eq!(terminal["status"], 503);
    assert_eq!(terminal["code"], "source_unavailable");
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn setup_failure_and_retry_change_session_etags() {
    use std::{sync::mpsc, time::Duration};
    use tokio_util::sync::CancellationToken;

    let (root, app) = fixture(true);
    let router = crate::router(app.clone());
    let id = "c".repeat(32);
    let row = format!("/v1/sessions/{id}");
    let paths = [row.as_str(), "/v1/sessions"];
    let source = root.path().join("input");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("file.txt"), "input").unwrap();
    let setup = json!({"id":id,"inputs":[{"name":"input","directory":source}],
        "settings":{"provider":"codex","model":"m","permissions":"ask"}});
    let (copying, pending) = tokio::sync::oneshot::channel();
    let (release, released) = mpsc::channel();
    let cancel = CancellationToken::new();
    let manager = app.sessions.clone();
    let attempt = setup.clone();
    let first = tokio::task::spawn_blocking(move || {
        let gate = std::sync::Mutex::new(Some((copying, released)));
        manager.create_volumes(attempt, Vec::new(), false, &cancel, &|step| {
            if step == "Creating workspace"
                && let Some((copying, released)) = gate.lock().unwrap().take()
            {
                copying.send(()).unwrap();
                if released.recv_timeout(Duration::from_secs(5)).is_ok() {
                    cancel.cancel();
                }
            }
        })
    });
    tokio::time::timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();

    let poll = async |path: &str, tag: &HeaderValue| {
        let request = Request::get(path)
            .header("X-Ev-Client", "test")
            .header(header::IF_NONE_MATCH, tag)
            .body(Body::empty())
            .unwrap();
        router.clone().oneshot(request).await.unwrap()
    };
    let check = async |tags: &mut [HeaderValue; 2], state, expected_ready, expected_error| {
        for (path, tag) in paths.into_iter().zip(tags) {
            let response = poll(path, tag).await;
            assert_eq!(response.status(), StatusCode::OK, "{path}: {state}");
            let next = response.headers()[header::ETAG].clone();
            assert_ne!(*tag, next);
            *tag = next;
            let body = value(response).await;
            let shown = if path == row { &body } else { &body[0] };
            assert_eq!(shown["id"], id);
            assert_eq!(shown["status"], state);
            assert_eq!(shown["provisioning"]["ready"], expected_ready);
            assert_eq!(shown["provisioning"]["error"].is_object(), expected_error);
            assert_eq!(poll(path, tag).await.status(), StatusCode::NOT_MODIFIED);
        }
    };
    let mut tags = [
        HeaderValue::from_static("\"cold\""),
        HeaderValue::from_static("\"cold\""),
    ];
    check(&mut tags, "provisioning", false, false).await;

    // Cancellation records a real workspace_error without a pod or KVM.
    // A typed pool refusal uses the same journal append and cache invalidation.
    release.send(()).unwrap();
    assert!(first.await.unwrap().is_err());
    check(&mut tags, "provisioning", false, true).await;

    let response = request(
        app.clone(),
        "POST",
        "/v1/volume-sessions",
        &setup.to_string(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let last = bytes.split(|b| *b == b'\n').rev().nth(1).unwrap();
    let terminal: Value = serde_json::from_slice(last).unwrap();
    assert_eq!(terminal["type"], "result", "{terminal}");
    check(&mut tags, "idle", true, false).await;
    app.sessions.shutdown().unwrap();
}

fn listing_fixture_with_pending_verdict(id: &str) -> (tempfile::TempDir, App) {
    const TURN: &str = "f1ca0000000040008000000000000000";
    let (root, mut app) = fixture(true);
    app.shared_mut().providers = std::sync::Arc::new(ev_provider::config::Store::new(
        app.config.config_dir.clone(),
        app.config.config_dir.join("codex"),
        std::collections::BTreeMap::new(),
    ));
    let (mut config, revision) = app.providers.config().unwrap();
    config.defaults.decisions.enabled = true;
    app.providers
        .save_defaults(&revision, config.defaults)
        .unwrap();

    let ended = "2025-01-01T00:00:00Z";
    let journal = [
        json!({"seq":1,"time":ended,"type":"session","session":{"id":id,"cwd":root.path()}}),
        json!({"seq":2,"time":ended,"type":"turn.start","turn_start":{"id":TURN}}),
        json!({"seq":3,"time":ended,"type":"turn.end","turn_end":{"id":TURN,"status":"done"}}),
    ]
    .map(|record| format!("{record}\n"));
    std::fs::write(
        app.config.state_dir.join(format!("sessions/{id}.jsonl")),
        journal.concat(),
    )
    .unwrap();
    (root, app)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_listing_answers_until_something_it_shows_changes() {
    const ID: &str = "0123456789abcdef0123456789abcdef";
    const CHECKING_ID: &str = "fedcba9876543210fedcba9876543210";
    let (root, app) = listing_fixture_with_pending_verdict(CHECKING_ID);
    let started = std::time::Instant::now();
    let wall_time = ev_protocol::Time::parse_from_rfc3339("2025-01-01T00:09:45Z").unwrap();
    let advance = |seconds| {
        let elapsed = std::time::Duration::from_secs(seconds);
        app.listing.set_time(
            started + elapsed,
            wall_time + chrono::Duration::from_std(elapsed).unwrap(),
        );
    };
    advance(0);
    let poll = |tag: &str| {
        let request = Request::builder()
            .uri("/v1/sessions")
            .header("X-Ev-Client", "test")
            .header("If-None-Match", tag)
            .body(Body::empty())
            .unwrap();
        let app = app.clone();
        async move {
            let response = crate::router(app).oneshot(request).await.unwrap();
            let status = response.status();
            let tag = response.headers()["ETag"].to_str().unwrap().to_owned();
            let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
            (status, tag, body)
        }
    };
    let check_fresh = |body: &[u8]| {
        let fresh = crate::listing::sessions(&app, true).unwrap();
        let mut expected = serde_json::to_vec(&json!(fresh)).unwrap();
        expected.push(b'\n');
        assert_eq!(body, expected);
    };
    let (status, mut tag, body) = poll("\"none\"").await;
    assert_eq!(status, StatusCode::OK);
    let rows: Vec<Value> = serde_json::from_slice(&body).unwrap();
    assert_eq!(rows[0]["id"], CHECKING_ID);
    assert_eq!(rows[0]["jev"]["verdict"], "checking");
    check_fresh(&body);
    let changes: [&dyn Fn(); 3] = [
        &|| {
            let cwd = root.path().to_str().unwrap();
            app.sessions
                .create(
                    ID,
                    cwd,
                    Vec::new(),
                    Settings {
                        permissions: "ask".into(),
                        ..Settings::default()
                    },
                    None,
                )
                .unwrap();
        },
        &|| app.sessions.get(ID).unwrap().claim("viewer").unwrap(),
        // an unloaded session lists the summary it left.
        &|| {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while app
                .sessions
                .unload_idle(std::time::Duration::ZERO)
                .is_empty()
            {
                assert!(std::time::Instant::now() < until);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        },
    ];
    for change in changes {
        assert_eq!(poll(&tag).await.0, StatusCode::NOT_MODIFIED);
        change();
        let (status, next, body) = poll(&tag).await;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(next, tag);
        check_fresh(&body);
        tag = next;
    }

    let generation = app.sessions.listing_generation();
    // cross the verdict window while the ordinary cache lifetime still stands.
    advance(10);
    assert_eq!(
        poll(&tag).await,
        (StatusCode::NOT_MODIFIED, tag.clone(), Bytes::new()),
    );
    advance(20);
    let (status, next, body) = poll(&tag).await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(next, tag);
    let rows: Vec<Value> = serde_json::from_slice(&body).unwrap();
    let checked = rows.iter().find(|row| row["id"] == CHECKING_ID).unwrap();
    assert!(checked.get("jev").is_none());
    check_fresh(&body);
    assert_eq!(app.sessions.listing_generation(), generation);
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn matches_recorded_session_http_contract() {
    let (_root, mut app) = fixture(true);
    app.shared_mut().providers = std::sync::Arc::new(ev_provider::config::Store::new(
        app.config.config_dir.clone(),
        app.config.config_dir.join("codex"),
        std::collections::BTreeMap::new(),
    ));
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("../../tests/fixtures/http-v9.json")).unwrap();
    for case in cases {
        let body = if case["body"].is_null() {
            String::new()
        } else {
            case["body"].to_string()
        };
        let req = Request::builder()
            .method(case["method"].as_str().unwrap())
            .uri(case["path"].as_str().unwrap())
            .header("X-Ev-Client", case["client"].as_str().unwrap())
            .body(Body::from(body))
            .unwrap();
        let response = crate::router(app.clone()).oneshot(req).await.unwrap();
        let status = response.status().as_u16();
        let actual = value(response).await;
        assert_eq!(
            status,
            u16::try_from(case["status"].as_u64().unwrap()).unwrap(),
            "{}: {actual}",
            case["name"]
        );
        let expected = &case["response"];
        if let Some(code) = expected.get("code") {
            assert_eq!(&actual["code"], code, "{}: {actual}", case["name"]);
        } else {
            for (key, value) in expected.as_object().unwrap() {
                assert_eq!(
                    &actual[key], value,
                    "{} field {key}: {actual}",
                    case["name"]
                );
            }
            for private in [
                "instructions",
                "instruction_sources",
                "env",
                "settings",
                "replay",
                "cache_key",
                "skills",
            ] {
                assert!(
                    actual.get(private).is_none(),
                    "{} leaked {private}",
                    case["name"]
                );
            }
        }
    }
}
use std::time::Duration;

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "exercise alias reads, committed versions, and stale saves at the HTTP boundary"
)]
async fn native_editor_accessible_paths_round_trip() {
    let (root, app) = fixture(true);
    let outside = tempfile::tempdir().unwrap();
    let _budget =
        crate::files::RelaxedHeadBudget::for_root(&outside.path().canonicalize().unwrap());
    std::fs::create_dir(root.path().join("work")).unwrap();
    std::fs::write(outside.path().join("note"), "before").unwrap();
    std::fs::write(root.path().join("parent"), "before").unwrap();
    std::fs::create_dir(root.path().join("work/.git")).unwrap();
    std::fs::write(root.path().join("work/.git/fixture"), "before").unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["add", "note"],
        vec![
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "baseline",
        ],
    ] {
        assert!(
            std::process::Command::new("git")
                .args(args)
                .current_dir(outside.path())
                .status()
                .unwrap()
                .success()
        );
    }
    std::os::unix::fs::symlink(outside.path().join("note"), root.path().join("work/alias"))
        .unwrap();
    std::os::unix::fs::symlink(outside.path(), root.path().join("work/linked")).unwrap();
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let response = request(
        app.clone(),
        "POST",
        "/v1/sessions",
        &json!({"id":id,"cwd":root.path().join("work")}).to_string(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    claim(&app, id).await;
    let mut paths = vec![
        outside.path().join("note").to_string_lossy().into_owned(),
        "../parent".into(),
        "linked/note".into(),
        "alias".into(),
        ".git/fixture".into(),
        root.path().join("parent").to_string_lossy().into_owned(),
    ];
    if outside.path().join("NOTE").exists() {
        paths.push(outside.path().join("NOTE").to_string_lossy().into_owned());
    }
    for path in paths {
        let url = format!("/v1/sessions/{id}/file?path={path}");
        let response = request(app.clone(), "GET", &url, "").await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{path}: {}",
            value(response).await
        );
        let mut file = value(response).await;
        assert_eq!(file["path"], path);
        if path.to_ascii_lowercase().contains("note") || path == "alias" {
            assert_eq!(file["git_head"], "before");
        }
        let original = file.clone();
        file["content"] = json!("after");
        let response = request(
            app.clone(),
            "PUT",
            &format!("/v1/sessions/{id}/file"),
            &file.to_string(),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{}",
            value(response).await
        );
        let saved = value(response).await;
        let current = value(request(app.clone(), "GET", &url, "").await).await;
        assert_eq!(saved["version"], current["version"]);
        assert_eq!(saved["path"], path);
        let response = request(
            app.clone(),
            "PUT",
            &format!("/v1/sessions/{id}/file"),
            &original.to_string(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }
    assert!(
        std::fs::symlink_metadata(root.path().join("work/alias"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        std::fs::symlink_metadata(root.path().join("work/linked"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "the file version cases share one Git baseline and counter"
)]
async fn deferred_file_head_is_bound_to_the_resolved_working_version() {
    let (root, app) = fixture(true);
    let repo = root.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir(&repo).unwrap();
    assert!(
        std::process::Command::new("sh")
            .current_dir(&repo)
            .args([
                "-ec",
                "git init -q; printf first > a; printf second > b; \
                git add a b; git -c user.name=fixture -c user.email=fixture@example.invalid \
                commit -qm baseline; printf working > a; printf working > b; printf new > untracked"
            ])
            .status()
            .unwrap()
            .success()
    );
    let alias = repo.join("alias");
    std::os::unix::fs::symlink("a", &alias).unwrap();
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    assert_eq!(
        request(
            app.clone(),
            "POST",
            "/v1/sessions",
            &json!({"id":id,"cwd":repo}).to_string()
        )
        .await
        .status(),
        StatusCode::OK
    );
    claim(&app, id).await;
    let get = |url: String, status| {
        let app = app.clone();
        async move {
            let response = request(app, "GET", &url, "").await;
            assert_eq!(response.status(), status, "{url}");
            value(response).await
        }
    };
    let url = format!("/v1/sessions/{id}/file");
    let read = |query| get(format!("{url}?{query}"), StatusCode::OK);
    let read_head = |path, file: &Value, status| {
        let version = file["head_version"].as_str().unwrap();
        get(format!("{url}/head?path={path}&version={version}"), status)
    };
    let head = |path, file: &Value| read_head(path, file, StatusCode::OK);
    let _budget = crate::files::RelaxedHeadBudget::for_root(&repo);
    let calls = || GIT_CALLS.lock().unwrap()[&repo];
    GIT_CALLS.lock().unwrap().insert(repo.clone(), 0);
    let working = read("path=alias&git_head=defer").await;
    assert_eq!(calls(), 0, "deferred read ran Git");
    assert_eq!(working["content"], "working");
    assert!(working.get("git_head").is_none());
    assert!(working.get("conditional").is_none());
    let first_check = read("path=alias&git_head=defer&known_version=").await;
    assert_eq!(first_check["conditional"], true);
    let changed_check = read("path=alias&git_head=defer&known_version=older").await;
    assert_eq!(changed_check["conditional"], true);
    let version = working["version"].as_str().unwrap();
    let conditional = format!("{url}?path=alias&git_head=defer&known_version={version}");
    assert_eq!(get(conditional.clone(), StatusCode::OK).await, Value::Null);
    assert_eq!(calls(), 0, "unchanged working check ran Git");
    let combined = get(
        format!("{url}?path=alias&known_version={version}"),
        StatusCode::OK,
    )
    .await;
    assert!(calls() > 0, "the counter must see combined reads");
    assert_eq!(working["version"], combined["version"]);
    assert!(combined.get("head_version").is_none());
    assert!(combined.get("conditional").is_none());
    assert_eq!(combined["git_head"], "first");
    assert_eq!(
        head("alias", &working).await,
        json!({"git_head": combined["git_head"]})
    );

    std::fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink("b", &alias).unwrap();
    let before = calls();
    assert_eq!(head("alias", &working).await, json!({"git_head": null}));
    assert_eq!(calls(), before, "version mismatch ran Git");
    let changed = get(conditional, StatusCode::OK).await;
    assert_ne!(changed["version"], working["version"]);
    assert_eq!(changed["content"], working["content"]);
    assert!(changed.get("git_head").is_none());
    assert_eq!(calls(), before, "changed working check ran Git");
    let retargeted = read("path=alias").await;
    assert_eq!(retargeted["content"], working["content"]);
    assert_ne!(retargeted["version"], working["version"]);
    assert_eq!(retargeted["git_head"], "second");

    // Git keys its baseline by path, even when the working inode is shared.
    std::fs::remove_file(repo.join("b")).unwrap();
    std::fs::hard_link(repo.join("a"), repo.join("b")).unwrap();
    let linked = read("path=alias&git_head=defer").await;
    assert_eq!(linked["version"], working["version"]);
    let before = calls();
    assert_eq!(head("alias", &working).await, json!({"git_head": null}));
    assert_eq!(calls(), before, "resolved path mismatch ran Git");

    let untracked = read("path=untracked&git_head=defer").await;
    assert_eq!(head("untracked", &untracked).await, json!({"git_head": ""}));
    let before = calls();
    // keep the inode, length, and mtime so only the content can invalidate HEAD.
    rewrite_preserving_mtime(&repo.join("untracked"), b"old");
    assert_eq!(
        head("untracked", &untracked).await,
        json!({"git_head": null})
    );
    assert_eq!(calls(), before, "same-length edit ran Git");

    let valid = read("path=untracked&git_head=defer").await;
    let before = calls();
    rewrite_preserving_mtime(&repo.join("untracked"), b"o\xffd");
    read_head("untracked", &valid, StatusCode::BAD_REQUEST).await;
    assert_eq!(calls(), before, "invalid UTF-8 ran Git");

    std::fs::remove_file(repo.join("untracked")).unwrap();
    let before = calls();
    read_head("untracked", &untracked, StatusCode::NOT_FOUND).await;
    assert_eq!(calls(), before, "missing file ran Git");
    GIT_CALLS.lock().unwrap().remove(&repo);
}

fn rewrite_preserving_mtime(path: &std::path::Path, content: &[u8]) {
    let file = std::fs::File::open(path).unwrap();
    let metadata = file.metadata().unwrap();
    assert_eq!(metadata.len(), content.len() as u64);
    let modified = metadata.modified().unwrap();
    std::fs::write(path, content).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(modified))
        .unwrap();
    assert_eq!(file.metadata().unwrap().modified().unwrap(), modified);
}

#[tokio::test]
async fn native_editor_search_only_directories_allow_file_access() {
    use std::os::unix::fs::PermissionsExt as _;
    let (root, app) = fixture(true);
    let ancestor = root.path().join("search");
    let parent = ancestor.join("parent");
    std::fs::create_dir_all(&parent).unwrap();
    let target = parent.join("note");
    std::fs::write(&target, "before").unwrap();
    let version = ev_session::file_version(&std::fs::metadata(&target).unwrap(), b"before");
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    assert_eq!(
        request(
            app.clone(),
            "POST",
            "/v1/sessions",
            &json!({"id":id,"cwd":root.path()}).to_string()
        )
        .await
        .status(),
        StatusCode::OK
    );
    claim(&app, id).await;
    std::fs::set_permissions(&ancestor, std::fs::Permissions::from_mode(0o111)).unwrap();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o111)).unwrap();
    let read = request(
        app.clone(),
        "GET",
        &format!("/v1/sessions/{id}/file?path={}", target.display()),
        "",
    )
    .await;
    // macOS search descriptors can sync even an unreadable parent; Linux
    // needs a readable final parent for its directory durability barrier.
    let mode = if cfg!(target_os = "macos") {
        0o300
    } else {
        0o700
    };
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(mode)).unwrap();
    let save = request(
        app.clone(),
        "PUT",
        &format!("/v1/sessions/{id}/file"),
        &json!({"path":target,"version":version,"content":"after"}).to_string(),
    )
    .await;
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::set_permissions(&ancestor, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(read.status(), StatusCode::OK, "{}", value(read).await);
    assert_eq!(value(read).await["content"], "before");
    assert_eq!(save.status(), StatusCode::OK, "{}", value(save).await);
    assert_eq!(std::fs::read_to_string(target).unwrap(), "after");
}

#[tokio::test(flavor = "multi_thread")]
async fn pod_file_http_reads_only_confined_snapshots() {
    let (root, app) = fixture(true);
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("host"), "host fixture").unwrap();
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let body = json!({"id":id,"inputs":[],"settings":{"provider":"codex","model":"m","permissions":"ask"}}).to_string();
    let response = request(app.clone(), "POST", "/v1/volume-sessions", &body).await;
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let result: Value =
        serde_json::from_slice(bytes.split(|b| *b == b'\n').rev().nth(1).unwrap()).unwrap();
    assert_eq!(result["type"], "result", "{result}");
    let cwd = std::path::PathBuf::from(result["result"]["cwd"].as_str().unwrap());
    std::fs::write(cwd.join("note"), "snapshot").unwrap();
    claim(&app, id).await;
    assert_eq!(
        request(
            app.clone(),
            "PUT",
            &format!("/v1/sessions/{id}/archive"),
            "{}"
        )
        .await
        .status(),
        StatusCode::OK
    );
    app.sessions.shutdown().unwrap();
    drop(app);
    // a closed local snapshot with pod metadata needs no container runtime.
    let path = root.path().join(format!("state/sessions/{id}.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap();
    let mut events: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    events[0]["session"]["pod"] = json!({"provider":"docker","context":"default","pool":"default","name":format!("ev-{id}"), "image":"fixture", "cpu":"1", "memory":"1Gi", "disk":"1Gi"});
    std::fs::write(
        &path,
        events
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n",
    )
    .unwrap();
    let config = crate::Config::new(
        root.path().join("state"),
        root.path().join("home"),
        root.path().into(),
    );
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let mut app = crate::make_app(
        config,
        "secret".into(),
        shutdown,
        crate::identity::synthetic(),
    )
    .unwrap();
    app.trusted = true;
    let response = request(
        app.clone(),
        "GET",
        &format!("/v1/sessions/{id}/file?path=note"),
        "",
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        value(response).await
    );
    assert_eq!(value(response).await["content"], "snapshot");
    let response = request(
        app.clone(),
        "GET",
        &format!(
            "/v1/sessions/{id}/file?path={}",
            outside.path().join("host").display()
        ),
        "",
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn a_remote_reader_can_select_one_recorded_file_patch() {
    let (root, app) = fixture(true);
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let session = format!("/v1/sessions/{id}");
    let response = request(
        app.clone(),
        "POST",
        "/v1/sessions",
        &json!({"id":id,"cwd":root.path()}).to_string(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    claim(&app, id).await;
    let name = "dir space/-résumé & +#.rs";
    std::fs::create_dir(root.path().join("dir space")).unwrap();
    std::fs::create_dir(root.path().join("dir other")).unwrap();
    for (path, content) in [
        (name, "chosen edit\n"),
        ("dir other/-résumé & +#.rs", "another edit\n"),
    ] {
        std::fs::write(root.path().join(path), "before\n").unwrap();
        let query: String = url::form_urlencoded::byte_serialize(path.as_bytes()).collect();
        let mut file = value(
            request(
                app.clone(),
                "GET",
                &format!("{session}/file?path={query}"),
                "",
            )
            .await,
        )
        .await;
        file["content"] = json!(content);
        let response = request(
            app.clone(),
            "PUT",
            &format!("{session}/file"),
            &file.to_string(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let all = value(request(app.clone(), "GET", &format!("{session}/changes"), "").await).await;
    let rows = all["files"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let selected = &rows[0];
    assert_eq!(
        selected["net"]["hunks"][0]["lines"],
        json!(["-before", "+chosen edit"])
    );
    let query: String =
        url::form_urlencoded::byte_serialize(selected["path"].as_str().unwrap().as_bytes())
            .collect();
    let mut remote = app;
    remote.trusted = false;
    let response = remote_request(
        remote.clone(),
        "GET",
        &format!("{session}/changes/file?path={query}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(value(response).await, json!({"files":[selected]}));

    let relative: String =
        url::form_urlencoded::byte_serialize("./dir space//-résumé & +#.rs".as_bytes()).collect();
    let response = remote_request(
        remote.clone(),
        "GET",
        &format!("{session}/changes/file?path={relative}"),
    )
    .await;
    assert_eq!(value(response).await, json!({"files":[selected]}));

    std::fs::write(root.path().join("unrecorded"), "present").unwrap();
    let unknown = root.path().join("unrecorded");
    let path: String =
        url::form_urlencoded::byte_serialize(unknown.as_os_str().as_encoded_bytes()).collect();
    let endpoint = format!("{session}/changes/file");
    let absent = remote_request(remote.clone(), "GET", &format!("{endpoint}?path={path}")).await;
    assert_eq!(absent.status(), StatusCode::OK);
    assert_eq!(value(absent).await, json!({"files":[]}));
    for suffix in ["", "?path="] {
        let invalid = remote_request(remote.clone(), "GET", &format!("{endpoint}{suffix}")).await;
        assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn native_editor_round_trip_rejects_stale_save() {
    let (root, app) = fixture(true);
    std::fs::write(root.path().join("note.txt"), "before\n").unwrap();
    let id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let response = request(
        app.clone(),
        "POST",
        "/v1/sessions",
        &json!({"id":id,"cwd":root.path()}).to_string(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    claim(&app, id).await;
    let response = request(
        app.clone(),
        "GET",
        &format!("/v1/sessions/{id}/file?path=note.txt"),
        "",
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut file = value(response).await;
    let original = file.clone();
    assert_eq!(file["content"], "before\n");
    file["content"] = json!("after\n");
    // response-only metadata is accepted but cannot supply the saved baseline.
    file["git_head"] = json!("untrusted submitted baseline");
    let response = request(
        app.clone(),
        "PUT",
        &format!("/v1/sessions/{id}/file"),
        &file.to_string(),
    )
    .await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        value(response).await
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("note.txt")).unwrap(),
        "after\n"
    );
    let response = request(
        app.clone(),
        "PUT",
        &format!("/v1/sessions/{id}/file"),
        &original.to_string(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let response = request(
        app.clone(),
        "GET",
        &format!("/v1/sessions/{id}/changes"),
        "",
    )
    .await;
    let full = value(response).await["files"][0].clone();
    assert_eq!(full["human_edits"], 1);
    assert!(full["net"]["hunks"].is_array());
    assert!(full.get("net_available").is_none());
    let response = request(
        app.clone(),
        "GET",
        &format!("/v1/sessions/{id}/changes?view=summary"),
        "",
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let mut expected = full;
    expected.as_object_mut().unwrap().remove("net");
    expected["net_available"] = json!(true);
    assert_eq!(value(response).await["files"][0], expected);
    // reverting an edit has known zero counts. A binary replacement has none.
    for (bytes, available) in [(b"before\n".as_slice(), true), (&[0xff], false)] {
        std::fs::write(root.path().join("note.txt"), bytes).unwrap();
        let response = request(
            app.clone(),
            "GET",
            &format!("/v1/sessions/{id}/changes?view=summary"),
            "",
        )
        .await;
        let row = &value(response).await["files"][0];
        assert_eq!(row["net_available"], available);
        assert!(row.get("net").is_none());
        if available {
            assert_eq!((&row["added"], &row["removed"]), (&json!(0), &json!(0)));
            assert_eq!(
                row["note"],
                "It changed after this session last changed it."
            );
        } else {
            assert!(row.get("added").is_none());
            assert!(row.get("removed").is_none());
            assert_eq!(row["note"], "It is not a text file now.");
        }
    }
    let response = request(app, "GET", "/v1/server/machine", "").await;
    let _: ev_client::MachineReport = serde_json::from_value(value(response).await).unwrap();
}

#[tokio::test]
async fn provider_credential_errors_are_private_and_remote_management_refused() {
    let (_root, app) = fixture(true);
    let response = request(
        app.clone(),
        "PUT",
        "/v1/providers/openrouter/credentials",
        r#"{"revision":"stale","key":"secret-do-not-echo"}"#,
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(
        !value(response)
            .await
            .to_string()
            .contains("secret-do-not-echo")
    );
    let mut remote = app;
    remote.trusted = false;
    let req = Request::builder()
        .method("PUT")
        .uri("/v1/providers/settings")
        .header("Authorization", "Bearer secret")
        .header("X-Ev-Client", "remote")
        .body(Body::from("{}".to_owned()))
        .unwrap();
    let response = crate::router(remote).oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
}

#[test]
fn idle_streams_leave_blocking_workers_available() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(2)
        .build()
        .unwrap();
    let result = runtime.block_on(async {
        let (root, app) = fixture(true);
        let id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let body = json!({"id":id,"cwd":root.path()}).to_string();
        let _ = request(app.clone(), "POST", "/v1/sessions", &body).await;
        let mut responses = Vec::new();
        for _ in 0..64 {
            match tokio::time::timeout(
                Duration::from_secs(2),
                request(app.clone(), "GET", &format!("/v1/sessions/{id}/events"), ""),
            )
            .await
            {
                Ok(response) => responses.push(response),
                Err(error) => {
                    app.shutdown.send_replace(true);
                    return Err(error.to_string());
                }
            }
        }
        let reply = tokio::time::timeout(
            Duration::from_secs(2),
            request(app.clone(), "GET", "/v1/info", ""),
        )
        .await;
        app.shutdown.send_replace(true);
        drop(responses);
        reply
            .map(|response| assert_eq!(response.status(), StatusCode::OK))
            .map_err(|error| error.to_string())
    });
    runtime.shutdown_timeout(Duration::from_secs(2));
    result.unwrap();
}

#[tokio::test]
async fn provider_mutation_keeps_settings_edit_permissions() {
    let (_root, app) = fixture(true);
    let snapshot = value(request(app.clone(), "GET", "/v1/providers/settings", "").await).await;
    let body = json!({"revision":snapshot["revision"],"config":snapshot["config"]}).to_string();
    let response = request(app.clone(), "PUT", "/v1/providers/settings", &body).await;
    assert_eq!(response.status(), StatusCode::OK);
    let snapshot = value(response).await;
    assert_eq!(snapshot["can_manage"], true);
    assert_eq!(snapshot["can_set_defaults"], true);
    let body = json!({"revision":snapshot["revision"],"defaults":snapshot["config"]["defaults"]})
        .to_string();
    let mut remote = app;
    remote.trusted = false;
    let req = Request::builder()
        .method("PUT")
        .uri("/v1/providers/defaults")
        .header("Authorization", "Bearer secret")
        .header("X-Ev-Client", "remote")
        .body(Body::from(body))
        .unwrap();
    let response = crate::router(remote).oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let snapshot = value(response).await;
    assert_eq!(snapshot["can_manage"], false);
    assert_eq!(snapshot["can_set_defaults"], true);
}

#[tokio::test]
async fn input_refuses_malformed_attachments_without_dropping_them() {
    let (root, app) = fixture(true);
    let id = "cccccccccccccccccccccccccccccccc";
    let body = json!({"id":id,"cwd":root.path()}).to_string();
    let _ = request(app.clone(), "POST", "/v1/sessions", &body).await;
    let body=json!({"type":"input.submit","id":"dddddddddddddddddddddddddddddddd","mode":"queue","text":"inspect","attachments":["broken"]}).to_string();
    let response = request(
        app.clone(),
        "POST",
        &format!("/v1/sessions/{id}/commands"),
        &body,
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(value(response).await["code"], "invalid");
    assert_eq!(app.sessions.get(id).unwrap().events().len(), 1);
}
const INFO_KEY: &str = "audit-key-do-not-echo";
const INFO_TOKEN: &str = "codex-token-do-not-echo";
/// An app whose providers are one Codex and one non-Codex connection, with
/// `environment` as the whole environment; returns the settings revision.
fn info_fixture(environment: &[(&str, &str)]) -> (tempfile::TempDir, App, String) {
    use ev_provider::config::{Assignment, Connection, Defaults, Store, WorkAssignment};
    let (root, mut app) = fixture(true);
    let environment = environment
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    app.shared_mut().providers = std::sync::Arc::new(Store::new(
        app.config.config_dir.clone(),
        root.path().join("codex"),
        environment,
    ));
    let (mut config, revision) = app.providers.config().unwrap();
    config.connections = [("codex", "codex"), ("audit", "typesafe")]
        .map(|(id, adapter)| Connection {
            id: id.into(),
            name: id.into(),
            adapter: adapter.into(),
            ..Connection::default()
        })
        .into();
    config.defaults = Defaults {
        // a blank work model falls back to the connection's default.
        work: WorkAssignment {
            connection: "codex".into(),
            effort: "low".into(),
            ..WorkAssignment::default()
        },
        decisions: Assignment {
            connection: "audit".into(),
            model: "jev-1.14.0".into(),
            enabled: true,
            budget: 20,
            ..Assignment::default()
        },
        ..Defaults::default()
    };
    let saved = app.providers.save(&revision, config).unwrap();
    let revision = saved["revision"].as_str().unwrap().to_owned();
    (root, app, revision)
}
/// `GET /v1/info`, checked to carry no fixture secret.
async fn info_now(app: &App) -> Value {
    let response = request(app.clone(), "GET", "/v1/info", "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    let text = std::str::from_utf8(&body).unwrap();
    assert!(
        !text.contains(INFO_KEY) && !text.contains(INFO_TOKEN),
        "{text}"
    );
    serde_json::from_str(text).unwrap()
}
fn provider_row(info: &Value, id: &str) -> Value {
    info["service_providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap()
        .clone()
}
fn private_file(path: &std::path::Path, value: &Value) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, value.to_string()).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}
/// Each provider row keeps its raw schema: `model_efforts` is sent even
/// when empty, which the typed client struct would hide on decode.
#[tokio::test]
async fn info_keeps_the_provider_row_schema() {
    let (_root, app, _) = info_fixture(&[]);
    let info = info_now(&app).await;
    let settings = value(request(app.clone(), "GET", "/v1/providers/settings", "").await).await;
    assert_eq!(info["service_providers"], settings["providers"]);
    assert_eq!(info["service_defaults"], settings["effective"]);
    assert_eq!(
        info["defaults"],
        json!({"provider":"codex","model":"gpt-6.1-terra","effort":"low","permissions":"full-access"})
    );
    assert!(
        info["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("goals-v2"))
    );
    let keys = |row: &Value| row.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    let common = [
        "adapter",
        "auth_configured",
        "auth_source",
        "capabilities",
        "id",
        "model_efforts",
        "models",
        "name",
        "problem",
    ];
    let codex = provider_row(&info, "codex");
    assert_eq!(
        codex["capabilities"],
        json!(["session", "text", "realtime", "transcription", "goals-v2"])
    );
    let mut codex_keys = common.to_vec();
    codex_keys.insert(4, "default_model");
    assert_eq!(keys(&codex), codex_keys);
    assert!(!codex["model_efforts"].as_object().unwrap().is_empty());
    assert_eq!(codex["default_model"], "gpt-6.1-terra");
    let audit = provider_row(&info, "audit");
    assert_eq!(keys(&audit), common);
    assert_eq!(audit["model_efforts"], json!({}));
    assert_eq!(
        (&audit["auth_configured"], &audit["auth_source"]),
        (&json!(false), &json!("unavailable"))
    );
    app.sessions.shutdown().unwrap();
}
/// Credentials that change between requests to the same router reach the
/// next answer's rows, but do not gate goals.
#[tokio::test]
async fn info_reads_credentials_on_every_request() {
    let (root, app, revision) = info_fixture(&[]);
    let audit_key = |source: &str, key: &str| {
        app.providers
            .set_auth(&revision, "audit", source, key)
            .unwrap();
    };
    audit_key("key", INFO_KEY);
    private_file(
        &root.path().join("codex").join("auth.json"),
        &json!({"tokens":{"access_token":INFO_TOKEN}}),
    );
    let signed_in = info_now(&app).await;
    assert!(
        signed_in["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("goals-v2"))
    );
    let audit = provider_row(&signed_in, "audit");
    assert_eq!(
        (
            &audit["auth_configured"],
            &audit["auth_source"],
            &audit["problem"]
        ),
        (&json!(true), &json!("key"), &json!(""))
    );
    assert_eq!(
        provider_row(&signed_in, "codex")["auth_source"],
        "subscription"
    );

    audit_key("logged-out", "");
    let logged_out = info_now(&app).await;
    assert_eq!(logged_out["capabilities"], signed_in["capabilities"]);
    assert_eq!(provider_row(&logged_out, "audit")["auth_configured"], false);

    // a record saved for another connection stays refused.
    private_file(
        &app.config.config_dir.join("provider-audit-auth.json"),
        &json!({"source":"key","adapter":"chat","destination":"","key":INFO_KEY}),
    );
    let mismatched = info_now(&app).await;
    assert_eq!(mismatched["capabilities"], signed_in["capabilities"]);
    let problem = provider_row(&mismatched, "audit")["problem"].clone();
    assert!(
        problem.as_str().unwrap().contains("another connection"),
        "{problem}"
    );

    audit_key("key", INFO_KEY);
    assert_eq!(
        info_now(&app).await["capabilities"],
        signed_in["capabilities"]
    );
    app.sessions.shutdown().unwrap();
}
/// Environment overrides reach work defaults without turning goals off.
#[tokio::test]
async fn info_applies_overrides_to_defaults_and_goals() {
    let (_root, app, revision) = info_fixture(&[("EV_ROUTINES", "off"), ("EV_EFFORT", "high")]);
    app.providers
        .set_auth(&revision, "audit", "key", INFO_KEY)
        .unwrap();
    let info = info_now(&app).await;
    assert!(
        info["capabilities"]
            .as_array()
            .unwrap()
            .contains(&json!("goals-v2"))
    );
    assert_eq!(info["defaults"]["effort"], "high");
    assert_eq!(info["service_defaults"]["work"]["effort"], "high");
    assert_eq!(info["service_defaults"]["decisions"]["enabled"], false);
    assert_eq!(provider_row(&info, "audit")["auth_configured"], true);
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn machine_and_info_expose_native_health_through_client_types() {
    let (_root, app) = fixture(true);
    let info = value(request(app.clone(), "GET", "/v1/info", "").await).await;
    let host: ev_client::Host = serde_json::from_value(info["host"].clone()).unwrap();
    assert!(host.cpus > 0);
    assert_ne!(host.arch, "");
    assert!(host.mem_total > 0);
    let response = request(app, "GET", "/v1/server/machine", "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let report: ev_client::MachineReport = serde_json::from_value(value(response).await).unwrap();
    assert_eq!(report.sessions.unwrap().len(), 0);
}
async fn record_native_provider_metrics(app: &App) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_id = format!("api-metrics-{}", address.port());
    let model = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(
            |headers: axum::http::HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                assert_eq!(headers["authorization"], "Bearer metrics-secret-do-not-echo");
                assert_eq!(body["model"], "metrics-model");
                assert!(body.to_string().contains("metrics-request-do-not-echo"));
                (
                    [("content-type", "text/event-stream")],
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"local reply\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                )
            },
        ),
    );
    let server = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
    let (mut config, revision) = app.providers.config().unwrap();
    config.connections.push(ev_provider::config::Connection {
        id: provider_id.clone(),
        name: "API metrics fixture".into(),
        adapter: "chat".into(),
        base_url: format!("http://{address}/v1"),
        models: vec!["metrics-model".into()],
    });
    let saved = app.providers.save(&revision, config).unwrap();
    app.providers
        .set_auth(
            saved["revision"].as_str().unwrap(),
            &provider_id,
            "key",
            "metrics-secret-do-not-echo",
        )
        .unwrap();
    let factory = ev_provider::Factory {
        home: app.config.config_dir.clone(),
        codex_home: app.config.config_dir.join("isolated-codex"),
        version: "test".into(),
        environment: std::collections::BTreeMap::default(),
    };
    let id = provider_id.clone();
    let result = tokio::task::spawn_blocking(move || {
        let request = ev_provider::Request {
            instructions: "metrics-request-do-not-echo".into(),
            single_attempt: true,
            ..Default::default()
        };
        let provider = factory.provider(&id, "metrics-model", "high").unwrap();
        let reply = provider
            .complete(
                &request,
                &std::sync::atomic::AtomicBool::new(false),
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(reply.message.text, "local reply");
        let cancelled = factory.provider(&id, "metrics-model", "low").unwrap();
        assert!(matches!(
            cancelled.complete(
                &request,
                &std::sync::atomic::AtomicBool::new(true),
                &mut |_| {}
            ),
            Err(ev_provider::Error::Cancelled)
        ));
    })
    .await;
    server.abort();
    let _ = server.await;
    result.unwrap();
    provider_id
}

#[tokio::test]
async fn timing_route_serves_consistent_histograms() {
    let (_root, app) = fixture(true);
    // creating a session syncs its journal in this process
    let created = request(
        app.clone(),
        "POST",
        "/v1/sessions",
        &json!({"id":"c".repeat(32),"general":true}).to_string(),
    )
    .await;
    assert_eq!(created.status(), StatusCode::OK);
    let read = |app: App| async move {
        let response = request(app, "GET", "/v1/server/timing", "").await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = value(response).await;
        // defaults would hide a missing field when decoding
        assert!(body["turn"]["model_ns"].is_u64() && body["sessions"].is_array());
        let timing: ev_protocol::timing::Timing = serde_json::from_value(body).unwrap();
        for histogram in [&timing.journal_sync, &timing.lock_wait] {
            assert_eq!(histogram.counts.len(), 24);
            assert_eq!(histogram.upper_ns.len(), 23);
            assert!(histogram.upper_ns.windows(2).all(|pair| pair[0] < pair[1]));
            assert_eq!(histogram.count, histogram.counts.iter().sum::<u64>());
        }
        timing
    };
    let first = read(app.clone()).await;
    let second = read(app).await;
    for (a, b) in [
        (&first.journal_sync, &second.journal_sync),
        (&first.lock_wait, &second.lock_wait),
    ] {
        assert!(a.counts.iter().zip(&b.counts).all(|(a, b)| a <= b));
    }
    assert!(second.journal_sync.count > 0);
}

/// An app whose request times no other test's requests reach: tests
/// share the process, and so the server's own.
fn timed_fixture() -> (tempfile::TempDir, App) {
    let (root, mut app) = fixture(true);
    app.shared_mut().requests = Box::leak(Box::new(crate::routes::Requests::new()));
    (root, app)
}
/// Requests timed so far, by route pattern.
fn timed(app: &App) -> Vec<(String, u64)> {
    app.requests
        .read()
        .into_iter()
        .map(|timing| (timing.route, timing.time.count))
        .collect()
}

#[tokio::test]
async fn a_request_is_timed_under_its_route_alone() {
    let (_root, app) = timed_fixture();
    let response = request(app.clone(), "GET", "/v1/info", "").await;
    assert_eq!(response.status(), StatusCode::OK);
    // the timing route reads what came before it, end to end
    let body = value(request(app.clone(), "GET", "/v1/server/timing", "").await).await;
    let timing: ev_protocol::timing::Timing = serde_json::from_value(body).unwrap();
    let [info] = timing.requests.as_slice() else {
        panic!("one route timed: {:?}", timing.requests);
    };
    assert_eq!(info.route, "GET /v1/info");
    assert_eq!(info.time.count, 1);
    assert_eq!(info.time.counts.iter().filter(|n| **n > 0).count(), 1);
    assert_eq!(info.time.counts.len(), 24);
    assert!(info.time.sum_ns > 0);
    assert_eq!(
        timed(&app),
        [
            ("GET /v1/info".to_owned(), 1),
            ("GET /v1/server/timing".to_owned(), 1)
        ]
    );
}

#[tokio::test]
async fn a_path_with_an_id_is_timed_under_its_pattern() {
    let (_root, app) = timed_fixture();
    let id = "d".repeat(32);
    for path in [
        format!("/v1/sessions/{id}"),
        format!("/v1/sessions/{id}/verdicts"),
        "/v1/volumes/a%2Fb".to_owned(),
    ] {
        // each fails in its handler, after the route matched
        let response = request(app.clone(), "GET", &path, "").await;
        assert_ne!(response.status(), StatusCode::OK, "{path}");
    }
    assert_eq!(
        timed(&app),
        [
            ("GET /v1/sessions/{}".to_owned(), 1),
            ("GET /v1/sessions/{}/verdicts".to_owned(), 1),
            ("GET /v1/volumes/{}".to_owned(), 1),
        ]
    );
}

#[tokio::test]
async fn unmatched_requests_are_timed_as_other() {
    let (_root, app) = timed_fixture();
    let unknown = request(app.clone(), "GET", "/v1/nothing/here", "").await;
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    let method = request(app.clone(), "DELETE", "/v1/info", "").await;
    assert_eq!(method.status(), StatusCode::METHOD_NOT_ALLOWED);
    let too_deep = request(app.clone(), "GET", "/v1/a/b/c/d/e/f/g/h/i", "").await;
    assert_eq!(too_deep.status(), StatusCode::NOT_FOUND);
    assert_eq!(timed(&app), [("other".to_owned(), 3)]);
}

#[tokio::test]
async fn a_follow_is_timed_once_at_its_head() {
    use http_body_util::BodyExt as _;
    let (root, app) = timed_fixture();
    let id = "e".repeat(32);
    let body = json!({"id":id,"cwd":root.path()}).to_string();
    let created = request(app.clone(), "POST", "/v1/sessions", &body).await;
    assert_eq!(created.status(), StatusCode::OK);
    let follows = |app: &App| {
        timed(app)
            .into_iter()
            .find(|(route, _)| route == "GET /v1/sessions/{}/events")
            .map_or(0, |(_, count)| count)
    };
    let response = request(app.clone(), "GET", &format!("/v1/sessions/{id}/events"), "").await;
    assert_eq!(response.status(), StatusCode::OK);
    // counted when its head is ready, while the stream stays open
    assert_eq!(follows(&app), 1);
    let mut body = response.into_body();
    let frame = tokio::time::timeout(Duration::from_secs(2), body.frame())
        .await
        .unwrap();
    assert!(frame.is_some_and(|frame| frame.unwrap().is_data()));
    assert_eq!(follows(&app), 1);
    app.shutdown.send_replace(true);
    tokio::time::timeout(Duration::from_secs(2), to_bytes(body, 1 << 20))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(follows(&app), 1);
}

#[tokio::test]
async fn a_compressed_stream_is_timed_before_compression() {
    // a network gzip stream holds its head until its first frame is
    // compressed; request time ends at the handler's response, before.
    let (_root, app) = timed_fixture();
    let mut serve = crate::Serve {
        app: app.clone(),
        compress: true,
    };
    let request = Request::builder()
        .uri("/v1/notifications/events")
        .header("X-Ev-Client", "test")
        .header("Accept-Encoding", "gzip")
        .body(Body::empty())
        .unwrap();
    let mut answer = std::pin::pin!(tower::Service::call(&mut serve, request));
    let follows = |app: &App| {
        timed(app)
            .into_iter()
            .find(|(route, _)| route == "GET /v1/notifications/events")
            .map_or(0, |(_, count)| count)
    };
    // polled without yielding to this runtime's one thread, the stream's
    // replay task cannot run: the poll that spawns it returns from the
    // handler and leaves compression waiting for the first frame.
    let metrics = tokio::runtime::Handle::current().metrics();
    let tasks = metrics.num_alive_tasks();
    let started = std::time::Instant::now();
    while metrics.num_alive_tasks() == tasks {
        let polled =
            std::future::poll_fn(|cx| std::task::Poll::Ready(answer.as_mut().poll(cx))).await;
        assert!(polled.is_pending());
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "no stream task"
        );
        // the handler's subscribe runs on a blocking thread
        std::thread::yield_now();
    }
    assert_eq!(follows(&app), 1, "not timed at the handler's response");
    let response = tokio::time::timeout(Duration::from_secs(2), answer)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(follows(&app), 1);
    app.shutdown.send_replace(true);
    drop(response);
    assert_eq!(follows(&app), 1);
}

#[tokio::test]
async fn provider_metrics_route_validates_windows_and_decodes_shared_schema() {
    let (_root, app) = fixture(true);
    let provider_id = record_native_provider_metrics(&app).await;
    for (window, seconds) in [("15m", 900), ("1h", 3600)] {
        let response = request(
            app.clone(),
            "GET",
            &format!("/v1/providers/metrics?window={window}"),
            "",
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let snapshot = value(response).await;
        let encoded = snapshot.to_string();
        assert!(!encoded.contains("metrics-secret-do-not-echo"));
        assert!(!encoded.contains("metrics-request-do-not-echo"));
        assert!(!encoded.contains("local reply"));
        let metrics: ev_client::ProviderMetrics = serde_json::from_value(snapshot).unwrap();
        assert_eq!(metrics.window_seconds, seconds);
        assert_eq!(metrics.coverage, "native-provider-calls");
        let rows: Vec<_> = metrics
            .rows
            .iter()
            .filter(|row| row.provider == provider_id)
            .collect();
        assert_eq!(rows.len(), 2);
        for (effort, cancelled) in [("high", 0), ("low", 1)] {
            let row = rows.iter().find(|row| row.effort == effort).unwrap();
            assert_eq!(row.model, "metrics-model");
            assert_eq!(row.calls, 1);
            assert_eq!(row.errors, 0);
            assert_eq!(row.cancelled, cancelled);
            assert_eq!(row.in_flight, 0);
            assert_eq!(row.retries, 0);
            assert_eq!(row.p50_ms.is_some(), cancelled == 0);
            assert_eq!(row.p95_ms, None, "one sample cannot establish p95");
            assert_eq!(row.p99_ms, None, "one sample cannot establish p99");
            assert_eq!(row.successes, 1 - cancelled);
            assert!(row.latency_complete);
            assert_eq!(metrics.point_seconds, 60);
            assert_eq!(row.points.len(), usize::try_from(seconds / 60 + 1).unwrap());
            let last = row.points.last().unwrap();
            assert_eq!(last.p99_ms, row.p99_ms);
            assert_eq!(last.successes, row.successes);
            assert_eq!(last.latency_complete, row.latency_complete);
            assert_eq!(last.observed_seconds, metrics.observed_seconds);
            for pair in row.points.windows(2) {
                let earlier = chrono::DateTime::parse_from_rfc3339(&pair[0].at).unwrap();
                let later = chrono::DateTime::parse_from_rfc3339(&pair[1].at).unwrap();
                assert_eq!((later - earlier).num_seconds(), 60);
            }
            assert!(
                row.points
                    .iter()
                    .all(|point| point.observed_seconds <= seconds)
            );
        }
    }
    assert_eq!(
        request(app, "GET", "/v1/providers/metrics?window=invalid", "")
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
}
#[tokio::test]
async fn a_retried_delete_still_succeeds() {
    let (_root, app) = fixture(true);
    let id = "f".repeat(32);
    let create = json!({"id":id,"general":true}).to_string();
    assert_eq!(
        request(app.clone(), "POST", "/v1/sessions", &create)
            .await
            .status(),
        StatusCode::OK
    );
    let path = format!("/v1/sessions/{id}");
    claim(&app, &id).await;
    // an unarchived session is in the wrong state, as for archive cleanup.
    let response = request(app.clone(), "DELETE", &path, "").await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(value(response).await["code"], "conflict");
    assert_eq!(
        request(app.clone(), "PUT", &format!("{path}/archive"), "")
            .await
            .status(),
        StatusCode::OK
    );
    for _ in 0..2 {
        let response = request(app.clone(), "DELETE", &path, "").await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "{}",
            value(response).await
        );
    }
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn unknown_routes_are_not_found_and_other_methods_not_allowed() {
    let (_root, app) = fixture(true);
    let id = "f".repeat(32);
    let create = json!({"id":id,"general":true}).to_string();
    request(app.clone(), "POST", "/v1/sessions", &create).await;
    for (method, path) in [
        ("POST", format!("/v1/sessions/{id}/nothing")),
        ("GET", "/v1/voice/nothing".into()),
        ("GET", "/v1/ssh/nothing".into()),
    ] {
        let response = request(app.clone(), method, &path, "").await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{method} {path}");
        assert_eq!(value(response).await["code"], "not_found");
    }
    for (method, path, allow) in [
        ("DELETE", format!("/v1/sessions/{id}/commands"), "POST"),
        ("GET", format!("/v1/sessions/{id}/commands"), "POST"),
        ("POST", "/v1/activity".into(), "GET"),
    ] {
        let response = request(app.clone(), method, &path, "").await;
        assert_eq!(
            response.status(),
            StatusCode::METHOD_NOT_ALLOWED,
            "{method} {path}"
        );
        assert_eq!(response.headers()["Allow"], allow, "{method} {path}");
        assert_eq!(value(response).await["code"], "invalid");
    }
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn network_callers_see_no_mcp_fingerprints_or_diagnostics() {
    let (root, app) = fixture(true);
    let servers = json!({"servers":{"local":{"transport":"stdio","command":"/bin/cat"}}});
    std::fs::write(root.path().join(".mcp.json"), servers.to_string()).unwrap();
    let cwd: String =
        url::form_urlencoded::byte_serialize(root.path().to_string_lossy().as_bytes()).collect();
    let path = format!("/v1/mcp-servers?cwd={cwd}");
    let local = value(request(app.clone(), "GET", &path, "").await).await;
    assert_ne!(local["servers"][0]["fingerprint"].as_str(), Some(""));
    assert!(local["servers"][0]["fingerprint"].is_string());
    let mut remote = app.clone();
    remote.trusted = false;
    let listed = value(remote_request(remote.clone(), "GET", &path).await).await;
    assert_eq!(listed["servers"][0]["name"], "local");
    assert_eq!(listed["servers"][0]["fingerprint"], "");
    // ev mcp --remote sends an empty cwd: the server's own workspace.
    let listed = value(remote_request(remote.clone(), "GET", "/v1/mcp-servers?cwd=").await).await;
    assert_eq!(listed["servers"][0]["name"], "local");
    let probe = format!("/v1/mcp-servers/probe?cwd={cwd}");
    let probe = remote_request(remote.clone(), "POST", &probe).await;
    assert_eq!(probe.status(), StatusCode::FORBIDDEN);
    // a missing workspace names its path to a local caller only.
    let missing = "/v1/mcp-servers?cwd=%2Fno%2Fsuch%2Fworkspace";
    let refused = remote_request(remote, "GET", missing).await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        value(refused).await["error"],
        "MCP configuration unavailable on the executing machine"
    );
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn a_retried_notification_action_runs_once() {
    let (_root, app) = fixture(true);
    let session = "a".repeat(32);
    let create = json!({"id":session,"general":true}).to_string();
    request(app.clone(), "POST", "/v1/sessions", &create).await;
    let slot = format!("session/{session}");
    let offer = |state: &str| ev_store::notify::Notification {
        id: slot.clone(),
        kind: "session".into(),
        state: state.into(),
        target: ev_store::notify::Target {
            session: session.clone(),
            ..ev_store::notify::Target::default()
        },
        actions: vec![ev_store::notify::Action {
            id: "retry".into(),
            label: "Retry".into(),
            effect: "retry".into(),
            text: "try again".into(),
            ..ev_store::notify::Action::default()
        }],
        ..ev_store::notify::Notification::default()
    };
    app.notifications.set(&slot, Some(offer("failed"))).unwrap();
    let key = "b".repeat(32);
    let act = |state: &str, action: &str, key: &str| {
        json!({"state":state,"action":action,"key":key}).to_string()
    };
    let route = format!("/v1/notifications/session%2F{session}/act");
    for _ in 0..2 {
        let response = request(app.clone(), "POST", &route, &act("failed", "retry", &key)).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let inputs = |app: &App| {
        app.sessions
            .get(&session)
            .unwrap()
            .events()
            .iter()
            .filter(|e| e["type"] == "input")
            .map(|e| e["input"].clone())
            .collect::<Vec<_>>()
    };
    let recorded = inputs(&app);
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0]["id"], json!(key));
    // a person chose the action, but the server wrote its text.
    assert_eq!(recorded[0]["from"], "notification");
    let reused = request(app.clone(), "POST", &route, &act("failed", "dismiss", &key)).await;
    assert_eq!(reused.status(), StatusCode::CONFLICT);
    // the slot's next state offers the same action for something else.
    app.notifications
        .set(&slot, Some(offer("failed again")))
        .unwrap();
    let stale = request(
        app.clone(),
        "POST",
        &route,
        &act("failed", "retry", &"c".repeat(32)),
    )
    .await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(inputs(&app).len(), 1);
    app.sessions.shutdown().unwrap();
}
async fn wait_idle(session: &ev_session::Session) {
    use std::time::Duration;
    tokio::time::timeout(Duration::from_secs(5), async {
        while session.info()["status"] != "idle" {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("session becomes idle");
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "keep the stale, fresh, and retry requests on the same notification slot"
)]
async fn stale_goal_notification_cannot_change_goal_or_controller() {
    let (root, app) = fixture(true);
    for (index, (action, replacement)) in [
        ("resume", "different"),
        ("clear", "different"),
        ("clear", "reused"),
        ("resume", "cycled"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("{index:032x}");
        let session = app
            .sessions
            .create(
                &id,
                root.path().to_str().unwrap(),
                vec![],
                Settings {
                    provider: "unconfigured-goal-test".into(),
                    permissions: "read-only".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap();
        session.claim("peer").unwrap();
        let goal_id = "a".repeat(32);
        let set = |goal: &str| {
            session
                .goal(
                    "peer",
                    json!({"action":"set","id":goal,"objective":"test goal"}),
                )
                .unwrap();
        };
        let pause = || session.goal("peer", json!({"action":"pause"})).unwrap();
        set(&goal_id);
        pause();
        wait_idle(&session).await;
        let slot = format!("session/{id}");
        app.notifications
            .refresh_session(&session.info(), None)
            .unwrap();
        let old = app.notifications.get(&slot).unwrap().unwrap();
        assert!(old.actions.iter().any(|a| a.id == action));
        match replacement {
            "cycled" => session.goal("peer", json!({"action":"resume"})).unwrap(),
            "reused" => {
                session.goal("peer", json!({"action":"clear"})).unwrap();
                set(&goal_id);
            }
            _ => set(&"b".repeat(32)),
        }
        pause();
        wait_idle(&session).await;
        let before = session.info();
        let witness = session
            .subscribe(before["last_seq"].as_u64().unwrap())
            .unwrap();
        let route = format!("/v1/notifications/session%2F{id}/act");
        let stale_key = format!("{:032x}", 100 + index);
        let stale = json!({"state": old.state, "action": action, "key": stale_key, "claim": true});
        let response = request(app.clone(), "POST", &route, &stale.to_string()).await;
        let after = session.info();
        let control: Vec<_> = witness
            .receiver
            .try_iter()
            .filter(|frame| frame["type"] == "control")
            .collect();
        assert_eq!(
            (
                response.status(),
                &after["goal"],
                &after["controller"],
                control.len()
            ),
            (StatusCode::CONFLICT, &before["goal"], &json!("peer"), 0),
            "{action}/{replacement}"
        );
        assert_eq!(
            after["last_seq"], before["last_seq"],
            "{action}/{replacement}"
        );
        app.notifications.refresh_session(&after, None).unwrap();
        let fresh = app.notifications.get(&slot).unwrap().unwrap();
        assert_ne!(old.state, fresh.state);
        assert_eq!(
            request(app.clone(), "POST", &route, &stale.to_string())
                .await
                .status(),
            StatusCode::CONFLICT
        );
        let key = format!("{:032x}", 200 + index);
        let fresh_request = json!({"state":fresh.state,"action":action,"key":key,"claim":true});
        if action == "resume" {
            // simulate losing the settlement after the journal accepted Resume.
            app.notifications
                .pend(
                    &key,
                    ev_store::notify::Acted {
                        id: slot.clone(),
                        state: fresh.state.clone(),
                        session: id.clone(),
                        action: fresh
                            .actions
                            .into_iter()
                            .find(|offer| offer.id == action)
                            .unwrap(),
                        ..ev_store::notify::Acted::default()
                    },
                )
                .unwrap();
            session
                .goal_notification("test", true, &fresh.state, action, &key)
                .unwrap();
            assert_eq!(session.info()["controller"], "test");
            assert!(
                session
                    .events()
                    .iter()
                    .any(|event| event["type"] == "input" && event["input"]["id"] == key)
            );
            session.claim("peer").unwrap();
            wait_idle(&session).await;
            pause();
        } else {
            assert_eq!(
                request(app.clone(), "POST", &route, &fresh_request.to_string())
                    .await
                    .status(),
                StatusCode::OK
            );
            assert_eq!(session.info()["goal"]["status"], "cleared");
            assert_eq!(session.info()["controller"], "test");
            session.claim("peer").unwrap();
        }
        let before_retry = session.info();
        let witness = session
            .subscribe(before_retry["last_seq"].as_u64().unwrap())
            .unwrap();
        assert_eq!(
            request(app.clone(), "POST", &route, &fresh_request.to_string())
                .await
                .status(),
            StatusCode::OK
        );
        assert_eq!(session.info()["controller"], "peer");
        assert_eq!(session.info()["last_seq"], before_retry["last_seq"]);
        assert!(
            !witness
                .receiver
                .try_iter()
                .any(|frame| frame["type"] == "control")
        );
    }
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn notification_resume_retries_its_failed_sync_over_http() {
    use http_body_util::BodyExt as _;

    let (root, app) = fixture(true);
    let id = "a".repeat(32);
    let session = app
        .sessions
        .create(
            &id,
            root.path().to_str().unwrap(),
            vec![],
            Settings {
                provider: "unconfigured-goal-test".into(),
                permissions: "read-only".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    session.claim("peer").unwrap();
    session
        .goal(
            "peer",
            json!({"action":"set","id":"b".repeat(32),"objective":"test goal"}),
        )
        .unwrap();
    session.goal("peer", json!({"action":"pause"})).unwrap();
    wait_idle(&session).await;
    app.notifications
        .refresh_session(&session.info(), None)
        .unwrap();
    let notice = app
        .notifications
        .get(&format!("session/{id}"))
        .unwrap()
        .unwrap();
    let route = format!("/v1/notifications/session%2F{id}/act");
    let key = "c".repeat(32);
    let body = json!({"state":notice.state,"action":"resume","key":key,"claim":true}).to_string();
    let after = session.last_seq();
    let witness = session.subscribe(after).unwrap();
    let stream = format!("/v1/sessions/{id}/events?after={after}");
    let mut old = request(app.clone(), "GET", &stream, "").await.into_body();
    let (initial, live) = crate::stream::tests::read_live(&mut old).await;
    assert_eq!(initial, Vec::<Value>::new());
    session.fail_next_journal_sync();
    assert_eq!(
        request(app.clone(), "POST", &route, &body).await.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        request(app.clone(), "POST", &route, &body).await.status(),
        StatusCode::OK
    );
    let old_tail = tokio::time::timeout(Duration::from_secs(5), old.collect())
        .await
        .expect("the old HTTP response should end after repair")
        .unwrap()
        .to_bytes();
    assert_eq!(
        old_tail,
        axum::body::Bytes::new(),
        "the old response exposed repaired records"
    );
    let mut fresh = request(app.clone(), "GET", &stream, "").await.into_body();
    let (replay, fresh_live) = crate::stream::tests::read_live(&mut fresh).await;
    assert_ne!(live["live"]["lineage"], fresh_live["live"]["lineage"]);
    let repaired = replay
        .iter()
        .filter(|record| matches!(record["seq"].as_u64(), Some(seq) if seq == after + 1 || seq == after + 2))
        .map(|record| (&record["seq"], &record["type"]))
        .collect::<Vec<_>>();
    assert_eq!(
        repaired,
        [
            (&json!(after + 1), &json!("goal")),
            (&json!(after + 2), &json!("input"))
        ]
    );
    assert!(app.notifications.acted(&key).unwrap().unwrap().done);
    assert_eq!(session.info()["controller"], "peer");
    assert!(
        !witness
            .receiver
            .try_iter()
            .any(|frame| frame["type"] == "control")
    );
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|record| record["type"] == "input" && record["input"]["id"] == key)
            .count(),
        1
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn async_question_routes_fence_identical_cards_on_other_owners_and_archive() {
    let (root, app) = fixture(true);
    let mut other_owner = crate::identity::synthetic();
    other_owner.server_id = ev_protocol::OwnerId::new("f".repeat(32)).unwrap();
    let (remote_root, remote) = fixture_for_owner(false, other_owner);
    let id = "d".repeat(32);
    let question = "e".repeat(32);
    let lineage = "a".repeat(32);
    let path = format!("/v1/sessions/{id}/questions/{question}");
    let reply_path = format!("{path}/reply");
    for (app, cwd) in [(&app, root.path()), (&remote, remote_root.path())] {
        let records = [
            json!({"type":"session","session":{"id":id,"incarnation":lineage,"cwd":cwd,"settings":{"provider":"question-test"}}}),
            json!({"type":"turn.start","turn_start":{"id":"t"}}),
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"c","name":"ask_async","arguments":{"questions":[{"question":"Who?"}]}}]}}),
            json!({"type":"question.async","async_question":{"kind":"posted","id":question,"call_id":"c","turn":"t","questions":[{"question":"Who?"}]}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"c","text":"posted"}}),
            json!({"type":"turn.end","turn_end":{"id":"t","status":"done"}}),
        ];
        let mut contents = String::new();
        for (i, mut record) in records.into_iter().enumerate() {
            record["seq"] = json!(i + 1);
            record["time"] = json!("2026-11-23T10:00:00Z");
            contents.push_str(&record.to_string());
            contents.push('\n');
        }
        std::fs::write(
            app.config.state_dir.join(format!("sessions/{id}.jsonl")),
            contents,
        )
        .unwrap();
    }
    let observed = value(request(app.clone(), "GET", &path, "").await).await;
    assert_eq!(observed["card"]["status"], "open");
    let op = json!({"target":observed["target"],"operation_id":"b".repeat(32),"action":{"action":"reply","answers":[{"text":"readers"}]}});
    let routed = Request::builder()
        .method("POST")
        .uri(&reply_path)
        .header("X-Ev-Client", "forwarded")
        .header("Authorization", "Bearer secret")
        .body(Body::from(op.to_string()))
        .unwrap();
    assert_eq!(
        crate::router(remote.clone())
            .oneshot(routed)
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let remote_card = value(remote_request(remote.clone(), "GET", &path).await).await;
    assert_eq!(remote_card["card"]["status"], "open");
    assert_eq!(remote.sessions.get(&id).unwrap().events().len(), 6);
    for (field, wrong) in [("lineage", "c"), ("session", "c")] {
        let mut invalid = op.clone();
        invalid["target"][field] = json!(wrong.repeat(32));
        assert_eq!(
            request(app.clone(), "POST", &reply_path, &invalid.to_string())
                .await
                .status(),
            StatusCode::CONFLICT
        );
    }
    let mut invalid = op.clone();
    invalid["operation_id"] = json!("invalid");
    assert_eq!(
        request(app.clone(), "POST", &reply_path, &invalid.to_string())
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    let response = request(app.clone(), "POST", &reply_path, &op.to_string()).await;
    assert_eq!(response.status(), StatusCode::OK);
    let receipt = value(response).await;
    assert_eq!(receipt["seq"], 7);
    assert_eq!(
        value(request(app.clone(), "POST", &reply_path, &op.to_string()).await).await,
        receipt
    );
    let archive = format!("/v1/sessions/{id}/archive");
    assert_eq!(
        request(app.clone(), "PUT", &archive, r#"{"force":true}"#)
            .await
            .status(),
        StatusCode::OK
    );
    let response = request(app.clone(), "POST", &reply_path, &op.to_string()).await;
    assert!(!response.status().is_success());
    app.sessions.shutdown().unwrap();
    remote.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn retired_goal_turn_budget_requests_do_not_change_state() {
    let (_root, app) = fixture(true);
    let id = "d".repeat(32);
    let create = json!({"id":id,"general":true}).to_string();
    assert_eq!(
        request(app.clone(), "POST", "/v1/sessions", &create)
            .await
            .status(),
        StatusCode::OK
    );
    let session = app.sessions.get(&id).unwrap();
    let before = session.last_seq();
    let commands = format!("/v1/sessions/{id}/commands");
    let goal = "a".repeat(32);
    let operation = "b".repeat(32);
    for body in [
        json!({"type":"goal.set","id":goal,"objective":"Ship","budget":8}),
        json!({"type":"goal.edit","budget":8}),
        json!({"type":"goal.extend","goal_id":goal,"revision":4,"additional_turns":3,"operation_id":operation}),
        json!({"type":"input.submit","id":operation,"text":"Continue","mode":"queue","goal_extension":{}}),
    ] {
        let response = request(app.clone(), "POST", &commands, &body.to_string()).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
    }
    let preview = format!("/v1/sessions/{id}/goal/extension");
    let response = request(app.clone(), "GET", &preview, "").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(session.last_seq(), before);
    app.sessions.shutdown().unwrap();
}

async fn reject_invalid_goal_incarnations(
    app: &App,
    commands: &str,
    body: &mut Value,
    session: &ev_session::Session,
    before: &[Value],
) {
    for invalid in [json!(null), json!(""), json!(42)] {
        body["expected_incarnation"] = invalid;
        assert_eq!(
            request(app.clone(), "POST", commands, &body.to_string())
                .await
                .status(),
            StatusCode::BAD_REQUEST,
            "{body}"
        );
        assert_eq!(session.events(), before);
    }
}

#[tokio::test]
async fn goal_set_checks_incarnation_before_acceptance_or_retry() {
    let (root, app) = fixture(true);
    let id = "d".repeat(32);
    let session = app.sessions.create_raw(json!({"id":id,"cwd":root.path(),"settings":{"provider":"unconfigured-goal-test","permissions":"read-only"}}), Vec::new()).unwrap();
    let commands = format!("/v1/sessions/{id}/commands");
    let incarnation = session.info()["incarnation"].clone();
    let mut body = json!({"type":"goal.set","id":"a".repeat(32),"objective":"first","expect":{"kind":"absent"},"expected_incarnation":"wrong"});
    let before = session.events();
    let rejected = request(app.clone(), "POST", &commands, &body.to_string()).await;
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    assert_eq!(
        value(rejected).await["reason"],
        "session_incarnation_mismatch"
    );
    assert_eq!(session.events(), before);
    reject_invalid_goal_incarnations(&app, &commands, &mut body, &session, &before).await;
    for kind in ["goal.edit", "goal.pause", "goal.resume", "goal.clear"] {
        let mut change = json!({"type":kind,"expected_incarnation":"wrong"});
        if kind == "goal.edit" {
            change["objective"] = json!("edited");
        }
        let rejected = request(app.clone(), "POST", &commands, &change.to_string()).await;
        assert_eq!(rejected.status(), StatusCode::CONFLICT, "{kind}");
        assert_eq!(
            value(rejected).await["reason"],
            "session_incarnation_mismatch"
        );
        reject_invalid_goal_incarnations(&app, &commands, &mut change, &session, &before).await;
        assert_eq!(session.events(), before);
    }
    body["expected_incarnation"] = incarnation.clone();
    let accepted = request(app.clone(), "POST", &commands, &body.to_string()).await;
    assert_eq!(accepted.status(), StatusCode::OK);
    assert!(value(accepted).await["seq"].as_u64().is_some());
    assert_eq!(
        request(app.clone(), "POST", &commands, &body.to_string())
            .await
            .status(),
        StatusCode::OK
    );
    let goals: Vec<_> = session
        .events()
        .into_iter()
        .filter(|event| event["type"] == "goal" && event["goal"]["action"] == "set")
        .collect();
    assert_eq!(goals.len(), 1);
    assert!(goals[0]["goal"].get("expected_incarnation").is_none());
    body["expected_incarnation"] = json!("wrong");
    let rejected = request(app.clone(), "POST", &commands, &body.to_string()).await;
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    assert_eq!(
        value(rejected).await["reason"],
        "session_incarnation_mismatch"
    );
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|event| event["type"] == "goal" && event["goal"]["action"] == "set")
            .count(),
        1
    );
    for kind in ["goal.edit", "goal.pause", "goal.resume", "goal.clear"] {
        let mut change = json!({"type":kind,"expected_incarnation":incarnation});
        if kind == "goal.edit" {
            change["objective"] = json!("edited");
        }
        assert_eq!(
            request(app.clone(), "POST", &commands, &change.to_string())
                .await
                .status(),
            StatusCode::OK,
            "{kind}"
        );
    }
    assert!(
        session
            .events()
            .iter()
            .filter(|event| event["type"] == "goal")
            .all(|event| event["goal"].get("expected_incarnation").is_none())
    );
    assert_eq!(
        request(app.clone(), "POST", &commands, r#"{"type":"goal.clear"}"#)
            .await
            .status(),
        StatusCode::OK
    );
    app.sessions.shutdown().unwrap();
}

async fn goal_command(app: &App, path: &str, client: &str, body: Value) -> StatusCode {
    crate::router(app.clone())
        .oneshot(
            Request::post(path)
                .header("X-Ev-Client", client)
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn goal_actions_refuse_a_replaced_goal() {
    for action in ["pause", "resume", "clear"] {
        let id = "d".repeat(32);
        let (_root, app, session, model, release) = input_receipt_fixture(&id);
        let commands = format!("/v1/sessions/{id}/commands");
        let send =
            async |client: &str, body: Value| goal_command(&app, &commands, client, body).await;
        assert_eq!(
            send("test", json!({"type":"control.claim"})).await,
            StatusCode::OK
        );
        let a = "a".repeat(32);
        let b = "b".repeat(32);
        let goal =
            |id: &str, objective: &str| json!({"type":"goal.set", "id":id, "objective":objective});
        assert_eq!(send("test", goal(&a, "first")).await, StatusCode::OK);
        tokio::time::timeout(Duration::from_secs(5), model.0.notified())
            .await
            .unwrap();
        assert_eq!(
            send("test", json!({"type":"goal.clear"})).await,
            StatusCode::OK
        );
        assert_eq!(send("test", goal(&b, "replacement")).await, StatusCode::OK);
        if action == "resume" {
            assert_eq!(
                send("test", json!({"type":"goal.pause"})).await,
                StatusCode::OK
            );
        }
        let before = session.info();
        assert_eq!(before["controller"], "test");
        let seq = session.last_seq();
        let incarnation = before["incarnation"].clone();
        let command = |goal_id: &str, objective: &str| {
            json!({
                "type":format!("goal.{action}"), "expected_incarnation":incarnation,
                "expect":{"kind":"matching", "id":goal_id, "objective":objective}, "take_control":true
            })
        };
        let stale = command(&a, "first");
        for missing in ["expected_incarnation", "expect"] {
            let mut invalid = stale.clone();
            invalid.as_object_mut().unwrap().remove(missing);
            assert_eq!(
                send("phone", invalid).await,
                StatusCode::BAD_REQUEST,
                "{action}: {missing}"
            );
        }
        assert_eq!(
            send("phone", stale.clone()).await,
            StatusCode::CONFLICT,
            "{action}"
        );
        assert_eq!(session.last_seq(), seq, "{action}");
        let after = session.info();
        assert_eq!(after["controller"], "test", "{action}");
        assert_eq!(after["goal"], before["goal"], "{action}");
        assert_eq!(after["queued"], before["queued"], "{action}");
        let current = command(&b, "replacement");
        assert_eq!(
            send("phone", current.clone()).await,
            StatusCode::OK,
            "{action}"
        );
        let accepted = session.last_seq();
        assert!(accepted > seq, "{action}");
        assert_eq!(session.info()["controller"], "phone", "{action}");
        assert_eq!(
            send("test", json!({"type":"control.claim"})).await,
            StatusCode::OK
        );
        // only a retry for the same goal is a no-op.
        for (request, status) in [(stale, StatusCode::CONFLICT), (current, StatusCode::OK)] {
            assert_eq!(send("phone", request).await, status, "{action}");
            assert_eq!(session.last_seq(), accepted, "{action}");
            assert_eq!(session.info()["controller"], "test", "{action}");
        }
        assert!(
            session
                .events()
                .iter()
                .filter(|event| event["type"] == "goal")
                .all(|event| {
                    event["goal"].get("expect").is_none()
                        && event["goal"].get("take_control").is_none()
                })
        );
        for _ in 0..4 {
            let _ = release.send(());
        }
        app.sessions.shutdown().unwrap();
    }
}

#[tokio::test]
async fn goal_start_checks_absence_over_http_and_accepts_an_exact_retry() {
    let (root, app) = fixture(true);
    let id = "d".repeat(32);
    let session = app.sessions.create_raw(json!({"id":id,"cwd":root.path(),"settings":{"provider":"unconfigured-goal-test","permissions":"read-only"}}), Vec::new()).unwrap();
    let commands = format!("/v1/sessions/{id}/commands");
    let first = json!({"type":"goal.set","id":"a".repeat(32),"objective":"first","expect":{"kind":"absent"}});
    for _ in 0..2 {
        assert_eq!(
            request(app.clone(), "POST", &commands, &first.to_string())
                .await
                .status(),
            StatusCode::OK
        );
    }
    let stale = json!({"type":"goal.set","id":"b".repeat(32),"objective":"stale","expect":{"kind":"absent"}});
    assert_eq!(
        request(app.clone(), "POST", &commands, &stale.to_string())
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(session.info()["goal"]["objective"], "first");
    let invalid = json!({"type":"goal.set","id":"c".repeat(32),"objective":"invalid","expect":{"kind":"absent","extra":true}});
    assert_eq!(
        request(app.clone(), "POST", &commands, &invalid.to_string())
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn goal_sets_need_an_id_and_clearing_twice_succeeds() {
    let (_root, app) = fixture(true);
    let id = "d".repeat(32);
    let create = json!({"id":id,"general":true}).to_string();
    request(app.clone(), "POST", "/v1/sessions", &create).await;
    let commands = format!("/v1/sessions/{id}/commands");
    // a set names its id, so a repeat starts no second goal.
    for body in [
        r#"{"type":"goal.set","objective":"x"}"#,
        r#"{"type":"goal.set","id":"","objective":"x"}"#,
    ] {
        let response = request(app.clone(), "POST", &commands, body).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
    }
    // clearing a session with no goal changes nothing, and succeeds.
    for _ in 0..2 {
        let response = request(app.clone(), "POST", &commands, r#"{"type":"goal.clear"}"#).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let session = app.sessions.get(&id).unwrap();
    assert!(!session.events().iter().any(|e| e["type"] == "goal"));
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn mcp_servers_are_added_changed_and_removed_by_name() {
    let (root, app) = fixture(true);
    let cwd: String =
        url::form_urlencoded::byte_serialize(root.path().to_string_lossy().as_bytes()).collect();
    let server = format!("/v1/mcp-servers/tools?cwd={cwd}");
    let add = r#"{"server":{"transport":"stdio","command":"/bin/cat"}}"#;
    let response = request(app.clone(), "PUT", &server, add).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        value(response).await
    );
    let response = request(app.clone(), "PATCH", &server, r#"{"enabled":false}"#).await;
    assert_eq!(response.status(), StatusCode::OK);
    let shown = value(request(app.clone(), "GET", &server, "").await).await;
    assert_eq!(shown["entry"]["disabled"], true);
    let response = request(app.clone(), "DELETE", &server, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = request(app.clone(), "GET", &server, "").await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    // a duplicate key is refused, as the strict decoder always has.
    let duplicate = r#"{"file":"a.json","file":"b.json"}"#;
    let response = request(app.clone(), "PUT", &server, duplicate).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn an_action_kept_before_a_restart_finishes_on_retry() {
    let (_root, app) = fixture(true);
    let session = "e".repeat(32);
    let create = json!({"id":session,"general":true}).to_string();
    request(app.clone(), "POST", "/v1/sessions", &create).await;
    let slot = format!("session/{session}");
    let retry = ev_store::notify::Action {
        id: "retry".into(),
        label: "Retry".into(),
        effect: "retry".into(),
        text: "try again".into(),
        ..ev_store::notify::Action::default()
    };
    let key = "f".repeat(32);
    // the server kept the action, then stopped before running it; by
    // the retry, the notification is gone.
    app.notifications
        .pend(
            &key,
            ev_store::notify::Acted {
                id: slot.clone(),
                state: "failed".into(),
                action: retry,
                session: session.clone(),
                ..ev_store::notify::Acted::default()
            },
        )
        .unwrap();
    let route = format!("/v1/notifications/session%2F{session}/act");
    let body = json!({"state":"failed","action":"retry","key":key}).to_string();
    for _ in 0..2 {
        let response = request(app.clone(), "POST", &route, &body).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    let inputs = app
        .sessions
        .get(&session)
        .unwrap()
        .events()
        .iter()
        .filter(|e| e["type"] == "input")
        .count();
    assert_eq!(inputs, 1);
    assert!(app.notifications.acted(&key).unwrap().unwrap().done);
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn an_open_action_keeps_its_key() {
    let (_root, app) = fixture(true);
    let slot = "machine/m";
    let notification = ev_store::notify::Notification {
        id: slot.into(),
        kind: "machine".into(),
        state: "down".into(),
        actions: vec![ev_store::notify::Action {
            id: "open".into(),
            effect: "open".into(),
            ..ev_store::notify::Action::default()
        }],
        ..ev_store::notify::Notification::default()
    };
    app.notifications.set(slot, Some(notification)).unwrap();
    let body = json!({"state":"down","action":"open","key":"a".repeat(32)}).to_string();
    let route = "/v1/notifications/machine%2Fm/act";
    let response = request(app.clone(), "POST", route, &body).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(app.notifications.get(slot).unwrap().unwrap().read);
    app.notifications.set(slot, None).unwrap();
    let response = request(app.clone(), "POST", route, &body).await;
    assert_eq!(response.status(), StatusCode::OK);
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn missing_files_and_blobs_are_not_found() {
    let (root, app) = fixture(true);
    let id = "f".repeat(32);
    let create = json!({"id":id,"cwd":root.path()}).to_string();
    request(app.clone(), "POST", "/v1/sessions", &create).await;
    let path = format!("/v1/sessions/{id}");
    for route in [
        "files?path=missing".to_owned(),
        "file?path=missing".to_owned(),
        format!("blobs/{}", "0".repeat(64)),
    ] {
        let response = request(app.clone(), "GET", &format!("{path}/{route}"), "").await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{route}");
        assert_eq!(value(response).await["code"], "not_found", "{route}");
    }
    // a path the caller got wrong is the caller's error, not a server fault.
    std::os::unix::fs::symlink(root.path(), root.path().join("link")).unwrap();
    let response = request(app.clone(), "GET", &format!("{path}/files?path=link"), "").await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn skill_put_resolves_the_installed_root_once() {
    let (root, app) = fixture(true);
    let skill = root.path().join(".agents/skills/probe");
    std::fs::create_dir_all(&skill).unwrap();
    let manifest = skill.join("SKILL.md");
    std::fs::write(&manifest, "---\nname: probe\n---\n").unwrap();
    let id = "f".repeat(32);
    let create = json!({"id":id,"cwd":root.path()}).to_string();
    assert_eq!(
        request(app.clone(), "POST", "/v1/sessions", &create)
            .await
            .status(),
        StatusCode::OK
    );
    let location = manifest.canonicalize().unwrap();
    let route = format!("/v1/sessions/{id}/skill/file?skill={}", location.display());
    let invalid = request(app.clone(), "PUT", &format!("{route}.missing"), "{").await;
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        value(invalid).await["error"],
        "this session's captured catalog does not list that skill location"
    );
    let read = request(app.clone(), "GET", &format!("{route}&path=SKILL.md"), "").await;
    assert_eq!(read.status(), StatusCode::OK);
    let body =
        json!({"path":"SKILL.md","version":value(read).await["version"],"content":"updated"});
    let session = app.sessions.get(&id).unwrap();
    let before = session.skill_root_resolutions();
    let saved = request(app.clone(), "PUT", &route, &body.to_string()).await;
    assert_eq!(saved.status(), StatusCode::OK);
    assert_eq!(value(saved).await["content"], "updated");
    assert_eq!(session.skill_root_resolutions() - before, 1);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn both_file_listings_keep_the_row_cap_and_defer_git() {
    let (root, app) = fixture(true);
    // the skill's directory is inside the workspace, so one directory
    // answers both routes.
    let skill = root.path().join(".agents/skills/probe");
    let dir = skill.join("rows");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(skill.join("SKILL.md"), "---\nname: probe\n---\n").unwrap();
    let files: Vec<String> = (0..2000).map(|i| format!("f{i:04}")).collect();
    for name in &files {
        std::fs::write(dir.join(name), "").unwrap();
    }
    std::fs::create_dir(dir.join(".GiT")).unwrap();
    std::os::unix::fs::symlink("f0000", dir.join("link")).unwrap();
    let id = "f".repeat(32);
    let create = json!({"id":id,"cwd":root.path()}).to_string();
    request(app.clone(), "POST", "/v1/sessions", &create).await;
    let location = std::fs::canonicalize(skill.join("SKILL.md")).unwrap();
    // each route echoes the path it was asked for, relative to its root.
    let routes = [
        (
            format!("/v1/sessions/{id}/files?path=.agents/skills/probe/rows"),
            ".agents/skills/probe/rows",
        ),
        (
            format!(
                "/v1/sessions/{id}/skill/files?skill={}&path=rows",
                location.display()
            ),
            "rows",
        ),
    ];
    let list = async |route: &str, path: &str| {
        let raw = value(request(app.clone(), "GET", route, "").await).await;
        // desk schedules badge work from this bit, so it must be on the wire.
        assert_eq!(raw["git_deferred"], true, "{route}");
        // the member set, not the wire order, is the contract.
        let keys = |v: &Value| {
            let mut keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
            keys.sort();
            keys
        };
        assert_eq!(keys(&raw), ["entries", "git_deferred", "path", "truncated"]);
        // rows carry no git status until desk asks for it.
        let rows = raw["entries"].as_array().unwrap();
        assert!(rows.iter().all(|row| keys(row) == ["directory", "name"]));
        let listing: ev_protocol::DirectoryListing = serde_json::from_value(raw).unwrap();
        assert_eq!(listing.path, path, "{route}");
        let rows: Vec<_> = listing
            .entries
            .iter()
            .map(|e| (e.name.clone(), e.directory))
            .collect();
        (listing.truncated, rows)
    };
    let mut expected: Vec<_> = files.iter().map(|name| (name.clone(), false)).collect();
    for (route, path) in &routes {
        assert_eq!(
            list(route, path).await,
            (false, expected.clone()),
            "{route}"
        );
    }
    // a directory sorts first and pushes the last file past the cap.
    std::fs::create_dir(dir.join("zzzz-folder")).unwrap();
    expected.pop();
    expected.insert(0, ("zzzz-folder".to_owned(), true));
    for (route, path) in &routes {
        assert_eq!(list(route, path).await, (true, expected.clone()), "{route}");
    }
    app.sessions.shutdown().unwrap();
}

async fn transcript_bytes(response: Response) -> Bytes {
    assert_eq!(response.status(), StatusCode::OK);
    to_bytes(response.into_body(), ev_protocol::MAX_FILE_BYTES)
        .await
        .unwrap()
}

#[tokio::test]
async fn records_page_the_whole_journal_whatever_its_size() {
    let (root, app) = fixture(true);
    let id = "e".repeat(32);
    let path = format!("/v1/sessions/{id}");
    let create = json!({"id":id,"cwd":root.path()}).to_string();
    assert_eq!(
        request(app.clone(), "POST", "/v1/sessions", &create)
            .await
            .status(),
        StatusCode::OK
    );
    let incarnation = app.sessions.get(&id).unwrap().info()["incarnation"]
        .as_str()
        .unwrap()
        .to_owned();
    crate::stream::tests::unload(&app);
    // lines that no file route would read: two pages, and one line that is
    // longer than a page by itself
    let journal = app.config.state_dir.join(format!("sessions/{id}.jsonl"));
    let mut whole = std::fs::read(&journal).unwrap();
    let first = whole.split(|&byte| byte == b'\n').count() - 1;
    for (at, size) in [3 << 20, 4 << 20, 9 << 20, 100].into_iter().enumerate() {
        let line = json!({"seq":first+at+1,"time":"2026-12-21T10:00:00Z","type":"input",
            "input":{"id":format!("i{at}"),"mode":"queue","text":"x"}});
        whole.extend_from_slice(line.to_string().as_bytes());
        whole.resize(whole.len() + size, b' ');
        whole.push(b'\n');
    }
    std::fs::write(&journal, &whole).unwrap();
    let read = async |token: &str, after: usize| {
        request(
            app.clone(),
            "GET",
            &format!("{path}/incarnations/{token}/records?after={after}"),
            "",
        )
        .await
    };
    let stale = read("another", 0).await;
    assert_eq!(
        stale.status(),
        StatusCode::CONFLICT,
        "{}",
        value(stale).await
    );
    let pages = async || {
        let (mut joined, mut sizes) = (Vec::new(), Vec::new());
        loop {
            let after = joined.split(|&byte: &u8| byte == b'\n').count() - 1;
            let response = read(&incarnation, after).await;
            assert_eq!(response.status(), StatusCode::OK);
            let page = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            if page.is_empty() {
                return (joined, sizes);
            }
            assert!(page.ends_with(b"\n"), "a page holds whole lines");
            sizes.push(page.len() >> 20);
            joined.extend_from_slice(&page);
        }
    };
    let (dormant, sizes) = pages().await;
    assert!(dormant == whole, "the pages joined are the file");
    assert_eq!(sizes, [7, 9, 0]);
    assert_eq!(app.sessions.loaded_infos(), Vec::<Value>::new());
    drop(app.sessions.get(&id).unwrap());
    assert_eq!(app.sessions.loaded_infos().len(), 1);
    assert_eq!(pages().await.0, std::fs::read(&journal).unwrap());
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn guarded_transcript_reads_only_the_expected_incarnation() {
    let (root, app) = fixture(true);
    let id = "f".repeat(32);
    let path = format!("/v1/sessions/{id}");
    let create = json!({"id":id,"cwd":root.path()}).to_string();
    let create_session = async || {
        assert_eq!(
            request(app.clone(), "POST", "/v1/sessions", &create)
                .await
                .status(),
            StatusCode::OK
        );
        app.sessions.get(&id).unwrap().info()["incarnation"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let old = create_session().await;
    assert_eq!(
        request(app.clone(), "PUT", &format!("{path}/archive"), "")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        request(app.clone(), "DELETE", &path, "").await.status(),
        StatusCode::OK
    );
    let current = create_session().await;
    assert_ne!(old, current);
    let read = async |token: &str| {
        request(
            app.clone(),
            "GET",
            &format!("{path}/incarnations/{token}/transcript"),
            "",
        )
        .await
    };
    let stale = read(&old).await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(value(stale).await["reason"], "session_incarnation_mismatch");
    let bytes = transcript_bytes(read(&current).await).await;
    let journal = app.config.state_dir.join(format!("sessions/{id}.jsonl"));
    assert_eq!(bytes.as_ref(), std::fs::read(&journal).unwrap());

    crate::stream::tests::unload(&app);
    assert_eq!(app.sessions.loaded_infos(), Vec::<Value>::new());
    assert_eq!(read(&old).await.status(), StatusCode::CONFLICT);
    assert_eq!(read("%20").await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(transcript_bytes(read(&current).await).await, bytes);
    assert_eq!(app.sessions.loaded_infos(), Vec::<Value>::new());
    assert_eq!(std::fs::read(&journal).unwrap(), bytes);

    // An exact-limit, still valid JSONL capture is accepted whole.
    let mut padded = bytes.to_vec();
    assert_eq!(padded.pop(), Some(b'\n'));
    padded.resize(ev_protocol::MAX_FILE_BYTES - 1, b' ');
    padded.push(b'\n');
    std::fs::write(&journal, &padded).unwrap();
    assert_eq!(
        transcript_bytes(read(&current).await).await.as_ref(),
        padded
    );
    // Exercise the same boundary with the journal retained by its owner.
    drop(app.sessions.get(&id).unwrap());
    assert_eq!(app.sessions.loaded_infos().len(), 1);
    assert_eq!(
        transcript_bytes(read(&current).await).await.as_ref(),
        padded
    );
    crate::stream::tests::unload(&app);
    assert_eq!(app.sessions.loaded_infos(), Vec::<Value>::new());

    // Keep the over-cap journal valid JSONL so size is the only refusal.
    *padded.last_mut().unwrap() = b' ';
    padded.push(b'\n');
    std::fs::write(&journal, &padded).unwrap();
    assert_eq!(read(&current).await.status(), StatusCode::BAD_REQUEST);
    drop(app.sessions.get(&id).unwrap());
    assert_eq!(app.sessions.loaded_infos().len(), 1);
    assert_eq!(read(&current).await.status(), StatusCode::BAD_REQUEST);
    crate::stream::tests::unload(&app);
    assert_eq!(app.sessions.loaded_infos(), Vec::<Value>::new());

    let torn = [bytes.as_ref(), b"{\"type\":"].concat();
    std::fs::write(&journal, &torn).unwrap();
    assert_eq!(read(&current).await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(app.sessions.loaded_infos(), Vec::<Value>::new());
    assert_eq!(std::fs::read(&journal).unwrap(), torn);
}

#[tokio::test]
async fn guarded_blob_uploads_cannot_cross_session_incarnations() {
    let (root, app) = fixture(true);
    let id = "f".repeat(32);
    let create = json!({"id":id,"cwd":root.path()}).to_string();
    assert_eq!(
        request(app.clone(), "POST", "/v1/sessions", &create)
            .await
            .status(),
        StatusCode::OK
    );
    let old_session = app.sessions.get(&id).unwrap();
    let old = old_session.info()["incarnation"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("/v1/sessions/{id}");
    assert_eq!(
        request(app.clone(), "PUT", &format!("{path}/archive"), "")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        request(app.clone(), "DELETE", &path, "").await.status(),
        StatusCode::OK
    );
    assert_eq!(
        request(app.clone(), "POST", "/v1/sessions", &create)
            .await
            .status(),
        StatusCode::OK
    );
    let replacement = app.sessions.get(&id).unwrap();
    let current = replacement.info()["incarnation"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(old, current);
    let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    let upload = async |target: String| {
        let request = Request::post(target)
            .header("X-Ev-Client", "test")
            .body(Body::from(gif.as_slice()))
            .unwrap();
        crate::router(app.clone()).oneshot(request).await.unwrap()
    };
    let stale = upload(format!("{path}/incarnations/{old}/blobs")).await;
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    assert_eq!(value(stale).await["reason"], "session_incarnation_mismatch");
    assert_eq!(
        upload(format!("{path}/incarnations/%20/blobs"))
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert!(
        !app.config
            .state_dir
            .join(format!("sessions/{id}.blobs"))
            .exists()
    );
    assert!(old_session.put_blob_guarded(gif, &old).is_err());
    assert!(old_session.put_blob(gif).is_err());
    assert!(
        !app.config
            .state_dir
            .join(format!("sessions/{id}.blobs"))
            .exists()
    );
    let good = upload(format!("{path}/incarnations/{current}/blobs")).await;
    assert_eq!(good.status(), StatusCode::OK);
    let reference = value(good).await["ref"].as_str().unwrap().to_owned();
    assert_eq!(replacement.blob(&reference).unwrap(), gif);
    assert_eq!(
        upload(format!("{path}/blobs")).await.status(),
        StatusCode::OK
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn the_blob_body_limit_is_the_sessions_blob_cap() {
    let (root, app) = fixture(true);
    let id = "f".repeat(32);
    let create = json!({"id":id,"cwd":root.path()}).to_string();
    request(app.clone(), "POST", "/v1/sessions", &create).await;
    let incarnation = app.sessions.get(&id).unwrap().info()["incarnation"]
        .as_str()
        .unwrap()
        .to_owned();
    for path in [
        format!("/v1/sessions/{id}/blobs"),
        format!("/v1/sessions/{id}/incarnations/{incarnation}/blobs"),
    ] {
        // a body at the cap reaches the session, which rejects its type.
        for (size, status) in [
            (ev_session::MAX_BLOB, StatusCode::BAD_REQUEST),
            (ev_session::MAX_BLOB + 1, StatusCode::PAYLOAD_TOO_LARGE),
        ] {
            let response = request(app.clone(), "POST", &path, &"a".repeat(size)).await;
            assert_eq!(response.status(), status, "{path}: {size}");
        }
    }
    app.sessions.shutdown().unwrap();
}
#[tokio::test]
async fn a_damaged_journal_fails_no_listing() {
    let (_root, app) = fixture(true);
    let id = "a".repeat(32);
    std::fs::write(
        app.config
            .state_dir
            .join("sessions")
            .join(format!("{id}.jsonl")),
        "not a record\n",
    )
    .unwrap();
    // read alone, before any listing kept its row, it answers that row.
    let alone = request(app.clone(), "GET", &format!("/v1/sessions/{id}"), "").await;
    assert_eq!(alone.status(), StatusCode::OK);
    let alone = value(alone).await;
    assert!(alone["damaged"].is_string(), "{alone}");
    let listed = value(request(app.clone(), "GET", "/v1/sessions", "").await).await;
    assert_eq!(listed[0], alone);
    for path in [
        "/v1/sessions",
        "/v1/activity",
        "/v1/server/machine",
        "/v1/compute-pools",
    ] {
        let response = request(app.clone(), "GET", path, "").await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        if path == "/v1/sessions" {
            let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
            let listed: Vec<ev_client::SessionInfo> = serde_json::from_slice(&body).unwrap();
            assert_eq!(listed[0].id, id);
        }
    }
}

#[tokio::test]
async fn planning_receipt_names_the_owner_journal_even_without_an_append() {
    let (root, app) = fixture(true);
    let id = "cccccccccccccccccccccccccccccccc";
    let created = request(
        app.clone(),
        "POST",
        "/v1/sessions",
        &json!({"id":id,"cwd":root.path()}).to_string(),
    )
    .await;
    assert!(created.status().is_success());
    let path = format!("/v1/sessions/{id}/commands");
    let enabled = r#"{"type":"planning.set","enabled":true}"#;
    let first = request(app.clone(), "POST", &path, enabled).await;
    assert_eq!(first.status(), StatusCode::OK);
    let first = value(first).await;
    let events = request(app.clone(), "GET", &format!("/v1/sessions/{id}/events"), "").await;
    assert_eq!(events.status(), StatusCode::OK);
    assert_eq!(
        first["lineage"].as_str().unwrap(),
        events.headers()["x-ev-lineage"].to_str().unwrap()
    );
    assert_eq!(first["seq"], app.sessions.get(id).unwrap().last_seq());
    let replay = request(app, "POST", &path, enabled).await;
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(value(replay).await, first);
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "Plan admission and retries share one ordered session"
)]
async fn planning_guarded_post_checks_journal_mode_and_input_identity() {
    let (root, app) = fixture(true);
    let id = "cccccccccccccccccccccccccccccccc";
    assert!(
        request(
            app.clone(),
            "POST",
            "/v1/sessions",
            &json!({"id":id,"cwd":root.path()}).to_string()
        )
        .await
        .status()
        .is_success()
    );
    let path = format!("/v1/sessions/{id}/commands");
    let on = r#"{"type":"planning.set","enabled":true}"#;
    let off = r#"{"type":"planning.set","enabled":false}"#;
    let receipt = value(request(app.clone(), "POST", &path, on).await).await;
    let incarnation = app.sessions.get(id).unwrap().info()["incarnation"].clone();
    let input = json!({"id":"dddddddddddddddddddddddddddddddd","text":"draft","mode":"queue","expected_incarnation":incarnation});
    let guarded =
        json!({"type":"input.submit_plan","lineage":receipt["lineage"],"input":input}).to_string();
    // Stage the POST while Plan is on, but release it only after the owner turns Plan off.
    let held = request(app.clone(), "POST", &path, &guarded);
    assert_eq!(
        request(app.clone(), "POST", &path, off).await.status(),
        StatusCode::OK
    );
    let owner = app.sessions.get(id).unwrap();
    let before = owner.last_seq();
    assert_eq!(held.await.status(), StatusCode::CONFLICT);
    let bypass = json!({"type":"input.submit_plan","lineage":receipt["lineage"],"allow_plan_off":true,"input":input}).to_string();
    assert_eq!(
        request(app.clone(), "POST", &path, &bypass).await.status(),
        StatusCode::BAD_REQUEST
    );
    let staged_on = json!({"type":"input.submit_plan","lineage":receipt["lineage"],"expected_planning":true,"input":input}).to_string();
    assert_eq!(
        request(app.clone(), "POST", &path, &staged_on)
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(owner.last_seq(), before);
    assert_eq!(
        request(app.clone(), "POST", &path, on).await.status(),
        StatusCode::OK
    );
    let wrong = json!({"type":"input.submit_plan","lineage":"other","input":input}).to_string();
    assert_eq!(
        request(app.clone(), "POST", &path, &wrong).await.status(),
        StatusCode::CONFLICT
    );
    let first_response = request(app.clone(), "POST", &path, &staged_on).await;
    assert_eq!(first_response.status(), StatusCode::OK);
    let first = value(first_response).await;
    assert_eq!(first["lineage"], receipt["lineage"]);
    assert_eq!(first["input"]["id"], input["id"]);
    let mut stale = serde_json::from_str::<Value>(&staged_on).unwrap();
    stale["input"]["expected_incarnation"] = json!("other");
    let refused = request(app.clone(), "POST", &path, &stale.to_string()).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(value(refused).await["reason"], "input_incarnation_mismatch");
    // The fixture has no model, so withdraw the queued input before switching.
    let _ = request(
        app.clone(),
        "POST",
        &path,
        r#"{"type":"input.discard","input":"dddddddddddddddddddddddddddddddd"}"#,
    )
    .await;
    let _ = request(app.clone(), "POST", &path, r#"{"type":"turn.interrupt"}"#).await;
    // a mode switch can now be accepted during a turn. wait for the
    // interrupt to finish before checking that retries append nothing.
    wait_idle(&owner).await;
    assert_eq!(
        request(app.clone(), "POST", &path, off).await.status(),
        StatusCode::OK
    );
    let before = owner.last_seq();
    let replay_response = request(app.clone(), "POST", &path, &staged_on).await;
    assert_eq!(replay_response.status(), StatusCode::OK);
    let replay = value(replay_response).await;
    assert_eq!(replay["input"], first["input"]);
    assert_eq!(replay["lineage"], first["lineage"]);
    let altered = staged_on.replace("\"draft\"", "\"different draft\"");
    let refused = request(app.clone(), "POST", &path, &altered).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(value(refused).await["reason"], "input_id_conflict");
    let mut unguarded = input.clone();
    unguarded["type"] = json!("input.submit");
    let refused = request(app.clone(), "POST", &path, &unguarded.to_string()).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(value(refused).await["reason"], "input_id_conflict");
    assert_eq!(owner.last_seq(), before);
    assert_eq!(
        request(app.clone(), "POST", &path, &wrong).await.status(),
        StatusCode::CONFLICT
    );
    let staged = json!({"id":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","text":"staged after leaving Plan","mode":"queue"});
    let post = |lineage: &Value| {
        json!({"type":"input.submit_plan","lineage":lineage,"expected_planning":false,"input":staged})
            .to_string()
    };
    let before = owner.last_seq();
    assert_eq!(
        request(app.clone(), "POST", &path, &post(&json!("replacement")))
            .await
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(owner.last_seq(), before);
    let staged = post(&receipt["lineage"]);
    // The client staged this draft for Go, but Plan was reselected before admission.
    assert_eq!(
        request(app.clone(), "POST", &path, on).await.status(),
        StatusCode::OK
    );
    let before = owner.last_seq();
    assert_eq!(
        request(app.clone(), "POST", &path, &staged).await.status(),
        StatusCode::CONFLICT
    );
    assert_eq!(owner.last_seq(), before);
    assert_eq!(
        request(app.clone(), "POST", &path, off).await.status(),
        StatusCode::OK
    );
    let first_response = request(app.clone(), "POST", &path, &staged).await;
    assert_eq!(first_response.status(), StatusCode::OK);
    let first = value(first_response).await;
    assert_eq!(first["input"]["id"], "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    assert_eq!(first["lineage"], receipt["lineage"]);
    let replay_response = request(app.clone(), "POST", &path, &staged).await;
    assert_eq!(replay_response.status(), StatusCode::OK);
    let replay = value(replay_response).await;
    assert_eq!(replay["input"], first["input"]);
    assert_eq!(replay["lineage"], first["lineage"]);
    assert_eq!(
        owner
            .events()
            .iter()
            .filter(|event| event["input"]["id"] == "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
            .count(),
        1
    );
    let mut ordinary = input.clone();
    ordinary["id"] = json!("eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee");
    let ordinary_guarded =
        json!({"type":"input.submit_plan","lineage":receipt["lineage"],"input":ordinary})
            .to_string();
    ordinary["type"] = json!("input.submit");
    let ordinary = ordinary.to_string();
    assert_eq!(
        request(app.clone(), "POST", &path, &ordinary)
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        request(app.clone(), "POST", &path, &ordinary)
            .await
            .status(),
        StatusCode::OK
    );
    let refused = request(app, "POST", &path, &ordinary_guarded).await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert_eq!(value(refused).await["reason"], "input_id_conflict");
}

#[tokio::test]
async fn planning_implementation_http_is_strict_and_escape_heavy_snapshot_fits() {
    let (root, app) = fixture(true);
    let id = "cccccccccccccccccccccccccccccccc";
    let _ = request(
        app.clone(),
        "POST",
        "/v1/sessions",
        &json!({"id":id,"cwd":root.path()}).to_string(),
    )
    .await;
    for implementation in [
        json!({"version":"v"}),
        json!({"version":"v","content":"p","path":"elsewhere"}),
        json!("bad"),
    ] {
        let body = json!({"type":"input.submit","id":"dddddddddddddddddddddddddddddddd","mode":"steer","text":ev_protocol::IMPLEMENT_PLAN_TEXT,"implementation":implementation}).to_string();
        let response = request(
            app.clone(),
            "POST",
            &format!("/v1/sessions/{id}/commands"),
            &body,
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    for (content, status) in [
        (
            "\u{1}".repeat(ev_protocol::MAX_PLAN_BYTES),
            StatusCode::CONFLICT,
        ),
        (
            "x".repeat(ev_protocol::MAX_PLAN_BYTES + 1),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let body = json!({"type":"input.submit","id":"dddddddddddddddddddddddddddddddd","mode":"steer","text":ev_protocol::IMPLEMENT_PLAN_TEXT,"implementation":{"version":"v","content":content}}).to_string();
        assert!(body.len() < 2 * 1024 * 1024);
        let response = request(
            app.clone(),
            "POST",
            &format!("/v1/sessions/{id}/commands"),
            &body,
        )
        .await;
        assert_eq!(response.status(), status);
    }
    assert_eq!(app.sessions.get(id).unwrap().events().len(), 1);
}

#[tokio::test]
async fn host_directories_lists_folders_without_a_session() {
    let (root, app) = fixture(true);
    let folder = root.path().join("browse");
    std::fs::create_dir(&folder).unwrap();
    for name in ["beta", "alpha", ".hidden", ".git"] {
        std::fs::create_dir(folder.join(name)).unwrap();
    }
    std::fs::write(folder.join("file"), "file").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(folder.join("alpha"), folder.join("link")).unwrap();
    let path = format!("/v1/directories?path={}", folder.display());
    let response = request(app.clone(), "GET", &path, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        value(response).await,
        json!({"names":[".hidden","alpha","beta"],"truncated":false}),
    );
    let response = request(app.clone(), "GET", "/v1/directories?path=relative", "").await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn host_directories_reports_a_partial_list_and_has_its_own_slots() {
    let (root, app) = fixture(true);
    for n in 0..=2_000 {
        std::fs::create_dir(root.path().join(format!("folder-{n:04}"))).unwrap();
    }
    let path = format!("/v1/directories?path={}", root.path().display());
    let permits = app.config.directory_readers.acquire_many(2).await.unwrap();
    let response = request(app.clone(), "GET", &path, "").await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        value(response).await["code"],
        ev_protocol::DIRECTORY_BUSY,
        "a viewer tells a full server from a failed one by the code"
    );
    assert_eq!(app.handlers.available_permits(), super::BLOCKING_HANDLERS);
    drop(permits);

    let response = request(app.clone(), "GET", &path, "").await;
    assert_eq!(response.status(), StatusCode::OK);
    let listing = value(response).await;
    assert_eq!(listing["truncated"], true);
    assert_eq!(listing["names"].as_array().unwrap().len(), 2_000);
    app.sessions.shutdown().unwrap();
}

/// A handler that panics answers 500 rather than ending its
/// connection unanswered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_panicking_handler_answers_500() {
    let (_root, app) = fixture(true);
    let permit = app.handlers.clone().acquire_owned().await;
    let reply = tokio::spawn(crate::api::blocking(
        permit,
        || -> Result<(), ServerError> { panic!("a handler bug") },
    ))
    .await
    .expect("the request task survives the handler's panic");
    let response = reply.unwrap_err().into_response();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        app.handlers.available_permits(),
        crate::api::BLOCKING_HANDLERS
    );
    app.sessions.shutdown().unwrap();
}

#[tokio::test]
async fn setup_commands_guard_session_incarnation_before_effects() {
    let (root, app) = fixture(true);
    let id = "a".repeat(32);
    let body = json!({"id":id,"cwd":root.path()}).to_string();
    let create = || request(app.clone(), "POST", "/v1/sessions", &body);
    assert!(create().await.status().is_success());
    let session_path = format!("/v1/sessions/{id}");
    let old =
        value(request(app.clone(), "GET", &session_path, "").await).await["incarnation"].clone();
    assert_eq!(
        request(app.clone(), "PUT", &format!("{session_path}/archive"), "")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(
        request(app.clone(), "DELETE", &session_path, "")
            .await
            .status(),
        StatusCode::OK
    );
    assert_eq!(create().await.status(), StatusCode::OK);
    let session = app.sessions.get(&id).unwrap();
    let incarnation = session.info()["incarnation"].clone();
    assert_ne!(old, incarnation);
    let before = session.last_seq();
    let controller = session.subscribe(0).unwrap().live["live"]["controller"].clone();
    let path = format!("{session_path}/commands");
    for command in [
        json!({"type":"control.claim"}),
        json!({"type":"settings.change"}),
        json!({"type":"settings.change", "effort":"high"}),
        json!({"type":"planning.set", "enabled":true}),
        json!({"type":"planning.set", "enabled":false}),
    ] {
        let mut stale = command.clone();
        stale["expected_incarnation"] = old.clone();
        let response = request(app.clone(), "POST", &path, &stale.to_string()).await;
        assert_eq!(response.status(), StatusCode::CONFLICT, "{stale}");
        let error = value(response).await;
        assert_eq!(error["reason"], "session_incarnation_mismatch");
        assert_eq!(session.last_seq(), before);
        assert_eq!(
            session.subscribe(0).unwrap().live["live"]["controller"],
            controller
        );
        for invalid in [json!(null), json!(""), json!(7)] {
            let mut bad = command.clone();
            bad["expected_incarnation"] = invalid;
            assert_eq!(
                request(app.clone(), "POST", &path, &bad.to_string())
                    .await
                    .status(),
                StatusCode::BAD_REQUEST,
                "{bad}"
            );
        }
    }
    for mut command in [
        json!({"type":"control.claim"}),
        json!({"type":"settings.change","effort":"high"}),
        json!({"type":"planning.set","enabled":true}),
    ] {
        command["expected_incarnation"] = incarnation.clone();
        assert_eq!(
            request(app.clone(), "POST", &path, &command.to_string())
                .await
                .status(),
            StatusCode::OK,
            "{command}"
        );
    }
    let after = session.last_seq();
    for command in [
        json!({"type":"control.claim", "expected_incarnation":old}),
        json!({"type":"planning.set", "enabled":true, "expected_incarnation":old}),
    ] {
        let response = request(app.clone(), "POST", &path, &command.to_string()).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let error = value(response).await;
        assert_eq!(error["reason"], "session_incarnation_mismatch");
        assert_eq!(session.last_seq(), after);
    }
    for command in [
        json!({"type":"control.claim"}),
        json!({"type":"settings.change","effort":"high"}),
        json!({"type":"planning.set","enabled":false}),
    ] {
        assert_eq!(
            request(app.clone(), "POST", &path, &command.to_string())
                .await
                .status(),
            StatusCode::OK,
            "{command}"
        );
    }
}
