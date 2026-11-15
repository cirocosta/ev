//! A child-session link names a machine: its session is looked up on that
//! machine only, never on another that lists an id with the same prefix.

use crate::common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::{Rig, calm};
use ev_desk::app::Setup;
use ev_live::{
    Command, DirectoryUpdate, Firehose, Params, RequestError, SessionKey, SessionStatus, Source,
    Summary,
};

fn summary(machine: &str, id: &str) -> Summary {
    Summary {
        key: SessionKey::new(machine, id),
        title: id.into(),
        status: SessionStatus::Idle,
        updated_ms: 1_700_000_000_000,
        parent: None,
        depth: 0,
        cwd: "".into(),
        activity: "".into(),
        last_turn: None,
        project: None,
        extra: None,
    }
}

/// Machine `alpha` lists `abc-other` at once; `beta` lists `abc-real` when
/// `beta_listed` is set from the start.
struct Machines {
    beta_listed: Arc<AtomicBool>,
}

impl Source for Machines {
    fn follow(
        &self,
        _session: SessionKey,
        _after: u64,
        cancel: tokio_util::sync::CancellationToken,
        _out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let beta = Arc::clone(&self.beta_listed);
        Box::pin(async move {
            let _ = out
                .send(DirectoryUpdate::Listing {
                    machine: "alpha".into(),
                    sessions: vec![summary("alpha", "abc-other")],
                })
                .await;
            let mut sent = false;
            loop {
                if !sent && beta.load(Ordering::SeqCst) {
                    sent = true;
                    let _ = out
                        .send(DirectoryUpdate::Listing {
                            machine: "beta".into(),
                            sessions: vec![summary("beta", "abc-real")],
                        })
                        .await;
                }
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = tokio::time::sleep(std::time::Duration::from_millis(5)) => {}
                }
            }
        })
    }

    fn request(
        &self,
        _session: SessionKey,
        _command: Command,
    ) -> ev_live::BoxFuture<'static, Result<(), RequestError>> {
        Box::pin(async { Ok(()) })
    }
}

fn rig(beta_listed: bool) -> (Rig, Arc<AtomicBool>) {
    let flag = Arc::new(AtomicBool::new(beta_listed));
    let setup = Setup::new(Arc::new(Machines {
        beta_listed: Arc::clone(&flag),
    }));
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    let rows = if beta_listed { 2 } else { 1 };
    rig.settle("the listing", move |desk| desk.sidebar().len() == rows);
    (rig, flag)
}

#[test]
fn a_machine_that_has_not_listed_the_child_is_waited_for_not_replaced() {
    let (mut rig, _) = rig(false);
    rig.desk().open_child("beta", "abc");
    rig.nudge();
    assert!(rig.desk().tabs().is_empty(), "nothing of alpha opened");
    assert!(rig.desk().wants("abc"), "the window waits for beta");
    // the directory is searched in the background: wait for a search that
    // has run (it ends in a mail the frame takes), then nothing of alpha is open
    for _ in 0..40 {
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(rig.desk().tabs().is_empty(), "alpha's abc-other stays shut");
    assert!(rig.desk().wants("abc"), "and the window still waits");
}

#[test]
fn a_listed_child_is_found_on_its_machine_not_first_in_the_directory() {
    let (mut rig, _) = rig(true);
    rig.desk().open_child("beta", "abc");
    rig.settle("beta's session opens", |desk| desk.active_key().is_some());
    assert_eq!(
        rig.desk().active_key(),
        Some(&SessionKey::new("beta", "abc-real"))
    );
}

#[test]
fn a_child_listed_later_by_its_machine_opens_when_it_arrives() {
    let (mut rig, beta_listed) = rig(false);
    rig.desk().open_child("beta", "abc");
    rig.nudge();
    // the window waits, and alpha's lookalike is not taken in the meantime
    assert!(rig.desk().wants("abc"));
    assert!(rig.desk().tabs().is_empty());
    // beta lists it now: the wait ends in its own session, with no new
    // request from the reader
    beta_listed.store(true, Ordering::SeqCst);
    // beta's listing is in the directory (the barrier), and the clock
    // passes the one second a search of the directory waits for
    rig.settle("beta's listing arrived", |desk| desk.sidebar().len() == 2);
    rig.script.advance(std::time::Duration::from_secs(2));
    rig.settle("beta's session opens", |desk| desk.active_key().is_some());
    assert_eq!(
        rig.desk().active_key(),
        Some(&SessionKey::new("beta", "abc-real"))
    );
    assert!(!rig.desk().wants("abc"), "nothing is waited for any more");
}
