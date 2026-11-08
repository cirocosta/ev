//! Loopback coverage of the empty-session handoff; no provider runs.

use std::io::{BufRead, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ev_client::{Client, Create};
use ev_gui::{AppContext as _, Entity, TestAppContext};
use ev_protocol::Input;
use serde_json::{Value, json};

use super::super::super::Seen;
use super::super::{Plan, State};
use crate::session::{SessionView, initial};

type Requests = Arc<Mutex<Vec<(String, Value)>>>;

struct Server {
    client: Client,
    seen: Requests,
    stop: Arc<std::sync::atomic::AtomicBool>,
    task: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn new() -> Self {
        Self::with_canvas(false)
    }

    fn with_canvas(canvas: bool) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "empty-session-test",
        );
        let seen: Requests = Arc::default();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (requests, stopping) = (seen.clone(), stop.clone());
        let task = std::thread::spawn(move || {
            let mut uploads = 0;
            let mut inputs = 0;
            let mut saves = 0;
            let deadline = Instant::now() + Duration::from_secs(15);
            while !stopping.load(std::sync::atomic::Ordering::Relaxed) && Instant::now() < deadline
            {
                let Ok((mut socket, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                };
                // macOS inherits the listener's nonblocking flag on accepted sockets.
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(socket.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                let request = line.trim().to_owned();
                let mut length = 0;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut bytes = vec![0; length];
                if reader.read_exact(&mut bytes).is_err() {
                    continue;
                }
                requests.lock().unwrap().push((
                    request.clone(),
                    serde_json::from_slice(&bytes).unwrap_or(Value::Null),
                ));
                let (status, body) = if request.starts_with("POST /v1/sessions ") {
                    (
                        200,
                        json!({"id":"made","general":true,"cwd":"/w","status":"idle","updated":"2026-10-19T00:00:00Z"}),
                    )
                } else if request.starts_with("POST /v1/sessions/made/blobs ") {
                    uploads += 1;
                    if uploads == 2 && !canvas {
                        (500, json!({"error":"synthetic interrupted upload"}))
                    } else {
                        (
                            200,
                            if canvas {
                                json!({"ref":format!("{uploads:064x}"),"mime":"image/png","size":bytes.len(),"width":8,"height":6})
                            } else {
                                json!({"ref":format!("image-{uploads}"),"mime":"image/png","size":bytes.len()})
                            },
                        )
                    }
                } else if request.starts_with("POST /v1/sessions/made/canvases/revisions ") {
                    saves += 1;
                    if saves <= 3 {
                        continue;
                    }
                    let save: ev_protocol::CanvasSave = serde_json::from_slice(&bytes).unwrap();
                    (200, serde_json::to_value(save.scene).unwrap())
                } else if request.starts_with("POST /v1/sessions/made/inputs ") {
                    inputs += 1;
                    if inputs <= 3 {
                        // The server may have accepted the input despite losing its response.
                        continue;
                    }
                    (200, json!({}))
                } else {
                    (404, json!({"error":"not part of this fixture"}))
                };
                let body = body.to_string();
                let _ = write!(
                    socket,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Self {
            client,
            seen,
            stop,
            task: Some(task),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.task.take().unwrap().join().unwrap();
    }
}

#[ev_gui::test]
#[allow(clippy::too_many_lines)] // one end-to-end retry and ownership scenario.
fn partial_upload_retry_keeps_one_composer_and_one_first_input(cx: &mut TestAppContext) {
    let server = Server::new();
    let (root, cx) = cx.add_window_view(|_, cx| {
        crate::root::fixture::root(Seen::new(chrono::Utc::now().fixed_offset()), cx)
    });
    let source: Entity<SessionView> = cx.new(|cx| {
        SessionView::empty(
            "mac".into(),
            Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test"),
            cx,
        )
    });
    let editor = source.update(cx, |view, _| view.composer_editor());
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(8, 6)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let prepared = Arc::new(crate::images::prepare(&png.into_inner()).unwrap());
    let images = (1..=2)
        .map(|key| initial::Image {
            key,
            name: format!("Screenshot {key}"),
            prepared: prepared.clone(),
        })
        .collect();
    root.update(cx, |root, cx| {
        assert!(root.start_setup_with_origin(
            "mac".into(),
            server.client.clone(),
            Plan::Plain(Create {
                id: "made".into(),
                general: true,
                model: "chosen-model".into(),
                effort: "high".into(),
                ..Default::default()
            }),
            Some(Input {
                id: "frozen-first".into(),
                text: String::new(),
                mode: ev_protocol::QUEUE.into(),
                ..Default::default()
            }),
            Some(initial::Origin {
                view: source.clone(),
                images,
                canvases: vec![],
                uploaded: vec![]
            }),
            cx,
        ));
        // Navigation away and typing the next draft must not change the first intent.
        root.page = None;
        editor.update(cx, |editor, cx| editor.set_text("my next draft", cx));
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if root.update(cx, |root, _| root.setups[0].state == State::Failed) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "setup did not reach failed upload"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    root.update(cx, |root, cx| {
        let setup = &root.setups[0];
        assert_eq!(
            setup.session.as_deref(),
            Some("made"),
            "{}; requests: {:?}",
            setup.view.read(cx).status,
            server.seen.lock().unwrap()
        );
        assert_eq!(setup.origin.as_ref().unwrap().uploaded.len(), 1);
        assert_eq!(
            setup.view.read(cx).queued.as_ref().unwrap().id,
            "frozen-first"
        );
        let opened = root.ensure_tab(("mac".into(), "made".into()), &server.client, cx);
        assert_eq!(
            opened, source,
            "listing the created session must not replace its editor"
        );
        root.run_setup("made", cx);
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if root.update(cx, |root, _| root.setups[0].state == State::Failed) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "first input did not report the lost response"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    root.update(cx, |root, cx| {
        assert_eq!(editor.read(cx).text(), "my next draft");
        assert_eq!(root.setups[0].origin.as_ref().unwrap().uploaded.len(), 2);
        assert_eq!(
            root.setups[0].view.read(cx).queued.as_ref().unwrap().id,
            "frozen-first"
        );
        root.run_setup("made", cx);
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if source.update(cx, |source, _| source.id == "made") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "first input retry did not bind the composer"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    root.update(cx, |root, cx| {
        assert!(root.page.is_none(), "hidden completion must not navigate");
        assert!(
            root.selected.is_none(),
            "hidden completion must not select the conversation"
        );
        assert_eq!(root.retained[&("mac".into(), "made".into())], source);
        assert_eq!(source.read(cx).composer_editor(), editor);
        assert_eq!(editor.read(cx).text(), "my next draft");
        assert_eq!(source.read(cx).id, "made");
    });
    let seen = server.seen.lock().unwrap();
    let creates: Vec<_> = seen
        .iter()
        .filter(|(request, _)| request.starts_with("POST /v1/sessions "))
        .collect();
    assert_eq!(creates.len(), 1);
    assert_eq!(creates[0].1["id"], "made");
    assert_eq!(creates[0].1["model"], "chosen-model");
    assert_eq!(creates[0].1["effort"], "high");
    assert_eq!(
        seen.iter()
            .filter(|(request, _)| request.contains("/blobs "))
            .count(),
        3,
        "retry must skip the completed upload"
    );
    let inputs: Vec<_> = seen
        .iter()
        .filter(|(request, _)| request.starts_with("POST /v1/sessions/made/inputs "))
        .collect();
    assert_eq!(
        inputs.len(),
        4,
        "three transport attempts, then explicit Retry"
    );
    for input in &inputs[1..] {
        assert_eq!(
            inputs[0].1, input.1,
            "uncertain retries must retain the exact payload and ID"
        );
    }
    assert_eq!(inputs[0].1["id"], "frozen-first");
    assert_eq!(inputs[0].1["text"], "");
    assert_eq!(inputs[0].1["attachments"].as_array().unwrap().len(), 2);
}

#[ev_gui::test]
fn discarding_a_listed_origin_binds_it_without_losing_the_next_draft(cx: &mut TestAppContext) {
    let (root, cx) = cx.add_window_view(|_, cx| {
        crate::root::fixture::root(Seen::new(chrono::Utc::now().fixed_offset()), cx)
    });
    let client = Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test");
    let source = cx.new(|cx| SessionView::empty("mac".into(), client.clone(), cx));
    root.update(cx, |root, cx| {
        root.start_setup_with_origin(
            "mac".into(),
            client.clone(),
            Plan::Plain(Create {
                id: "made".into(),
                general: true,
                ..Default::default()
            }),
            Some(Input {
                id: "discarded-first".into(),
                text: "first intent".into(),
                ..Default::default()
            }),
            Some(initial::Origin {
                view: source.clone(),
                images: vec![],
                canvases: vec![],
                uploaded: vec![],
            }),
            cx,
        );
    });
    cx.run_until_parked();
    root.update(cx, |root, cx| {
        assert_eq!(root.setups[0].state, State::Failed);
        // A server listing can reveal creation whose response was lost.
        let opened = root.ensure_tab(("mac".into(), "made".into()), &client, cx);
        assert_eq!(opened, source);
        let editor = source.read(cx).composer_editor();
        editor.update(cx, |editor, cx| editor.set_text("keep this next draft", cx));
        root.discard_setup("made", cx);
        assert!(root.setups.is_empty());
        assert_eq!(source.read(cx).id, "made");
        assert_eq!(editor.read(cx).text(), "keep this next draft");
        assert_eq!(root.retained[&("mac".into(), "made".into())], source);
    });
}

#[ev_gui::test]
#[allow(clippy::too_many_lines)] // one end-to-end save, pin and first-input retry scenario.
fn canvas_transfer_precedes_input_and_retries_frozen_snapshots(cx: &mut TestAppContext) {
    let server = Server::with_canvas(true);
    let (root, cx) = cx.add_window_view(|_, cx| {
        crate::root::fixture::root(Seen::new(chrono::Utc::now().fixed_offset()), cx)
    });
    let source = cx.new(|cx| SessionView::empty("mac".into(), server.client.clone(), cx));
    let editor = source.read_with(cx, |source, _| source.composer_editor());
    let bytes = crate::annotation::geometry::Source::blank(8, 6)
        .export(&[])
        .unwrap();
    let prepared = Arc::new(crate::images::prepare(&bytes).unwrap());
    let operation = ev_client::new_input_id();
    let mut changed = crate::annotation::geometry::Source::blank(8, 6);
    changed.pixels.put_pixel(0, 0, image::Rgba([0, 0, 0, 255]));
    let changed = Arc::new(crate::images::prepare(&changed.export(&[]).unwrap()).unwrap());
    let scene = ev_protocol::CanvasScene {
        schema: ev_protocol::CANVAS_SCHEMA,
        id: ev_client::new_input_id(),
        name: "Retained drawing".into(),
        width: 8,
        height: 6,
        revision: 1,
        marks: vec![],
        preview: ev_protocol::Attachment {
            reference: "0".repeat(64),
            name: "drawing.png".into(),
            mime: "image/png".into(),
            size: bytes.len() as u64,
            width: 8,
            height: 6,
        },
    };
    root.update(cx, |root, cx| {
        assert!(root.start_setup_with_origin(
            "mac".into(),
            server.client.clone(),
            Plan::Plain(Create {
                id: "made".into(),
                general: true,
                ..Default::default()
            }),
            Some(Input {
                id: "first-with-canvas".into(),
                text: "use this drawing".into(),
                ..Default::default()
            }),
            Some(initial::Origin {
                view: source.clone(),
                // image markup changed this chip after Attach; the scene retains its original preview.
                images: vec![initial::Image {
                    key: 1,
                    name: "Annotated pin".into(),
                    prepared: changed
                }],
                uploaded: vec![],
                canvases: vec![initial::Canvas {
                    save: ev_protocol::CanvasSave {
                        operation: operation.clone(),
                        expected_revision: 0,
                        scene: scene.clone()
                    },
                    prepared,
                    attachment: Some(1),
                    uploaded: false,
                    receipt: None,
                }],
            }),
            cx,
        ));
        root.page = None;
        editor.update(cx, |editor, cx| {
            editor.set_text("a different next draft", cx);
        });
    });
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut failures = 0;
    loop {
        cx.run_until_parked();
        if source.read_with(cx, |source, _| source.id == "made") {
            break;
        }
        root.update(cx, |root, cx| {
            if root.setups[0].state == State::Failed {
                failures += 1;
                let origin = root.setups[0].origin.as_ref().unwrap();
                assert_eq!(origin.canvases[0].save.operation, operation);
                assert_eq!(origin.canvases[0].save.scene.marks, scene.marks);
                assert_eq!(editor.read(cx).text(), "a different next draft");
                if origin.canvases[0].receipt.is_none() {
                    assert!(
                        !server
                            .seen
                            .lock()
                            .unwrap()
                            .iter()
                            .any(|(request, _)| request.contains("/inputs "))
                    );
                    root.discard_setup("made", cx);
                    assert!(
                        root.setups[0].origin.is_some(),
                        "discard cannot drop an unresolved scene"
                    );
                }
                root.run_setup("made", cx);
            }
        });
        assert!(
            Instant::now() < deadline,
            "canvas setup did not complete: {:?}",
            server.seen.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        failures >= 2,
        "lost save and input responses must both reach retry"
    );
    assert_eq!(
        editor.read_with(cx, |editor, _| editor.text().to_owned()),
        "a different next draft"
    );
    let seen = server.seen.lock().unwrap();
    let creates = seen
        .iter()
        .filter(|(request, _)| request.starts_with("POST /v1/sessions "))
        .count();
    assert_eq!(creates, 1);
    assert_eq!(
        seen.iter()
            .filter(|(request, _)| request.contains("/blobs "))
            .count(),
        2,
        "a modified attachment cannot replace the retained scene preview"
    );
    let saves: Vec<_> = seen
        .iter()
        .enumerate()
        .filter(|(_, (request, _))| request.contains("/canvases/revisions "))
        .collect();
    assert_eq!(saves.len(), 4);
    for (_, (_, save)) in &saves {
        assert_eq!(save["operation"], operation);
        assert_eq!(save["expected_revision"], 0);
        assert_eq!(save["scene"]["revision"], 1);
        assert_eq!(save["scene"]["preview"]["ref"], format!("{:064x}", 2));
        assert_eq!(
            save, &saves[0].1.1,
            "lost response must retry the exact saved payload"
        );
    }
    let inputs: Vec<_> = seen
        .iter()
        .enumerate()
        .filter(|(_, (request, _))| request.contains("/inputs "))
        .collect();
    assert_eq!(inputs.len(), 4);
    assert!(
        inputs[0].0 > saves.last().unwrap().0,
        "owner save must finish before any input"
    );
    for (_, (_, input)) in &inputs {
        assert_eq!(
            input, &inputs[0].1.1,
            "first input retries cannot create another intent"
        );
    }
    assert_eq!(inputs[0].1.1["id"], "first-with-canvas");
    assert_eq!(inputs[0].1.1["text"], "use this drawing");
    assert_eq!(
        inputs[0].1.1["attachments"][0]["ref"],
        format!("{:064x}", 1)
    );
}

#[ev_gui::test]
fn canceling_creation_retains_local_canvas_without_an_empty_turn(cx: &mut TestAppContext) {
    let server = Server::with_canvas(true);
    let (root, cx) = cx.add_window_view(|_, cx| {
        crate::root::fixture::root(Seen::new(chrono::Utc::now().fixed_offset()), cx)
    });
    let source = cx.new(|cx| SessionView::empty("mac".into(), server.client.clone(), cx));
    let bytes = crate::annotation::geometry::Source::blank(8, 6)
        .export(&[])
        .unwrap();
    let scene: ev_protocol::CanvasScene = serde_json::from_value(json!({
        "schema":ev_protocol::CANVAS_SCHEMA, "id":ev_client::new_input_id(), "name":"Local drawing",
        "width":8,"height":6,"revision":1,"marks":[],
        "preview":{"ref":"0".repeat(64),"name":"drawing.png","mime":"image/png","size":bytes.len(),"width":8,"height":6}
    })).unwrap();
    let save = ev_protocol::CanvasSave {
        operation: ev_client::new_input_id(),
        expected_revision: 0,
        scene,
    };
    root.update(cx, |root, cx| {
        root.start_setup_with_origin(
            "mac".into(),
            server.client.clone(),
            Plan::Plain(Create {
                id: "made".into(),
                general: true,
                ..Default::default()
            }),
            Some(Input {
                id: "first-after-cancel".into(),
                text: "Use the drawing".into(),
                ..Default::default()
            }),
            Some(initial::Origin {
                view: source,
                images: vec![],
                uploaded: vec![],
                canvases: vec![initial::Canvas {
                    save: save.clone(),
                    prepared: Arc::new(crate::images::prepare(&bytes).unwrap()),
                    attachment: None,
                    uploaded: false,
                    receipt: None,
                }],
            }),
            cx,
        );
        root.cancel_setup("made", cx);
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if root.read_with(cx, |root, _| root.setups[0].state == State::Stopped) {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    root.read_with(cx, |root, cx| {
        let setup = &root.setups[0];
        assert_eq!(setup.origin.as_ref().unwrap().canvases[0].save, save);
        assert_eq!(
            setup.view.read(cx).queued.as_ref().unwrap().id,
            "first-after-cancel"
        );
        assert!(setup.view.read(cx).holds_text(cx));
    });
    let seen = server.seen.lock().unwrap();
    assert!(
        !seen
            .iter()
            .any(|(request, _)| request.contains("/canvases/revisions "))
    );
    assert!(!seen.iter().any(|(request, _)| request.contains("/inputs ")));
}
