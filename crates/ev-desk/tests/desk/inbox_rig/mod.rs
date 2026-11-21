//! A window over a source that serves one session and a scripted
//! notification stream, and records what the window asks of the inbox.
// each test file uses a different part of this module
#![allow(dead_code)]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use ev_desk::app::Setup;
use ev_live::{
    Act, DirectoryUpdate, Firehose, Notification, NotifySignal, Params, RequestError, SessionKey,
    Source,
};

use super::common::{Fixture, Rig, calm, journal};

/// What the scripted server saw and will do.
#[derive(Default)]
pub struct Wire {
    /// Signals the stream has not delivered yet.
    pub stream: VecDeque<NotifySignal>,
    /// Mark-read requests received, by machine and ids.
    pub reads: Vec<(String, Vec<String>)>,
    /// Actions received.
    pub acts: Vec<Act>,
    /// Answers for the next requests, front first; empty: accept.
    pub answers: VecDeque<Result<(), RequestError>>,
    /// The catalog of projects the server answers with.
    pub projects: Vec<ev_live::WorkProject>,
    /// The project of the one session the directory lists, when it lists
    /// one.
    pub listed: bool,
    pub listed_project: Option<String>,
}

#[derive(Clone)]
pub struct Server {
    pub wire: Arc<Mutex<Wire>>,
    pub hold: Arc<AtomicBool>,
}

impl Server {
    /// Has the server stream `signal`.
    pub fn push(&self, signal: NotifySignal) {
        self.wire.lock().expect("wire").stream.push_back(signal);
    }

    pub fn upsert(&self, n: Notification) {
        self.push(NotifySignal::Upsert(Box::new(n)));
    }

    /// Holds the answers to requests (`true`) or releases them.
    pub fn hold(&self, on: bool) {
        self.hold.store(on, Ordering::SeqCst);
    }

    pub fn fail_next(&self, error: RequestError) {
        self.wire
            .lock()
            .expect("wire")
            .answers
            .push_back(Err(error));
    }

    pub fn reads(&self) -> Vec<(String, Vec<String>)> {
        self.wire.lock().expect("wire").reads.clone()
    }

    pub fn acts(&self) -> Vec<Act> {
        self.wire.lock().expect("wire").acts.clone()
    }
}

struct Scripted {
    fixture: Fixture,
    server: Server,
}

impl Scripted {
    async fn answer(server: Server) -> Result<(), RequestError> {
        while server.hold.load(Ordering::SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        server
            .wire
            .lock()
            .expect("wire")
            .answers
            .pop_front()
            .unwrap_or(Ok(()))
    }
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

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let (listed, listed_project) = {
            let wire = self.server.wire.lock().expect("wire");
            (wire.listed, wire.listed_project.clone())
        };
        Box::pin(async move {
            let sessions = if listed {
                vec![ev_live::Summary {
                    key: SessionKey::new("alpha", "fixture"),
                    title: "A session of Atlas".into(),
                    status: ev_live::SessionStatus::Idle,
                    updated_ms: 1_000,
                    parent: None,
                    depth: 0,
                    cwd: "".into(),
                    activity: "".into(),
                    last_turn: None,
                    project: listed_project.map(|p| p.as_str().into()),
                    extra: None,
                }]
            } else {
                Vec::new()
            };
            let _ = out
                .send(DirectoryUpdate::Listing {
                    machine: "alpha".into(),
                    sessions,
                })
                .await;
            cancel.cancelled().await;
        })
    }

    fn work_projects(
        &self,
        _machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<Vec<ev_live::WorkProject>, RequestError>> {
        let projects = self.server.wire.lock().expect("wire").projects.clone();
        Box::pin(async move { Ok(projects) })
    }

    fn watch_notifications(
        &self,
        machine: Arc<str>,
        out: tokio::sync::mpsc::UnboundedSender<NotifySignal>,
    ) -> ev_live::BoxFuture<'static, Result<(), RequestError>> {
        let wire = Arc::clone(&self.server.wire);
        Box::pin(async move {
            let _ = machine;
            loop {
                let next = wire.lock().expect("wire").stream.pop_front();
                match next {
                    Some(signal) => {
                        if out.send(signal).is_err() {
                            return Ok(());
                        }
                    }
                    None => tokio::time::sleep(std::time::Duration::from_millis(2)).await,
                }
            }
        })
    }

    fn read_notifications(
        &self,
        machine: Arc<str>,
        ids: Vec<String>,
    ) -> ev_live::BoxFuture<'static, Result<(), RequestError>> {
        let server = self.server.clone();
        Box::pin(async move {
            server
                .wire
                .lock()
                .expect("wire")
                .reads
                .push((machine.to_string(), ids));
            Scripted::answer(server).await
        })
    }

    fn act_notification(
        &self,
        _machine: Arc<str>,
        act: Act,
    ) -> ev_live::BoxFuture<'static, Result<(), RequestError>> {
        let server = self.server.clone();
        Box::pin(async move {
            server.wire.lock().expect("wire").acts.push(act);
            Scripted::answer(server).await
        })
    }
}

/// A notification of the machine `alpha`. `level` is `important`,
/// `normal` or `quiet`; `at` is when it was updated.
pub fn note(id: &str, title: &str, level: &str, at: &str, read: bool) -> Notification {
    serde_json::from_value(serde_json::json!({
        "id": id, "kind": "approval", "level": level, "title": title,
        "detail": "run the tests", "state": "s1", "created": at, "updated": at,
        "target": {"session": "fixture", "repo": "github.com/acme/atlas"},
        "actions": [
            {"id": "approve", "label": "Approve", "effect": "approve", "primary": true},
            {"id": "deny", "label": "Deny", "effect": "deny"}],
        "read": read,
    }))
    .expect("a notification")
}

/// A window at `now_ms` over the scripted server; the stream has `first`.
pub fn rig(now_ms: i64, first: Vec<Notification>) -> (Rig, Server) {
    rig_with(now_ms, first, Wire::default())
}

/// The session the directory of a window lists.
#[derive(Clone, Copy)]
pub enum Listed<'a> {
    Unassigned,
    In(&'a str),
}

/// A window whose server keeps `projects` and lists one session.
pub fn projects_rig(projects: &[(&str, &str)], session: Listed<'_>) -> (Rig, Server) {
    let wire = Wire {
        projects: projects
            .iter()
            .map(|(id, name)| ev_live::WorkProject {
                archived: false,
                id: (*id).into(),
                name: (*name).into(),
                description: None,
            })
            .collect(),
        listed: true,
        listed_project: match session {
            Listed::Unassigned => None,
            Listed::In(id) => Some(id.to_owned()),
        },
        ..Wire::default()
    };
    rig_with(0, Vec::new(), wire)
}

fn rig_with(now_ms: i64, first: Vec<Notification>, wire: Wire) -> (Rig, Server) {
    let server = Server {
        wire: Arc::new(Mutex::new(wire)),
        hold: Arc::default(),
    };
    server.push(NotifySignal::Snapshot(first));
    let fixture = Fixture::parse(&journal(&[("hi", "hello")]));
    let source = Arc::new(Scripted {
        fixture,
        server: server.clone(),
    });
    let clock: ev_desk::app::Clock = Arc::new(move || now_ms);
    let mut setup = Setup::new(source);
    setup.restored.sidebar_open = true;
    setup.clock = clock;
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 1,
        ..calm()
    }));
    (Rig::with_setup(setup, firehose), server)
}
