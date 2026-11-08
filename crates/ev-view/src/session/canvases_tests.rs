//! Canvas library, save, and editor boundary tests.

use super::*;
use ev_protocol::{Attachment, CANVAS_SCHEMA};

fn scene(id: &str, revision: u64) -> CanvasScene {
    CanvasScene {
        schema: CANVAS_SCHEMA,
        id: id.into(),
        name: "Canvas".into(),
        width: 640,
        height: 640,
        revision,
        marks: vec![],
        preview: Attachment {
            name: "canvas.png".into(),
            mime: "image/png".into(),
            size: 1,
            width: 640,
            height: 640,
            reference: "blob".into(),
        },
    }
}

#[ev_gui::test]
fn saved_canvas_exposes_read_only_history(cx: &mut ev_gui::TestAppContext) {
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
    let (view, cx) = cx.add_window_view(|_, cx| {
        let (tx, rx) = async_channel::unbounded();
        std::mem::forget(tx);
        SessionView::with_feed(
            "local".into(),
            "canvas-session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
    let saved = scene(&"a".repeat(32), 1);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.canvases.scenes.push(saved.clone());
            view.open_canvas_draft(Draft::from_scene(saved), window, cx);
        });
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("canvas-history").is_some(),
        "saved revisions need an independent read-only history action"
    );
}

#[test]
fn latest_uses_revision_not_wire_order_and_keeps_history() {
    let mut library = Library::default();
    library.replace_history(CanvasState {
        scenes: vec![scene("a", 2), scene("b", 1), scene("a", 1)],
        ..CanvasState::default()
    });
    assert_eq!(library.scenes.len(), 3);
    assert_eq!(
        library
            .latest()
            .iter()
            .map(|s| (s.id.as_str(), s.revision))
            .collect::<Vec<_>>(),
        vec![("a", 2), ("b", 1)]
    );
}

#[ev_gui::test]
fn saved_canvas_exposes_agent_selection_entry(cx: &mut ev_gui::TestAppContext) {
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
    let (view, cx) = cx.add_window_view(|_, cx| {
        let (tx, rx) = async_channel::unbounded();
        std::mem::forget(tx);
        SessionView::with_feed(
            "local".into(),
            "canvas-session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_canvas_draft(Draft::from_scene(scene(&"a".repeat(32), 1)), window, cx);
        });
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("canvas-ask").is_some(),
        "saved canvas needs an explicit Ask entry"
    );
}

#[ev_gui::test]
#[expect(
    clippy::too_many_lines,
    reason = "one end-to-end save, attachment, reopen, and retry boundary fixture"
)]
async fn save_attach_and_reopen_use_revision_snapshot(cx: &mut ev_gui::TestAppContext) {
    use crate::annotation::geometry::{Color, Mark, Position, Shape, Stroke};
    use std::io::{BufRead as _, Read as _, Write as _};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let client = ev_client::Client::new(
        ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "test",
    );
    let history = Arc::new(Mutex::new(Vec::<CanvasScene>::new()));
    let server_history = history.clone();
    let saves = Arc::new(Mutex::new(Vec::<CanvasSave>::new()));
    let server_saves = saves.clone();
    std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                if line == "\r\n" {
                    break;
                }
                if let Some((key, value)) = line.split_once(':')
                    && key.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let reply = if head.starts_with("GET ") {
                serde_json::to_vec(&CanvasState {
                    scenes: server_history.lock().unwrap().clone(),
                    ..CanvasState::default()
                })
                .unwrap()
            } else if head.contains("/canvases/revisions ") {
                let save: CanvasSave = serde_json::from_slice(&body).unwrap();
                let mut saves = server_saves.lock().unwrap();
                saves.push(save.clone());
                let attempt = saves.len();
                if attempt <= 2 {
                    server_history.lock().unwrap().push(save.scene.clone());
                }
                if attempt == 2 {
                    continue;
                }
                serde_json::to_vec(&save.scene).unwrap()
            } else {
                serde_json::to_vec(&Attachment {
                    reference: format!("blob-{}", server_history.lock().unwrap().len()),
                    name: "preview.png".into(),
                    mime: "image/png".into(),
                    width: 1024,
                    height: 768,
                    size: body.len() as u64,
                })
                .unwrap()
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.len()
            )
            .unwrap();
            stream.write_all(&reply).unwrap();
        }
    });
    let (view, cx) = cx.add_window_view(|_, cx| {
        let (tx, rx) = async_channel::unbounded();
        std::mem::forget(tx);
        SessionView::with_feed(
            "local".into(),
            "canvas-session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
    cx.update(|window, cx| view.update(cx, |view, cx| view.open_canvas(window, cx)));
    for _ in 0..200 {
        cx.run_until_parked();
        if !view.read_with(cx, |view, _| view.canvases.loading) {
            break;
        }
        cx.background_executor
            .spawn(async {
                std::thread::sleep(Duration::from_millis(5));
            })
            .await;
    }
    cx.run_until_parked();
    let frame = cx
        .debug_bounds("canvas-editor-frame")
        .expect("canvas editor frame");
    assert!(frame.size.width > px(0.) && frame.size.height > px(0.));
    let editor_bounds = cx.debug_bounds("annotation-editor").expect("canvas editor");
    assert!(editor_bounds.size.width > px(0.) && editor_bounds.size.height > px(0.));
    assert!(cx.debug_bounds("annotation-Apply").is_none());
    assert!(cx.debug_bounds("annotation-Cancel").is_none());
    assert!(cx.debug_bounds("annotation-Arrow").is_some());
    let mark_id = "a".repeat(32);
    view.update(cx, |view, cx| {
        let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
        editor.update(cx, |editor, cx| {
            editor
                .append_additions(
                    vec![(
                        mark_id.clone(),
                        Shape {
                            color: Color::Red,
                            mark: Mark::Line(Stroke {
                                start: Position { x: 10., y: 10. },
                                end: Position { x: 100., y: 100. },
                                width: 4.,
                            }),
                        },
                    )],
                    cx,
                )
                .unwrap();
        });
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("canvas-save").unwrap();
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    for _ in 0..400 {
        cx.run_until_parked();
        if view.read_with(cx, |view, _| {
            view.canvases.draft.as_ref().unwrap().expected_revision() == 1
        }) {
            break;
        }
        cx.background_executor
            .spawn(async {
                std::thread::sleep(Duration::from_millis(5));
            })
            .await;
    }
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.canvases.draft.as_ref().unwrap().expected_revision(),
            1,
            "{:?}",
            view.canvases.error
        );
        assert!(!view.canvas_dirty(cx));
        assert_eq!(view.canvas_marks(cx)[0].id, mark_id);
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("annotation-error").is_none(),
        "a successful save must not leave an empty error banner"
    );
    let bounds = cx.debug_bounds("canvas-attach").unwrap();
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    let pinned = view.read_with(cx, |view, _| view.attaching.capture().0[0].clone());
    cx.run_until_parked();
    let bounds = cx.debug_bounds("canvas-close").unwrap();
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    cx.update(|window, cx| view.update(cx, |view, cx| view.open_canvas(window, cx)));
    for _ in 0..200 {
        cx.run_until_parked();
        if !view.read_with(cx, |view, _| view.canvases.loading) {
            break;
        }
        cx.background_executor
            .spawn(async {
                std::thread::sleep(Duration::from_millis(5));
            })
            .await;
    }
    let bounds = cx.debug_bounds("canvas-library").unwrap();
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    let bounds = cx.debug_bounds("canvas-scene-0").unwrap();
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    view.read_with(cx, |view, cx| {
        assert_eq!(view.canvas_marks(cx)[0].id, mark_id);
        assert_eq!(view.attaching.capture().0[0], pinned);
    });
    view.update(cx, |view, cx| {
        let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
        editor.update(cx, |editor, cx| {
            editor
                .append_additions(
                    vec![(
                        "b".repeat(32),
                        Shape {
                            color: Color::Blue,
                            mark: Mark::Line(Stroke {
                                start: Position { x: 20., y: 20. },
                                end: Position { x: 110., y: 110. },
                                width: 4.,
                            }),
                        },
                    )],
                    cx,
                )
                .unwrap();
        });
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("canvas-save").unwrap();
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    for _ in 0..400 {
        cx.run_until_parked();
        if view.read_with(cx, |view, _| view.canvases.error.is_some()) {
            break;
        }
        cx.background_executor
            .spawn(async {
                std::thread::sleep(Duration::from_millis(5));
            })
            .await;
    }
    view.read_with(cx, |view, _| {
        assert!(
            view.canvases.error.is_some(),
            "lost response must be reported"
        );
        assert!(view.canvases.draft.as_ref().unwrap().pending.is_some());
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("canvas-save").unwrap();
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    for _ in 0..400 {
        cx.run_until_parked();
        if view.read_with(cx, |view, _| {
            view.canvases.draft.as_ref().unwrap().expected_revision() == 2
        }) {
            break;
        }
        cx.background_executor
            .spawn(async {
                std::thread::sleep(Duration::from_millis(5));
            })
            .await;
    }
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.canvases.draft.as_ref().unwrap().expected_revision(),
            2,
            "{:?}",
            view.canvases.error
        );
        assert_eq!(view.attaching.capture().0[0], pinned);
    });
    {
        let requests = saves.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(
            requests[1], requests[2],
            "retry must preserve the operation and snapshot"
        );
    }
    assert_eq!(history.lock().unwrap().len(), 2);
    view.update(cx, |view, cx| {
        view.steering.set_controller("other".into());
        cx.notify();
    });
    cx.run_until_parked();
    let take = cx
        .debug_bounds("canvas-take-control")
        .expect("explicit control action");
    cx.simulate_click(take.center(), ev_gui::Modifiers::default());
    for _ in 0..200 {
        cx.run_until_parked();
        if view.read_with(cx, |view, _| view.takes().is_none()) {
            break;
        }
        cx.background_executor
            .spawn(async {
                std::thread::sleep(Duration::from_millis(5));
            })
            .await;
    }
    view.read_with(cx, |view, _| {
        assert!(view.takes().is_none(), "{:?}", view.canvases.error);
    });
}

#[ev_gui::test]
fn dirty_close_keeps_draft_and_closed_session_is_read_only(cx: &mut ev_gui::TestAppContext) {
    use crate::annotation::geometry::{Color, Mark, Position, Shape, Stroke};
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
    let (view, cx) = cx.add_window_view(|_, cx| {
        let (tx, rx) = async_channel::unbounded();
        std::mem::forget(tx);
        SessionView::with_feed(
            "local".into(),
            "canvas-session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
    let saved = scene(&"a".repeat(32), 1);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_canvas_draft(Draft::from_scene(saved.clone()), window, cx);
        });
    });
    view.update(cx, |view, cx| {
        let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
        editor.update(cx, |editor, cx| {
            editor
                .append_additions(
                    vec![(
                        "b".repeat(32),
                        Shape {
                            color: Color::Red,
                            mark: Mark::Line(Stroke {
                                start: Position { x: 10., y: 10. },
                                end: Position { x: 100., y: 100. },
                                width: 4.,
                            }),
                        },
                    )],
                    cx,
                )
                .unwrap();
        });
        view.close_canvas(cx);
        assert!(view.canvases.confirm_close);
        assert!(view.has_image_edit(cx));
        assert_eq!(view.canvas_marks(cx).len(), 1);
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("canvas-keep").unwrap();
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    view.read_with(cx, |view, cx| {
        assert!(!view.canvases.confirm_close);
        assert_eq!(view.canvas_marks(cx).len(), 1);
    });
    view.update(cx, |view, cx| {
        view.discard_canvas(cx);
        view.transcript.state.closed = true;
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_canvas_draft(Draft::from_scene(saved.clone()), window, cx);
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(
            view.canvases
                .editor
                .as_ref()
                .unwrap()
                .readonly_image
                .is_some()
        );
        assert!(!view.has_image_edit(cx));
    });
    assert!(cx.debug_bounds("canvas-save").is_none());
    assert!(cx.debug_bounds("canvas-attach").is_none());
    view.update(cx, |view, cx| {
        view.discard_canvas(cx);
        view.transcript.state.closed = false;
        view.steering.set_controller("another-client".into());
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_canvas_draft(Draft::from_scene(saved), window, cx);
        });
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("canvas-save").is_none());
    view.read_with(cx, |view, _| {
        assert!(
            view.canvases
                .editor
                .as_ref()
                .unwrap()
                .readonly_image
                .is_some()
        );
        assert_eq!(view.steering.controller, "another-client");
    });
}

#[ev_gui::test]
async fn failed_upload_retains_editor_and_close_choice(cx: &mut ev_gui::TestAppContext) {
    use crate::annotation::geometry::{Color, Mark, Position, Shape, Stroke};
    use std::time::Duration;
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
    let (view, cx) = cx.add_window_view(|_, cx| {
        let (tx, rx) = async_channel::unbounded();
        std::mem::forget(tx);
        SessionView::with_feed(
            "local".into(),
            "canvas-session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
    let saved = scene(&"a".repeat(32), 1);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_canvas_draft(Draft::from_scene(saved), window, cx);
        });
    });
    view.update(cx, |view, cx| {
        let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
        editor.update(cx, |editor, cx| {
            editor
                .append_additions(
                    vec![(
                        "b".repeat(32),
                        Shape {
                            color: Color::Red,
                            mark: Mark::Line(Stroke {
                                start: Position { x: 10., y: 10. },
                                end: Position { x: 100., y: 100. },
                                width: 4.,
                            }),
                        },
                    )],
                    cx,
                )
                .unwrap();
        });
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("canvas-save").unwrap();
    cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
    for _ in 0..400 {
        cx.run_until_parked();
        if view.read_with(cx, |view, _| view.canvases.error.is_some()) {
            break;
        }
        cx.background_executor
            .spawn(async {
                std::thread::sleep(Duration::from_millis(5));
            })
            .await;
    }
    view.update(cx, |view, cx| {
        assert!(view.canvases.error.is_some());
        assert_eq!(view.canvas_marks(cx)[0].id, "b".repeat(32));
        assert_eq!(view.canvases.draft.as_ref().unwrap().expected_revision(), 1);
        view.close_canvas(cx);
        assert!(view.canvases.confirm_close);
    });
}

#[ev_gui::test]
#[expect(
    clippy::too_many_lines,
    reason = "the loopback owner and UI assertions exercise one revision conflict"
)]
async fn conflict_keeps_local_editor_and_saved_base(cx: &mut ev_gui::TestAppContext) {
    use crate::annotation::geometry::{Color, Mark, Position, Shape, Stroke};
    use std::io::{Read as _, Write as _};
    use std::time::Duration;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = ev_client::Client::new(
        ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "test",
    );
    std::thread::spawn(move || {
        loop {
            let (mut stream, _) = listener.accept().unwrap();
            let mut header = Vec::new();
            let mut byte = [0];
            while !header.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                header.push(byte[0]);
            }
            let head = String::from_utf8(header).unwrap();
            if head.starts_with("GET ") {
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                    )
                    .unwrap();
                continue;
            }
            let len: usize = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .map(|v| v.trim().parse().unwrap())
                })
                .unwrap_or_else(|| panic!("missing content-length: {head}"));
            let mut body = vec![0; len];
            stream.read_exact(&mut body).unwrap();
            let reply = br#"{"error":"revision conflict","code":"conflict"}"#;
            write!(
                stream,
                "HTTP/1.1 409 Conflict\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reply.len()
            )
            .unwrap();
            stream.write_all(reply).unwrap();
            break;
        }
    });
    let (view, cx) = cx.add_window_view(|_, cx| {
        let (tx, rx) = async_channel::unbounded();
        std::mem::forget(tx);
        SessionView::with_feed(
            "local".into(),
            "canvas-session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
    let saved = scene(&"a".repeat(32), 1);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_canvas_draft(Draft::from_scene(saved.clone()), window, cx);
        });
    });
    view.update(cx, |view, cx| {
        let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
        editor.update(cx, |editor, cx| {
            editor
                .append_additions(
                    vec![(
                        "b".repeat(32),
                        Shape {
                            color: Color::Red,
                            mark: Mark::Line(Stroke {
                                start: Position { x: 10., y: 10. },
                                end: Position { x: 100., y: 100. },
                                width: 4.,
                            }),
                        },
                    )],
                    cx,
                )
                .unwrap();
        });
        let mut next = saved.clone();
        next.revision = 2;
        next.marks = view.canvas_marks(cx);
        let save = CanvasSave {
            operation: "c".repeat(32),
            expected_revision: 1,
            scene: next,
        };
        view.canvases.draft.as_mut().unwrap().pending = Some(save.clone());
        view.send_canvas(save, false, cx);
    });
    for _ in 0..400 {
        cx.run_until_parked();
        if view.read_with(cx, |view, _| view.canvases.error.is_some()) {
            break;
        }
        cx.background_executor
            .spawn(async {
                std::thread::sleep(Duration::from_millis(5));
            })
            .await;
    }
    view.read_with(cx, |view, cx| {
        assert!(view.canvases.error.as_ref().unwrap().contains("conflict"));
        assert_eq!(
            view.canvases.draft.as_ref().unwrap().saved.as_ref(),
            Some(&saved)
        );
        assert!(view.canvases.draft.as_ref().unwrap().pending.is_none());
        assert_eq!(view.canvas_marks(cx)[0].id, "b".repeat(32));
        assert!(view.canvas_dirty(cx));
    });
}

#[ev_gui::test]
fn label_edit_is_finished_before_dirty_close(cx: &mut ev_gui::TestAppContext) {
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
    let (view, cx) = cx.add_window_view(|_, cx| {
        cx.bind_keys(ev_view_ui::editor::bindings());
        let (tx, rx) = async_channel::unbounded();
        std::mem::forget(tx);
        SessionView::with_feed(
            "local".into(),
            "canvas-session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
    let saved = scene(&"a".repeat(32), 1);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_canvas_draft(Draft::from_scene(saved), window, cx);
        });
    });
    cx.run_until_parked();
    let text = cx.debug_bounds("annotation-Text").unwrap();
    cx.simulate_click(text.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    let sheet = cx.debug_bounds("annotation-editor").unwrap();
    cx.simulate_click(sheet.center(), ev_gui::Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(
            view.canvases
                .editor
                .as_ref()
                .unwrap()
                .editor
                .read(cx)
                .is_editing_label()
        );
        assert!(view.canvas_dirty(cx));
    });
    cx.simulate_input("hello canvas");
    view.update(cx, |view, cx| {
        view.close_canvas(cx);
        assert!(view.canvases.confirm_close);
        assert!(!view.canvases.editor.as_ref().unwrap().editor.read(cx).is_editing_label());
        assert!(matches!(&view.canvas_marks(cx)[0].mark, ev_protocol::CanvasMarkKind::Text { body, .. } if body == "hello canvas"));
    });
}

#[ev_gui::test]
fn in_progress_stroke_is_unsaved_work(cx: &mut ev_gui::TestAppContext) {
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
    let (view, cx) = cx.add_window_view(|_, cx| {
        let (tx, rx) = async_channel::unbounded();
        std::mem::forget(tx);
        SessionView::with_feed(
            "local".into(),
            "canvas-session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1200.), px(800.)));
    let saved = scene(&"a".repeat(32), 1);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_canvas_draft(Draft::from_scene(saved), window, cx);
        });
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("annotation-editor").unwrap();
    let start = bounds.center();
    let end = start + point(px(50.), px(50.));
    cx.simulate_mouse_down(
        start,
        ev_gui::MouseButton::Left,
        ev_gui::Modifiers::default(),
    );
    cx.simulate_mouse_move(
        end,
        Some(ev_gui::MouseButton::Left),
        ev_gui::Modifiers::default(),
    );
    view.read_with(cx, |view, cx| {
        assert!(
            view.has_image_edit(cx),
            "an unfinished stroke must guard close and quit"
        );
    });
    cx.simulate_mouse_up(end, ev_gui::MouseButton::Left, ev_gui::Modifiers::default());
}

#[test]
fn unknown_outcome_keeps_request_and_draft() {
    let original = scene("a", 1);
    let mut draft = Draft::from_scene(original.clone());
    let mut next = original.clone();
    next.revision = 2;
    draft.pending = Some(CanvasSave {
        operation: "operation".into(),
        expected_revision: 1,
        scene: next.clone(),
    });
    assert!(!draft.saved(original));
    assert_eq!(draft.pending.as_ref().unwrap().operation, "operation");
    assert!(draft.saved(next));
    assert!(draft.pending.is_none());
    assert_eq!(draft.expected_revision(), 2);
    assert!(!draft.dirty(&[]));
}
