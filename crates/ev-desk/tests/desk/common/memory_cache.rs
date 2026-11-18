//! A paused session with gated listings and an event-driven memory
//! stream. Initial and replacement listings stay held until the test
//! chooses the exact frame that will consume their published snapshot.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use ev_desk::app::Setup;
use ev_desk::keys::{Action, PaneAction};
use ev_live::{BoxFuture, MemoryAnswer, MemoryList, MemoryRequest, RequestError, Source};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::{Fixture, Rig};

pub const SESSION: &str = "fixture";
pub type Listing = oneshot::Sender<MemoryList>;
pub type Stream = tokio::sync::mpsc::UnboundedSender<ev_protocol::Version>;

struct Gated {
    events: Vec<ev_protocol::Event>,
    listings: mpsc::Sender<Listing>,
    streams: mpsc::Sender<Stream>,
}

impl Source for Gated {
    fn follow(
        &self,
        _: ev_live::SessionKey,
        _: u64,
        cancel: CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> BoxFuture<'static, ()> {
        let events = self.events.clone();
        Box::pin(async move {
            let mut signals = vec![ev_live::Signal::Connected];
            signals.extend(
                events
                    .into_iter()
                    .map(|event| ev_live::Signal::Event(Box::new(event))),
            );
            let live = serde_json::from_value(serde_json::json!({
                "seq": 0, "time": "2026-10-18T12:00:00Z", "type": "live",
                "live": {"status": {"activity": ""}, "controller": "", "text": ""}
            }))
            .expect("live event");
            signals.push(ev_live::Signal::Event(Box::new(live)));
            if out.send(ev_live::Batch::now(signals)).await.is_ok() {
                cancel.cancelled().await;
            }
        })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        _: tokio::sync::mpsc::Sender<ev_live::DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn memory(
        &self,
        _: Arc<str>,
        request: MemoryRequest,
    ) -> BoxFuture<'static, Result<MemoryAnswer, RequestError>> {
        match request {
            MemoryRequest::Session(_) | MemoryRequest::Scope { .. } => {
                let (answer, wait) = oneshot::channel();
                let _ = self.listings.send(answer);
                Box::pin(async {
                    match wait.await {
                        Ok(list) => Ok(MemoryAnswer::List(Arc::new(list))),
                        Err(_) => std::future::pending().await,
                    }
                })
            }
            MemoryRequest::Proposals => {
                Box::pin(async { Ok(MemoryAnswer::Proposals(Arc::from([]))) })
            }
            _ => panic!("the cache fixture reads only"),
        }
    }

    fn watch_memory(
        &self,
        _: Arc<str>,
        _: u64,
        out: Stream,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        let _ = self.streams.send(out.clone());
        Box::pin(async move {
            out.closed().await;
            Ok(())
        })
    }
}

pub struct Server {
    listings: mpsc::Receiver<Listing>,
    streams: mpsc::Receiver<Stream>,
}

impl Server {
    pub fn listing(&self) -> Listing {
        self.listings
            .recv_timeout(Duration::from_secs(10))
            .expect("the listing entered")
    }

    pub fn stream(&self) -> Stream {
        self.streams
            .recv_timeout(Duration::from_secs(10))
            .expect("the memory stream entered")
    }
}

pub fn wait<T>(slot: &ev_live::Slot<T>, ready: impl Fn(&T) -> bool) -> (Arc<T>, u64) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let (snap, generation) = slot.load_with_generation();
                if ready(&snap) {
                    return (snap, generation);
                }
                slot.changed(generation).await;
            }
        })
        .await
        .expect("the snapshot was published")
    })
}

/// Details open with the initial listing still held, and the empty
/// pre-listing state consumed. No frame can accidentally take the list.
pub fn details_held() -> (Rig, Server, Listing) {
    let (listings, lists) = mpsc::channel();
    let (streams, follows) = mpsc::channel();
    let fixture = Fixture::parse(&super::journal_titled(
        "A named session",
        &[("hi", "hello")],
    ));
    let source = Arc::new(Gated {
        events: fixture.events,
        listings,
        streams,
    });
    let key = ev_live::SessionKey::new("alpha", SESSION);
    let mut setup = Setup::new(source);
    setup.open = vec![key.clone()];
    setup.clock = Arc::new(|| 1_800_000_000_000);
    let firehose = Arc::new(ev_live::Firehose::new(ev_live::Params {
        sessions: 0,
        ..super::calm()
    }));
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    let slot = rig.desk().hub().open(key.clone());
    wait(&slot, |snap| snap.status == ev_live::Status::Live);
    rig.desk().hub().close(&key);
    rig.nudge();
    rig.desk().show_details();
    rig.desk().run(Action::Pane(PaneAction::Merge));
    rig.nudge();
    let server = Server {
        listings: lists,
        streams: follows,
    };
    let initial = server.listing();
    prime(&mut rig);
    (rig, server, initial)
}

/// Consumes the session-use snapshot while its listing is gated. This
/// gives both openings the same ordering and makes generations equal.
pub fn prime(rig: &mut Rig) -> ev_live::Slot<ev_live::MemorySnap> {
    let slot = rig.desk().memory_panel_slot().expect("the panel watches");
    wait(&slot, |snap| !snap.listed && snap.built > 0);
    rig.nudge();
    slot
}

pub fn list(facts: Vec<ev_protocol::Fact>) -> MemoryList {
    MemoryList {
        facts,
        seq: 1,
        machine: "alpha".into(),
        ..MemoryList::default()
    }
}

pub fn fact(id: &str, text: &str) -> ev_protocol::Fact {
    ev_protocol::Fact {
        id: id.into(),
        level: ev_protocol::LEVEL_SESSION.into(),
        scope: SESSION.into(),
        text: text.into(),
        ..ev_protocol::Fact::default()
    }
}

pub fn listed(rig: &mut Rig, answer: Listing, facts: Vec<ev_protocol::Fact>) -> u64 {
    let slot = rig.desk().memory_panel_slot().expect("memory watch");
    answer.send(list(facts)).expect("listing waits");
    let (_, generation) = wait(&slot, |snap| snap.listed);
    rig.nudge();
    generation
}
