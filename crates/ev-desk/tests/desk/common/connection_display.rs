//! paused signal publication through a real follow, with source gates and Slot barriers.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ev_desk::{
    app::Setup,
    staged_feed::{ID, Journal},
};
use ev_live::{
    Batch, BoxFuture, DirectoryUpdate, Firehose, Params, SessionKey, SessionSnap, Signal, Slot,
    Source, Status,
};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::{Rig, calm, listed, rest::assert_rests, wakes::Notifications};

fn wait<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("waiter")
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(20), future)
                .await
                .expect("signal barrier")
        })
}

pub fn replay(prompt: &str, answer: &str, closed: bool) -> Vec<Signal> {
    let mut journal = Journal::new(json!({"id":ID,"title":"Connection display"}));
    journal.turn(1, (0, 1), prompt, answer, json!({"status":"done"}));
    if closed {
        journal.bare(2, "close");
    }
    let mut signals = vec![Signal::Connected];
    signals.extend(
        journal
            .text()
            .lines()
            .map(|l| Signal::Event(Box::new(serde_json::from_str(l).expect("event")))),
    );
    signals.push(live());
    signals
}

pub fn live() -> Signal {
    Signal::Event(Box::new(serde_json::from_value(json!({"seq":0,"time":"2026-10-18T10:00:03Z","type":"live","live":{"controller":"","status":{"activity":""}}})).expect("live")))
}

struct Update {
    signals: Vec<Signal>,
    entered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

struct Paused {
    updates: Mutex<Option<mpsc::UnboundedReceiver<Update>>>,
    _keepalive: mpsc::UnboundedSender<Update>,
}

impl Source for Paused {
    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: CancellationToken,
        out: mpsc::Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let mut updates = self
            .updates
            .lock()
            .expect("updates")
            .take()
            .expect("one follow");
        Box::pin(async move {
            loop {
                let update = tokio::select! { () = cancel.cancelled() => return, update = updates.recv() => match update { Some(u) => u, None => return } };
                let _ = update.entered.send(());
                tokio::select! { () = cancel.cancelled() => return, gate = update.release => if gate.is_err() { return; } }
                if out.send(Batch::now(update.signals)).await.is_err() {
                    return;
                }
            }
        })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: mpsc::Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _ = out
                .send(DirectoryUpdate::Listing {
                    machine: "alpha".into(),
                    sessions: vec![listed::summary(ID, None, 1_792_324_800_000)],
                })
                .await;
            cancel.cancelled().await;
        })
    }

    fn work_projects(
        &self,
        _: Arc<str>,
    ) -> BoxFuture<'static, Result<Vec<ev_live::WorkProject>, ev_live::RequestError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

pub struct Harness {
    pub rig: Rig,
    pub notifications: Notifications,
    updates: mpsc::UnboundedSender<Update>,
}

impl Harness {
    pub fn new(closed: bool) -> Self {
        Self::with_initial(
            replay("old visible request", "old visible answer", closed),
            |s| s.status == Status::Live,
        )
    }

    /// A follow whose initial publication may be only a prefix of its replay.
    pub fn with_initial(initial: Vec<Signal>, ready: impl Fn(&SessionSnap) -> bool) -> Self {
        let (updates, received) = mpsc::unbounded_channel();
        let source = Paused {
            updates: Mutex::new(Some(received)),
            _keepalive: updates.clone(),
        };
        let mut setup = Setup::new(Arc::new(source));
        setup.restored.sidebar_open = true;
        setup.open = vec![SessionKey::new("alpha", ID)];
        setup.clock = Arc::new(|| 1_792_324_800_000);
        let firehose = Arc::new(Firehose::new(Params {
            sessions: 0,
            ..calm()
        }));
        firehose.pause_live();
        let notifications = Notifications::new();
        let rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
        let mut harness = Self {
            rig,
            notifications,
            updates,
        };
        // Keep frames out of the initial replay until the whole requested
        // prefix has been published, even if the publisher splits the batch.
        let slot = harness.slot();
        let before = slot.generation();
        harness
            .hold(initial)
            .send(())
            .expect("release initial replay");
        Self::published(&slot, before, &ready);
        harness.notifications.until(
            &mut harness.rig,
            "connection fixture and catalogs",
            |desk| {
                !desk.sidebar().is_empty()
                    && desk.hub().projects().generation() == 1
                    && !desk.hub().projects_asking()
                    && desk.feed().is_some_and(|f| {
                        ready(f.snapshot())
                            && !f.stale()
                            && !f.catching()
                            && f.view().layout().is_some_and(|l| {
                                !l.needs_frame && l.placeholders == 0 && !l.rows_in_view.is_empty()
                            })
                    })
            },
        );
        harness.rig.nudge();
        harness
    }

    pub fn slot(&mut self) -> Slot<SessionSnap> {
        self.rig.desk().feed().expect("feed").slot().clone()
    }

    pub fn hold(&self, signals: Vec<Signal>) -> oneshot::Sender<()> {
        let (entered, observed) = oneshot::channel();
        let (release, gate) = oneshot::channel();
        self.updates
            .send(Update {
                signals,
                entered,
                release: gate,
            })
            .expect("follow alive");
        wait(observed).expect("source entered");
        release
    }

    pub fn send(&mut self, signals: Vec<Signal>, check: impl Fn(&SessionSnap) -> bool) {
        let slot = self.slot();
        let before = slot.generation();
        self.hold(signals).send(()).expect("release source");
        Self::published(&slot, before, check);
        self.consumed(&slot);
    }

    pub fn published(slot: &Slot<SessionSnap>, before: u64, check: impl Fn(&SessionSnap) -> bool) {
        wait(async {
            loop {
                let (snapshot, generation) = slot.load_with_generation();
                // The slot swaps the snapshot before incrementing its counter.
                // A newer snapshot alone is not a completed publication.
                if generation > before && snapshot.generation == generation && check(&snapshot) {
                    break;
                }
                slot.changed(generation).await;
            }
        });
    }

    pub fn consumed(&mut self, slot: &Slot<SessionSnap>) {
        let generation = slot.load().generation;
        self.notifications.until(
            &mut self.rig,
            "the UI consumed the exact signal publication",
            |desk| {
                desk.feed()
                    .is_some_and(|f| f.facts().generation >= generation)
            },
        );
    }
}

pub fn lost_details() -> Rig {
    let mut h = Harness::new(false);
    h.rig.desk().show_details();
    h.rig.nudge();
    h.send(
        vec![Signal::Lost("gateway unavailable".into())],
        |s| matches!(&s.status, Status::Lost(w) if &**w == "gateway unavailable"),
    );
    assert_rests(&mut h.rig, "lost connection in Details");
    h.rig
}
