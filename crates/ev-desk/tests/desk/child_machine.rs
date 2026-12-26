//! A child-session link names a machine: its session is looked up on that
//! machine only, never on another that lists an id with the same prefix.

use crate::common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::{Rig, calm};
use ev_desk::app::Setup;
use ev_desk::feed::hit::Hit;
use ev_desk::panes::Resource;
use ev_host::{Key, Modifiers, code};
use ev_live::RowBody;
use ev_live::{
    Command, DirectoryUpdate, Firehose, Params, RequestError, SessionKey, SessionStatus, Source,
    Summary,
};

fn summary(machine: &str, id: &str) -> Summary {
    Summary {
        incarnation: None,
        key: SessionKey::new(machine, id),
        title: id.into(),
        status: SessionStatus::Idle,
        updated_ms: 1_700_000_000_000,
        parent: None,
        depth: 0,
        cwd: "".into(),
        activity: "".into(),
        last_turn: None,
        extra: None,
    }
}

/// Machine `alpha` lists `abc-other` at once; `beta` lists `abc-real` when
/// `beta_listed` is set from the start.
struct Machines {
    beta_listed: Arc<AtomicBool>,
    journal: common::Fixture,
    beta_id: String,
}

impl Source for Machines {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        self.journal.follow(session, after, cancel, out)
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let beta = Arc::clone(&self.beta_listed);
        let beta_id = self.beta_id.clone();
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
                            sessions: vec![summary("beta", &beta_id)],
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
    linked_rig(beta_listed, "abc-real")
}

fn linked_rig(beta_listed: bool, beta_id: &str) -> (Rig, Arc<AtomicBool>) {
    let flag = Arc::new(AtomicBool::new(beta_listed));
    let setup = Setup::new(Arc::new(Machines {
        beta_listed: Arc::clone(&flag),
        beta_id: beta_id.to_owned(),
        journal: common::Fixture::parse(
            &include_str!("../../../ev-protocol/tests/fixtures/subagent.jsonl")
                .replace("xps", "beta"),
        ),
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

#[test]
fn pane_origins_a_clicked_child_arriving_later_keeps_its_pane_and_the_new_keyboard_owner() {
    for stale in [0, 1, 2, 3] {
        let id = ev_protocol::child_id(
            "207745e9cfc40af4edcafccf48e5cbf1",
            "call_f399e5bb35ec43649ca870dcad117475",
        );
        let (mut rig, beta_listed) = linked_rig(false, &id);
        let parent = SessionKey::new("alpha", "abc-other");
        let peer = SessionKey::new("alpha", "peer");
        let child = SessionKey::new("beta", &id);
        rig.desk().open_session(&parent);
        let origin = rig.desk().panes().command();
        let parent_resource = rig.desk().panes().pane(origin).unwrap().selected().unwrap();
        rig.desk().open_session_beside(origin, &peer);
        rig.nudge();
        rig.desk().open_child("beta", "not-listed");
        rig.nudge();
        rig.desk().open_session(&parent);
        rig.settle("the parent's child link", |desk| {
            let feed = desk.feed().unwrap();
            feed.snapshot()
                .rows
                .iter()
                .any(|row| matches!(&*row.body, RowBody::Child(_)))
        });
        let feed = rig.desk().feed().unwrap();
        let row = feed
            .snapshot()
            .rows
            .iter()
            .find_map(|row| matches!(&*row.body, RowBody::Child(_)).then_some(row.id.0))
            .unwrap();
        common::screen::click_on(&mut rig, row, Hit::OpenChild);
        assert!(rig.desk().wants(&id));
        rig.key(
            Key::char(']'),
            Modifiers::ALT | Modifiers::META,
            code::RIGHT_BRACKET,
        );
        assert_eq!(rig.desk().active_key(), Some(&peer));
        rig.type_text("peer draft");
        if stale == 1 {
            let at = rig.desk().tabs().find(&parent).unwrap();
            rig.desk().close_tab(at);
            rig.nudge();
        } else if stale == 2 {
            rig.desk().open_session(&parent);
            rig.desk()
                .open_session(&SessionKey::new("alpha", "replacement"));
            rig.desk().open_session(&peer);
            rig.nudge();
        }
        if stale == 3 {
            rig.desk().open_session(&child);
            rig.desk().open_session(&peer);
            rig.nudge();
        }
        beta_listed.store(true, Ordering::SeqCst);
        rig.settle("beta's listing", |desk| desk.sidebar().len() == 2);
        rig.script.advance(std::time::Duration::from_secs(2));
        rig.settle("the captured lookup completes", |desk| !desk.wants(&id));
        assert_eq!(
            rig.desk().active_key(),
            Some(&peer),
            "a late link must not take the keyboard"
        );
        assert!(
            rig.desk().wants("not-listed"),
            "the unmatched request keeps its own ticket"
        );
        rig.type_text(" still typing");
        let desk = rig.desk();
        assert_eq!(
            desk.feed().unwrap().composer.field.text(),
            "peer draft still typing"
        );
        if stale == 1 || stale == 2 {
            assert!(
                desk.tabs().find(&child).is_none(),
                "a closed or changed origin rejects its late result"
            );
        } else {
            let tab = desk.tabs().get(desk.tabs().find(&child).unwrap()).unwrap();
            let resource = Resource::Session(tab.serial);
            let destination = if stale == 3 {
                desk.panes().command()
            } else {
                origin
            };
            assert_eq!(desk.panes().placement(resource), Some(destination));
            let selected = if stale == 3 {
                parent_resource
            } else {
                resource
            };
            assert_eq!(
                desk.panes().pane(origin).unwrap().selected(),
                Some(selected)
            );
        }
    }
}
