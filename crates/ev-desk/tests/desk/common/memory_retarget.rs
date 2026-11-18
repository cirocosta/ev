//! Two fixed memory endpoints remain alive across explicit discovery.

use super::{Rig, memory_cache};
use ev_desk::keys::{Action, PaneAction};
use ev_live::{
    BoxFuture, MemoryAnswer, MemoryConnection, MemoryList, MemoryRequest, RequestError, Source,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

pub type ListAnswer = oneshot::Sender<MemoryList>;
pub struct Write {
    pub endpoint: usize,
    pub request: MemoryRequest,
    pub answer: oneshot::Sender<Result<MemoryAnswer, RequestError>>,
}
pub struct Bound {
    pub endpoint: usize,
    connection: Arc<MemoryConnection>,
    answer: oneshot::Sender<Result<Arc<MemoryConnection>, RequestError>>,
}
impl Bound {
    pub fn ready(self) {
        self.answer
            .send(Ok(self.connection))
            .expect("binding waits");
    }
    pub fn fail(self, text: &str) {
        self.answer
            .send(Err(RequestError::new(text)))
            .expect("binding waits");
    }
}
struct Backend {
    id: usize,
    lists: mpsc::Sender<(usize, ListAnswer)>,
    writes: mpsc::Sender<Write>,
    streams: mpsc::Sender<(usize, memory_cache::Stream)>,
}
struct Routed {
    selected: Arc<AtomicUsize>,
    endpoints: [Arc<Backend>; 2],
    binds: mpsc::Sender<Bound>,
    events: Vec<ev_protocol::Event>,
}

macro_rules! inert {
    () => {
        fn follow(
            &self,
            _: ev_live::SessionKey,
            _: u64,
            cancel: CancellationToken,
            _: tokio::sync::mpsc::Sender<ev_live::Batch>,
        ) -> BoxFuture<'static, ()> {
            Box::pin(async move { cancel.cancelled().await })
        }
        fn watch(
            &self,
            cancel: CancellationToken,
            _: tokio::sync::mpsc::Sender<ev_live::DirectoryUpdate>,
        ) -> BoxFuture<'static, ()> {
            Box::pin(async move { cancel.cancelled().await })
        }
    };
}
impl Source for Backend {
    inert!();
    fn memory(
        &self,
        _: Arc<str>,
        request: MemoryRequest,
    ) -> BoxFuture<'static, Result<MemoryAnswer, RequestError>> {
        match request {
            MemoryRequest::Session(_) | MemoryRequest::Scope { .. } => {
                let (answer, wait) = oneshot::channel();
                let _ = self.lists.send((self.id, answer));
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
            request => {
                let (answer, wait) = oneshot::channel();
                let _ = self.writes.send(Write {
                    endpoint: self.id,
                    request,
                    answer,
                });
                Box::pin(async {
                    match wait.await {
                        Ok(answer) => answer,
                        Err(_) => std::future::pending().await,
                    }
                })
            }
        }
    }
    fn watch_memory(
        &self,
        _: Arc<str>,
        _: u64,
        out: memory_cache::Stream,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        let _ = self.streams.send((self.id, out.clone()));
        Box::pin(async move {
            out.closed().await;
            Ok(())
        })
    }
}
impl Source for Routed {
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
                "seq":0,"time":"2026-10-18T12:00:00Z","type":"live",
                "live":{"status":{"activity":""},"controller":"","text":""}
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
    fn bind_memory(
        self: Arc<Self>,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<Arc<MemoryConnection>, RequestError>> {
        let endpoint = self.selected.load(Ordering::SeqCst);
        let connection = Arc::new(MemoryConnection::from_source(
            Arc::clone(&self.endpoints[endpoint]),
            machine,
        ));
        let (answer, wait) = oneshot::channel();
        let _ = self.binds.send(Bound {
            endpoint,
            connection,
            answer,
        });
        Box::pin(async {
            match wait.await {
                Ok(answer) => answer,
                Err(_) => std::future::pending().await,
            }
        })
    }
    fn info(&self, _: Arc<str>) -> BoxFuture<'static, Result<ev_client::Info, RequestError>> {
        Box::pin(async { Ok(super::machine::info()) })
    }
    fn machine_report(
        &self,
        _: Arc<str>,
    ) -> BoxFuture<'static, Result<ev_client::MachineReport, RequestError>> {
        Box::pin(async { Ok(ev_client::MachineReport::default()) })
    }
}

pub struct Server {
    selected: Arc<AtomicUsize>,
    binds: mpsc::Receiver<Bound>,
    lists: mpsc::Receiver<(usize, ListAnswer)>,
    writes: mpsc::Receiver<Write>,
    streams: mpsc::Receiver<(usize, memory_cache::Stream)>,
}
fn receive<T>(rx: &mpsc::Receiver<T>) -> T {
    rx.recv_timeout(Duration::from_secs(10))
        .expect("source request entered")
}
impl Server {
    pub fn bind(&self) -> Bound {
        receive(&self.binds)
    }
    pub fn list(&self) -> (usize, ListAnswer) {
        receive(&self.lists)
    }
    pub fn write(&self) -> Write {
        receive(&self.writes)
    }
    pub fn no_write(&self) -> bool {
        self.writes.try_recv().is_err()
    }
    pub fn stream(&self) -> (usize, memory_cache::Stream) {
        receive(&self.streams)
    }
    pub fn select(&self, id: usize) {
        self.selected.store(id, Ordering::SeqCst);
    }
}

fn rig(machine: bool) -> (Rig, Server) {
    let (binds, bind_rx) = mpsc::channel();
    let (lists, list_rx) = mpsc::channel();
    let (writes, write_rx) = mpsc::channel();
    let (streams, stream_rx) = mpsc::channel();
    let selected = Arc::new(AtomicUsize::new(0));
    let endpoints = [0, 1].map(|id| {
        Arc::new(Backend {
            id,
            lists: lists.clone(),
            writes: writes.clone(),
            streams: streams.clone(),
        })
    });
    let source = Arc::new(Routed {
        selected: Arc::clone(&selected),
        endpoints,
        binds,
        events: super::Fixture::parse(&super::journal_titled(
            "A named session",
            &[("hi", "hello")],
        ))
        .events,
    });
    let mut setup = ev_desk::app::Setup::new(source);
    setup.open = vec![ev_live::SessionKey::new("alpha", "fixture")];
    let firehose = Arc::new(ev_live::Firehose::new(ev_live::Params {
        sessions: 0,
        ..super::calm()
    }));
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    if machine {
        rig.desk().open_machine_page("alpha");
    }
    rig.nudge();
    (
        rig,
        Server {
            selected,
            binds: bind_rx,
            lists: list_rx,
            writes: write_rx,
            streams: stream_rx,
        },
    )
}

pub fn page() -> (Rig, Server) {
    rig(true)
}

pub fn details() -> (Rig, Server) {
    let (mut rig, server) = rig(false);
    let key = ev_live::SessionKey::new("alpha", "fixture");
    let slot = rig.desk().hub().open(key.clone());
    memory_cache::wait(&slot, |snap| snap.status == ev_live::Status::Live);
    rig.desk().hub().close(&key);
    rig.nudge();
    rig.desk().show_details();
    rig.desk().run(Action::Pane(PaneAction::Merge));
    rig.nudge();
    (rig, server)
}

pub fn facts(text: &str) -> Vec<ev_protocol::Fact> {
    vec![ev_protocol::Fact {
        id: "f".into(),
        level: ev_protocol::LEVEL_MACHINE.into(),
        text: text.into(),
        ..ev_protocol::Fact::default()
    }]
}

pub fn listed(rig: &mut Rig, answer: ListAnswer, facts: Vec<ev_protocol::Fact>) {
    let slot = rig.desk().memory_panel_slot().expect("watch");
    answer
        .send(memory_cache::list(facts))
        .expect("listing waits");
    memory_cache::wait(&slot, |snap| snap.listed);
    rig.nudge();
}

pub fn answer_consumed(rig: &mut Rig) {
    let before = rig.desk().memory_answers();
    let inbox = Arc::clone(rig.desk().inbox());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), inbox.wait_for_mail())
            .await
            .expect("answer queued");
    });
    rig.nudge();
    assert_eq!(
        rig.desk().memory_answers(),
        before + 1,
        "the exact answer was consumed"
    );
}
