//! paused memory transport; each request is admitted through an explicit gate.

use ev_live::{
    BoxFuture, MemoryAnswer, MemoryConnection, MemoryList, MemoryRequest, RequestError, Source,
};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub struct Write {
    pub request: MemoryRequest,
    pub answer: oneshot::Sender<Result<MemoryAnswer, RequestError>>,
}
pub struct Backend {
    binds: mpsc::Sender<oneshot::Sender<()>>,
    lists: mpsc::Sender<oneshot::Sender<MemoryList>>,
    writes: mpsc::Sender<Write>,
    streams: mpsc::Sender<mpsc::UnboundedSender<ev_protocol::Version>>,
    pub writes_entered: AtomicU64,
}
pub struct World {
    pub source: Arc<Backend>,
    binds: mpsc::Receiver<oneshot::Sender<()>>,
    lists: mpsc::Receiver<oneshot::Sender<MemoryList>>,
    writes: mpsc::Receiver<Write>,
    streams: mpsc::Receiver<mpsc::UnboundedSender<ev_protocol::Version>>,
}
async fn receive<T>(rx: &mut mpsc::Receiver<T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("source gate entered")
        .expect("source gate open")
}
impl World {
    pub fn new() -> Self {
        let (binds, binds_rx) = mpsc::channel(4);
        let (lists, lists_rx) = mpsc::channel(4);
        let (writes, writes_rx) = mpsc::channel(4);
        let (streams, streams_rx) = mpsc::channel(4);
        Self {
            source: Arc::new(Backend {
                binds,
                lists,
                writes,
                streams,
                writes_entered: AtomicU64::new(0),
            }),
            binds: binds_rx,
            lists: lists_rx,
            writes: writes_rx,
            streams: streams_rx,
        }
    }
    pub async fn bind(&mut self) {
        self.binding().await.send(()).expect("binding held");
    }
    pub async fn binding(&mut self) -> oneshot::Sender<()> {
        receive(&mut self.binds).await
    }
    pub async fn listing(&mut self) -> oneshot::Sender<MemoryList> {
        receive(&mut self.lists).await
    }
    pub async fn write(&mut self) -> Write {
        receive(&mut self.writes).await
    }
    pub async fn stream(&mut self) -> mpsc::UnboundedSender<ev_protocol::Version> {
        receive(&mut self.streams).await
    }
    pub fn count(&self) -> u64 {
        self.source.writes_entered.load(Ordering::Acquire)
    }
}
impl Source for Backend {
    fn follow(
        &self,
        _: ev_live::SessionKey,
        _: u64,
        cancel: CancellationToken,
        _: mpsc::Sender<ev_live::Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            cancel.cancelled().await;
        })
    }
    fn watch(
        &self,
        cancel: CancellationToken,
        _: mpsc::Sender<ev_live::DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            cancel.cancelled().await;
        })
    }
    fn bind_memory(
        self: Arc<Self>,
        machine: Arc<str>,
    ) -> BoxFuture<'static, Result<Arc<MemoryConnection>, RequestError>> {
        let (answer, gate) = oneshot::channel();
        self.binds.try_send(answer).expect("bounded bind gate");
        Box::pin(async move {
            gate.await
                .map_err(|_| RequestError::new("binding canceled"))?;
            Ok(Arc::new(MemoryConnection::from_source(self, machine)))
        })
    }
    fn memory(
        &self,
        _: Arc<str>,
        request: MemoryRequest,
    ) -> BoxFuture<'static, Result<MemoryAnswer, RequestError>> {
        match request {
            MemoryRequest::Scope { .. } | MemoryRequest::Session(_) => {
                let (answer, gate) = oneshot::channel();
                self.lists.try_send(answer).expect("bounded listing gate");
                Box::pin(async move {
                    gate.await
                        .map(|list| MemoryAnswer::List(Arc::new(list)))
                        .map_err(|_| RequestError::new("listing canceled"))
                })
            }
            MemoryRequest::Proposals => Box::pin(async {
                Ok(MemoryAnswer::Proposals(Arc::from([ev_live::Proposal {
                    id: "proposal".into(),
                    kind: "forget".into(),
                    fact: "second".into(),
                    text: "Second fixed fact".into(),
                    reason: "Fixed suggestion".into(),
                    ..ev_live::Proposal::default()
                }])))
            }),
            MemoryRequest::Add(_) | MemoryRequest::Change { .. } => {
                self.writes_entered.fetch_add(1, Ordering::AcqRel);
                let (answer, gate) = oneshot::channel();
                self.writes
                    .try_send(Write { request, answer })
                    .expect("bounded write gate");
                Box::pin(async move {
                    gate.await
                        .unwrap_or_else(|_| Err(RequestError::new("write gate closed")))
                })
            }
            _ => Box::pin(async { Err(RequestError::new("effect is outside the Save proof")) }),
        }
    }
    fn watch_memory(
        &self,
        _: Arc<str>,
        _: u64,
        out: mpsc::UnboundedSender<ev_protocol::Version>,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        self.streams
            .try_send(out.clone())
            .expect("bounded stream gate");
        Box::pin(async move {
            out.closed().await;
            Ok(())
        })
    }
}
pub fn fact(id: &str, text: &str) -> ev_protocol::Fact {
    ev_protocol::Fact {
        id: id.into(),
        text: text.into(),
        level: ev_protocol::LEVEL_MACHINE.into(),
        ..ev_protocol::Fact::default()
    }
}
pub fn listing() -> MemoryList {
    MemoryList {
        facts: vec![
            fact("first", "First fixed fact"),
            fact("second", "Second fixed fact"),
        ],
        seq: 1,
        machine: "fixture".into(),
        ..MemoryList::default()
    }
}
