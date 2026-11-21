//! A window over a source that serves one session and a scripted memory
//! store: it lists the facts a session, a machine or a project sees,
//! applies the writes it is sent as a server does, and records them.
// each test file uses a different part of this module
#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ev_desk::app::Setup;
use ev_desk::keys::{Action, PaneAction};
use ev_live::{
    DirectoryUpdate, Fact, Firehose, MemoryAnswer, MemoryList, MemoryRequest, Params, Proposal,
    RequestError, SessionKey, Source, Status,
};
use ev_protocol::{LEVEL_MACHINE, LEVEL_PROJECT, LEVEL_SESSION, Version};

use super::common::{Fixture, Rig, calm, journal_titled};

pub use ev_desk::chrome::memory::HINT;

/// The session of the window.
pub const SESSION: &str = "fixture";
/// Its project, as the store says.
pub const PROJECT: &str = "github.com/acme/atlas";

/// What the scripted store keeps and will do.
#[derive(Default)]
pub struct Store {
    /// Every fact, forgotten ones too, newest first.
    pub facts: Vec<Fact>,
    pub proposals: Vec<Proposal>,
    /// Consolidation's last change of a fact, by the fact it changed.
    pub tidied: HashMap<String, ev_live::Tidy>,
    /// For a forgotten fact merged into another, that one.
    pub replaced: HashMap<String, String>,
    /// The versions of a fact, oldest first.
    pub history: HashMap<String, Vec<Version>>,
    /// Errors for the next writes, front first; empty: apply.
    pub refusals: VecDeque<RequestError>,
    /// The writes received, in order.
    pub writes: Vec<MemoryRequest>,
    /// How many listings were asked.
    pub lists: usize,
    /// Versions the watch delivers.
    pub stream: VecDeque<Version>,
    pub next: usize,
    /// The session is filed under the catalog's project [`PROJECT_ID`]
    /// and works in [`PROJECT`].
    pub filed: bool,
    /// How many polls of the machine's host were asked.
    pub polls: usize,
    /// The machine's polls fail.
    pub machine_down: bool,
}

/// The catalog's project, by id and name.
pub const PROJECT_ID: &str = "p-atlas";
pub const PROJECT_NAME: &str = "Atlas";

/// A handle on the store and its gate.
#[derive(Clone)]
pub struct Server {
    pub store: Arc<Mutex<Store>>,
    /// While set, writes wait before they are applied.
    pub hold: Arc<AtomicBool>,
}

impl Server {
    pub fn hold(&self, on: bool) {
        self.hold.store(on, Ordering::SeqCst);
    }

    /// The next write fails with `error`.
    pub fn fail_next(&self, error: RequestError) {
        self.store.lock().expect("store").refusals.push_back(error);
    }

    /// How many polls of the machine's host were asked.
    pub fn polls(&self) -> usize {
        self.store.lock().expect("store").polls
    }

    pub fn writes(&self) -> Vec<MemoryRequest> {
        self.store.lock().expect("store").writes.clone()
    }

    pub fn lists(&self) -> usize {
        self.store.lock().expect("store").lists
    }

    /// The fact `id` as the store keeps it.
    pub fn fact(&self, id: &str) -> Option<Fact> {
        let store = self.store.lock().expect("store");
        store.facts.iter().find(|f| f.id == id).cloned()
    }

    /// Adds a fact as another client would, and says so on the watch.
    pub fn add_elsewhere(&self, fact: Fact) {
        let mut store = self.store.lock().expect("store");
        let seq = 100 + store.facts.len() as u64;
        store.stream.push_back(Version {
            fact: fact.clone(),
            change: "add".into(),
            seq,
            ..Version::default()
        });
        store.facts.insert(0, fact);
    }
}

/// A fact of `level` (the session's or the project's scope follows).
pub fn fact(id: &str, level: &str, text: &str) -> Fact {
    Fact {
        id: id.into(),
        level: level.into(),
        scope: match level {
            LEVEL_SESSION => SESSION.into(),
            LEVEL_PROJECT => PROJECT.into(),
            _ => String::new(),
        },
        text: text.into(),
        ..Fact::default()
    }
}

impl Store {
    /// The facts a request lists, as the server does.
    fn list(&self, request: &MemoryRequest) -> MemoryList {
        let facts = self
            .facts
            .iter()
            .filter(|f| match request {
                // a session's listing has the forgotten facts too
                MemoryRequest::Session(id) => match f.level.as_str() {
                    LEVEL_SESSION => f.scope == *id,
                    LEVEL_PROJECT => f.scope == PROJECT,
                    _ => true,
                },
                MemoryRequest::Scope { level, scope } => {
                    !f.forgotten && f.level == *level && (scope.is_empty() || f.scope == *scope)
                }
                _ => false,
            })
            .cloned()
            .collect();
        MemoryList {
            facts,
            seq: 1,
            machine: "alpha".into(),
            project: PROJECT.into(),
            tidied: self.tidied.clone(),
            replaced: self.replaced.clone(),
            ..MemoryList::default()
        }
    }

    /// Applies a write, as the server does, and answers it.
    fn write(&mut self, request: MemoryRequest) -> Result<MemoryAnswer, RequestError> {
        match request {
            MemoryRequest::Add(draft) => {
                self.next += 1;
                let fact = Fact {
                    id: format!("new{}", self.next),
                    level: draft.level,
                    scope: draft.scope,
                    text: draft.text,
                    ..Fact::default()
                };
                self.facts.insert(0, fact.clone());
                Ok(MemoryAnswer::Fact(Arc::new(fact)))
            }
            MemoryRequest::Change { id, change } => {
                let previous = change.revert.and_then(|_| {
                    let versions = self.history.get(&id)?;
                    versions.iter().rev().nth(1).map(|v| v.fact.clone())
                });
                let Some(fact) = self.facts.iter_mut().find(|f| f.id == id) else {
                    return Err(RequestError::new("no such fact"));
                };
                if let Some(previous) = previous {
                    fact.text = previous.text;
                }
                if let Some(text) = change.text {
                    fact.text = text;
                }
                if let Some(forgotten) = change.forgotten {
                    fact.forgotten = forgotten;
                }
                if !change.level.is_empty() {
                    fact.level = change.level;
                    fact.scope = match fact.level.as_str() {
                        LEVEL_SESSION => change.session,
                        LEVEL_MACHINE => String::new(),
                        _ => change.scope,
                    };
                }
                Ok(MemoryAnswer::Fact(Arc::new(fact.clone())))
            }
            MemoryRequest::Decide { id, accept } => {
                let at = self.proposals.iter().position(|p| p.id == id);
                let Some(proposal) = at.map(|at| self.proposals.remove(at)) else {
                    return Err(RequestError::new("no such proposal"));
                };
                if accept
                    && proposal.kind == "forget"
                    && let Some(f) = self.facts.iter_mut().find(|f| f.id == proposal.fact)
                {
                    f.forgotten = true;
                }
                Ok(MemoryAnswer::Done)
            }
            _ => Err(RequestError::new("not a write")),
        }
    }
}

struct Scripted {
    fixture: Fixture,
    server: Server,
}

impl Source for Scripted {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        self.fixture.follow(session, after, cancel, out)
    }

    fn request(
        &self,
        session: SessionKey,
        command: ev_live::Command,
    ) -> ev_live::BoxFuture<'static, Result<(), RequestError>> {
        self.fixture.request(session, command)
    }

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
        let (polls, down) = {
            let mut store = self.server.store.lock().expect("store");
            store.polls += 1;
            (store.polls, store.machine_down)
        };
        Box::pin(async move {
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

    /// The catalog holds the one project.
    fn work_projects(
        &self,
        _machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<Vec<ev_protocol::WorkProject>, RequestError>> {
        Box::pin(async {
            Ok(vec![ev_protocol::WorkProject {
                archived: false,
                id: PROJECT_ID.into(),
                name: PROJECT_NAME.into(),
                description: None,
            }])
        })
    }

    /// The directory lists the one session, on machine `alpha`.
    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let filed = self.server.store.lock().expect("store").filed;
        Box::pin(async move {
            let session = ev_live::Summary {
                key: SessionKey::new("alpha", SESSION),
                title: "A named session".into(),
                status: ev_live::SessionStatus::Idle,
                updated_ms: 1_000,
                parent: None,
                depth: 0,
                cwd: "".into(),
                activity: "".into(),
                last_turn: None,
                project: filed.then(|| PROJECT_ID.into()),
                extra: filed.then(|| {
                    Arc::new(ev_live::Extra {
                        repository: Some(PROJECT.into()),
                        ..ev_live::Extra::default()
                    })
                }),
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

    fn memory(
        &self,
        _machine: Arc<str>,
        request: MemoryRequest,
    ) -> ev_live::BoxFuture<'static, Result<MemoryAnswer, RequestError>> {
        let server = self.server.clone();
        Box::pin(async move {
            match &request {
                MemoryRequest::Session(_) | MemoryRequest::Scope { .. } => {
                    let mut store = server.store.lock().expect("store");
                    store.lists += 1;
                    return Ok(MemoryAnswer::List(Arc::new(store.list(&request))));
                }
                MemoryRequest::Proposals => {
                    let store = server.store.lock().expect("store");
                    return Ok(MemoryAnswer::Proposals(store.proposals.clone().into()));
                }
                MemoryRequest::History { id, .. } => {
                    let store = server.store.lock().expect("store");
                    let versions = store.history.get(id).cloned().unwrap_or_default();
                    return Ok(MemoryAnswer::Versions(versions.into()));
                }
                _ => {}
            }
            while server.hold.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            let mut store = server.store.lock().expect("store");
            store.writes.push(request.clone());
            if let Some(error) = store.refusals.pop_front() {
                return Err(error);
            }
            store.write(request)
        })
    }

    fn watch_memory(
        &self,
        _machine: Arc<str>,
        _after: u64,
        out: tokio::sync::mpsc::UnboundedSender<Version>,
    ) -> ev_live::BoxFuture<'static, Result<(), RequestError>> {
        let store = Arc::clone(&self.server.store);
        Box::pin(async move {
            // the end of the replay, then what the store writes
            if out.send(Version::default()).is_err() {
                return Ok(());
            }
            loop {
                let next = store.lock().expect("store").stream.pop_front();
                match next {
                    Some(version) => {
                        if out.send(version).is_err() {
                            return Ok(());
                        }
                    }
                    None => tokio::time::sleep(std::time::Duration::from_millis(2)).await,
                }
            }
        })
    }
}

/// A journal whose one turn recalls `facts` (id, level, text) before
/// its prompt, as ev's memory message does.
pub fn recalling(facts: &[(&str, &str, &str)]) -> String {
    use serde_json::json;
    let facts: Vec<_> = facts
        .iter()
        .map(|(id, level, text)| {
            let f = fact(id, level, text);
            json!({"id": f.id, "level": f.level, "scope": f.scope, "text": f.text})
        })
        .collect();
    let lines = [
        json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{
            "id":"0123456789abcdef0123456789abcdef","cwd":"/w","title":"A named session",
            "settings":{"model":"m","permissions":"ask"}}}),
        json!({"seq":2,"time":"2026-10-18T10:00:00Z","type":"input",
            "input":{"id":"i0","text":"hi","mode":"queue"}}),
        json!({"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t0"}}),
        json!({"seq":4,"time":"2026-10-18T10:00:00Z","type":"message","message":{
            "role":"user","text":"[ev memory] Notes kept from earlier work.","memory":{"facts":facts}}}),
        json!({"seq":5,"time":"2026-10-18T10:00:00Z","type":"message",
            "message":{"role":"user","text":"hi","input":"i0"}}),
        json!({"seq":6,"time":"2026-10-18T10:00:00Z","type":"message",
            "message":{"role":"assistant","text":"hello"}}),
        json!({"seq":7,"time":"2026-10-18T10:00:00Z","type":"turn.end","turn_end":{
            "id":"t0","status":"done","usage":{"input_tokens":10,"output_tokens":5}}}),
    ];
    lines.map(|l| l.to_string()).join("\n")
}

/// A window whose one session is open, over `store`.
pub fn rig(store: Store) -> (Rig, Server) {
    rig_with(
        store,
        &journal_titled("A named session", &[("hi", "hello")]),
    )
}

/// The same, for a session whose log is `journal`.
pub fn rig_with(store: Store, journal: &str) -> (Rig, Server) {
    let server = Server {
        store: Arc::new(Mutex::new(store)),
        hold: Arc::default(),
    };
    let fixture = Fixture::parse(journal);
    let source = Arc::new(Scripted {
        fixture,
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

/// A window whose Details view shows the session's memory panel, once
/// the store's facts are listed in it.
pub fn details(store: Store) -> (Rig, Server) {
    details_with(
        store,
        &journal_titled("A named session", &[("hi", "hello")]),
    )
}

/// The same, for a session whose log is `journal`.
pub fn details_with(store: Store, journal: &str) -> (Rig, Server) {
    let (mut rig, server) = rig_with(store, journal);
    rig.desk().show_details();
    rig.desk().run(Action::Pane(PaneAction::Merge));
    rig.nudge();
    rig.settle("the panel is listed", |desk| desk.memory_listed());
    rig.pump();
    (rig, server)
}
