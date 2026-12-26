//! A window over a source that serves one session and the machine it is
//! on, whose host answers each poll and can be made to fail or to hold.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ev_desk::app::Setup;
use ev_live::{DirectoryUpdate, Firehose, Params, RequestError, SessionKey, Source, Status};

use crate::common::{self, Fixture, Rig, calm, journal_titled};

/// The session of the window.
const SESSION: &str = "fixture";

/// A handle on the machine's host.
#[derive(Clone, Default)]
pub struct Server {
    polls: Arc<AtomicUsize>,
    down: Arc<AtomicBool>,
    holding: Arc<AtomicBool>,
    held: Arc<AtomicUsize>,
}

impl Server {
    /// How many polls of the machine's host were asked.
    pub fn polls(&self) -> usize {
        self.polls.load(Ordering::SeqCst)
    }

    /// The machine's polls fail from now on.
    pub fn go_down(&self) {
        self.down.store(true, Ordering::SeqCst);
    }

    /// The machine's polls wait for good from now on.
    pub fn hold(&self) {
        self.holding.store(true, Ordering::SeqCst);
    }

    /// How many held polls their asker still waits for.
    pub fn held(&self) -> usize {
        self.held.load(Ordering::SeqCst)
    }
}

/// One held poll, counted until its asker drops it.
struct Held(Arc<AtomicUsize>);

impl Held {
    fn new(held: &Arc<AtomicUsize>) -> Self {
        held.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(held))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Hosted {
    fixture: Fixture,
    server: Server,
}

impl Source for Hosted {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        self.fixture.follow(session, after, cancel, out)
    }

    common::forward_fixture_commands!();

    fn models(
        &self,
        machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::Models, RequestError>> {
        self.fixture.models(machine)
    }

    /// The machine's host: a load that rises by one with each poll.
    fn info(
        &self,
        _machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<ev_client::Info, RequestError>> {
        let polls = self.server.polls.fetch_add(1, Ordering::SeqCst) + 1;
        let down = self.server.down.load(Ordering::SeqCst);
        let holding = self.server.holding.load(Ordering::SeqCst);
        let held = holding.then(|| Held::new(&self.server.held));
        Box::pin(async move {
            if let Some(_held) = held {
                std::future::pending::<()>().await;
            }
            if down {
                return Err(RequestError::new("connection refused"));
            }
            let load = 1.0 + f64::from(u32::try_from(polls).unwrap_or(0));
            let info = serde_json::json!({
                "api": ev_protocol::API, "name": "alpha", "build": "2026.11.1",
                "defaults": {}, "sessions_directory": "/tmp/ev",
                "host": {"os": "macos", "arch": "arm64", "cpus": 8, "load1": load,
                    "mem_total": 16u64 << 30, "mem_available": 4u64 << 30,
                    "uptime": 90_000, "shells": 1,
                    "disk": {"path": "/", "total": 100u64 << 30, "available": 25u64 << 30}},
            });
            Ok(serde_json::from_value(info).expect("an info"))
        })
    }

    fn machine_report(
        &self,
        _machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<ev_client::MachineReport, RequestError>> {
        Box::pin(async { Ok(ev_client::MachineReport::default()) })
    }

    /// The directory lists the one session, on machine `alpha`.
    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move {
            let session = ev_live::Summary {
                incarnation: None,
                key: SessionKey::new("alpha", SESSION),
                title: "A named session".into(),
                status: ev_live::SessionStatus::Idle,
                updated_ms: 1_000,
                parent: None,
                depth: 0,
                cwd: "".into(),
                activity: "".into(),
                last_turn: None,
                extra: None,
            };
            let _ = out
                .send(DirectoryUpdate::Listing {
                    machine: "alpha".into(),
                    sessions: vec![session],
                })
                .await;
            cancel.cancelled().await;
        })
    }
}

/// A window whose one session is open.
pub fn rig() -> (Rig, Server) {
    let server = Server::default();
    let source = Arc::new(Hosted {
        fixture: Fixture::parse(&journal_titled("A named session", &[("hi", "hello")])),
        server: server.clone(),
    });
    let mut setup = Setup::new(source);
    setup.restored.sidebar_open = true;
    setup.clock = Arc::new(|| 1_800_000_000_000);
    setup.open = vec![SessionKey::new("alpha", SESSION)];
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 1,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the journal is in view", |desk| {
        desk.feed().is_some_and(|f| {
            matches!(f.snapshot().status, Status::Live)
                && f.view()
                    .layout()
                    .is_some_and(|l| !l.rows_in_view.is_empty() && !l.needs_frame)
        })
    });
    (rig, server)
}
