use super::*;
use ev_gui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use ev_protocol::{
    Attachment, CANVAS_SCHEMA, CanvasColor, CanvasMark, CanvasMarkKind, CanvasPoint, CanvasStroke,
};
use std::io::{Read as _, Write as _};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

fn scene(revision: u64) -> CanvasScene {
    CanvasScene {
        schema: CANVAS_SCHEMA,
        id: "a".repeat(32),
        name: "History fixture".into(),
        width: 640,
        height: 640,
        revision,
        marks: vec![CanvasMark {
            id: "b".repeat(32),
            color: CanvasColor::Red,
            mark: CanvasMarkKind::Line(CanvasStroke {
                start: CanvasPoint { x: 100., y: 100. },
                end: CanvasPoint { x: 540., y: 540. },
                width: 8.,
            }),
        }],
        preview: Attachment {
            reference: format!("{revision:064x}"),
            name: "history.png".into(),
            mime: "image/png".into(),
            width: 640,
            height: 640,
            size: 100,
        },
    }
}

fn setup(
    cx: &mut TestAppContext,
    client: ev_client::Client,
) -> (Entity<SessionView>, &mut VisualTestContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        let (tx, rx) = async_channel::unbounded();
        std::mem::forget(tx);
        SessionView::with_feed(
            "local".into(),
            "history-session".into(),
            client,
            crate::subagent::Clients::default(),
            rx,
            cx,
        )
    });
    cx.simulate_resize(ev_gui::size(px(1440.), px(1000.)));
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.canvases.scenes = vec![scene(2), scene(1)];
            view.open_canvas_draft(super::super::Draft::from_scene(scene(2)), window, cx);
        });
    });
    cx.run_until_parked();
    (view, cx)
}

fn history_revisions(view: &SessionView) -> (u64, u64) {
    (
        view.canvases
            .history
            .selected
            .as_ref()
            .unwrap()
            .scene
            .revision,
        view.canvases
            .history
            .latest
            .as_ref()
            .unwrap()
            .scene
            .revision,
    )
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"));
    assert!(
        bounds.size.width > px(0.) && bounds.size.height > px(0.),
        "zero-sized {selector}"
    );
    cx.simulate_click(bounds.center(), Modifiers::default());
}

async fn wait(
    view: &Entity<SessionView>,
    cx: &mut VisualTestContext,
    ready: impl Fn(&SessionView) -> bool,
) {
    for _ in 0..400 {
        cx.run_until_parked();
        if view.read_with(cx, |view, _| ready(view)) {
            return;
        }
        cx.background_executor
            .spawn(async {
                std::thread::sleep(Duration::from_millis(5));
            })
            .await;
    }
    panic!("history request did not settle");
}

fn dirty(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        let editor = &view.canvases.editor.as_ref().unwrap().editor;
        editor.update(cx, |editor, cx| {
            editor
                .append_additions(
                    crate::canvas_adapter::into_shapes(vec![CanvasMark {
                        id: "c".repeat(32),
                        color: CanvasColor::Blue,
                        mark: CanvasMarkKind::Line(CanvasStroke {
                            start: CanvasPoint { x: 80., y: 100. },
                            end: CanvasPoint { x: 80., y: 540. },
                            width: 4.,
                        }),
                    }]),
                    cx,
                )
                .unwrap();
        });
    });
}

fn read_request(stream: &mut std::net::TcpStream) -> (String, Vec<u8>) {
    let mut header = Vec::new();
    let mut byte = [0];
    while !header.ends_with(b"\r\n\r\n") {
        stream.read_exact(&mut byte).unwrap();
        header.push(byte[0]);
    }
    let header = String::from_utf8(header).unwrap();
    let len: usize = header
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse().unwrap())
        })
        .unwrap_or(0);
    let mut body = vec![0; len];
    stream.read_exact(&mut body).unwrap();
    (header, body)
}

struct Server {
    client: ev_client::Client,
    state: Arc<Mutex<CanvasState>>,
    sent: Arc<Mutex<Vec<CanvasSave>>>,
    stop: Arc<AtomicBool>,
    refusal: Arc<Mutex<Option<&'static str>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn new(lose_first: bool, server_latest: u64) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let state = Arc::new(Mutex::new(CanvasState {
            scenes: (1..=server_latest).map(scene).collect(),
            ..CanvasState::default()
        }));
        let sent = Arc::new(Mutex::new(Vec::<CanvasSave>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let refusal = Arc::new(Mutex::new(None::<&'static str>));
        let server_refusal = refusal.clone();
        let server_state = state.clone();
        let server_sent = sent.clone();
        let server_stop = stop.clone();
        let thread = std::thread::spawn(move || {
            while !server_stop.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let (header, body) = read_request(&mut stream);
                let (status, reply) = if header.starts_with("GET ")
                    && !header.contains("/canvases ")
                {
                    // normal view discovery is unrelated to this canvas fixture.
                    ("200 OK", b"{}".to_vec())
                } else if header.starts_with("GET ") {
                    (
                        "200 OK",
                        serde_json::to_vec(&*server_state.lock().unwrap()).unwrap(),
                    )
                } else {
                    // restore must reuse the immutable blob, not upload or claim control.
                    assert!(header.contains("/canvases/revisions "), "{header}");
                    let save: CanvasSave = serde_json::from_slice(&body).unwrap();
                    let mut sent = server_sent.lock().unwrap();
                    sent.push(save.clone());
                    let mut state = server_state.lock().unwrap();
                    if let Some(code) = *server_refusal.lock().unwrap() {
                        (
                            "409 Conflict",
                            serde_json::to_vec(&serde_json::json!({"error":code,"code":code}))
                                .unwrap(),
                        )
                    } else if let Some(receipt) = state
                        .saves
                        .iter()
                        .find(|receipt| receipt.operation == save.operation)
                    {
                        assert_eq!(receipt, &save, "retry changed content");
                        ("200 OK", serde_json::to_vec(&receipt.scene).unwrap())
                    } else if state.scenes.iter().map(|scene| scene.revision).max()
                        != Some(save.expected_revision)
                    {
                        (
                            "409 Conflict",
                            br#"{"error":"canvas revision changed","code":"conflict"}"#.to_vec(),
                        )
                    } else {
                        state.scenes.push(save.scene.clone());
                        state.saves.push(save.clone());
                        if lose_first && sent.len() == 1 {
                            continue;
                        }
                        ("200 OK", serde_json::to_vec(&save.scene).unwrap())
                    }
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.len()
                )
                .unwrap();
                stream.write_all(&reply).unwrap();
            }
        });
        Self {
            client,
            state,
            sent,
            stop,
            refusal,
            thread: Some(thread),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let result = self.thread.take().unwrap().join();
        if !std::thread::panicking() {
            result.unwrap();
        }
    }
}

#[test]
fn restore_copies_snapshot_and_blob_but_uses_latest_cas() {
    let chosen = scene(1);
    let latest = scene(8);
    let save = restore_request(&chosen, &latest).unwrap();
    assert_eq!(save.expected_revision, 8);
    assert_eq!(save.scene.revision, 9);
    let mut expected = chosen.clone();
    expected.revision = 9;
    assert_eq!(save.scene, expected);
    assert_ne!(
        save.operation,
        restore_request(&chosen, &latest).unwrap().operation
    );
    let mut other = latest.clone();
    other.id = "f".repeat(32);
    assert!(restore_request(&chosen, &other).is_err());
    let mut unknown = chosen.clone();
    unknown.schema += 1;
    assert!(restore_request(&unknown, &latest).is_err());
}

#[test]
fn incoming_state_only_resolves_an_exact_restore_receipt() {
    let save = restore_request(&scene(1), &scene(2)).unwrap();
    let mut history = History {
        pending: Some(save.clone()),
        ..History::default()
    };
    let mut changed = save.clone();
    changed.expected_revision += 1;
    history.reconcile(&CanvasState {
        saves: vec![changed],
        scenes: vec![save.scene.clone()],
        ..CanvasState::default()
    });
    assert_eq!(
        history.pending,
        Some(save.clone()),
        "a matching scene or operation alone is not a receipt"
    );
    history.reconcile(&CanvasState {
        saves: vec![save],
        ..CanvasState::default()
    });
    assert!(history.pending.is_none());
    assert!(history.notice.is_some());
}

#[ev_gui::test]
async fn history_read_and_open_latest_preserve_editor_selection_and_undo(cx: &mut TestAppContext) {
    let server = Server::new(false, 2);
    let (view, cx) = setup(cx, server.client.clone());
    dirty(&view, cx);
    click(cx, "annotation-Select");
    let bounds = cx.debug_bounds("annotation-editor").unwrap();
    cx.simulate_click(bounds.center(), Modifiers::default());
    let (editor, before, selection) = view.read_with(cx, |view, cx| {
        let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
        let selection = editor
            .read(cx)
            .selected_ids()
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        (editor, view.canvas_marks(cx), selection)
    });
    assert_eq!(selection, vec!["b".repeat(32)]);
    click(cx, "canvas-history");
    click(cx, "canvas-history-revision-1");
    wait(&view, cx, |view| !view.canvases.history.preparing).await;
    view.read_with(cx, |view, cx| {
        assert_eq!(history_revisions(view), (1, 2));
        assert_eq!(view.canvases.editor.as_ref().unwrap().editor, editor);
        assert_eq!(view.canvas_marks(cx), before);
        assert_eq!(editor.read(cx).selected_ids(), selection);
        assert!(view.canvas_dirty(cx));
    });
    let history_bounds = cx.debug_bounds("canvas-history-panel").unwrap();
    let editor_bounds = cx.debug_bounds("canvas-editor-frame").unwrap();
    assert!(history_bounds.size.width > px(0.) && history_bounds.size.height > px(0.));
    assert!(editor_bounds.size.width > px(0.) && editor_bounds.size.height > px(0.));
    assert!(
        editor_bounds.right() <= history_bounds.left(),
        "comparison must be alongside, not on top of the draft"
    );
    // a refresh shows a new latest while retaining the historical choice and draft.
    server.state.lock().unwrap().scenes.push(scene(3));
    click(cx, "canvas-history-refresh");
    wait(&view, cx, |view| {
        !view.canvases.loading && !view.canvases.history.preparing
    })
    .await;
    click(cx, "canvas-open-latest");
    view.read_with(cx, |view, cx| {
        assert_eq!(history_revisions(view), (1, 3));
        assert_eq!(view.canvas_marks(cx), before);
        assert_eq!(editor.read(cx).selected_ids(), selection);
    });
    // rendering is a cache read, not another rasterization or texture allocation.
    let image = view.read_with(cx, |view, _| {
        view.canvases
            .history
            .selected
            .as_ref()
            .unwrap()
            .image
            .as_ref()
            .unwrap()
            .clone()
    });
    for _ in 0..3 {
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
    }
    view.read_with(cx, |view, _| {
        assert!(Arc::ptr_eq(
            &image,
            view.canvases
                .history
                .selected
                .as_ref()
                .unwrap()
                .image
                .as_ref()
                .unwrap()
        ));
    });
    click(cx, "annotation-Undo");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.canvas_marks(cx), scene(2).marks);
    });
    assert!(
        server.sent.lock().unwrap().is_empty(),
        "reading history must not mutate the server"
    );
}

#[ev_gui::test]
async fn lost_restore_reply_retries_exactly_after_history_close_and_keeps_dirty_draft(
    cx: &mut TestAppContext,
) {
    let server = Server::new(true, 2);
    let (view, cx) = setup(cx, server.client.clone());
    click(cx, "canvas-history");
    click(cx, "canvas-history-revision-1");
    click(cx, "canvas-history-restore");
    assert!(
        server.sent.lock().unwrap().is_empty(),
        "confirmation must precede the append"
    );
    click(cx, "canvas-history-confirm");
    wait(&view, cx, |view| !view.canvases.history.sending).await;
    let pending = view.read_with(cx, |view, cx| {
        assert!(!view.canvas_dirty(cx));
        assert!(
            view.has_local_work(cx),
            "an unresolved restore alone must guard close and quit"
        );
        assert!(
            view.canvases
                .history
                .error
                .as_ref()
                .unwrap()
                .contains("unknown")
        );
        assert_eq!(view.canvas_marks(cx), scene(2).marks);
        view.canvases.history.pending.clone().unwrap()
    });
    dirty(&view, cx);
    wait(&view, cx, |view| !view.canvases.history.preparing).await;
    click(cx, "canvas-history-close");
    view.read_with(cx, |view, cx| {
        assert!(view.has_local_work(cx));
        assert_eq!(view.canvases.history.pending, Some(pending.clone()));
    });
    view.update(cx, |view, cx| {
        let mut other = scene(1);
        other.id = "f".repeat(32);
        view.canvases.scenes.push(other);
        cx.notify();
    });
    click(cx, "canvas-library");
    click(cx, "canvas-scene-history-1");
    wait(&view, cx, |view| !view.canvases.history.preparing).await;
    view.read_with(cx, |view, _| {
        let selected = view.canvases.history.selected.as_ref().unwrap();
        assert_eq!(selected.scene.id, pending.scene.id);
        assert!(
            selected.image.is_some(),
            "reopening a pending history must prepare its preserved snapshot"
        );
        assert_eq!(view.canvases.history.pending, Some(pending.clone()));
    });
    // even a newer local latest cannot rebase the unknown operation.
    view.update(cx, |view, cx| {
        view.canvases.scenes.push(scene(4));
        view.canvas_history_changed(cx);
    });
    click(cx, "canvas-history-retry");
    wait(&view, cx, |view| !view.canvases.history.sending).await;
    view.read_with(cx, |view, cx| {
        assert!(view.canvases.history.pending.is_none());
        assert!(
            view.canvases
                .history
                .notice
                .as_ref()
                .unwrap()
                .contains("new revision 3")
        );
        assert_eq!(view.canvases.draft.as_ref().unwrap().expected_revision(), 2);
        assert_eq!(
            view.canvases
                .history
                .selected
                .as_ref()
                .unwrap()
                .scene
                .revision,
            1
        );
        assert_eq!(view.canvas_marks(cx).len(), 2);
        assert!(view.canvas_dirty(cx));
    });
    let sent = server.sent.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], pending);
    assert_eq!(sent[0], sent[1]);
    assert_eq!(sent[0].scene.preview, scene(1).preview);
    assert_eq!(
        server.state.lock().unwrap().scenes.len(),
        3,
        "one append despite lost response"
    );
}

#[ev_gui::test]
async fn stale_restore_keeps_draft_and_selection_and_refreshes_latest(cx: &mut TestAppContext) {
    let server = Server::new(false, 3);
    let (view, cx) = setup(cx, server.client.clone());
    dirty(&view, cx);
    let before = view.read_with(cx, SessionView::canvas_marks);
    click(cx, "canvas-history");
    click(cx, "canvas-history-revision-1");
    click(cx, "canvas-history-restore");
    click(cx, "canvas-history-confirm");
    wait(&view, cx, |view| !view.canvases.history.sending).await;
    view.read_with(cx, |view, cx| {
        assert!(view.canvases.history.pending.is_none());
        assert!(
            view.canvases
                .history
                .error
                .as_ref()
                .unwrap()
                .contains("409")
        );
        assert_eq!(view.canvas_marks(cx), before);
        assert_eq!(view.canvases.draft.as_ref().unwrap().expected_revision(), 2);
        assert_eq!(
            view.canvases
                .history
                .selected
                .as_ref()
                .unwrap()
                .scene
                .revision,
            1
        );
    });
    click(cx, "canvas-history-refresh");
    wait(&view, cx, |view| {
        !view.canvases.loading && !view.canvases.history.preparing
    })
    .await;
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.canvases
                .history
                .latest
                .as_ref()
                .unwrap()
                .scene
                .revision,
            3
        );
        assert_eq!(
            view.canvases
                .history
                .selected
                .as_ref()
                .unwrap()
                .scene
                .revision,
            1
        );
        assert_eq!(view.canvas_marks(cx), before);
    });
    assert_eq!(
        server.sent.lock().unwrap().len(),
        1,
        "refresh must not silently retry"
    );
    click(cx, "canvas-history-restore");
    click(cx, "canvas-history-confirm");
    wait(&view, cx, |view| !view.canvases.history.sending).await;
    let sent = server.sent.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0].operation, sent[1].operation);
    assert_eq!(sent[1].expected_revision, 3);
    assert_eq!(sent[1].scene.revision, 4);
    view.read_with(cx, |view, cx| assert_eq!(view.canvas_marks(cx), before));
}

#[ev_gui::test]
fn closed_and_observer_history_never_claim_control_or_restore(cx: &mut TestAppContext) {
    let server = Server::new(false, 2);
    let (view, cx) = setup(cx, server.client.clone());
    click(cx, "canvas-history");
    view.update(cx, |view, cx| {
        view.transcript.state.closed = true;
        view.confirm_canvas_restore(cx);
        view.restore_canvas_revision(cx);
        assert!(view.canvases.history.confirm.is_none());
        assert!(view.canvases.history.pending.is_none());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("canvas-history-restore").is_none());
    assert!(cx.debug_bounds("canvas-history-revision-1").is_some());
    view.update(cx, |view, cx| {
        view.transcript.state.closed = false;
        view.steering.set_controller("another-client".into());
        view.confirm_canvas_restore(cx);
        view.restore_canvas_revision(cx);
        assert_eq!(view.steering.controller, "another-client");
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("canvas-history-restore").is_none());
    assert!(server.sent.lock().unwrap().is_empty());
}

#[ev_gui::test]
fn changed_latest_invalidates_confirmation_without_silently_rebasing(cx: &mut TestAppContext) {
    let server = Server::new(false, 3);
    let (view, cx) = setup(cx, server.client.clone());
    click(cx, "canvas-history");
    click(cx, "canvas-history-revision-1");
    click(cx, "canvas-history-restore");
    view.update(cx, |view, cx| {
        view.canvases.scenes.push(scene(3));
        view.canvas_history_changed(cx);
    });
    click(cx, "canvas-history-confirm");
    view.read_with(cx, |view, _| {
        assert!(view.canvases.history.pending.is_none());
        assert!(view.canvases.history.confirm.is_none());
        assert!(
            view.canvases
                .history
                .error
                .as_ref()
                .unwrap()
                .contains("Latest revision changed")
        );
        assert_eq!(
            view.canvases
                .history
                .selected
                .as_ref()
                .unwrap()
                .scene
                .revision,
            1
        );
    });
    assert!(server.sent.lock().unwrap().is_empty());
}

#[ev_gui::test]
async fn refresh_reconciles_uncertain_restore_without_another_mutation(cx: &mut TestAppContext) {
    let server = Server::new(true, 2);
    let (view, cx) = setup(cx, server.client.clone());
    click(cx, "canvas-history");
    click(cx, "canvas-history-revision-1");
    click(cx, "canvas-history-restore");
    click(cx, "canvas-history-confirm");
    wait(&view, cx, |view| !view.canvases.history.sending).await;
    view.read_with(cx, |view, _| {
        assert!(view.canvases.history.pending.is_some());
    });
    click(cx, "canvas-history-refresh");
    wait(&view, cx, |view| {
        !view.canvases.loading && !view.canvases.history.preparing
    })
    .await;
    view.read_with(cx, |view, cx| {
        assert!(!view.canvas_history_has_pending());
        assert!(!view.has_local_work(cx));
        assert_eq!(view.canvases.draft.as_ref().unwrap().expected_revision(), 2);
        assert_eq!(history_revisions(view), (1, 3));
        assert_eq!(view.canvas_marks(cx), scene(2).marks);
    });
    assert_eq!(server.sent.lock().unwrap().len(), 1);
}

#[ev_gui::test]
async fn save_conflict_opens_latest_alongside_the_preserved_draft(cx: &mut TestAppContext) {
    let server = Server::new(false, 3);
    let (view, cx) = setup(cx, server.client.clone());
    dirty(&view, cx);
    let before = view.read_with(cx, SessionView::canvas_marks);
    view.update(cx, |view, cx| {
        let mut save = restore_request(&scene(2), &scene(2)).unwrap();
        save.scene.marks = before.clone();
        view.canvases.draft.as_mut().unwrap().pending = Some(save);
        cx.notify();
    });
    click(cx, "canvas-save");
    wait(&view, cx, |view| view.canvases.error.is_some()).await;
    view.read_with(cx, |view, _| {
        assert!(view.canvases.error.as_ref().unwrap().contains("conflict"));
    });
    click(cx, "canvas-conflict-latest");
    wait(&view, cx, |view| {
        !view.canvases.loading && !view.canvases.history.preparing
    })
    .await;
    view.read_with(cx, |view, cx| {
        assert_eq!(view.canvas_marks(cx), before);
        assert!(view.canvas_dirty(cx));
        assert_eq!(view.canvases.draft.as_ref().unwrap().expected_revision(), 2);
        assert_eq!(history_revisions(view), (2, 3));
    });
    assert_eq!(server.sent.lock().unwrap().len(), 1);
}

async fn refused_retry_keeps_original_outcome(code: &'static str, cx: &mut TestAppContext) {
    let server = Server::new(true, 2);
    let (view, cx) = setup(cx, server.client.clone());
    click(cx, "canvas-history");
    click(cx, "canvas-history-revision-1");
    click(cx, "canvas-history-restore");
    click(cx, "canvas-history-confirm");
    wait(&view, cx, |view| !view.canvases.history.sending).await;
    let pending = view.read_with(cx, |view, _| view.canvases.history.pending.clone().unwrap());
    *server.refusal.lock().unwrap() = Some(code);
    click(cx, "canvas-history-retry");
    wait(&view, cx, |view| !view.canvases.history.sending).await;
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.canvases.history.pending,
            Some(pending.clone()),
            "admission refusal cannot prove whether the earlier request committed"
        );
        assert!(view.has_local_work(cx));
        assert_eq!(history_revisions(view), (1, 2));
        assert_eq!(view.canvas_marks(cx), scene(2).marks);
    });
    click(cx, "canvas-history-refresh");
    wait(&view, cx, |view| {
        !view.canvases.loading && !view.canvases.history.preparing
    })
    .await;
    view.read_with(cx, |view, _| {
        assert!(!view.canvas_history_has_pending());
        assert_eq!(history_revisions(view), (1, 3));
    });
    let sent = server.sent.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1]);
    assert_eq!(server.state.lock().unwrap().saves.len(), 1);
}

#[ev_gui::test]
async fn controller_loss_after_unknown_restore_keeps_identity_until_read_reconciliation(
    cx: &mut TestAppContext,
) {
    refused_retry_keeps_original_outcome("not_controller", cx).await;
}

#[ev_gui::test]
async fn session_close_after_unknown_restore_keeps_identity_until_read_reconciliation(
    cx: &mut TestAppContext,
) {
    refused_retry_keeps_original_outcome("closed", cx).await;
}

#[ev_gui::test]
fn cross_canvas_pending_restore_blocks_ask(cx: &mut TestAppContext) {
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
    let (view, cx) = setup(cx, client);
    cx.simulate_keystrokes("v");
    let bounds = cx.debug_bounds("annotation-editor").unwrap();
    cx.simulate_click(bounds.center(), Modifiers::default());
    view.update(cx, |view, cx| {
        assert_eq!(
            view.canvases
                .editor
                .as_ref()
                .unwrap()
                .editor
                .read(cx)
                .selected_ids(),
            vec!["b".repeat(32)]
        );
        view.canvases.history.pending = Some(restore_request(&scene(1), &scene(2)).unwrap());
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_canvas_ask(window, cx)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("canvas-ask-input").is_none(),
        "Ask must wait for the exact pending restore"
    );
}

#[ev_gui::test]
fn cross_canvas_pending_restore_blocks_decisions(cx: &mut TestAppContext) {
    let client = ev_client::Client::new(ev_client::Endpoint::Tcp("127.0.0.1:1".into()), "test");
    let (view, cx) = setup(cx, client);
    let request = "f".repeat(32);
    let proposal = ev_protocol::CanvasProposal {
        request: request.clone(),
        scene: scene(2).id,
        revision: 2,
        selected: vec!["b".repeat(32)],
        additions: vec![CanvasMark {
            id: "c".repeat(32),
            color: CanvasColor::Blue,
            mark: CanvasMarkKind::Line(CanvasStroke {
                start: CanvasPoint { x: 20., y: 100. },
                end: CanvasPoint { x: 40., y: 100. },
                width: 2.,
            }),
        }],
        reason: "Add a stage".into(),
        decision: None,
    };
    view.update(cx, |view, cx| {
        view.update_canvas_state(
            CanvasState {
                scenes: vec![scene(1), scene(2)],
                proposals: vec![proposal],
                requests: vec![ev_protocol::CanvasRequest {
                    id: request.clone(),
                    context: ev_protocol::CanvasContext {
                        scene: scene(2).id,
                        revision: 2,
                        selected: vec!["b".repeat(32)],
                    },
                    turn: Some("turn".into()),
                    active: false,
                    discarded: false,
                    inherited: false,
                }],
                ..CanvasState::default()
            },
            cx,
        );
        view.canvases.history.pending = Some(restore_request(&scene(1), &scene(2)).unwrap());
        view.show_canvas_proposal(request, cx);
    });
    cx.run_until_parked();
    for selector in ["canvas-proposal-accept", "canvas-proposal-reject"] {
        assert!(
            cx.debug_bounds(selector).is_none(),
            "{selector} must wait for the pending restore"
        );
    }
}
