//! display-only Folder -> Slot -> window proof, below the Missing supervisor.

use std::sync::{Arc, Mutex, mpsc as sync};
use std::time::Duration;

use ev_desk::{app::Setup, staged_feed::ID};
use ev_live::{
    Batch, BoxFuture, DirectoryUpdate, Firehose, Folder, Params, SessionKey, SessionSnap, Signal,
    Slot, Source, Status,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::{
    Rig, calm, connection_display::replay, listed, rest::assert_rests, wakes::Notifications,
};

struct Quiet {
    entered: Mutex<Option<sync::Sender<()>>>,
}

impl Source for Quiet {
    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: CancellationToken,
        out: mpsc::Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let entered = self
            .entered
            .lock()
            .expect("entered")
            .take()
            .expect("one follow");
        Box::pin(async move {
            // no initial batch, update queue, timer or producer can publish.
            // the tool-free window never starts a local calls watch either.
            entered.send(()).expect("fixture alive");
            cancel.cancelled().await;
            drop(out);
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
    notifications: Notifications,
    folder: Folder,
    slot: Slot<SessionSnap>,
}

impl Harness {
    pub fn new(closed: bool) -> Self {
        let (entered, observed) = sync::channel();
        let mut setup = Setup::new(Arc::new(Quiet {
            entered: Mutex::new(Some(entered)),
        }));
        let key = SessionKey::new("alpha", ID);
        setup.open = vec![key.clone()];
        setup.clock = Arc::new(|| 1_792_324_800_000);
        let firehose = Arc::new(Firehose::new(Params {
            sessions: 0,
            ..calm()
        }));
        firehose.pause_live();
        let notifications = Notifications::new();
        let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&notifications));
        observed
            .recv_timeout(Duration::from_secs(20))
            .expect("quiescent follow entered");
        notifications.until(&mut rig, "directory and final project catalog", |desk| {
            !desk.sidebar().is_empty()
                && desk.hub().projects().generation() == 1
                && !desk.hub().projects_asking()
        });
        let slot = rig.desk().feed().expect("feed").slot().clone();
        assert_eq!(slot.generation(), 0, "the quiet source published nothing");
        let mut h = Self {
            rig,
            notifications,
            folder: Folder::for_session(&key, "".into()),
            slot,
        };
        let signals = replay("old visible request", "old visible answer", closed);
        let mut state = ev_protocol::State::default();
        for signal in &signals {
            if let Signal::Event(event) = signal
                && event.persisted()
            {
                state.apply(event).expect("valid initial durable journal");
            }
        }
        h.send(signals, |s| s.status == Status::Live);
        h
    }

    pub fn slot(&self) -> &Slot<SessionSnap> {
        &self.slot
    }

    pub fn send(&mut self, signals: Vec<Signal>, check: impl Fn(&SessionSnap) -> bool) {
        let previous = self.slot.load();
        self.folder.apply(signals);
        let next = Arc::new(self.folder.snapshot(Duration::ZERO));
        assert_eq!(next.generation, previous.generation + 1);
        assert!(check(&next), "the actual Folder output did not match");
        self.slot.publish(Arc::clone(&next));
        self.notifications.until(
            &mut self.rig,
            "exact Folder snapshot prepared by the window",
            |desk| {
                desk.feed().is_some_and(|f| {
                    f.snapshot().generation == next.generation
                        && f.snapshot().status == next.status
                        && f.facts().generation == next.generation
                        && f.facts().status == next.status
                        && f.view()
                            .layout()
                            .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
                })
            },
        );
        assert!(
            Arc::ptr_eq(&self.slot.load(), &next),
            "no other producer replaced the publication"
        );
        self.rig.nudge();
    }
}

pub fn details() -> Rig {
    let mut h = Harness::new(false);
    h.rig.desk().show_details();
    h.rig.nudge();
    h.send(
        vec![Signal::MissingReason("session unavailable (404)".into())],
        |s| matches!(s.status, Status::MissingReason(_)),
    );
    assert_rests(&mut h.rig, "missing reason in Details");
    h.rig
}
