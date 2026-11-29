//! A session whose turn calls `ask_async`, its owner's card reads and
//! the requests the window sends, held for the test (#1890).

use std::path::Path;
use std::sync::{Arc, Mutex, mpsc as channel};
use std::time::Duration;

use ev_desk::app::Setup;
use ev_desk::feed::hit::{CardAct, Hit};
use ev_desk::staged_feed::{ID, Journal};
use ev_live::{
    Batch, BoxFuture, Command, DirectoryUpdate, Firehose, Params, RequestError, SessionKey, Signal,
    Source,
};
use ev_protocol::async_question::{Card, Detail, Post, Status, Target};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::{Rig, calm, listed, screen, wakes::Notifications};

pub const CARD: &str = "fedcba9876543210fedcba9876543210";
pub const OWNER: &str = "00112233445566778899aabbccddeeff";

pub fn queries() -> Value {
    json!([{"question": "Who reads it?", "options": [{"title": "Users"}, {"title": "Maintainers"}]}])
}

/// What the owner says of the card: its target and where it stands.
pub fn detail(status: Status) -> Detail {
    Detail {
        target: Target {
            owner: serde_json::from_value(json!({"server_id": OWNER, "account_id": OWNER}))
                .expect("owner"),
            session: ID.into(),
            lineage: CARD.into(),
            question: CARD.into(),
        },
        card: Card {
            seq: 5,
            post: Post {
                id: CARD.into(),
                turn: "t".into(),
                call_id: "c".into(),
                questions: serde_json::from_value(queries()).expect("queries"),
            },
            status,
            answer: None,
            answers: None,
            attempt: None,
            delivery_uncertain: false,
        },
    }
}

pub struct Gate {
    pub command: Command,
    release: oneshot::Sender<Result<(), RequestError>>,
}

struct CardSource {
    initial: Vec<Signal>,
    updates: Mutex<Option<mpsc::UnboundedReceiver<Batch>>>,
    entered: channel::Sender<Gate>,
    status: Arc<Mutex<Status>>,
}

impl Source for CardSource {
    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: CancellationToken,
        out: mpsc::Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let initial = self.initial.clone();
        let updates = self.updates.lock().expect("updates").take();
        Box::pin(async move {
            let _ = out.send(Batch::now(initial)).await;
            let Some(mut updates) = updates else {
                return cancel.cancelled().await;
            };
            loop {
                tokio::select! {
                    () = cancel.cancelled() => break,
                    next = updates.recv() => match next {
                        Some(batch) => { if out.send(batch).await.is_err() { break; } },
                        None => break,
                    }
                }
            }
        })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: mpsc::Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        let rows = vec![listed::summary(ID, None, 1_792_324_800_000)];
        Box::pin(async move {
            let _ = out
                .send(DirectoryUpdate::Listing {
                    machine: "alpha".into(),
                    sessions: rows,
                })
                .await;
            cancel.cancelled().await;
        })
    }

    fn work_projects(
        &self,
        _: Arc<str>,
    ) -> BoxFuture<'static, Result<Vec<ev_live::WorkProject>, RequestError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn request(
        &self,
        _: SessionKey,
        command: Command,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        let (release, held) = oneshot::channel();
        self.entered
            .send(Gate { command, release })
            .expect("observer");
        Box::pin(async move { held.await.map_err(|_| RequestError::new("gate dropped"))? })
    }

    fn question(
        &self,
        _: SessionKey,
        _: String,
    ) -> BoxFuture<'static, Result<Detail, RequestError>> {
        let status = *self.status.lock().expect("status");
        Box::pin(async move { Ok(detail(status)) })
    }
}

pub struct Cards {
    pub rig: Rig,
    pub notifications: Notifications,
    pub entered: channel::Receiver<Gate>,
    updates: mpsc::UnboundedSender<Batch>,
    seq: u64,
    pub status: Arc<Mutex<Status>>,
}

impl Cards {
    /// A session whose open turn has called `ask_async`, its card not
    /// posted yet, kept in `records`.
    pub fn new(records: &Path) -> Self {
        Self::with_history(records, 0)
    }

    /// [`Cards::new`] after `turns` finished turns of a question and a
    /// few paragraphs of answer each: a long feed.
    pub fn with_history(records: &Path, turns: usize) -> Self {
        let mut journal =
            Journal::new(json!({"id": ID, "settings": {"model": "m", "permissions": "ask"}}));
        for n in 0..turns {
            let turn = format!("h{n}");
            journal.push(0, "turn.start", json!({"id": turn}));
            journal.push(
                0,
                "message",
                json!({"role": "user", "text": format!("question {n}")}),
            );
            let answer = format!("answer {n}\n\nsecond paragraph\n\nthird paragraph");
            journal.push(0, "message", json!({"role": "assistant", "text": answer}));
            journal.push(0, "turn.end", json!({"id": turn, "status": "done"}));
        }
        journal.push(0, "turn.start", json!({"id": "t"}));
        journal.push(
            0,
            "message",
            json!({"role": "user", "text": "draft the changelog"}),
        );
        journal.push(
            0,
            "message",
            json!({"role": "assistant", "tool_calls": [
                {"id": "c", "name": "ask_async", "arguments": {"questions": queries()}}]}),
        );
        let events: Vec<ev_protocol::Event> = journal
            .text()
            .lines()
            .map(|line| serde_json::from_str(line).expect("event"))
            .collect();
        let seq = events.last().expect("journal").seq;
        let mut initial = vec![Signal::Connected];
        initial.extend(events.into_iter().map(|e| Signal::Event(Box::new(e))));
        let live = json!({"seq":0,"time":"2026-10-18T10:00:00Z","type":"live",
            "live":{"controller":"","status":{"activity":""}}});
        initial.push(Signal::Event(Box::new(
            serde_json::from_value(live).expect("live"),
        )));
        let (updates, received) = mpsc::unbounded_channel();
        let (entered, gates) = channel::channel();
        let status = Arc::new(Mutex::new(Status::Open));
        let mut setup = Setup::new(Arc::new(CardSource {
            initial,
            updates: Mutex::new(Some(received)),
            entered,
            status: Arc::clone(&status),
        }));
        let (persist, _) =
            ev_desk::persist::Persist::open(ev_desk::record::Records::new(records)).expect("open");
        setup.persist = Some(persist);
        setup.open = vec![SessionKey::new("alpha", ID)];
        setup.clock = Arc::new(|| 1_792_324_800_000);
        let firehose = Arc::new(Firehose::new(Params {
            sessions: 0,
            ..calm()
        }));
        firehose.pause_live();
        let notifications = Notifications::new();
        let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
        notifications.until(&mut rig, "the live session", |desk| {
            desk.feed().is_some_and(|f| {
                matches!(f.snapshot().status, ev_live::Status::Live)
                    && f.view().layout().is_some_and(|l| {
                        !l.needs_frame && l.placeholders == 0 && !l.rows_in_view.is_empty()
                    })
            })
        });
        Self {
            rig,
            notifications,
            entered: gates,
            updates,
            seq,
            status,
        }
    }

    pub fn send(&mut self, signal: Signal) {
        self.updates
            .send(Batch::now(vec![signal]))
            .expect("follow waits");
    }

    /// Publishes a persisted event and waits for the feed to fold it.
    pub fn publish(&mut self, kind: &str, field: &str, body: Value) {
        self.seq += 1;
        let seq = self.seq;
        let mut event = json!({"seq": seq, "time": "2026-10-18T10:00:01Z", "type": kind});
        event[field] = body;
        self.send(Signal::Event(Box::new(
            serde_json::from_value(event).expect("event"),
        )));
        self.notifications.until(&mut self.rig, kind, |desk| {
            desk.feed().is_some_and(|f| f.snapshot().seq >= seq)
        });
    }

    pub fn post(&mut self) {
        self.publish(
            "question.async",
            "async_question",
            json!({"kind": "posted", "id": CARD, "turn": "t", "call_id": "c",
                "questions": queries()}),
        );
    }

    /// The card's row.
    pub fn row(&mut self) -> u64 {
        let rows = screen::rows_where(&mut self.rig, |body| {
            matches!(body, ev_live::RowBody::AsyncQuestion(_))
        });
        rows.first().expect("a card row").1
    }

    /// The next request the source holds, drawing meanwhile: the window
    /// sends some only from a frame.
    pub fn next(&mut self) -> Gate {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(gate) = self.entered.try_recv() {
                return gate;
            }
            assert!(std::time::Instant::now() < deadline, "request entered");
            self.rig.pump();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Opens the reply panel from the card, picks the second option and
    /// sends: the request the source holds.
    pub fn reply(&mut self) -> (Gate, ev_protocol::async_question::Request) {
        self.send_reply();
        let gate = self.next();
        let Command::QuestionOperation(request) = &gate.command else {
            panic!("not a card operation: {:?}", gate.command);
        };
        let request = (**request).clone();
        (gate, request)
    }

    /// Opens the reply panel from the card, picks the second option and
    /// sends, without waiting for what the window does with it.
    pub fn send_reply(&mut self) {
        let row = self.row();
        screen::click_on(&mut self.rig, row, Hit::Card(CardAct::Reply));
        self.rig.click_label("Maintainers");
        self.rig.click_label("Send answers");
    }

    /// Draws for a while, so work the window started can come back.
    pub fn settle(&mut self) {
        for _ in 0..40 {
            self.rig.pump();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Finishes `gate` with `result`, then draws until the window has taken
    /// the outcome.
    pub fn finish(&mut self, gate: Gate, result: Result<(), RequestError>) {
        gate.release.send(result).expect("source waits");
        for _ in 0..50 {
            self.rig.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

pub fn kept(records: &Path) -> Vec<ev_desk::record::CardOperation> {
    ev_desk::record::CardOperation::load_all(&records.join("view-question-operations"))
        .into_iter()
        .map(|(_, op)| op.expect("valid operation"))
        .collect()
}
