use super::*;
use ev_protocol::model::Message;
use ev_protocol::{
    AttachReason, Event, Input, Streamed, TYPE_LIVE, TYPE_META, TYPE_TEXT, TYPE_TURN_END,
    timing::Fanout,
};
use ev_provider::{Progress, Provider};
use std::sync::{Arc, Mutex, atomic::AtomicBool, mpsc};
use tokio::sync::oneshot;

// one provider call stays open until the test closes the progress channel.
#[derive(Clone)]
struct Script(Arc<Mutex<mpsc::Receiver<Step>>>);

enum Step {
    Progress(Progress),
    Barrier(oneshot::Sender<()>),
}

impl ev_session::RuntimeFactory for Script {
    fn provider(&self, _: &Settings) -> Result<Box<dyn Provider>, ev_provider::Error> {
        Ok(Box::new(self.clone()))
    }
}

impl Provider for Script {
    fn model(&self) -> &'static str {
        "test-model"
    }

    fn complete(
        &self,
        _: &ev_provider::Request,
        _: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<ev_provider::Response, ev_provider::Error> {
        let mut text = String::new();
        while let Ok(step) = self.0.lock().unwrap().recv() {
            let step = match step {
                Step::Progress(step) => step,
                Step::Barrier(ack) => {
                    let _ = ack.send(());
                    continue;
                }
            };
            match &step {
                Progress::Text(delta) => text.push_str(delta),
                Progress::Retry { .. } => text.clear(),
                _ => {}
            }
            progress(step);
        }
        Ok(ev_provider::Response {
            message: Message {
                role: "assistant".into(),
                text,
                ..Message::default()
            },
            ..ev_provider::Response::default()
        })
    }
}

struct Viewer {
    body: Body,
    line: Vec<u8>,
    streamed: Streamed,
    events: Vec<Event>,
}

impl Viewer {
    fn new(body: Body) -> Self {
        Self {
            body,
            line: Vec::new(),
            streamed: Streamed::default(),
            events: Vec::new(),
        }
    }

    async fn until(&mut self, ready: impl Fn(&Self) -> bool) {
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            while !ready(self) {
                let frame = self.body.frame().await.expect("body still open").unwrap();
                if let Ok(data) = frame.into_data() {
                    // HTTP chunks can split a record, including inside a UTF-8 character.
                    for part in data.split_inclusive(|byte| *byte == b'\n') {
                        self.line.extend_from_slice(part);
                        if !part.ends_with(b"\n") {
                            continue;
                        }
                        let event = serde_json::from_slice(&self.line).unwrap();
                        self.line.clear();
                        self.streamed.apply(&event);
                        self.events.push(event);
                    }
                }
            }
        })
        .await;
        assert!(
            result.is_ok(),
            "response stalled at {} text bytes, gap {}, {} live frames",
            self.streamed.text.len(),
            self.streamed.gap,
            self.count(TYPE_LIVE),
        );
    }

    fn count(&self, kind: &str) -> usize {
        self.events
            .iter()
            .filter(|event| event.kind == kind)
            .count()
    }

    fn durable(&self) -> Vec<u64> {
        self.events
            .iter()
            .map(|event| event.seq)
            .filter(|seq| *seq > 0)
            .collect()
    }
}

// seeing a frame on the fast response only proves that fan-out reached one
// subscriber. the provider can acknowledge this after all offers have run.
async fn fanout_complete(send: &mpsc::Sender<Step>) {
    let (ack, done) = oneshot::channel();
    send.send(Step::Barrier(ack)).unwrap();
    tokio::time::timeout(Duration::from_secs(5), done)
        .await
        .expect("provider finished fan-out")
        .expect("provider acknowledged the barrier");
}

async fn send_text(send: &mpsc::Sender<Step>, fast: &mut Viewer, count: usize, delta: &str) {
    for start in (0..count).step_by(128) {
        let batch = (count - start).min(128);
        let expected = fast.count(TYPE_TEXT) + batch;
        for _ in 0..batch {
            send.send(Step::Progress(Progress::Text(delta.into())))
                .unwrap();
        }
        fast.until(|view| view.count(TYPE_TEXT) == expected).await;
    }
    fanout_complete(send).await;
}

fn scripted_session(
    root: &tempfile::TempDir,
    id: &str,
    receive: mpsc::Receiver<Step>,
) -> (App, Arc<ev_session::Session>) {
    let mut app = test_app(root);
    let mut config = ev_session::Config::new(root.path().join("sessions"));
    config.user_home = root.path().into();
    config.config_directory = root.path().join("home");
    config.runtime = Some(Arc::new(Script(Arc::new(Mutex::new(receive)))));
    app.shared_mut().sessions = Arc::new(ev_session::Manager::open(config).unwrap());
    let session = app
        .sessions
        .create(
            id,
            root.path().to_str().unwrap(),
            Vec::new(),
            Settings {
                provider: "test".into(),
                model: "test-model".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    (app, session)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_final_delta_recovers_on_the_same_response() {
    let root = tempfile::tempdir().unwrap();
    let id = session_id();
    let (send, receive) = mpsc::channel();
    let (app, session) = scripted_session(&root, &id, receive);
    let mut fast = Viewer::new(
        events(app.clone(), id.clone(), 0, EventView::Full)
            .await
            .unwrap()
            .into_body(),
    );
    session
        .submit(
            "client",
            Input {
                id: ev_session::new_id(),
                text: "start streaming".into(),
                mode: "queue".into(),
                ..Input::default()
            },
        )
        .unwrap();
    send.send(Step::Progress(Progress::Text("début ".into())))
        .unwrap();
    fast.until(|view| view.count(TYPE_TEXT) == 1).await;

    // hold one passive queue before starting its response. the healthy
    // response drains in batches, so its queue stays below capacity.
    let attached = app.sessions.attach(&id, 0).unwrap();
    let ev_session::Attached::Live(subscription) = &attached else {
        panic!("the gated provider keeps the session loaded");
    };
    let capacity = subscription.receiver.capacity().unwrap();
    send_text(&send, &mut fast, capacity, "a").await;
    assert_eq!(subscription.receiver.len(), capacity);
    let expected = format!("début {}界", "a".repeat(capacity));
    send.send(Step::Progress(Progress::Text("界".into())))
        .unwrap();
    fast.until(|view| view.streamed.text == expected).await;
    fanout_complete(&send).await;

    // the provider now waits in silence. only a replacement snapshot
    // can supply the last delta while the assistant message is withheld.
    let mut slow = Viewer::new(
        follow(app.clone(), id.clone(), attached, EventView::Full)
            .unwrap()
            .into_body(),
    );
    slow.until(|view| view.streamed.text == expected).await;
    assert!(!slow.streamed.gap);
    assert_eq!(slow.count(TYPE_TEXT), capacity);
    assert_eq!(slow.count(TYPE_LIVE), 2);
    let tail = slow.events.last_chunk::<2>().unwrap();
    let ping = tail[0].ping.as_deref().unwrap();
    assert_eq!(ping.reason, AttachReason::Slow);
    assert_eq!(ping.missed, 1);
    assert_eq!(tail[1].kind, TYPE_LIVE);
    assert_eq!(slow.durable(), fast.durable());
    assert_eq!(fast.count(TYPE_LIVE), 1);

    let fanout = || {
        app.sessions
            .timing()
            .sessions
            .into_iter()
            .find(|row| row.id == id)
            .unwrap()
            .fanout
    };
    assert_eq!(
        fanout(),
        Fanout {
            dropped: 1,
            removed: 1,
            reattached: 1
        }
    );

    recover_again(&mut fast, &mut slow, &send, &session, fanout, capacity).await;
    finish_while_retired(&mut fast, &mut slow, send, fanout, capacity).await;
    drop((slow, fast));
    app.sessions.shutdown().unwrap();
}

async fn fill_paused_viewer(fast: &mut Viewer, send: &mpsc::Sender<Step>, capacity: usize) {
    // exceed both the subscriber queue and the HTTP body's eight coalesced writes.
    let wide = "é".repeat(512);
    let current = fast.streamed.text.clone() + &wide.repeat(2 * capacity);
    send_text(send, fast, 2 * capacity, &wide).await;
    assert_eq!(fast.streamed.text, current);
    assert!(!fast.streamed.gap);
}

async fn finish_while_retired(
    fast: &mut Viewer,
    slow: &mut Viewer,
    send: mpsc::Sender<Step>,
    fanout: impl Fn() -> Fanout,
    capacity: usize,
) {
    fill_paused_viewer(fast, &send, capacity).await;
    let retired = Fanout {
        dropped: 3,
        removed: 3,
        reattached: 2,
    };
    assert_eq!(fanout(), retired);

    // while the old response is blocked, discard the failed attempt,
    // stream a replacement, and finish the turn.
    send.send(Step::Progress(Progress::Retry {
        attempt: 2,
        delay: Duration::ZERO,
        error: "fixture retry".into(),
        limit: Some(5),
        reason: ev_protocol::RetryReason::Transport,
    }))
    .unwrap();
    let expected = "repris ✓";
    send.send(Step::Progress(Progress::Text(expected.into())))
        .unwrap();
    fast.until(|view| view.streamed.text == expected).await;
    drop(send);
    fast.until(|view| view.count(TYPE_TURN_END) == 1).await;
    assert_eq!(fanout(), retired);

    slow.until(|view| view.count(TYPE_LIVE) == 4).await;
    let replacement = slow.events.last().unwrap().live.as_deref().unwrap();
    assert_eq!(replacement.text, "");
    for view in [&*fast, &*slow] {
        assert_eq!(view.count(TYPE_TURN_END), 1);
        assert_eq!(view.streamed, Streamed::default());
        let replies = view.events.iter().filter(|event| {
            event
                .message
                .as_ref()
                .is_some_and(|message| message.role == "assistant" && message.text == expected)
        });
        assert_eq!(replies.count(), 1);
    }
    let durable = slow.durable();
    assert_eq!(durable, fast.durable());
    assert!(durable.iter().copied().eq(1..=durable.len() as u64));
    assert_eq!(fast.count(TYPE_LIVE), 2);
    assert_eq!(slow.count(TYPE_LIVE), 4);
    assert_eq!(
        fanout(),
        Fanout {
            reattached: 3,
            ..retired
        }
    );
}

async fn recover_again(
    fast: &mut Viewer,
    slow: &mut Viewer,
    send: &mpsc::Sender<Step>,
    session: &ev_session::Session,
    fanout: impl Fn() -> Fanout,
    capacity: usize,
) {
    fill_paused_viewer(fast, send, capacity).await;
    assert_eq!(fast.count(TYPE_LIVE), 1);
    let stalled = Fanout {
        dropped: 2,
        removed: 2,
        reattached: 1,
    };
    assert_eq!(fanout(), stalled);

    let change = MetaChange {
        title: Some("while the response is stalled".into()),
        ..MetaChange::default()
    };
    session.set_meta("client", change).unwrap();
    fast.until(|view| view.count(TYPE_META) == 1).await;
    // hold past the fast-reattach delay while the producer is silent.
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(fanout(), stalled);

    slow.until(|view| view.streamed.text == fast.streamed.text)
        .await;
    assert!(!slow.streamed.gap);
    assert_eq!(slow.count(TYPE_LIVE), 3);
    assert_eq!(slow.durable(), fast.durable());
    let misses = slow
        .events
        .iter()
        .filter_map(|event| event.ping.as_deref())
        .filter(|ping| ping.reason == AttachReason::Slow)
        .map(|ping| ping.missed);
    assert!(misses.eq([1, 1]));
    let recovered = Fanout {
        reattached: 2,
        ..stalled
    };
    assert_eq!(fanout(), recovered);
}
