//! bounded journal publication and request gates for approval lifecycle tests.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, mpsc as channel};
use std::time::Duration;

use ev_desk::{
    app::Setup,
    staged_feed::{ID, Journal},
};
use ev_live::{
    Batch, BoxFuture, Command, DirectoryUpdate, Fate, Firehose, Outcome, Params, RequestError,
    RequestId, SessionKey, SessionSnap, Signal, Slot, Source,
};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::{Rig, calm, listed, screen, wakes::Notifications};

fn child_id() -> String {
    ev_protocol::child_id(ID, "spawn")
}

fn wait<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("waiter")
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(20), future)
                .await
                .expect("publication")
        })
}

fn initial(id: &str, child: bool, effect: &str) -> Vec<ev_protocol::Event> {
    let mut journal =
        Journal::new(json!({"id": id, "settings": {"model": "m", "permissions": "ask"}}));
    journal.push(0, "turn.start", json!({"id": "t"}));
    journal.push(0, "message", json!({"role": "user", "text": "check"}));
    if child {
        journal.push(
            0,
            "message",
            json!({"role": "assistant", "tool_calls": [
            {"id": "spawn", "name": "subagent", "arguments": {"task": "child"}}]}),
        );
        journal.push(
            0,
            "delegation",
            json!({"action": "start", "call": "spawn", "child": child_id(),
            "task": "child", "permissions": "ask", "status": "running"}),
        );
        journal.push(
            0,
            "message",
            json!({"role": "tool", "tool_call_id": "spawn", "text": "handle"}),
        );
    }
    journal.push(
        0,
        "message",
        json!({"role": "assistant", "tool_calls": [
        {"id": "call", "name": "shell", "arguments": {"command": "make test"}}]}),
    );
    journal.push(
        0,
        "approval",
        json!({"id": "a", "call_id": "call", "tool": "shell", "effect": effect}),
    );
    journal
        .text()
        .lines()
        .map(|line| serde_json::from_str(line).expect("event"))
        .collect()
}

fn signals(events: Vec<ev_protocol::Event>, other: bool) -> Vec<Signal> {
    let mut out = vec![Signal::Connected];
    out.extend(events.into_iter().map(|e| Signal::Event(Box::new(e))));
    let live = json!({"seq":0,"time":"2026-10-18T10:00:00Z","type":"live",
        "live":{"controller":if other { "terminal" } else { "" },"status":{"activity":""}}});
    out.push(Signal::Event(Box::new(
        serde_json::from_value(live).expect("live"),
    )));
    out
}

struct JournalSource {
    events: HashMap<String, Vec<Signal>>,
    updates: Mutex<HashMap<String, mpsc::UnboundedReceiver<Batch>>>,
    entered: channel::Sender<Gate>,
    // a returned bare Rig keeps its paused source alive until cancellation.
    _keepalive: Vec<mpsc::UnboundedSender<Batch>>,
}

impl Source for JournalSource {
    fn follow(
        &self,
        session: SessionKey,
        _: u64,
        cancel: CancellationToken,
        out: mpsc::Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let initial = self.events.get(&*session.id).expect("session").clone();
        let mut updates = self
            .updates
            .lock()
            .expect("updates")
            .remove(&*session.id)
            .expect("one follow");
        Box::pin(async move {
            let _ = out.send(Batch::now(initial)).await;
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
        let rows = self
            .events
            .keys()
            .map(|id| listed::summary(id, None, 1_792_324_800_000))
            .collect();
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
        session: SessionKey,
        command: Command,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        let (release, held) = oneshot::channel();
        self.entered
            .send(Gate {
                session,
                command,
                release,
            })
            .expect("observer");
        Box::pin(async move { held.await.map_err(|_| RequestError::new("gate dropped"))? })
    }
}

pub struct Gate {
    pub session: SessionKey,
    pub command: Command,
    release: oneshot::Sender<Result<(), RequestError>>,
}

impl Gate {
    /// complete the entered request and await its own Slot outcome, without a UI frame.
    pub fn finish(self, rig: &mut Rig, result: Result<(), RequestError>) -> RequestId {
        let slot = rig.desk().hub().requests();
        let key = self.session;
        wait(async {
            let id = loop {
                let generation = slot.generation();
                if let Some(id) = slot.load().session(&key).and_then(|s| {
                    s.outcomes
                        .iter()
                        .find(|(_, outcome)| *outcome == Outcome::Pending)
                        .map(|(id, _)| *id)
                }) {
                    break id;
                }
                slot.changed(generation).await;
            };
            let accepted = result.is_ok();
            self.release.send(result).expect("source waits");
            loop {
                let generation = slot.generation();
                let done = match slot.load().fate(&key, id) {
                    Fate::Accepted => {
                        assert!(accepted);
                        true
                    }
                    Fate::Failed(_) => {
                        assert!(!accepted);
                        true
                    }
                    Fate::Waiting => false,
                    Fate::Unknown => panic!("gate outcome was dropped"),
                };
                if done {
                    break;
                }
                slot.changed(generation).await;
            }
            id
        })
    }
}

pub struct Harness {
    pub rig: Rig,
    pub notifications: Notifications,
    entered: channel::Receiver<Gate>,
    updates: HashMap<String, (u64, mpsc::UnboundedSender<Batch>)>,
}

impl Harness {
    pub fn new(other: bool, child: bool) -> Self {
        let (entered, received) = channel::channel();
        let mut events = HashMap::new();
        let mut updates = HashMap::new();
        let mut receivers = HashMap::new();
        for id in std::iter::once(ID.to_owned()).chain(child.then(child_id)) {
            let journal = initial(&id, child && id == ID, "run make test");
            let seq = journal.last().expect("journal").seq;
            events.insert(id.clone(), signals(journal, other));
            let (sent, received) = mpsc::unbounded_channel();
            updates.insert(id.clone(), (seq, sent));
            receivers.insert(id, received);
        }
        let keepalive = updates.values().map(|(_, sent)| sent.clone()).collect();
        let mut setup = Setup::new(Arc::new(JournalSource {
            events,
            updates: Mutex::new(receivers),
            entered,
            _keepalive: keepalive,
        }));
        setup.open = vec![SessionKey::new("alpha", ID)];
        setup.clock = Arc::new(|| 1_792_324_800_000);
        let firehose = Arc::new(Firehose::new(Params {
            sessions: 0,
            ..calm()
        }));
        firehose.pause_live();
        let notifications = Notifications::new();
        let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
        notifications.until(&mut rig, "live approval and completed catalogs", |desk| {
            desk.hub().projects().generation() == 1
                && !desk.hub().projects_asking()
                && !desk.sidebar().is_empty()
                && desk.feed().is_some_and(|f| {
                    matches!(f.snapshot().status, ev_live::Status::Live)
                        && f.snapshot().approval_row.is_some()
                        && f.view().layout().is_some_and(|l| {
                            !l.needs_frame && l.placeholders == 0 && !l.rows_in_view.is_empty()
                        })
                })
        });
        rig.desk().focus_feed();
        rig.nudge();
        Self {
            rig,
            notifications,
            entered: received,
            updates,
        }
    }

    pub fn next(&self) -> Gate {
        self.entered
            .recv_timeout(Duration::from_secs(20))
            .expect("request entered")
    }

    pub fn slot(&mut self) -> Slot<SessionSnap> {
        self.rig.desk().feed().expect("feed").slot().clone()
    }

    /// publish a persisted event and await its fold, leaving the UI unpumped.
    pub fn publish(&mut self, kind: &str, body: Value) -> u64 {
        let desk = self.rig.desk();
        let at = desk
            .tabs()
            .find(&SessionKey::new("alpha", ID))
            .expect("parent tab");
        let slot = desk.tabs().get(at).expect("parent").data.slot().clone();
        let (seq, sent) = self.updates.get_mut(ID).expect("parent publisher");
        *seq += 1;
        let seq = *seq;
        let mut event = json!({"seq": seq, "time":"2026-10-18T10:00:01Z", "type":kind});
        event[kind.replace('.', "_")] = body;
        sent.send(Batch::now(vec![Signal::Event(Box::new(
            serde_json::from_value(event).expect("event"),
        ))]))
        .expect("follow waits");
        wait(async {
            loop {
                let generation = slot.generation();
                if slot.load().seq >= seq {
                    break;
                }
                slot.changed(generation).await;
            }
        });
        seq
    }

    pub fn trailing_notes(&mut self, count: usize) -> u64 {
        let (seq, sent) = self.updates.get_mut(ID).expect("parent publisher");
        let events = (0..count)
            .map(|n| {
                *seq += 1;
                let event = json!({"seq":*seq, "time":"2026-10-18T10:00:02Z", "type":"voice",
                "voice":{"action":if n % 2 == 0 { "start" } else { "stop" }, "by":"reader"}});
                Signal::Event(Box::new(serde_json::from_value(event).expect("note event")))
            })
            .collect();
        sent.send(Batch::now(events)).expect("follow waits");
        *seq
    }

    pub fn consumed(&mut self, id: RequestId) {
        self.notifications.until(
            &mut self.rig,
            "the UI acknowledged the exact result",
            |desk| {
                let key = desk.active_key().expect("session");
                // finish observed this exact outcome in the Hub Slot. only
                // the UI's acknowledge can remove it; an older displayed
                // Requests snapshot is not a consumption barrier.
                desk.hub()
                    .requests()
                    .load()
                    .session(key)
                    .is_some_and(|s| !s.outcomes.iter().any(|(kept, _)| *kept == id))
            },
        );
    }

    pub fn journal_consumed(&mut self, seq: u64) {
        self.notifications.until(
            &mut self.rig,
            "the UI consumed the exact journal batch",
            |desk| desk.feed().is_some_and(|f| f.snapshot().seq >= seq),
        );
    }

    pub fn click(&mut self, approved: bool) {
        let row = self
            .rig
            .desk()
            .feed()
            .expect("feed")
            .snapshot()
            .approval_row
            .expect("root approval")
            .0;
        self.reveal(row);
        let hit = ev_desk::feed::hit::Hit::Decide(approved);
        let (x, y) = screen::hit_point(&mut self.rig, row, hit).unwrap_or_else(|| {
            assert!(self.rig.desk().feed().expect("feed").composer.is_deciding());
            let shown = screen::row(&mut self.rig, row).expect("disabled approval");
            let name = if approved { "Approve" } else { "Deny" };
            let label = shown
                .texts
                .iter()
                .find(|text| text.text == name)
                .expect("disabled button label");
            (label.x + 1.0, label.y + 1.0)
        });
        self.rig.click(x, y);
    }

    fn reveal(&mut self, row: u64) {
        screen::reveal(&mut self.rig, row);
        self.notifications
            .until(&mut self.rig, "revealed row prepared", |desk| {
                desk.feed().is_some_and(|f| {
                    f.view()
                        .layout()
                        .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
                        && f.view()
                            .surface()
                            .shown_rows()
                            .any(|r| r.id == row && r.chunk.is_some())
                })
            });
    }

    pub fn saved_click(&mut self, row: u64, approved: bool) -> ev_ui::Click {
        self.saved_hit(row, ev_desk::feed::hit::Hit::Decide(approved))
    }

    pub fn saved_hit(&mut self, row: u64, hit: ev_desk::feed::hit::Hit) -> ev_ui::Click {
        self.reveal(row);
        let shown = screen::row(&mut self.rig, row).expect("prepared shown row");
        let point = screen::hit_point(&mut self.rig, row, hit).expect("painted decision hit");
        ev_ui::Click {
            hit: ev_ui::surface::SurfaceHit {
                index: shown.index,
                id: row,
                present: true,
                hit: Some(hit.id()),
                local: ev_draw::geom::Point::new(point.0 - shown.rect.x, point.1 - shown.rect.y),
            },
            double: false,
        }
    }

    pub fn root_click(&mut self) -> ev_ui::Click {
        let row = self
            .rig
            .desk()
            .feed()
            .expect("feed")
            .snapshot()
            .approval_row
            .expect("approval")
            .0;
        self.saved_click(row, true)
    }

    pub fn question(&mut self) -> u64 {
        self.question_with(&json!([{"question":"Which?"}]))
    }

    pub fn question_with(&mut self, questions: &Value) -> u64 {
        self.publish(
            "message",
            json!({"role":"assistant", "tool_calls":[
                {"id":"ask", "name":"ask", "arguments":{"questions": questions}}
            ]}),
        );
        let seq = self.publish(
            "question",
            json!({"id":"q", "call_id":"ask", "questions":questions}),
        );
        self.journal_consumed(seq);
        self.notifications
            .until(&mut self.rig, "question prepared", |desk| {
                desk.feed().is_some_and(|f| {
                    f.snapshot().question_row.is_some()
                        && f.view()
                            .layout()
                            .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
                })
            });
        self.rig
            .desk()
            .feed()
            .expect("feed")
            .snapshot()
            .question_row
            .expect("question")
            .0
    }

    pub fn child_question(&mut self) -> u64 {
        let (seq, sent) = self.updates.get_mut(&child_id()).expect("child publisher");
        let mut signals = Vec::new();
        for (kind, body) in [
            (
                "message",
                json!({"role":"assistant", "tool_calls":[
                    {"id":"ask", "name":"ask", "arguments":{"questions":[{"question":"Child question?"}]}}
                ]}),
            ),
            (
                "question",
                json!({"id":"q", "call_id":"ask", "questions":[{"question":"Child question?"}]}),
            ),
        ] {
            *seq += 1;
            let mut event = json!({"seq":*seq, "time":"2026-10-18T10:00:02Z", "type":kind});
            event[kind] = body;
            signals.push(Signal::Event(Box::new(
                serde_json::from_value(event).expect("child event"),
            )));
        }
        sent.send(Batch::now(signals)).expect("child follows");
        self.notifications
            .until(&mut self.rig, "inline question prepared", |desk| {
                desk.feed().is_some_and(|f| {
                    f.snapshot()
                        .rows
                        .iter()
                        .filter(|r| matches!(&*r.body, ev_live::RowBody::Question(_)))
                        .count()
                        == 2
                        && f.view()
                            .layout()
                            .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
                })
            });
        let root = self
            .rig
            .desk()
            .feed()
            .expect("feed")
            .snapshot()
            .question_row
            .expect("root question")
            .0;
        screen::rows_where(&mut self.rig, |b| {
            matches!(b, ev_live::RowBody::Question(_))
        })
        .into_iter()
        .map(|(_, id)| id)
        .find(|id| *id != root)
        .expect("child question")
    }

    pub fn replace(&mut self) -> u64 {
        self.publish("decision", json!({"approval":"a","approved":false}));
        self.publish(
            "approval",
            json!({"id":"b","call_id":"call","tool":"shell","effect":"new effect"}),
        )
    }

    /// derive a consistent snapshot whose semantic payload changes under the
    /// same row id/epoch. publish through the real Slot without a UI frame.
    pub fn replace_payload(&mut self) {
        let effect = "unseen changed effect for make test";
        let slot = self.slot();
        let before = slot.load();
        let key = SessionKey::new("alpha", ID);
        let mut folder = ev_live::Folder::for_session(&key, "".into());
        folder.apply(signals(initial(ID, false, effect), false));
        let mut next = folder.snapshot(Duration::ZERO);
        assert_eq!(next.approval_row, before.approval_row);
        assert_ne!(next.approval, before.approval);
        // a live producer raises the revision of a changed same-id row.
        next.rows = next
            .rows
            .iter()
            .zip(before.rows.iter())
            .map(|(new, old)| {
                assert_eq!(new.id, old.id);
                if new.body == old.body && new.depth == old.depth && new.fold == old.fold {
                    old.clone()
                } else {
                    let mut changed = new.clone();
                    changed.rev = old.rev + 1;
                    changed
                }
            })
            .collect();
        next.generation = before.generation + 1;
        next.reset_epoch = before.reset_epoch;
        next.seq = before.seq;
        slot.publish(Arc::new(next));
    }

    pub fn open_child(&mut self) -> u64 {
        let (index, row) =
            screen::rows_where(&mut self.rig, |b| matches!(b, ev_live::RowBody::Child(_)))[0];
        self.rig.desk().toggle_inline_child(index, row);
        self.notifications
            .until(&mut self.rig, "child approval is painted", |desk| {
                desk.feed().is_some_and(|f| {
                    f.snapshot()
                        .rows
                        .iter()
                        .filter(|r| matches!(&*r.body, ev_live::RowBody::Approval(_)))
                        .count()
                        == 2
                        && f.view()
                            .layout()
                            .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
                })
            });
        let root = self
            .rig
            .desk()
            .feed()
            .expect("feed")
            .snapshot()
            .approval_row
            .expect("root")
            .0;
        screen::rows_where(&mut self.rig, |b| {
            matches!(b, ev_live::RowBody::Approval(_))
        })
        .into_iter()
        .map(|(_, id)| id)
        .find(|id| *id != root)
        .expect("child approval")
    }

    pub fn absence_in_both_sessions(&mut self) {
        let keys = [
            SessionKey::new("alpha", ID),
            SessionKey::new("alpha", &child_id()),
        ];
        let command = Command::Submit {
            id: "both-marker".into(),
            text: "both-marker".into(),
            mode: ev_live::SubmitMode::Queue,
            attachments: Vec::new(),
        };
        let ids: Vec<_> = keys
            .iter()
            .map(|key| self.rig.desk().hub().request(key, command.clone()))
            .collect();
        let mut seen = Vec::new();
        for _ in 0..2 {
            let gate = self.next();
            assert_eq!(
                gate.command, command,
                "unexpected command before per-session markers"
            );
            assert!(keys.contains(&gate.session) && !seen.contains(&gate.session));
            seen.push(gate.session.clone());
            gate.finish(&mut self.rig, Ok(()));
        }
        self.notifications
            .until(&mut self.rig, "both marker acceptances", |desk| {
                keys.iter().zip(&ids).all(|(key, id)| {
                    matches!(desk.hub().requests().load().fate(key, *id), Fate::Accepted)
                })
            });
        for (key, id) in keys.iter().zip(ids) {
            self.rig.desk().hub().acknowledge(key, id);
        }
    }

    pub fn evict_result(&mut self, id: RequestId) {
        let key = SessionKey::new("alpha", ID);
        let mut markers = Vec::new();
        for n in 0..=ev_live::request::OUTCOMES {
            // submit also adds local pending inputs that can hide the feed.
            // metadata changes wait for journal events, which this source holds.
            let command = Command::SetMeta {
                title: Some(format!("evict-{n}")),
                description: None,
                expect_title: None,
            };
            let marker = self.rig.desk().hub().request(&key, command.clone());
            let gate = self.next();
            assert_eq!(gate.session, key);
            assert_eq!(
                gate.command, command,
                "an action escaped before UI consumption"
            );
            assert_eq!(gate.finish(&mut self.rig, Ok(())), marker);
            markers.push(marker);
        }
        let requests = self.rig.desk().hub().requests().load();
        assert!(matches!(requests.fate(&key, id), Fate::Unknown));
        assert!(matches!(requests.fate(&key, markers[0]), Fate::Unknown));
        assert_eq!(
            requests
                .session(&key)
                .expect("marker outcomes")
                .outcomes
                .iter()
                .map(|(id, _)| *id)
                .collect::<Vec<_>>(),
            markers[1..]
        );
        assert!(
            markers[1..]
                .iter()
                .all(|marker| matches!(requests.fate(&key, *marker), Fate::Accepted))
        );
    }

    pub fn absence(&mut self) {
        let key = self.rig.desk().active_key().expect("session").clone();
        let command = Command::Submit {
            id: "barrier".into(),
            text: "barrier".into(),
            mode: ev_live::SubmitMode::Queue,
            attachments: Vec::new(),
        };
        let id = self.rig.desk().hub().request(&key, command.clone());
        let entered = self.next();
        assert_eq!(entered.session, key);
        assert_eq!(
            entered.command, command,
            "unexpected command before ordered marker"
        );
        assert_eq!(entered.finish(&mut self.rig, Ok(())), id);
        self.notifications
            .until(&mut self.rig, "marker acceptance", |desk| {
                matches!(desk.hub().requests().load().fate(&key, id), Fate::Accepted)
            });
        self.rig.desk().hub().acknowledge(&key, id);
    }
}

pub fn journal_wait(uncertain: bool) -> Rig {
    let mut h = Harness::new(false, false);
    h.click(true);
    let gate = h.next();
    assert!(matches!(gate.command, Command::Decide { .. }));
    let result = if uncertain {
        Err(RequestError::Uncertain("response lost".into()))
    } else {
        Ok(())
    };
    let id = gate.finish(&mut h.rig, result);
    h.consumed(id);
    let row = h
        .rig
        .desk()
        .feed()
        .expect("feed")
        .snapshot()
        .approval_row
        .expect("approval")
        .0;
    h.reveal(row);
    assert!(h.rig.desk().feed().expect("feed").composer.is_deciding());
    h.rig
}
