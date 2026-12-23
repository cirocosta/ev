//! Deleting archived sessions across machines: a plan waits until every
//! machine has listed, the confirmed plan is frozen against a fresh
//! listing of every machine, and nothing is sent when that fails.

use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ev_live::{
    BoxFuture, Config, DeleteError, DeletePlan, DeleteReport, DirectoryUpdate, Hub, PlanRefusal,
    RequestError, Selection, SessionKey, SessionStatus, Source, Summary, Wakes,
};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

type Fresh = ev_live::Relisted;

struct Wire {
    /// What the directory is told, in order, once.
    updates: Vec<DirectoryUpdate>,
    /// The machines the source says it has.
    peers: Option<Vec<Arc<str>>>,
    /// What a refresh answers.
    fresh: Fresh,
    deletes: Vec<String>,
    /// What a delete of an id answers instead of success.
    delete_fails: std::collections::HashMap<String, DeleteError>,
    /// A delete of this id panics.
    panic_on: Option<String>,
}

struct Peered(Arc<Mutex<Wire>>);

impl Source for Peered {
    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: CancellationToken,
        _: Sender<ev_live::Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        let updates = self.0.lock().expect("wire").updates.clone();
        Box::pin(async move {
            for update in updates {
                let _ = out.send(update).await;
            }
            cancel.cancelled().await;
        })
    }

    fn peers(&self) -> Option<Vec<Arc<str>>> {
        self.0.lock().expect("wire").peers.clone()
    }

    fn relist(&self) -> BoxFuture<'static, Fresh> {
        let fresh = self.0.lock().expect("wire").fresh.clone();
        Box::pin(async move { fresh })
    }

    fn delete_session(&self, session: SessionKey) -> BoxFuture<'static, Result<(), DeleteError>> {
        let mut wire = self.0.lock().expect("wire");
        assert!(
            wire.panic_on.as_deref() != Some(&*session.id),
            "the source fell over"
        );
        wire.deletes
            .push(format!("{} {}", session.machine, session.id));
        let answer = wire
            .delete_fails
            .get(&*session.id)
            .cloned()
            .map_or(Ok(()), Err);
        Box::pin(async move { answer })
    }
}

fn session(
    machine: &str,
    id: &str,
    status: SessionStatus,
    parent: Option<(&str, &str)>,
) -> Summary {
    Summary {
        key: SessionKey::new(machine, id),
        title: id.into(),
        status,
        updated_ms: 1_000,
        parent: parent.map(|(m, p)| SessionKey::new(m, p)),
        depth: 0,
        cwd: "/work".into(),
        activity: "".into(),
        last_turn: None,
        extra: None,
    }
}

fn listing(machine: &str, sessions: Vec<Summary>) -> DirectoryUpdate {
    DirectoryUpdate::Listing {
        machine: machine.into(),
        sessions,
    }
}

struct Rig {
    hub: Hub,
    woken: mpsc::Receiver<()>,
    wire: Arc<Mutex<Wire>>,
}

#[allow(clippy::needless_pass_by_value)]
fn rig(updates: Vec<DirectoryUpdate>, peers: &[&str], fresh: Fresh) -> Rig {
    let (wake, woken) = mpsc::channel();
    let wire = Arc::new(Mutex::new(Wire {
        updates: updates.clone(),
        peers: Some(peers.iter().map(|p| Arc::<str>::from(*p)).collect()),
        fresh,
        deletes: Vec::new(),
        delete_fails: std::collections::HashMap::new(),
        panic_on: None,
    }));
    let hub = Hub::new(
        Arc::new(Peered(Arc::clone(&wire))) as Arc<dyn Source>,
        Wakes::new(move || {
            let _ = wake.send(());
        }),
        Config {
            workers: 2,
            shutdown_grace: Duration::from_millis(200),
            ..Config::default()
        },
    );
    hub.directory().watch(true);
    let rig = Rig { hub, woken, wire };
    // every update the source sends has been taken
    let wanted: Vec<&DirectoryUpdate> = updates.iter().collect();
    let total: u32 = wanted
        .iter()
        .map(|u| match u {
            DirectoryUpdate::Listing { sessions, .. } => u32::try_from(sessions.len()).unwrap_or(0),
            _ => 0,
        })
        .sum();
    let machines = wanted
        .iter()
        .filter(|u| !matches!(u, DirectoryUpdate::Forget(_)))
        .count();
    rig.until("the updates", |d| {
        d.total == total && d.machines.len() >= machines.min(1)
    });
    rig
}

impl Rig {
    fn until(&self, what: &str, done: impl Fn(&ev_live::DirectorySnap) -> bool) {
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

    fn plan(&self, keys: &[(&str, &str)]) -> Result<DeletePlan, PlanRefusal> {
        let (tx, rx) = mpsc::channel();
        let keys = keys.iter().map(|(m, k)| SessionKey::new(m, k)).collect();
        self.hub
            .plan_delete(Arc::default(), Selection::Keys(keys), move |r| {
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

    fn deletes(&self) -> Vec<String> {
        self.wire.lock().expect("wire").deletes.clone()
    }
}

fn closed(machine: &str, id: &str) -> Summary {
    session(machine, id, SessionStatus::Closed, None)
}

#[test]
fn a_machine_that_has_never_listed_refuses_every_plan() {
    // beta is configured, but only alpha listed: beta could hold the live
    // parent of this archived subagent, or a child of this archived owner
    let r = rig(
        vec![listing(
            "alpha",
            vec![
                session(
                    "alpha",
                    "kid",
                    SessionStatus::Closed,
                    Some(("beta", "boss")),
                ),
                closed("alpha", "owner"),
            ],
        )],
        &["alpha", "beta"],
        Ok(None),
    );
    assert_eq!(r.plan(&[("alpha", "kid")]), Err(PlanRefusal::PeerNotListed));
    assert_eq!(
        r.plan(&[("alpha", "owner")]),
        Err(PlanRefusal::PeerNotListed)
    );
    assert_eq!(r.deletes(), Vec::<String>::new());
}

#[test]
fn discovery_that_found_no_machine_yet_refuses_the_plan() {
    let r = rig(
        vec![listing("alpha", vec![closed("alpha", "a")])],
        &[],
        Ok(None),
    );
    r.wire.lock().expect("wire").peers = None;
    assert_eq!(r.plan(&[("alpha", "a")]), Err(PlanRefusal::PeerNotListed));
}

#[test]
fn once_the_peer_has_listed_its_live_parent_stops_the_subagent() {
    let r = rig(
        vec![
            listing(
                "alpha",
                vec![session(
                    "alpha",
                    "kid",
                    SessionStatus::Closed,
                    Some(("beta", "boss")),
                )],
            ),
            listing(
                "beta",
                vec![session("beta", "boss", SessionStatus::Idle, None)],
            ),
        ],
        &["alpha", "beta"],
        Ok(None),
    );
    r.until("beta", |d| d.machines.len() == 2);
    let plan = r.plan(&[("alpha", "kid")]).expect("a plan");
    assert!(plan.targets.is_empty());
    assert_eq!(plan.skipped.len(), 1);
}

#[test]
fn a_parent_link_in_the_servers_lowercase_still_finds_the_machine() {
    // the server writes link machines lowercase; discovery named it Alpha
    let r = rig(
        vec![listing(
            "Alpha",
            vec![
                session("Alpha", "boss", SessionStatus::Idle, None),
                session(
                    "Alpha",
                    "kid",
                    SessionStatus::Closed,
                    Some(("alpha", "boss")),
                ),
            ],
        )],
        &["Alpha"],
        Ok(None),
    );
    let plan = r.plan(&[("Alpha", "kid")]).expect("a plan");
    assert!(
        plan.targets.is_empty(),
        "the live parent was found: {plan:?}"
    );
}

fn confirmed(updates: Vec<DirectoryUpdate>, peers: &[&str], fresh: Fresh) -> (Rig, DeletePlan) {
    let r = rig(updates, peers, fresh);
    let plan = r.plan(&[("alpha", "a")]).expect("a plan");
    assert_eq!(plan.targets.len(), 1);
    (r, plan)
}

fn one_machine() -> Vec<DirectoryUpdate> {
    vec![listing("alpha", vec![closed("alpha", "a")])]
}

#[test]
fn a_refresh_that_fails_sends_no_delete() {
    let (r, plan) = confirmed(one_machine(), &["alpha"], Ok(None));
    r.wire.lock().expect("wire").fresh = Err(RequestError::new("beta: connection refused"));
    let report = r.delete(plan);
    assert_eq!(report.removed.len(), 0);
    let why = report.refused.expect("refused");
    assert!(why.contains("Could not refresh every machine"), "{why}");
    assert!(why.contains("beta: connection refused"), "{why}");
    assert_eq!(r.deletes(), Vec::<String>::new());
}

#[test]
fn a_machine_that_joined_after_the_confirmation_refuses_the_plan() {
    let fresh_alpha = vec![("alpha".into(), vec![closed("alpha", "a")])];
    let (r, plan) = confirmed(one_machine(), &["alpha"], Ok(None));
    let mut with_gamma = fresh_alpha;
    with_gamma.push(("gamma".into(), Vec::new()));
    r.wire.lock().expect("wire").fresh = Ok(Some(with_gamma));
    let report = r.delete(plan);
    assert!(
        report
            .refused
            .is_some_and(|w| w.contains("machines changed"))
    );
    assert_eq!(r.deletes(), Vec::<String>::new());
}

#[test]
fn a_subagent_that_appeared_after_the_confirmation_refuses_and_is_never_added() {
    let (r, plan) = confirmed(one_machine(), &["alpha"], Ok(None));
    r.wire.lock().expect("wire").fresh = Ok(Some(vec![(
        "alpha".into(),
        vec![
            closed("alpha", "a"),
            session("alpha", "new", SessionStatus::Closed, Some(("alpha", "a"))),
        ],
    )]));
    let report = r.delete(plan);
    assert!(report.refused.is_some_and(|w| w.contains("new subagent")));
    assert_eq!(
        r.deletes(),
        Vec::<String>::new(),
        "neither the target nor the child"
    );
}

#[test]
fn a_target_that_moved_after_the_confirmation_is_not_deleted() {
    let (r, plan) = confirmed(one_machine(), &["alpha"], Ok(None));
    let mut moved = closed("alpha", "a");
    moved.cwd = "/elsewhere".into();
    r.wire.lock().expect("wire").fresh = Ok(Some(vec![("alpha".into(), vec![moved])]));
    let report = r.delete(plan);
    assert!(report.refused.is_some_and(|w| w.contains("changed")));
    assert_eq!(r.deletes(), Vec::<String>::new());
}

#[test]
fn a_fresh_listing_that_agrees_deletes_the_confirmed_set() {
    let (r, plan) = confirmed(one_machine(), &["alpha"], Ok(None));
    r.wire.lock().expect("wire").fresh =
        Ok(Some(vec![("alpha".into(), vec![closed("alpha", "a")])]));
    let report = r.delete(plan);
    assert_eq!(report.refused, None);
    assert_eq!(r.deletes(), ["alpha a"]);
}

fn three_closed() -> Vec<DirectoryUpdate> {
    vec![listing(
        "alpha",
        vec![
            closed("alpha", "a"),
            closed("alpha", "b"),
            closed("alpha", "c"),
        ],
    )]
}

#[test]
fn after_an_uncertain_answer_the_rest_of_that_machine_is_not_sent() {
    let r = rig(three_closed(), &["alpha"], Ok(None));
    let plan = r
        .plan(&[("alpha", "a"), ("alpha", "b"), ("alpha", "c")])
        .expect("a plan");
    r.wire.lock().expect("wire").delete_fails.insert(
        "b".into(),
        DeleteError::Uncertain("timed out; the session may have been deleted".into()),
    );
    let report = r.delete(plan);
    assert_eq!(r.deletes(), ["alpha a", "alpha b"], "c was never sent");
    assert_eq!(report.failed.len(), 1);
    let unsent: Vec<&str> = report.unsent.iter().map(|k| &*k.id).collect();
    assert_eq!(unsent, ["c"]);
}

#[test]
fn a_source_that_panics_mid_deletion_still_ends_in_a_report() {
    let r = rig(three_closed(), &["alpha"], Ok(None));
    let plan = r
        .plan(&[("alpha", "a"), ("alpha", "b"), ("alpha", "c")])
        .expect("a plan");
    r.wire.lock().expect("wire").panic_on = Some("b".into());
    let report = r.delete(plan);
    let why = report.refused.expect("a report that says so");
    assert!(why.contains("ended without a report"), "{why}");
    assert_eq!(report.removed.len(), 0, "what was done is not claimed");
}

#[test]
fn a_parent_link_to_a_machine_nobody_lists_refuses_the_target_it_names() {
    // another machine's name for this one, or a machine not discovered:
    // a child of `owner` may hide behind it, so `owner` is not deleted
    let r = rig(
        vec![listing(
            "alpha",
            vec![
                closed("alpha", "owner"),
                session(
                    "alpha",
                    "hidden",
                    SessionStatus::Closed,
                    Some(("ciros-air", "owner")),
                ),
            ],
        )],
        &["alpha"],
        Ok(None),
    );
    let plan = r.plan(&[("alpha", "owner")]).expect("a plan");
    assert_eq!(plan.targets.len(), 0, "owner stays: {plan:?}");
    assert_eq!(plan.skipped.len(), 1);
}

#[test]
fn a_target_whose_own_parent_link_names_an_unlisted_machine_is_refused() {
    let r = rig(
        vec![listing(
            "alpha",
            vec![session(
                "alpha",
                "kid",
                SessionStatus::Closed,
                Some(("ciros-air", "boss")),
            )],
        )],
        &["alpha"],
        Ok(None),
    );
    let plan = r.plan(&[("alpha", "kid")]).expect("a plan");
    assert_eq!(plan.targets.len(), 0);
    assert_eq!(plan.skipped.len(), 1);
}

#[test]
fn an_orphan_under_a_listed_machine_can_still_be_deleted() {
    // the parent id is gone but its machine answered: a true orphan
    let r = rig(
        vec![listing(
            "alpha",
            vec![session(
                "alpha",
                "kid",
                SessionStatus::Closed,
                Some(("alpha", "gone")),
            )],
        )],
        &["alpha"],
        Ok(None),
    );
    let plan = r.plan(&[("alpha", "kid")]).expect("a plan");
    assert_eq!(plan.targets.len(), 1);
}

#[test]
fn an_empty_link_and_local_both_mean_the_machine_of_the_child() {
    for link in ["", "local", "LOCAL"] {
        let r = rig(
            vec![listing(
                "alpha",
                vec![
                    session("alpha", "boss", SessionStatus::Idle, None),
                    session("alpha", "kid", SessionStatus::Closed, Some((link, "boss"))),
                ],
            )],
            &["alpha"],
            Ok(None),
        );
        let plan = r.plan(&[("alpha", "kid")]).expect("a plan");
        assert_eq!(
            plan.targets.len(),
            0,
            "the live parent was found for {link:?}"
        );
    }
}

#[test]
fn a_subagent_that_hides_behind_an_unlisted_link_after_the_confirmation_refuses() {
    let (r, plan) = confirmed(one_machine(), &["alpha"], Ok(None));
    r.wire.lock().expect("wire").fresh = Ok(Some(vec![(
        "alpha".into(),
        vec![
            closed("alpha", "a"),
            session(
                "alpha",
                "new",
                SessionStatus::Closed,
                Some(("ciros-air", "a")),
            ),
        ],
    )]));
    let report = r.delete(plan);
    assert!(report.refused.is_some(), "{report:?}");
    assert_eq!(r.deletes(), Vec::<String>::new());
}
