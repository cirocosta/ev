//! A window over a server that lists a scripted set of sessions, answers
//! the archive and delete requests as told, and records them.
// each test file uses a different part of this module
#![allow(dead_code)]

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use ev_desk::app::Setup;
use ev_live::{
    ArchiveError, ArchiveLine, ArchiveStep, DeleteError, DirectoryUpdate, Extra, Firehose, Params,
    SessionKey, SessionStatus, Source, Summary,
};

use super::common::{Fixture, Rig, calm, journal};

/// What the scripted server lists, was asked and will answer.
#[derive(Default)]
pub struct Wire {
    pub listing: Vec<Summary>,
    /// `archive ID claim=.. force=.. owner=..` and `delete ID`, in order.
    pub calls: Vec<String>,
    pub archive_answers: HashMap<String, VecDeque<Result<(), ArchiveError>>>,
    pub delete_answers: HashMap<String, Result<(), DeleteError>>,
    /// The listing does not say yet that an archived session is closed.
    pub listing_lags: bool,
}

/// A gate a request waits at while it is closed: no sleeping, the
/// waiter wakes when it opens.
#[derive(Clone)]
pub struct Gate(Arc<tokio::sync::watch::Sender<bool>>);

impl Gate {
    fn new() -> Self {
        Self(Arc::new(tokio::sync::watch::channel(false).0))
    }

    /// Closes the gate (`true`) or opens it.
    pub fn close(&self, closed: bool) {
        self.0.send_replace(closed);
    }

    async fn pass(&self) {
        let mut open = self.0.subscribe();
        let _ = open.wait_for(|closed| !*closed).await;
    }
}

#[derive(Clone)]
pub struct World {
    pub wire: Arc<Mutex<Wire>>,
    pub relist: Arc<tokio::sync::Notify>,
    /// Archive and delete requests wait here.
    pub hold: Gate,
    /// What a refresh of the machines answers, when it is not `Ok(None)`.
    pub fresh: Arc<Mutex<ev_live::Relisted>>,
    /// A plan waits here before it reads the machines.
    pub plan_gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
}

impl World {
    /// Holds (`true`) or lets through the requests of archives and deletes.
    pub fn hold_requests(&self, held: bool) {
        self.hold.close(held);
    }

    /// Holds (`true`) or lets through the planning of a deletion.
    pub fn hold_plans(&self, held: bool) {
        *self.plan_gate.0.lock().expect("gate") = held;
        self.plan_gate.1.notify_all();
    }
}

impl World {
    /// Lists `sessions` from now on.
    pub fn list(&self, sessions: Vec<Summary>) {
        self.wire.lock().expect("wire").listing = sessions;
        self.relist.notify_one();
    }

    pub fn calls(&self) -> Vec<String> {
        self.wire.lock().expect("wire").calls.clone()
    }

    pub fn fail_archive(&self, id: &str, error: ArchiveError) {
        self.wire
            .lock()
            .expect("wire")
            .archive_answers
            .entry(id.to_owned())
            .or_default()
            .push_back(Err(error));
    }

    pub fn fail_delete(&self, id: &str, error: DeleteError) {
        self.wire
            .lock()
            .expect("wire")
            .delete_answers
            .insert(id.to_owned(), Err(error));
    }
}

struct Scripted {
    fixture: Fixture,
    world: World,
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

    crate::common::forward_fixture_commands!();

    fn models(
        &self,
        machine: Arc<str>,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::Models, ev_live::RequestError>> {
        self.fixture.models(machine)
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let world = self.world.clone();
        Box::pin(async move {
            loop {
                let sessions = world.wire.lock().expect("wire").listing.clone();
                let update = DirectoryUpdate::Listing {
                    machine: "alpha".into(),
                    sessions,
                };
                if out.send(update).await.is_err() {
                    return;
                }
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = world.relist.notified() => {}
                }
            }
        })
    }

    fn read_file(
        &self,
        _: SessionKey,
        path: String,
    ) -> ev_live::BoxFuture<'static, Result<ev_live::FileContent, ev_live::FileReadError>> {
        Box::pin(async move {
            Ok(ev_live::FileContent {
                path,
                content: "abc\n".to_owned(),
                version: "v1".to_owned(),
                git_head: None,
            })
        })
    }

    fn peers(&self) -> Option<Vec<Arc<str>>> {
        // the planning of a deletion asks here: it waits while the test
        // holds plans, on the runtime thread that runs it
        let (held, opened) = &*self.world.plan_gate;
        let mut held = held.lock().expect("gate");
        while *held {
            held = opened.wait(held).expect("gate");
        }
        Some(Vec::new())
    }

    fn relist(&self) -> ev_live::BoxFuture<'static, ev_live::Relisted> {
        let fresh = self.world.fresh.lock().expect("fresh").clone();
        Box::pin(async move { fresh })
    }

    fn archive(
        &self,
        session: SessionKey,
        step: ArchiveStep,
    ) -> ev_live::BoxFuture<'static, Result<(), ArchiveError>> {
        let world = self.world.clone();
        Box::pin(async move {
            world.hold.pass().await;
            let answer = {
                let mut wire = world.wire.lock().expect("wire");
                wire.calls.push(format!(
                    "archive {} claim={} force={} owner={}",
                    session.id, step.claim, step.force, step.owner
                ));
                wire.archive_answers
                    .get_mut(&*session.id)
                    .and_then(VecDeque::pop_front)
                    .unwrap_or(Ok(()))
            };
            if answer.is_ok() && !world.wire.lock().expect("wire").listing_lags {
                let mut wire = world.wire.lock().expect("wire");
                for listed in &mut wire.listing {
                    if listed.key == session {
                        listed.status = SessionStatus::Closed;
                    }
                }
                drop(wire);
                world.relist.notify_one();
            }
            answer
        })
    }

    fn delete_session(
        &self,
        session: SessionKey,
    ) -> ev_live::BoxFuture<'static, Result<(), DeleteError>> {
        let world = self.world.clone();
        Box::pin(async move {
            world.hold.pass().await;
            let answer = {
                let mut wire = world.wire.lock().expect("wire");
                wire.calls.push(format!("delete {}", session.id));
                wire.delete_answers
                    .get(&*session.id)
                    .cloned()
                    .unwrap_or(Ok(()))
            };
            if answer.is_ok() {
                world
                    .wire
                    .lock()
                    .expect("wire")
                    .listing
                    .retain(|s| s.key != session);
                world.relist.notify_one();
            }
            answer
        })
    }
}

/// A session of the machine `alpha`.
pub fn session(id: &str, title: &str, status: SessionStatus, updated: i64) -> Summary {
    Summary {
        key: SessionKey::new("alpha", id),
        title: title.into(),
        status,
        updated_ms: updated,
        parent: None,
        depth: 0,
        cwd: "".into(),
        activity: "".into(),
        last_turn: None,
        extra: None,
    }
}

/// `session` with an approved summary.
pub fn reviewed(mut s: Summary, text: &str, labels: &[&str], repo: &str) -> Summary {
    s.extra = Some(Arc::new(Extra {
        archive: Some(Arc::new(ArchiveLine {
            reviewed: true,
            summary: text.into(),
            labels: labels.iter().map(|l| Arc::<str>::from(*l)).collect(),
            repo: repo.into(),
            ..ArchiveLine::default()
        })),
        ..Extra::default()
    }));
    s
}

/// `session` as a subagent of `parent`.
pub fn child_of(mut s: Summary, parent: &str) -> Summary {
    s.parent = Some(SessionKey::new("alpha", parent));
    s
}

/// A window over a server that lists `sessions`.
pub fn rig(sessions: Vec<Summary>) -> (Rig, World) {
    let world = World {
        wire: Arc::new(Mutex::new(Wire {
            listing: sessions,
            ..Wire::default()
        })),
        relist: Arc::new(tokio::sync::Notify::new()),
        hold: Gate::new(),
        fresh: Arc::new(Mutex::new(Ok(None))),
        plan_gate: Arc::new((Mutex::new(false), std::sync::Condvar::new())),
    };
    let fixture = Fixture::parse(&journal(&[("hi", "hello")]));
    let source = Arc::new(Scripted {
        fixture,
        world: world.clone(),
    });
    let mut setup = Setup::new(source);
    setup.restored.sidebar_open = true;
    setup.terminals = Some(ev_live::SyntheticTerminals::new());
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 1,
        ..calm()
    }));
    (Rig::with_setup(setup, firehose), world)
}

/// A closed session of the machine `alpha`.
pub fn closed(id: &str, title: &str, updated: i64) -> Summary {
    session(id, title, SessionStatus::Closed, updated)
}

/// Opens the Archives page and waits until it lists `records`.
pub fn open_page(rig: &mut Rig, records: usize) {
    rig.settle("the sidebar", |desk| !desk.sidebar().is_empty());
    rig.click_label("More");
    rig.click_label("Archive");
    rig.settle("the page", |desk| desk.archives_open());
    rig.settle("the records", |desk| {
        desk.archive_records() == Some(records)
    });
    rig.pump();
}

/// Clicks the checkbox of the record at `index`.
pub fn click_box(rig: &mut Rig, index: usize) {
    let (x, y, _, h) = rig.desk().archive_rect(index).expect("a row in view");
    rig.click(x + 24.0, y + h / 2.0);
}

/// Clicks the record at `index`, off its checkbox.
pub fn click_row(rig: &mut Rig, index: usize) {
    let (x, y, w, h) = rig.desk().archive_rect(index).expect("a row in view");
    rig.click(x + w / 2.0, y + h / 2.0);
}

/// The titles of the records the page lists, in order.
pub fn titles(rig: &mut Rig) -> Vec<String> {
    let n = rig.desk().archive_records().unwrap_or(0);
    (0..n)
        .filter_map(|i| rig.desk().archive_row(i).map(|r| r.0))
        .collect()
}

/// `s` with its workspace cleanup pending.
pub fn cleanup_pending(mut s: Summary) -> Summary {
    let mut line = s
        .extra
        .as_ref()
        .and_then(|e| e.archive.as_deref().cloned())
        .unwrap_or_default();
    line.cleanup_pending = true;
    s.extra = Some(Arc::new(Extra {
        archive: Some(Arc::new(line)),
        ..Extra::default()
    }));
    s
}
