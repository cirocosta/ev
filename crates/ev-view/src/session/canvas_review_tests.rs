//! Real headless controls against a loopback HTTP owner fixture.

use super::*;
use ev_gui::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px};
use ev_protocol::{
    Attachment, CanvasColor, CanvasMark, CanvasMarkKind, CanvasPoint, CanvasSave, CanvasStroke,
};
use std::io::{BufRead as _, Read as _, Write as _};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

fn mark(id: char, x: f32) -> CanvasMark {
    let stroke = CanvasStroke {
        start: CanvasPoint { x, y: x },
        end: CanvasPoint {
            x: x + 80.,
            y: x + 80.,
        },
        width: 4.,
    };
    CanvasMark {
        id: id.to_string().repeat(32),
        color: CanvasColor::Black,
        mark: if id == 'b' {
            CanvasMarkKind::Line(stroke)
        } else {
            CanvasMarkKind::Rectangle(stroke)
        },
    }
}

fn scene() -> CanvasScene {
    CanvasScene {
        schema: 1,
        id: "a".repeat(32),
        name: "Review canvas".into(),
        width: 640,
        height: 640,
        revision: 1,
        marks: vec![mark('b', 280.)],
        preview: Attachment {
            reference: "c".repeat(64),
            mime: "image/png".into(),
            name: "canvas.png".into(),
            width: 640,
            height: 640,
            size: 10,
        },
    }
}

fn proposal(request: char) -> CanvasProposal {
    CanvasProposal {
        request: request.to_string().repeat(32),
        scene: scene().id,
        revision: 1,
        selected: vec!["b".repeat(32)],
        additions: vec![mark('d', 50.), mark('e', 150.)],
        reason: "Show the two stages".into(),
        decision: None,
    }
}

fn state() -> CanvasState {
    let proposal = proposal('f');
    CanvasState {
        scenes: vec![scene()],
        requests: vec![CanvasRequest {
            id: proposal.request.clone(),
            context: CanvasContext {
                scene: proposal.scene.clone(),
                revision: 1,
                selected: proposal.selected.clone(),
            },
            turn: Some("turn".into()),
            active: false,
            discarded: false,
            inherited: false,
        }],
        proposals: vec![proposal],
        ..CanvasState::default()
    }
}

#[derive(Default)]
struct Wire {
    state: CanvasState,
    inputs: Vec<Input>,
    decisions: Vec<CanvasDecision>,
    uploads: Vec<Vec<u8>>,
    lose_input: bool,
    lose_decision: bool,
    refuse_decision: bool,
    decision_refusal_code: Option<&'static str>,
    saves: Vec<CanvasSave>,
    saves_to_lose: usize,
    save_refusal_code: Option<&'static str>,
}

struct Owner {
    client: ev_client::Client,
    wire: Arc<Mutex<Wire>>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Wire {
    fn reply(&mut self, head: &str, body: &[u8]) -> Option<Vec<u8>> {
        let reply = if head.starts_with("GET ") && head.contains("/canvases ") {
            serde_json::to_vec(&self.state).unwrap()
        } else if head.starts_with("GET ") {
            b"{}".to_vec()
        } else if head.contains("/inputs ") {
            self.inputs.push(serde_json::from_slice(body).unwrap());
            if self.lose_input {
                return None;
            }
            b"{}".to_vec()
        } else if head.contains("/blobs ") {
            self.uploads.push(body.to_vec());
            serde_json::to_vec(&Attachment {
                reference: "9".repeat(64),
                name: "preview.png".into(),
                mime: "image/png".into(),
                size: body.len() as u64,
                width: 640,
                height: 640,
            })
            .unwrap()
        } else if head.contains("/canvases/revisions ") {
            let save: CanvasSave = serde_json::from_slice(body).unwrap();
            if !self
                .state
                .saves
                .iter()
                .any(|s| s.operation == save.operation)
            {
                self.state.scenes.push(save.scene.clone());
                self.state.saves.push(save.clone());
            }
            if self.saves_to_lose > 0 {
                self.saves_to_lose -= 1;
                return None;
            }
            serde_json::to_vec(&save.scene).unwrap()
        } else if head.contains("/canvas-proposals/decisions ") {
            let request: CanvasDecision = serde_json::from_slice(body).unwrap();
            self.decisions.push(request.clone());
            if !self
                .state
                .decisions
                .iter()
                .any(|d| d.operation == request.operation)
            {
                let old = self
                    .state
                    .proposals
                    .iter_mut()
                    .find(|p| p.request == request.proposal)
                    .unwrap();
                old.decision = Some(request.decision);
                let proposal = old.clone();
                if request.decision == CanvasDecisionKind::Accept {
                    let mut next = self.state.scenes[0]
                        .append_additions(&proposal.additions)
                        .unwrap();
                    next.revision += 1;
                    next.preview = request.preview.clone().unwrap();
                    self.state.scenes.push(next);
                }
                self.state.decisions.push(request.clone());
            }
            if std::mem::take(&mut self.lose_decision) {
                return None;
            }
            serde_json::to_vec(
                self.state
                    .proposals
                    .iter()
                    .find(|p| p.request == request.proposal)
                    .unwrap(),
            )
            .unwrap()
        } else {
            panic!("unexpected route: {head}");
        };
        Some(reply)
    }
}

impl Owner {
    fn new() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let wire = Arc::new(Mutex::new(Wire {
            state: state(),
            ..Wire::default()
        }));
        let served = wire.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let worker = std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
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
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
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
                let refusal = {
                    let mut wire = served.lock().unwrap();
                    if head.contains("/canvases/revisions ") {
                        wire.saves.push(serde_json::from_slice(&body).unwrap());
                        wire.save_refusal_code
                    } else if head.contains("/canvas-proposals/decisions ") {
                        wire.decision_refusal_code
                            .or(wire.refuse_decision.then_some("not_controller"))
                    } else {
                        None
                    }
                };
                if let Some(code) = refusal {
                    let reply =
                        serde_json::to_vec(&serde_json::json!({"code":code,"error":code})).unwrap();
                    write!(
                        stream,
                        "HTTP/1.1 409 Conflict\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        reply.len()
                    )
                    .unwrap();
                    stream.write_all(&reply).unwrap();
                    continue;
                }
                let reply = served.lock().unwrap().reply(&head, &body);
                let Some(reply) = reply else {
                    continue;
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
        Self {
            client,
            wire,
            stop,
            worker: Some(worker),
        }
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let result = self.worker.take().unwrap().join();
        if !std::thread::panicking() {
            result.unwrap();
        }
    }
}

fn setup<'a>(
    owner: &Owner,
    cx: &'a mut TestAppContext,
) -> (Entity<SessionView>, &'a mut VisualTestContext) {
    let client = owner.client.clone();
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
    cx.simulate_resize(ev_gui::size(px(1200.), px(1000.)));
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.update_canvas_state(state(), cx);
            view.open_canvas_draft(super::super::Draft::from_scene(scene()), window, cx);
        });
    });
    cx.run_until_parked();
    (view, cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"));
    assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

async fn settled(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    for _ in 0..400 {
        cx.run_until_parked();
        if view.read_with(cx, |view, _| {
            !view.canvases.loading
                && !view
                    .canvases
                    .review
                    .ask
                    .as_ref()
                    .is_some_and(|ask| ask.sending)
        }) {
            return;
        }
        cx.background_executor
            .spawn(async {
                std::thread::sleep(Duration::from_millis(5));
            })
            .await;
    }
    panic!("canvas request did not settle");
}

fn select_original(view: &Entity<SessionView>, cx: &mut VisualTestContext) {
    click(cx, "annotation-Select");
    let area = cx.debug_bounds("annotation-editor").unwrap();
    cx.simulate_click(area.center(), Modifiers::default());
    view.read_with(cx, |view, cx| {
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
    });
}

#[ev_gui::test]
fn canvas_modal_blocks_background_clicks(cx: &mut TestAppContext) {
    use ev_gui::prelude::*;
    struct Host {
        view: Entity<SessionView>,
        clicks: usize,
    }
    impl ev_gui::Render for Host {
        fn render(
            &mut self,
            _: &mut ev_gui::Window,
            cx: &mut ev_gui::Context<Self>,
        ) -> impl ev_gui::IntoElement {
            ev_gui::div()
                .size_full()
                .child(
                    ev_gui::div()
                        .id("background-session-row")
                        .absolute()
                        .size_full()
                        .on_click(cx.listener(|host, _, _, _| host.clicks += 1)),
                )
                .child(self.view.clone())
        }
    }
    let owner = Owner::new();
    let client = owner.client.clone();
    let (host, cx) = cx.add_window_view(|_, cx| {
        let view = cx.new(|cx| {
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
        Host { view, clicks: 0 }
    });
    let view = host.read_with(cx, |host, _| host.view.clone());
    cx.simulate_resize(ev_gui::size(px(1200.), px(1000.)));
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.update_canvas_state(state(), cx);
            view.open_canvas_draft(super::super::Draft::from_scene(scene()), window, cx);
        });
    });
    click(cx, "canvas-library");
    assert_eq!(
        host.read_with(cx, |host, _| host.clicks),
        0,
        "modal clicks must not reach a session row behind the canvas"
    );
}

#[ev_gui::test]
fn canvas_ask_keeps_input_when_session_focus_is_restored(cx: &mut TestAppContext) {
    let owner = Owner::new();
    let (view, cx) = setup(&owner, cx);
    select_original(&view, cx);
    click(cx, "canvas-ask");
    cx.update(|window, cx| view.read(cx).focus_box(window, cx));
    cx.simulate_input("Add a publishing step");
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.canvases
                .review
                .ask
                .as_ref()
                .unwrap()
                .editor
                .read(cx)
                .text(),
            "Add a publishing step"
        );
        assert_eq!(view.editor.read(cx).text(), "");
        assert!(view.composer_hidden());
    });
}

#[ev_gui::test]
async fn ask_uses_explicit_text_typed_selection_and_exact_input_retry(cx: &mut TestAppContext) {
    let owner = Owner::new();
    owner.wire.lock().unwrap().lose_input = true;
    let (view, cx) = setup(&owner, cx);
    click(cx, "canvas-ask");
    assert!(
        view.read_with(cx, |view, _| view.canvases.review.ask.is_none()),
        "empty selection cannot create Ask"
    );
    select_original(&view, cx);
    click(cx, "canvas-ask");
    click(cx, "canvas-ask-send");
    assert!(
        owner.wire.lock().unwrap().inputs.is_empty(),
        "never dispatch an empty message"
    );
    click(cx, "canvas-ask-input");
    cx.simulate_input("Add two stages for these objects");
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.canvases
                .review
                .ask
                .as_ref()
                .unwrap()
                .editor
                .read(cx)
                .text(),
            "Add two stages for these objects"
        );
    });
    click(cx, "canvas-ask-send");
    settled(&view, cx).await;
    let input = view.read_with(cx, |view, _| {
        let ask = view
            .canvases
            .review
            .ask
            .as_ref()
            .expect("lost response retains Ask");
        ask.pending.clone().unwrap()
    });
    assert_eq!(input.text, "Add two stages for these objects");
    assert_eq!(
        input.canvas,
        Some(CanvasContext {
            scene: scene().id,
            revision: 1,
            selected: vec!["b".repeat(32)]
        })
    );
    assert_eq!(input.mode, ev_protocol::STEER);
    click(cx, "canvas-ask-cancel");
    assert!(view.read_with(cx, |view, _| view.canvases.review.ask.is_some()));
    owner.wire.lock().unwrap().lose_input = false;
    click(cx, "canvas-ask-send");
    settled(&view, cx).await;
    assert!(view.read_with(cx, |view, _| view.canvases.review.ask.is_none()));
    let wire = owner.wire.lock().unwrap();
    assert!(wire.inputs.len() >= 2);
    assert!(wire.inputs.iter().all(|sent| *sent == input));
    assert!(wire.decisions.is_empty(), "Ask never accepts a proposal");
}

#[ev_gui::test]
async fn preview_dismiss_and_reject_leave_document_and_export_unchanged(cx: &mut TestAppContext) {
    let owner = Owner::new();
    let (view, cx) = setup(&owner, cx);
    let before = Source::blank(640, 640)
        .export(
            &crate::canvas_adapter::into_shapes(scene().marks.clone())
                .into_iter()
                .map(|(_, s)| s)
                .collect::<Vec<_>>(),
        )
        .unwrap();
    click(cx, "canvas-proposal-0");
    assert!(cx.debug_bounds("canvas-proposal-accept").is_some());
    view.read_with(cx, |view, cx| {
        assert_eq!(view.canvas_marks(cx), scene().marks);
        assert!(!view.canvas_dirty(cx));
        let shapes = view
            .canvases
            .editor
            .as_ref()
            .unwrap()
            .editor
            .read(cx)
            .shapes();
        assert_eq!(Source::blank(640, 640).export(shapes).unwrap(), before);
    });
    click(cx, "canvas-proposal-dismiss");
    assert!(
        owner.wire.lock().unwrap().decisions.is_empty(),
        "dismiss is local only"
    );
    click(cx, "canvas-proposal-0");
    click(cx, "canvas-proposal-reject");
    settled(&view, cx).await;
    view.read_with(cx, |view, cx| {
        assert_eq!(view.canvas_marks(cx), scene().marks);
        assert!(!view.canvas_dirty(cx));
        assert_eq!(
            view.canvases.review.proposals[0].decision,
            Some(CanvasDecisionKind::Reject)
        );
    });
    let wire = owner.wire.lock().unwrap();
    assert_eq!(wire.decisions.len(), 1);
    assert_eq!(wire.decisions[0].decision, CanvasDecisionKind::Reject);
    assert!(wire.decisions[0].preview.is_none());
    assert_eq!(wire.uploads, [] as [std::vec::Vec<u8>; 0]);
}

#[ev_gui::test]
async fn accept_uploads_exact_combined_png_retries_and_undoes_once(cx: &mut TestAppContext) {
    let owner = Owner::new();
    owner.wire.lock().unwrap().lose_decision = true;
    let (view, cx) = setup(&owner, cx);
    click(cx, "canvas-proposal-0");
    click(cx, "canvas-proposal-accept");
    settled(&view, cx).await;
    view.read_with(cx, |view, cx| {
        assert!(view.canvases.review.pending.is_some());
        assert_eq!(
            view.canvas_marks(cx),
            scene().marks,
            "lost response must not apply optimistically"
        );
    });
    click(cx, "canvas-decision-retry");
    settled(&view, cx).await;
    view.read_with(cx, |view, cx| {
        assert!(view.canvases.review.pending.is_none());
        assert_eq!(view.canvas_marks(cx).len(), 3);
        assert_eq!(view.canvases.draft.as_ref().unwrap().expected_revision(), 2);
        assert!(!view.canvas_dirty(cx));
    });
    assert!(
        cx.debug_bounds("annotation-error").is_none(),
        "accepted decisions must clear the saving state, not show an empty error"
    );
    {
        let wire = owner.wire.lock().unwrap();
        assert_eq!(wire.decisions.len(), 2);
        assert_eq!(wire.decisions[0], wire.decisions[1]);
        assert_eq!(wire.uploads.len(), 1, "retry must not reupload");
        let combined = scene().append_additions(&proposal('f').additions).unwrap();
        let shapes = crate::canvas_adapter::into_shapes(combined.marks)
            .into_iter()
            .map(|(_, s)| s)
            .collect::<Vec<_>>();
        assert_eq!(
            image::load_from_memory(&wire.uploads[0])
                .unwrap()
                .to_rgba8(),
            image::load_from_memory(&Source::blank(640, 640).export(&shapes).unwrap())
                .unwrap()
                .to_rgba8()
        );
    }
    view.update(cx, |view, cx| {
        view.update_canvas_state(owner.wire.lock().unwrap().state.clone(), cx);
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.canvas_marks(cx).len(),
            3,
            "receipt refresh cannot double apply"
        );
    });
    click(cx, "annotation-Select");
    let area = cx.debug_bounds("annotation-editor").unwrap();
    cx.simulate_click(
        point(area.origin.x + px(5.), area.origin.y + px(5.)),
        Modifiers::default(),
    );
    cx.simulate_keystrokes("cmd-z");
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.canvas_marks(cx),
            scene().marks,
            "one Undo removes both additions"
        );
        assert!(view.canvas_dirty(cx));
        assert_eq!(view.canvases.draft.as_ref().unwrap().expected_revision(), 2);
    });
}

#[ev_gui::test]
async fn review_unknown_accept_survives_controller_refusal(cx: &mut TestAppContext) {
    let owner = Owner::new();
    owner.wire.lock().unwrap().lose_decision = true;
    let (view, cx) = setup(&owner, cx);
    click(cx, "canvas-proposal-0");
    click(cx, "canvas-proposal-accept");
    settled(&view, cx).await;
    let original = view.read_with(cx, |view, _| {
        view.canvases
            .review
            .pending
            .as_ref()
            .unwrap()
            .request
            .clone()
    });
    owner.wire.lock().unwrap().refuse_decision = true;
    click(cx, "canvas-decision-retry");
    settled(&view, cx).await;
    view.read_with(cx, |view, cx| {
        assert!(
            view.canvases
                .review
                .pending
                .as_ref()
                .is_some_and(|p| p.request == original)
                || view.canvas_marks(cx).len() == 3,
            "a controller refusal must retain the unknown accept or reconcile its receipt"
        );
    });
    view.update(cx, |view, cx| {
        view.update_canvas_state(owner.wire.lock().unwrap().state.clone(), cx);
    });
    view.read_with(cx, |view, cx| {
        assert!(view.canvases.review.pending.is_none());
        assert_eq!(view.canvas_marks(cx).len(), 3);
        assert_eq!(view.canvases.draft.as_ref().unwrap().expected_revision(), 2);
        assert!(!view.canvas_dirty(cx));
    });
}

#[ev_gui::test]
async fn review_unknown_accept_survives_closed_refusal_and_undoes_once(cx: &mut TestAppContext) {
    let owner = Owner::new();
    owner.wire.lock().unwrap().lose_decision = true;
    let (view, cx) = setup(&owner, cx);
    click(cx, "canvas-proposal-0");
    click(cx, "canvas-proposal-accept");
    settled(&view, cx).await;
    let original = view.read_with(cx, |view, _| {
        view.canvases
            .review
            .pending
            .as_ref()
            .unwrap()
            .request
            .clone()
    });
    owner.wire.lock().unwrap().decision_refusal_code = Some("closed");
    click(cx, "canvas-decision-retry");
    settled(&view, cx).await;
    view.update(cx, |view, cx| {
        // a status without this exact receipt must not resolve the operation.
        let mut wrong = owner.wire.lock().unwrap().state.clone();
        wrong.decisions[0].operation = "0".repeat(32);
        view.update_canvas_state(wrong, cx);
        // the automatic refresh may already have read the exact receipt.
        if let Some(pending) = &view.canvases.review.pending {
            assert_eq!(pending.request, original);
        } else {
            assert_eq!(view.canvas_marks(cx).len(), 3);
        }
        view.transcript.state.closed = true;
        view.update_canvas_state(owner.wire.lock().unwrap().state.clone(), cx);
        assert!(view.canvases.review.pending.is_none());
        assert_eq!(view.canvas_marks(cx).len(), 3);
        assert!(!view.canvas_dirty(cx));
        view.update_canvas_state(owner.wire.lock().unwrap().state.clone(), cx);
        assert_eq!(view.canvas_marks(cx).len(), 3);
        view.transcript.state.closed = false;
    });
    click(cx, "annotation-Select");
    let area = cx.debug_bounds("annotation-editor").unwrap();
    cx.simulate_click(
        point(area.origin.x + px(5.), area.origin.y + px(5.)),
        Modifiers::default(),
    );
    cx.simulate_keystrokes("cmd-z");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.canvas_marks(cx), scene().marks);
        assert!(view.canvas_dirty(cx));
        assert_eq!(view.canvases.draft.as_ref().unwrap().expected_revision(), 2);
    });
    assert_eq!(owner.wire.lock().unwrap().decisions.len(), 1);
}

#[ev_gui::test]
async fn review_first_refusal_releases_the_unrecorded_decision(cx: &mut TestAppContext) {
    let owner = Owner::new();
    owner.wire.lock().unwrap().refuse_decision = true;
    let (view, cx) = setup(&owner, cx);
    click(cx, "canvas-proposal-0");
    click(cx, "canvas-proposal-accept");
    settled(&view, cx).await;
    view.read_with(cx, |view, cx| {
        assert!(view.canvases.review.pending.is_none());
        assert_eq!(view.canvas_marks(cx), scene().marks);
    });
    assert_eq!(
        owner.wire.lock().unwrap().decisions,
        [] as [CanvasDecision; 0]
    );
}

fn add_local_mark(view: &Entity<SessionView>, cx: &mut VisualTestContext, id: char) {
    view.update(cx, |view, cx| {
        view.canvases
            .editor
            .as_ref()
            .unwrap()
            .editor
            .update(cx, |editor, cx| {
                editor
                    .append_additions(crate::canvas_adapter::into_shapes(vec![mark(id, 10.)]), cx)
                    .unwrap();
            });
    });
}

async fn normal_save_unknown_survives_refusal(code: &'static str, cx: &mut TestAppContext) {
    let owner = Owner::new();
    owner.wire.lock().unwrap().saves_to_lose = 1;
    let (view, cx) = setup(&owner, cx);
    add_local_mark(&view, cx, '6');
    click(cx, "canvas-save");
    settled(&view, cx).await;
    let original = view.read_with(cx, |view, _| {
        view.canvases
            .draft
            .as_ref()
            .unwrap()
            .pending
            .clone()
            .unwrap()
    });
    owner.wire.lock().unwrap().save_refusal_code = Some(code);
    click(cx, "canvas-save");
    settled(&view, cx).await;
    view.update(cx, |view, cx| {
        assert_eq!(
            view.canvases.draft.as_ref().unwrap().pending.as_ref(),
            Some(&original),
            "admission refusal cannot disprove the earlier save"
        );
        view.update_canvas_state(owner.wire.lock().unwrap().state.clone(), cx);
        let draft = view.canvases.draft.as_ref().unwrap();
        assert!(draft.pending.is_none());
        assert_eq!(draft.saved.as_ref(), Some(&original.scene));
        assert_eq!(view.canvas_marks(cx), original.scene.marks);
        assert!(!view.canvas_dirty(cx));
    });
    let wire = owner.wire.lock().unwrap();
    assert_eq!(wire.saves, vec![original.clone(), original]);
    assert_eq!(wire.state.saves.len(), 1);
    assert_eq!(wire.uploads.len(), 1);
}

#[ev_gui::test]
async fn normal_save_unknown_survives_controller_refusal(cx: &mut TestAppContext) {
    normal_save_unknown_survives_refusal("not_controller", cx).await;
}

#[ev_gui::test]
async fn normal_save_unknown_survives_closed_refusal(cx: &mut TestAppContext) {
    normal_save_unknown_survives_refusal("closed", cx).await;
}

#[ev_gui::test]
async fn normal_save_receipt_requires_exact_payload_and_preserves_new_edits(
    cx: &mut TestAppContext,
) {
    let owner = Owner::new();
    owner.wire.lock().unwrap().saves_to_lose = 1;
    let (view, cx) = setup(&owner, cx);
    add_local_mark(&view, cx, '6');
    click(cx, "canvas-save");
    settled(&view, cx).await;
    let original = owner.wire.lock().unwrap().state.saves[0].clone();
    add_local_mark(&view, cx, '7');
    view.update(cx, |view, cx| {
        let dirty = view.canvas_marks(cx);
        for changed in ["operation", "expected_revision", "payload"] {
            let mut state = owner.wire.lock().unwrap().state.clone();
            let receipt = &mut state.saves[0];
            match changed {
                "operation" => receipt.operation = "0".repeat(32),
                "expected_revision" => receipt.expected_revision = 0,
                _ => receipt.scene.name = "different payload".into(),
            }
            view.update_canvas_state(state, cx);
            assert_eq!(
                view.canvases.draft.as_ref().unwrap().pending.as_ref(),
                Some(&original)
            );
            assert_eq!(view.canvases.draft.as_ref().unwrap().expected_revision(), 1);
        }
        view.update_canvas_state(owner.wire.lock().unwrap().state.clone(), cx);
        let draft = view.canvases.draft.as_ref().unwrap();
        assert!(
            draft.pending.is_none(),
            "an exact save receipt settles the lost response"
        );
        assert_eq!(draft.saved.as_ref(), Some(&original.scene));
        assert_eq!(
            view.canvas_marks(cx),
            dirty,
            "receipt changes the baseline, not local marks"
        );
        assert!(view.canvas_dirty(cx));
        view.update_canvas_state(owner.wire.lock().unwrap().state.clone(), cx);
        assert_eq!(view.canvas_marks(cx), dirty);
    });
    assert_eq!(owner.wire.lock().unwrap().saves.len(), 1);
}

#[ev_gui::test]
async fn normal_save_receipt_before_response_ignores_late_completion(cx: &mut TestAppContext) {
    let owner = Owner::new();
    let (view, cx) = setup(&owner, cx);
    add_local_mark(&view, cx, '6');
    view.update(cx, |view, cx| {
        let mut next = scene();
        next.revision = 2;
        next.marks = view.canvas_marks(cx);
        let save = CanvasSave {
            operation: "1".repeat(32),
            expected_revision: 1,
            scene: next,
        };
        let mut state = state();
        state.scenes.push(save.scene.clone());
        state.saves.push(save.clone());
        owner.wire.lock().unwrap().state = state.clone();
        view.canvases.draft.as_mut().unwrap().pending = Some(save.clone());
        view.send_canvas(save, true, cx);
        // resolve the follow receipt before the queued HTTP completion can run.
        view.update_canvas_state(state, cx);
        assert!(view.canvases.draft.as_ref().unwrap().pending.is_none());
        assert!(!view.canvas_dirty(cx));
    });
    add_local_mark(&view, cx, '7');
    settled(&view, cx).await;
    view.read_with(cx, |view, cx| {
        assert!(
            view.canvases.error.is_none(),
            "a late reply cannot undo receipt resolution"
        );
        assert_eq!(view.canvases.draft.as_ref().unwrap().expected_revision(), 2);
        assert_eq!(view.canvas_marks(cx).len(), 3);
        assert!(view.canvas_dirty(cx));
        assert_eq!(view.canvases.scenes.len(), 2);
    });
}

#[ev_gui::test]
fn stale_dirty_inherited_and_closed_proposals_cannot_accept(cx: &mut TestAppContext) {
    let owner = Owner::new();
    let (view, cx) = setup(&owner, cx);
    click(cx, "canvas-proposal-0");
    let mut changed = state();
    let mut next = scene();
    next.revision = 2;
    changed.scenes.push(next);
    view.update(cx, |view, cx| view.update_canvas_state(changed.clone(), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("canvas-proposal-accept").is_none());
    view.read_with(cx, |view, cx| {
        assert_eq!(view.canvas_marks(cx), scene().marks);
        assert!(!view.canvas_dirty(cx));
    });
    view.update(cx, |view, cx| {
        view.update_canvas_state(state(), cx);
        let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
        editor.update(cx, |editor, cx| {
            editor
                .append_additions(crate::canvas_adapter::into_shapes(vec![mark('8', 10.)]), cx)
                .unwrap();
        });
        assert!(
            view.proposal_blocker(&proposal('f'), cx)
                .unwrap()
                .contains("local draft")
        );
        view.transcript.state.closed = true;
        view.decide_canvas_proposal(CanvasDecisionKind::Accept, cx);
        assert_eq!(view.canvas_marks(cx).len(), 2);
        assert!(view.canvases.review.pending.is_none());
        view.transcript.state.closed = false;
        view.steering.set_controller("another-client".into());
        view.decide_canvas_proposal(CanvasDecisionKind::Reject, cx);
        assert_eq!(view.steering.controller, "another-client");
        assert!(view.canvases.review.pending.is_none());
        view.steering.set_controller("test".into());
        let mut inherited = state();
        inherited.requests[0].inherited = true;
        view.update_canvas_state(inherited, cx);
        view.decide_canvas_proposal(CanvasDecisionKind::Reject, cx);
        assert!(view.canvases.review.pending.is_none());
    });
    assert_eq!(
        owner.wire.lock().unwrap().decisions,
        [] as [ev_protocol::CanvasDecision; 0]
    );
}

#[ev_gui::test]
async fn durable_receipt_settles_uncertain_accept_without_overwriting_dirty_work(
    cx: &mut TestAppContext,
) {
    let owner = Owner::new();
    owner.wire.lock().unwrap().lose_decision = true;
    let (view, cx) = setup(&owner, cx);
    click(cx, "canvas-proposal-0");
    click(cx, "canvas-proposal-accept");
    settled(&view, cx).await;
    let dirty = view.update(cx, |view, cx| {
        let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
        editor.update(cx, |editor, cx| {
            editor
                .append_additions(crate::canvas_adapter::into_shapes(vec![mark('8', 10.)]), cx)
                .unwrap();
        });
        let dirty = view.canvas_marks(cx);
        view.update_canvas_state(owner.wire.lock().unwrap().state.clone(), cx);
        assert!(view.canvases.review.pending.is_none());
        assert_eq!(view.canvas_marks(cx), dirty);
        assert!(view.canvas_dirty(cx));
        assert_eq!(view.canvases.draft.as_ref().unwrap().expected_revision(), 1);
        assert!(
            view.canvases
                .error
                .as_ref()
                .unwrap()
                .contains("local draft is retained")
        );
        dirty
    });
    view.update(cx, |view, cx| {
        view.update_canvas_state(owner.wire.lock().unwrap().state.clone(), cx);
    });
    view.read_with(cx, |view, cx| assert_eq!(view.canvas_marks(cx), dirty));
    assert_eq!(
        owner.wire.lock().unwrap().decisions.len(),
        1,
        "receipt reconciliation needs no second mutation"
    );
}

#[ev_gui::test]
fn durable_feed_refreshes_proposals_and_status_after_editor_closes(cx: &mut TestAppContext) {
    use serde_json::json;
    let owner = Owner::new();
    let (view, cx) = setup(&owner, cx);
    view.update(cx, |view, cx| {
        view.update_canvas_state(CanvasState::default(), cx);
        let values = vec![
            json!({"type":"session","session":{"id":"a".repeat(32)}}),
            json!({"type":"canvas.scene_saved","canvas_save":{"operation":"1".repeat(32),"expected_revision":0,"scene":scene()}}),
            json!({"type":"input","input":{"id":"f".repeat(32),"text":"add stages","mode":"steer","canvas":{"scene":scene().id,"revision":1,"selected":["b".repeat(32)]}}}),
            json!({"type":"turn.start","turn_start":{"id":"turn"}}),
            json!({"type":"message","message":{"role":"user","input":"f".repeat(32)}}),
            json!({"type":"canvas.proposal_created","canvas_proposal":proposal('f')}),
        ];
        let batch = values.into_iter().enumerate().map(|(index, mut value)| {
            value["seq"] = (index + 1).into();
            value["time"] = "2026-01-01T00:00:00Z".into();
            crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(serde_json::from_value(value).unwrap())))
        }).collect();
        view.apply(batch, cx);
        assert_eq!(view.canvases.review.proposals, vec![proposal('f')], "{:?}", view.transcript);
        assert!(view.canvas_agent_status().contains("1 ready"));
        view.close_canvas(cx);
        assert!(view.canvases.editor.is_none());
        assert!(view.canvas_agent_status().contains("1 ready"));
        assert!(view.canvases.review.showing.is_none());
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("composer-notice").is_some(),
        "proposal status must remain visible after the canvas closes"
    );
}

#[ev_gui::test]
fn durable_close_resolves_unrecorded_decision_without_mutation(cx: &mut TestAppContext) {
    let owner = Owner::new();
    let (view, cx) = setup(&owner, cx);
    view.update(cx, |view, cx| {
        view.canvases.review.pending = Some(PendingDecision {
            request: CanvasDecision {
                operation: "7".repeat(32),
                proposal: proposal('f').request,
                expected_revision: 1,
                decision: CanvasDecisionKind::Reject,
                preview: None,
            },
            proposal: proposal('f'),
            base: scene(),
        });
        let session = serde_json::from_value(serde_json::json!({"type":"session","seq":1,"time":"2026-01-01T00:00:00Z","session":{"id":"a".repeat(32)}})).unwrap();
        view.apply(vec![crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(session)))], cx);
        view.transcript.state.canvas = state();
        let close = serde_json::from_value(
            serde_json::json!({"type":"close","seq":2,"time":"2026-01-01T00:00:00Z"}),
        )
        .unwrap();
        view.apply(
            vec![crate::feed::Followed::Signal(ev_client::Signal::Event(
                Box::new(close),
            ))],
            cx,
        );
        assert!(view.transcript.state.closed);
        assert!(view.canvases.review.pending.is_none());
        assert_eq!(view.canvas_marks(cx), scene().marks);
        assert_eq!(view.canvases.review.proposals[0].decision, None);
        view.close_canvas(cx);
        assert!(
            view.canvases.editor.is_none(),
            "known closure must not trap a clean canvas behind an unrecorded decision"
        );
    });
}

#[ev_gui::test]
fn cross_canvas_pending_decision_blocks_restore(cx: &mut TestAppContext) {
    let owner = Owner::new();
    let (view, cx) = setup(&owner, cx);
    view.update(cx, |view, cx| {
        view.canvases.review.pending = Some(PendingDecision {
            request: CanvasDecision {
                operation: "7".repeat(32),
                proposal: proposal('f').request,
                expected_revision: 1,
                decision: CanvasDecisionKind::Reject,
                preview: None,
            },
            proposal: proposal('f'),
            base: scene(),
        });
        view.open_canvas_history(&scene().id, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("canvas-history-panel").is_some());
    assert!(
        cx.debug_bounds("canvas-history-restore").is_none(),
        "restore must wait for the exact pending decision"
    );
}

#[ev_gui::test]
fn observer_proposal_does_not_claim_hidden_preview(cx: &mut TestAppContext) {
    let owner = Owner::new();
    let (view, cx) = setup(&owner, cx);
    view.update(cx, |view, cx| {
        view.discard_canvas(cx);
        view.steering.set_controller("another-client".into());
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_canvas_draft(super::super::Draft::from_scene(scene()), window, cx);
        });
    });
    cx.run_until_parked();
    click(cx, "canvas-proposal-0");
    assert!(cx.debug_bounds("canvas-preview-unavailable").is_some());
    assert!(cx.debug_bounds("canvas-proposal-accept").is_none());
    view.read_with(cx, |view, cx| {
        assert_eq!(view.canvas_marks(cx), scene().marks);
        assert_eq!(view.steering.controller, "another-client");
    });
}

#[ev_gui::test]
fn losing_control_preserves_visible_dirty_draft(cx: &mut TestAppContext) {
    let owner = Owner::new();
    let (view, cx) = setup(&owner, cx);
    select_original(&view, cx);
    let controller = view.read_with(cx, |view, _| view.steering.controller.clone());
    view.update(cx, |view, cx| {
        let editor = view.canvases.editor.as_ref().unwrap().editor.clone();
        editor.update(cx, |editor, cx| {
            editor
                .append_additions(crate::canvas_adapter::into_shapes(vec![mark('f', 90.)]), cx)
                .unwrap();
        });
        view.steering.set_controller("another-client".into());
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("canvas-readonly-draft").is_some());
    assert!(cx.debug_bounds("annotation-editor").is_none());
    assert!(cx.debug_bounds("canvas-save").is_none());
    cx.simulate_keystrokes("backspace");
    view.update(cx, |view, cx| {
        view.transcript.state.closed = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("canvas-readonly-draft").is_some());
    view.update(cx, |view, cx| {
        assert_eq!(view.canvas_marks(cx).len(), 2);
        assert!(view.canvas_dirty(cx));
        view.close_canvas(cx);
        assert!(view.canvases.confirm_close);
        view.canvases.confirm_close = false;
        view.transcript.state.closed = false;
        view.steering.set_controller(controller);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.read(cx).canvases.focus(window, cx);
    });
    cx.simulate_keystrokes("cmd-z");
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.canvas_marks(cx),
            scene().marks,
            "undo history survives control loss"
        );
    });
}

#[ev_gui::test]
fn readonly_freeze_failure_is_not_retried_by_render(cx: &mut TestAppContext) {
    let owner = Owner::new();
    let (view, cx) = setup(&owner, cx);
    view.update(cx, |view, cx| {
        view.canvases.draft.as_mut().unwrap().width = 0;
        view.steering.set_controller("another-client".into());
        cx.notify();
    });
    cx.run_until_parked();
    let generation = view.read_with(cx, |view, _| {
        assert!(view.canvases.error.is_some());
        assert!(!view.canvases.freeze_running);
        assert!(view.canvases.freeze_queued.is_none());
        assert!(
            view.canvases
                .editor
                .as_ref()
                .unwrap()
                .frozen_draft
                .is_none()
        );
        view.canvases.freeze_generation
    });
    for _ in 0..3 {
        view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.canvases.freeze_generation, generation);
            assert!(!view.canvases.freeze_running);
            assert!(view.canvases.freeze_queued.is_none());
        });
    }
}

#[ev_gui::test]
fn readonly_freeze_queues_only_latest_transition(cx: &mut TestAppContext) {
    let owner = Owner::new();
    let (view, cx) = setup(&owner, cx);
    let controller = view.read_with(cx, |view, _| view.steering.controller.clone());
    view.update(cx, |view, cx| {
        // hold the worker slot to inspect snapshots before any raster work starts.
        view.canvases.freeze_running = true;
        view.steering.set_controller("another-client".into());
        cx.notify();
    });
    cx.run_until_parked();
    let first = view.read_with(cx, |view, _| {
        view.canvases.freeze_queued.as_ref().unwrap().generation
    });
    view.update(cx, |view, cx| {
        view.steering.set_controller(controller);
        cx.notify();
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        assert!(view.canvases.freeze_queued.is_none());
        assert_ne!(view.canvases.freeze_generation, first);
        view.finish_canvas_freeze(first, Ok(image::RgbaImage::new(1, 1)), cx);
        assert!(
            view.canvases
                .editor
                .as_ref()
                .unwrap()
                .frozen_draft
                .is_none()
        );
        view.finish_canvas_freeze(first, Err("stale failure".into()), cx);
        assert!(view.canvases.error.is_none());
        view.canvases.freeze_running = true;
    });
    view.update(cx, |view, cx| {
        view.steering.set_controller("another-client".into());
        cx.notify();
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        assert_ne!(
            view.canvases.freeze_queued.as_ref().unwrap().generation,
            first
        );
        view.canvases.freeze_running = false;
        view.start_canvas_freeze(cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("canvas-readonly-draft").is_some());
}

fn accept_receipt_refreshes_freeze(cx: &mut TestAppContext, in_flight: bool) {
    let owner = Owner::new();
    let (view, cx) = setup(&owner, cx);
    let proposal = proposal('f');
    let request = CanvasDecision {
        operation: "7".repeat(32),
        proposal: proposal.request.clone(),
        expected_revision: 1,
        decision: CanvasDecisionKind::Accept,
        preview: Some(scene().preview),
    };
    view.update(cx, |view, cx| {
        view.canvases.review.pending = Some(PendingDecision {
            request: request.clone(),
            proposal: proposal.clone(),
            base: scene(),
        });
        view.canvases.freeze_running = in_flight;
        view.steering.set_controller("another-client".into());
        cx.notify();
    });
    cx.run_until_parked();
    let (old_generation, old_image) = view.read_with(cx, |view, _| {
        (
            view.canvases.freeze_generation,
            view.canvases.editor.as_ref().unwrap().frozen_draft.clone(),
        )
    });
    assert_eq!(old_image.is_none(), in_flight);
    view.update(cx, |view, cx| {
        let mut accepted = state();
        accepted.proposals[0].decision = Some(CanvasDecisionKind::Accept);
        accepted.decisions.push(request.clone());
        let mut wrong = accepted.clone();
        wrong.decisions[0].operation = "0".repeat(32);
        view.update_canvas_state(wrong, cx);
        assert!(view.canvases.review.pending.is_some());
        assert_eq!(view.canvas_marks(cx), scene().marks);
        view.update_canvas_state(accepted, cx);
        assert_eq!(view.canvas_marks(cx).len(), 3);
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        assert_ne!(
            view.canvases.freeze_generation, old_generation,
            "receipt must invalidate the old pixels"
        );
        if in_flight {
            assert_eq!(
                view.canvases.freeze_queued.as_ref().unwrap().shapes.len(),
                3
            );
            view.finish_canvas_freeze(old_generation, Ok(image::RgbaImage::new(1, 1)), cx);
            assert!(
                view.canvases
                    .editor
                    .as_ref()
                    .unwrap()
                    .frozen_draft
                    .is_none(),
                "late old pixels cannot install"
            );
        } else {
            let current = view
                .canvases
                .editor
                .as_ref()
                .unwrap()
                .frozen_draft
                .as_ref()
                .unwrap();
            assert!(!Arc::ptr_eq(old_image.as_ref().unwrap(), current));
        }
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("canvas-readonly-draft").is_some());
}

#[ev_gui::test]
fn accept_receipt_refreshes_completed_readonly_freeze(cx: &mut TestAppContext) {
    accept_receipt_refreshes_freeze(cx, false);
}

#[ev_gui::test]
fn accept_receipt_invalidates_inflight_readonly_freeze(cx: &mut TestAppContext) {
    accept_receipt_refreshes_freeze(cx, true);
}
