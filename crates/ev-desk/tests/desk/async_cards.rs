//! Nonblocking question cards in the feed (#1890): a card arrives without
//! taking the keyboard, Later folds it and a reply still goes after the
//! turn moved on, and a reply whose answer was lost is sent again with
//! the same operation id once the session reconnects.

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
use ev_protocol::async_question::{Action, Card, Detail, Post, Status, Target};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::common::{Rig, calm, listed, screen, wakes::Notifications};

const CARD: &str = "fedcba9876543210fedcba9876543210";
const OWNER: &str = "00112233445566778899aabbccddeeff";

fn queries() -> Value {
    json!([{"question": "Who reads it?", "options": [{"title": "Users"}, {"title": "Maintainers"}]}])
}

/// What the owner says of the card: its target and where it stands.
fn detail(status: Status) -> Detail {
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

struct Gate {
    command: Command,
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

struct Cards {
    rig: Rig,
    notifications: Notifications,
    entered: channel::Receiver<Gate>,
    updates: mpsc::UnboundedSender<Batch>,
    seq: u64,
    status: Arc<Mutex<Status>>,
}

impl Cards {
    /// A session whose open turn has called `ask_async`, its card not
    /// posted yet, kept in `records`.
    fn new(records: &Path) -> Self {
        let mut journal =
            Journal::new(json!({"id": ID, "settings": {"model": "m", "permissions": "ask"}}));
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

    fn send(&mut self, signal: Signal) {
        self.updates
            .send(Batch::now(vec![signal]))
            .expect("follow waits");
    }

    /// Publishes a persisted event and waits for the feed to fold it.
    fn publish(&mut self, kind: &str, field: &str, body: Value) {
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

    fn post(&mut self) {
        self.publish(
            "question.async",
            "async_question",
            json!({"kind": "posted", "id": CARD, "turn": "t", "call_id": "c",
                "questions": queries()}),
        );
    }

    /// The card's row.
    fn row(&mut self) -> u64 {
        let rows = screen::rows_where(&mut self.rig, |body| {
            matches!(body, ev_live::RowBody::AsyncQuestion(_))
        });
        rows.first().expect("a card row").1
    }

    /// The next request the source holds, drawing meanwhile: the window
    /// sends some only from a frame.
    fn next(&mut self) -> Gate {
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
    fn reply(&mut self) -> (Gate, ev_protocol::async_question::Request) {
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
    fn send_reply(&mut self) {
        let row = self.row();
        screen::click_on(&mut self.rig, row, Hit::Card(CardAct::Reply));
        self.rig.click_label("Maintainers");
        self.rig.click_label("Send answers");
    }

    /// Draws for a while, so work the window started can come back.
    fn settle(&mut self) {
        for _ in 0..40 {
            self.rig.pump();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Finishes `gate` with `result`, then draws until the window has taken
    /// the outcome.
    fn finish(&mut self, gate: Gate, result: Result<(), RequestError>) {
        gate.release.send(result).expect("source waits");
        for _ in 0..50 {
            self.rig.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn kept(records: &Path) -> Vec<ev_desk::record::CardOperation> {
    ev_desk::record::CardOperation::load_all(&records.join("view-question-operations"))
        .into_iter()
        .map(|(_, op)| op.expect("valid operation"))
        .collect()
}

#[test]
fn a_card_arrives_in_the_feed_without_taking_the_keyboard() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.rig.desk().focus_composer();
    h.rig.nudge();
    h.rig.ready();
    h.rig.type_text("keep ");
    h.post();
    assert_eq!(h.rig.desk().feed().unwrap().snapshot().questions_waiting, 1);
    h.rig.type_text("typing");
    assert_eq!(
        h.rig.desk().feed().unwrap().composer.field.text(),
        "keep typing",
        "the card took no key"
    );
    // the composer stayed the message box: no panel replaced it
    assert!(h.rig.desk().feed().unwrap().composer.replying.is_none());
    let row = h.row();
    let shown = screen::painted(&mut h.rig, row);
    assert!(shown.has("Who reads it?"), "{}", shown.line());
    assert!(shown.has("Reply") && shown.has("Later"), "{}", shown.line());
}

#[test]
fn later_folds_a_card_and_a_reply_still_goes_after_the_turn_ended() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.post();
    h.publish(
        "message",
        "message",
        json!({"role": "tool", "tool_call_id": "c", "text": "posted"}),
    );
    h.publish("turn.end", "turn_end", json!({"id": "t", "status": "done"}));
    let row = h.row();
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Later));
    h.rig.nudge();
    let folded = screen::painted(&mut h.rig, row);
    assert!(folded.has("Question put away"), "{}", folded.line());
    assert!(!folded.has("Reply"), "{}", folded.line());
    assert_eq!(h.rig.desk().feed().unwrap().snapshot().questions_waiting, 1);
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Show));
    h.rig.nudge();
    let (gate, request) = h.reply();
    assert_eq!(
        request.action,
        Action::Reply {
            answers: vec![ev_protocol::Reply {
                options: vec![1],
                text: String::new()
            }]
        }
    );
    assert_eq!(request.target, detail(Status::Open).target);
    assert!(!request.take_control);
    // kept before it left
    assert_eq!(kept(dir.path()).len(), 1);
    h.finish(gate, Ok(()));
    assert!(kept(dir.path()).is_empty(), "a settled reply is not kept");
    h.publish(
        "question.async",
        "async_question",
        json!({"kind": "operation", "question": CARD, "operation_id": request.operation_id,
            "action": {"action": "reply", "answers": [{"options": [1]}]},
            "input": "0123456789abcdef0123456789abcdee"}),
    );
    let replied = screen::painted(&mut h.rig, row);
    assert!(replied.has("Reply queued"), "{}", replied.line());
    assert!(replied.has("Maintainers"), "{}", replied.line());
}

#[test]
fn a_lost_reply_goes_again_with_its_operation_id_after_a_reconnect() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.post();
    let (gate, first) = h.reply();
    h.finish(
        gate,
        Err(RequestError::Uncertain("connection reset".into())),
    );
    let row = h.row();
    let lost = screen::painted(&mut h.rig, row);
    assert!(lost.has("Try again"), "{}", lost.line());
    assert_eq!(
        kept(dir.path())[0].request,
        first,
        "the lost reply stays kept"
    );
    // the owner admitted it meanwhile: a fresh reply would be refused
    *h.status.lock().unwrap() = Status::ReplyQueued;
    h.send(Signal::Lost("cut".into()));
    h.notifications
        .until(&mut h.rig, "the follow drops", |desk| {
            desk.feed()
                .is_some_and(|f| !matches!(f.snapshot().status, ev_live::Status::Live))
        });
    h.send(Signal::Connected);
    let live = json!({"seq":0,"time":"2026-10-18T10:00:02Z","type":"live",
        "live":{"controller":"","status":{"activity":""}}});
    h.send(Signal::Event(Box::new(
        serde_json::from_value(live).expect("live"),
    )));
    let gate = h.next();
    let Command::QuestionOperation(again) = &gate.command else {
        panic!("not a card operation: {:?}", gate.command);
    };
    assert_eq!(
        **again, first,
        "the same operation, so the owner keeps one receipt"
    );
    h.finish(gate, Ok(()));
    assert_eq!(kept(dir.path()).len(), 0, "settled");
    assert!(h.entered.try_recv().is_err(), "no other operation was sent");
}

#[test]
fn a_reply_before_the_saved_operations_load_reuses_the_recovered_one() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.post();
    // a past launch left a reply whose outcome is unknown
    let recovered = ev_protocol::async_question::Request {
        target: detail(Status::Open).target,
        operation_id: "abababababababababababababababab".into(),
        action: Action::Reply {
            answers: vec![ev_protocol::Reply {
                options: vec![0],
                text: String::new(),
            }],
        },
        take_control: false,
    };
    ev_desk::record::CardOperation::new("alpha", recovered.clone())
        .save(&dir.path().join("view-question-operations"))
        .expect("saved");
    let release = h.rig.desk().hold_question_files();
    h.rig.desk().reload_questions();
    // the reader replies while the saved operations are still being read
    h.send_reply();
    h.settle();
    release.send(()).expect("load waits");
    let gate = h.next();
    let Command::QuestionOperation(sent) = &gate.command else {
        panic!("not a card operation: {:?}", gate.command);
    };
    assert_eq!(**sent, recovered, "the recovered operation, not a new id");
    h.finish(gate, Ok(()));
    h.settle();
    assert!(
        h.entered.try_recv().is_err(),
        "no new operation for the card"
    );
}

#[test]
fn a_settled_reply_never_removes_a_newer_operation_of_its_card() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.post();
    let release = h.rig.desk().hold_question_files();
    let (gate, first) = h.reply();
    // accepted: its file is removed by a worker that the test holds
    h.finish(gate, Ok(()));
    // the card still reads open; another reply for it, if the card offers one
    let row = h.row();
    screen::reveal(&mut h.rig, row);
    if screen::hit_point(&mut h.rig, row, Hit::Card(CardAct::Reply)).is_some() {
        h.send_reply();
        h.settle();
    }
    release.send(()).expect("settlement waits");
    h.settle();
    let outstanding: Vec<_> = std::iter::from_fn(|| h.entered.try_recv().ok())
        .map(|gate| match gate.command {
            Command::QuestionOperation(request) => *request,
            other => panic!("not a card operation: {other:?}"),
        })
        .collect();
    let on_disk: Vec<_> = kept(dir.path()).into_iter().map(|op| op.request).collect();
    assert!(!on_disk.contains(&first), "the settled reply is removed");
    // what is still on its way stays kept, so a restart can send it again
    assert_eq!(on_disk, outstanding);
}
