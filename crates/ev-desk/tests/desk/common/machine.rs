//! A paused synthetic window whose machine answers only through gates.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use ev_desk::app::Setup;
use ev_live::{BoxFuture, RequestError, Source};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::Rig;

pub enum Call {
    Info(oneshot::Sender<Result<ev_client::Info, RequestError>>),
    Discovery(oneshot::Sender<Result<(), RequestError>>),
}

struct Gated {
    calls: mpsc::Sender<Call>,
}

impl Source for Gated {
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

    fn info(&self, _: Arc<str>) -> BoxFuture<'static, Result<ev_client::Info, RequestError>> {
        let (answer, wait) = oneshot::channel();
        assert!(self.calls.send(Call::Info(answer)).is_ok());
        Box::pin(async {
            match wait.await {
                Ok(answer) => answer,
                Err(_) => std::future::pending().await,
            }
        })
    }

    fn refresh_machine(&self, _: Arc<str>) -> BoxFuture<'static, Result<(), RequestError>> {
        let (answer, wait) = oneshot::channel();
        assert!(self.calls.send(Call::Discovery(answer)).is_ok());
        Box::pin(async {
            match wait.await {
                Ok(answer) => answer,
                Err(_) => std::future::pending().await,
            }
        })
    }

    fn machine_report(
        &self,
        _: Arc<str>,
    ) -> BoxFuture<'static, Result<ev_client::MachineReport, RequestError>> {
        Box::pin(async { Ok(ev_client::MachineReport::default()) })
    }

    fn memory(
        &self,
        _: Arc<str>,
        _: ev_live::MemoryRequest,
    ) -> BoxFuture<'static, Result<ev_live::MemoryAnswer, RequestError>> {
        // memory is held too, so these tests have no unrelated publish
        Box::pin(std::future::pending())
    }

    fn watch_memory(
        &self,
        _: Arc<str>,
        _: u64,
        out: tokio::sync::mpsc::UnboundedSender<ev_protocol::Version>,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        Box::pin(async move {
            out.closed().await;
            Ok(())
        })
    }
}

pub struct Server {
    calls: mpsc::Receiver<Call>,
}

impl Server {
    pub fn next(&self) -> Call {
        self.calls
            .recv_timeout(Duration::from_secs(10))
            .expect("the source request entered")
    }

    pub fn no_call(&self) {
        assert!(self.calls.try_recv().is_err(), "no duplicate request");
    }
}

pub fn page() -> (Rig, Server) {
    let (calls, entered) = mpsc::channel();
    let mut setup = Setup::new(Arc::new(Gated { calls }));
    setup.open = vec![ev_live::SessionKey::new("alpha", "fixture")];
    let firehose = Arc::new(ev_live::Firehose::new(ev_live::Params {
        sessions: 0,
        ..super::calm()
    }));
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.desk().open_machine_page("alpha");
    rig.nudge();
    (rig, Server { calls: entered })
}

pub fn info() -> ev_client::Info {
    serde_json::from_value(serde_json::json!({
        "api": ev_protocol::API, "name": "alpha", "build": "fixture", "defaults": {},
        "host": {"os": "macos", "arch": "arm64", "cpus": 8, "load1": 2.0}
    }))
    .expect("info")
}

/// Waits for a published state, then draws the frame that consumes it.
pub fn published(rig: &mut Rig, done: impl Fn(&ev_live::MachineHealth) -> bool) {
    let slot = rig.desk().machine_page_slot().expect("the page watches");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let (snap, generation) = slot.load_with_generation();
                if done(&snap) {
                    return;
                }
                slot.changed(generation).await;
            }
        })
        .await
        .expect("the snapshot was published");
    });
    rig.nudge();
}
