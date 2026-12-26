//! Archiving a tree of sessions and deleting archived ones through the
//! hub: the order of the steps, what stops them, what a deletion plan
//! refuses, and that an error that may hide the server's action says so.

use std::collections::HashMap;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ev_live::{
    ArchiveError, ArchiveMode, ArchiveReport, ArchiveStep, BoxFuture, Config, DeleteError,
    DeletePlan, DeleteReport, DirectoryUpdate, Hub, MachineStatus, PlanRefusal, SessionKey,
    SessionStatus, Source, Summary, Wakes,
};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Wire {
    /// What the source was asked, in order: `archive id claim force owner`
    /// or `delete id`.
    calls: Vec<String>,
    archive_fails: HashMap<String, ArchiveError>,
    delete_fails: HashMap<String, DeleteError>,
}

struct Scripted {
    first: Vec<Summary>,
    /// The listing after `later` is notified, when there is one.
    second: Vec<Summary>,
    later: Arc<tokio::sync::Notify>,
    lost: bool,
    wire: Arc<Mutex<Wire>>,
}

impl Source for Scripted {
    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        let (first, second) = (self.first.clone(), self.second.clone());
        let (later, lost) = (Arc::clone(&self.later), self.lost);
        Box::pin(async move {
            let listing = |sessions| DirectoryUpdate::Listing {
                machine: "alpha".into(),
                sessions,
            };
            let _ = out.send(listing(first)).await;
            if lost {
                let _ = out
                    .send(DirectoryUpdate::Machine {
                        machine: "beta".into(),
                        status: MachineStatus::Lost("unreachable".into()),
                    })
                    .await;
            }
            tokio::select! {
                () = cancel.cancelled() => {}
                () = later.notified() => {
                    let _ = out.send(listing(second)).await;
                    cancel.cancelled().await;
                }
            }
        })
    }

    fn archive(
        &self,
        session: SessionKey,
        step: ArchiveStep,
    ) -> BoxFuture<'static, Result<(), ArchiveError>> {
        let wire = Arc::clone(&self.wire);
        Box::pin(async move {
            let mut wire = wire.lock().expect("wire");
            wire.calls.push(format!(
                "archive {} claim={} force={} owner={}",
                session.id, step.claim, step.force, step.owner
            ));
            wire.archive_fails.remove(&*session.id).map_or(Ok(()), Err)
        })
    }

    fn delete_session(&self, session: SessionKey) -> BoxFuture<'static, Result<(), DeleteError>> {
        let wire = Arc::clone(&self.wire);
        Box::pin(async move {
            let mut wire = wire.lock().expect("wire");
            wire.calls.push(format!("delete {}", session.id));
            wire.delete_fails.remove(&*session.id).map_or(Ok(()), Err)
        })
    }
}

fn session(id: &str, status: SessionStatus, parent: Option<&str>) -> Summary {
    Summary {
        key: SessionKey::new("alpha", id),
        title: format!("title {id}").as_str().into(),
        status,
        updated_ms: 1_000,
        parent: parent.map(|p| SessionKey::new("alpha", p)),
        depth: 0,
        cwd: "".into(),
        activity: "".into(),
        last_turn: None,
        extra: None,
    }
}

struct Rig {
    hub: Hub,
    woken: mpsc::Receiver<()>,
    wire: Arc<Mutex<Wire>>,
    later: Arc<tokio::sync::Notify>,
}

fn rig(first: Vec<Summary>, second: Vec<Summary>, lost: bool) -> Rig {
    let (wake, woken) = mpsc::channel();
    let wire = Arc::new(Mutex::new(Wire::default()));
    let later = Arc::new(tokio::sync::Notify::new());
    let hub = Hub::new(
        Arc::new(Scripted {
            first,
            second,
            later: Arc::clone(&later),
            lost,
            wire: Arc::clone(&wire),
        }) as Arc<dyn Source>,
        Wakes::new(move || {
            let _ = wake.send(());
        }),
        Config {
            workers: 2,
            shutdown_grace: Duration::from_millis(200),
            ..Config::default()
        },
    );
    let rig = Rig {
        hub,
        woken,
        wire,
        later,
    };
    rig.hub.directory().watch(true);
    rig
}

impl Rig {
    /// Waits, woken by the slot, until the directory says `done`.
    fn directory(&self, what: &str, done: impl Fn(&ev_live::DirectorySnap) -> bool) {
        let slot = self.hub.directory();
        loop {
            if done(&slot.load()) {
                return;
            }
            self.woken
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("never: {what}"));
            self.hub.wakes().take();
        }
    }

    fn archive(&self, key: &str, mode: ArchiveMode) -> ArchiveReport {
        let (tx, rx) = mpsc::channel();
        self.hub
            .archive_session(&SessionKey::new("alpha", key), mode, move |r| {
                let _ = tx.send(r);
            });
        rx.recv_timeout(Duration::from_secs(10)).expect("a report")
    }

    fn plan(&self, keys: &[&str]) -> Result<DeletePlan, PlanRefusal> {
        let (tx, rx) = mpsc::channel();
        let keys = keys.iter().map(|k| SessionKey::new("alpha", k)).collect();
        self.hub.plan_delete(keys, move |r| {
            let _ = tx.send(r);
        });
        rx.recv_timeout(Duration::from_secs(10)).expect("a plan")
    }

    fn delete(&self, plan: DeletePlan) -> DeleteReport {
        let (tx, rx) = mpsc::channel();
        self.hub.delete_sessions(
            Arc::new(plan),
            |_| {},
            move |r| {
                let _ = tx.send(r);
            },
        );
        rx.recv_timeout(Duration::from_secs(10)).expect("a report")
    }

    fn calls(&self) -> Vec<String> {
        self.wire.lock().expect("wire").calls.clone()
    }
}

fn ids(keys: &[SessionKey]) -> Vec<&str> {
    keys.iter().map(|k| &*k.id).collect()
}

fn tree() -> Vec<Summary> {
    vec![
        session("owner", SessionStatus::Idle, None),
        session("child", SessionStatus::Running, Some("owner")),
        session("grand", SessionStatus::Idle, Some("child")),
        session("done", SessionStatus::Closed, Some("owner")),
        session("other", SessionStatus::Idle, None),
    ]
}

#[test]
fn an_archive_closes_the_subagents_first_and_stores_the_summary_with_the_owner() {
    let rig = rig(tree(), Vec::new(), false);
    rig.directory("the tree", |d| d.total == 5);
    let report = rig.archive("owner", ArchiveMode::default());
    assert_eq!(ids(&report.archived), ["grand", "child", "owner"]);
    assert_eq!(report.stopped, None);
    assert_eq!(report.subagents, 2);
    assert_eq!(
        rig.calls(),
        [
            "archive grand claim=false force=false owner=false",
            "archive child claim=false force=false owner=false",
            "archive owner claim=false force=false owner=true",
        ],
        "an archived subagent and an unrelated session are left alone"
    );
}

#[test]
fn the_first_step_that_fails_stops_the_owner() {
    let rig = rig(tree(), Vec::new(), false);
    rig.directory("the tree", |d| d.total == 5);
    rig.wire
        .lock()
        .expect("wire")
        .archive_fails
        .insert("child".into(), ArchiveError::WorkspaceDirty("dirty".into()));
    let report = rig.archive("owner", ArchiveMode::default());
    assert_eq!(ids(&report.archived), ["grand"]);
    assert_eq!(
        report.stopped.as_ref().map(|(k, e)| (&*k.id, e.clone())),
        Some(("child", ArchiveError::WorkspaceDirty("dirty".into())))
    );
    assert_eq!(rig.calls().len(), 2, "the owner was never asked");
}

#[test]
fn control_is_claimed_only_when_the_user_confirmed() {
    let rig = rig(tree(), Vec::new(), false);
    rig.directory("the tree", |d| d.total == 5);
    rig.wire
        .lock()
        .expect("wire")
        .archive_fails
        .insert("grand".into(), ArchiveError::NotController);
    let first = rig.archive("owner", ArchiveMode::default());
    assert_eq!(
        first.stopped.map(|(_, e)| e),
        Some(ArchiveError::NotController)
    );
    let mode = ArchiveMode {
        claim: true,
        discard: None,
    };
    rig.archive("owner", mode);
    let calls = rig.calls();
    assert_eq!(
        &calls[1..],
        [
            "archive grand claim=true force=false owner=false",
            "archive child claim=true force=false owner=false",
            "archive owner claim=true force=false owner=true",
        ]
    );
}

#[test]
fn retired_discard_mode_refuses_before_archiving_any_child() {
    let rig = rig(tree(), Vec::new(), false);
    rig.directory("the tree", |d| d.total == 5);
    let report = rig.archive(
        "owner",
        ArchiveMode {
            claim: true,
            discard: Some(SessionKey::new("alpha", "child")),
        },
    );
    assert_eq!(report.archived, Vec::<SessionKey>::new());
    assert!(matches!(report.stopped, Some((_, ArchiveError::Failed(_)))));
    assert_eq!(rig.calls(), Vec::<String>::new());
}

#[test]
fn a_plan_lists_children_first_and_refuses_what_is_not_safe() {
    let mut sessions = vec![
        // a clean tree: parent, child, grandchild, all archived
        session("p", SessionStatus::Closed, None),
        session("c", SessionStatus::Closed, Some("p")),
        session("g", SessionStatus::Closed, Some("c")),
        // an archived subagent of a session that is not
        session("live", SessionStatus::Idle, None),
        session("orphan", SessionStatus::Closed, Some("live")),
        // an archived session with an active subagent
        session("holder", SessionStatus::Closed, None),
        session("busy", SessionStatus::Running, Some("holder")),
    ];
    sessions.push(session("solo", SessionStatus::Closed, None));
    let rig = rig(sessions, Vec::new(), false);
    rig.directory("the sessions", |d| d.total == 8);

    let plan = rig
        .plan(&["p", "orphan", "holder", "solo"])
        .expect("a plan");
    assert_eq!(ids(&plan.targets), ["g", "c", "p", "solo"]);
    assert_eq!(plan.subagents, 2);
    let skipped: Vec<&str> = plan.skipped.iter().map(|s| &**s).collect();
    assert_eq!(
        skipped,
        [
            "title orphan: Archive the parent session before deleting its subagent",
            "title holder: Active subagent history cannot be deleted; archive it separately first",
        ]
    );
    assert_eq!(
        rig.calls(),
        Vec::<String>::new(),
        "planning deletes nothing"
    );
}

#[test]
fn an_offline_peer_refuses_the_plan() {
    let rig = rig(
        vec![session("p", SessionStatus::Closed, None)],
        Vec::new(),
        true,
    );
    rig.directory("the peer", |d| {
        d.machines
            .iter()
            .any(|m| matches!(m.status, MachineStatus::Lost(_)))
    });
    let refusal = rig.plan(&["p"]).expect_err("a refusal");
    assert_eq!(refusal, PlanRefusal::PeerOffline);
    assert_eq!(
        refusal.to_string(),
        "Refresh all machines before deleting; a peer is offline"
    );
}

#[test]
fn a_deletion_goes_leaves_first_and_keeps_a_parent_whose_child_stays() {
    let rig = rig(
        vec![
            session("p", SessionStatus::Closed, None),
            session("c", SessionStatus::Closed, Some("p")),
            session("g", SessionStatus::Closed, Some("c")),
            session("solo", SessionStatus::Closed, None),
        ],
        Vec::new(),
        false,
    );
    rig.directory("the sessions", |d| d.total == 4);
    let plan = rig.plan(&["p", "solo"]).expect("a plan");
    // the server loses the answer for the middle of the tree
    rig.wire.lock().expect("wire").delete_fails.insert(
        "c".into(),
        DeleteError::Uncertain("connection reset; the session may have been deleted".into()),
    );
    let report = rig.delete(plan);
    assert_eq!(ids(&report.removed), ["g"]);
    assert_eq!(report.kept, 1, "the parent of the child that stayed");
    assert_eq!(
        ids(&report.unsent),
        ["solo"],
        "the machine answered uncertainly: nothing more goes to it"
    );
    assert_eq!(report.failed.len(), 1);
    assert!(matches!(report.failed[0].1, DeleteError::Uncertain(_)));
    assert_eq!(report.refused, None);
    assert_eq!(
        rig.calls(),
        ["delete g", "delete c"],
        "p was never asked, and solo was not sent"
    );
}

fn resumed(d: &ev_live::DirectorySnap) -> bool {
    d.session(&SessionKey::new("alpha", "p"))
        .is_some_and(|s| s.status == SessionStatus::Idle)
}

/// A plan for `p` and its subagent `c`, then a listing that is
/// `change` of the first one.
fn replanned(targets: &[&str], change: impl Fn(&mut Vec<Summary>)) -> (Rig, DeletePlan, usize) {
    let archived = vec![
        session("p", SessionStatus::Closed, None),
        session("c", SessionStatus::Closed, Some("p")),
    ];
    let mut later = archived.clone();
    change(&mut later);
    let total = later.len();
    let rig = rig(archived, later, false);
    rig.directory("the sessions", |d| d.total == 2);
    let plan = rig.plan(targets).expect("a plan");
    (rig, plan, total)
}

fn refuse_after_the_listing_changes(
    targets: &[&str],
    change: impl Fn(&mut Vec<Summary>),
    seen: impl Fn(&ev_live::DirectorySnap) -> bool,
    words: &str,
) {
    let (rig, plan, _) = replanned(targets, change);
    rig.later.notify_one();
    // the change itself, not a count: the listing may differ in content only
    rig.directory("the new listing", seen);
    let report = rig.delete(plan);
    assert_eq!(ids(&report.removed), Vec::<&str>::new());
    assert_eq!(report.refused.as_deref(), Some(words));
    assert_eq!(rig.calls(), Vec::<String>::new(), "nothing was deleted");
}

#[test]
fn a_deletion_is_refused_when_a_target_was_resumed() {
    refuse_after_the_listing_changes(
        &["p"],
        |l| l[0].status = SessionStatus::Idle,
        resumed,
        "An archived session was resumed; refresh and confirm again",
    );
}

#[test]
fn a_deletion_is_refused_when_a_new_subagent_appeared_under_a_target() {
    refuse_after_the_listing_changes(
        &["p"],
        |l| l.push(session("new", SessionStatus::Closed, Some("p"))),
        |d| d.total == 3,
        "A new subagent appeared; no sessions deleted. Refresh and confirm again",
    );
}

#[test]
fn a_deletion_is_refused_when_an_unlisted_parent_names_a_target_id() {
    refuse_after_the_listing_changes(
        &["p"],
        |l| {
            let mut child = session("new", SessionStatus::Closed, None);
            child.parent = Some(SessionKey::new("unlisted", "p"));
            l.push(child);
        },
        |d| d.total == 3,
        "A new subagent appeared; no sessions deleted. Refresh and confirm again",
    );
}

#[test]
fn a_deletion_is_refused_when_the_parent_of_a_target_went_live() {
    // only the subagent is deleted: its parent is closed at the plan,
    // and resumed after it
    refuse_after_the_listing_changes(
        &["c"],
        |l| l[0].status = SessionStatus::Idle,
        resumed,
        "Archive the parent session before deleting its subagent",
    );
}

#[test]
fn a_damaged_journal_is_refused_with_the_old_words() {
    let mut damaged = session("bad", SessionStatus::Closed, None);
    damaged.extra = Some(Arc::new(ev_live::Extra {
        archive: Some(Arc::new(ev_live::ArchiveLine {
            damaged: Some("line 3 does not decode".into()),
            ..ev_live::ArchiveLine::default()
        })),
        ..ev_live::Extra::default()
    }));
    let rig = rig(
        vec![damaged, session("ok", SessionStatus::Closed, None)],
        Vec::new(),
        false,
    );
    rig.directory("the sessions", |d| d.total == 2);
    let plan = rig.plan(&["bad", "ok"]).expect("a plan");
    assert_eq!(ids(&plan.targets), ["ok"]);
    let skipped: Vec<&str> = plan.skipped.iter().map(|s| &**s).collect();
    assert_eq!(
        skipped,
        ["title bad: Its journal is damaged; repair or remove the file on the server"]
    );
}
