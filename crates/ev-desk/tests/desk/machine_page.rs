//! The machine page: reached from the sidebar's machine filter, it shows
//! the machine's memory in the same panel as a session's Details, and
//! "Back to app" closes it.

use crate::common;
use crate::memory_rig::{self, HINT, Store, fact};

use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use common::Rig;
use ev_desk::chrome::machine::MEMORY_HELP;
use ev_draw::geom::Rect;
use ev_live::MemoryRequest;
use ev_protocol::{LEVEL_MACHINE, LEVEL_SESSION};

fn node(rig: &Rig, label: &str) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label)
        .map(|n| n.rect())
}

fn labelled(rig: &Rig, label: &str) -> bool {
    node(rig, label).is_some()
}

fn click(rig: &mut Rig, label: &str) {
    let rect = node(rig, label).unwrap_or_else(|| panic!("no {label:?}"));
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
}

fn until(rig: &mut Rig, what: &str, done: impl Fn(&Rig) -> bool) {
    let started = Instant::now();
    loop {
        rig.pump();
        if done(rig) {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

const PAIR_ADDRESS: &str = "http://192.0.2.1:7000";

type PairResult = Result<Option<ev_client::pairing::Target>, ev_live::RequestError>;
struct PairSource(mpsc::Sender<tokio::sync::oneshot::Sender<PairResult>>);

impl ev_live::Source for PairSource {
    fn follow(
        &self,
        _: ev_live::SessionKey,
        _: u64,
        cancel: tokio_util::sync::CancellationToken,
        _: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        _: tokio::sync::mpsc::Sender<ev_live::DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn phone_pairing(&self, machine: Arc<str>) -> ev_live::BoxFuture<'static, PairResult> {
        assert_eq!(&*machine, "alpha");
        let (answer, wait) = tokio::sync::oneshot::channel();
        self.0.send(answer).unwrap();
        Box::pin(async move { wait.await.unwrap() })
    }
}

#[test]
fn pairing_reuses_a_pending_lookup_and_only_shows_a_confirmed_code() {
    use ev_live::firehose::{Firehose, Params};
    let (send, calls) = mpsc::channel();
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..common::calm()
    }));
    let mut setup = ev_desk::app::Setup::new(Arc::new(PairSource(send)));
    setup.open = vec![ev_live::SessionKey::new("alpha", "fixture")];
    let mut rig = Rig::with_setup(setup, firehose);
    rig.desk().open_machine_page("alpha");
    rig.nudge();
    let answer = |sender: tokio::sync::oneshot::Sender<PairResult>| {
        assert!(
            sender
                .send(Ok(Some(ev_client::pairing::Target {
                    address: PAIR_ADDRESS.into(),
                    token: "synthetic-token".into(),
                })))
                .is_ok()
        );
    };
    click(&mut rig, "Pair Phone");
    let held = calls.try_recv().unwrap();
    for _ in 0..3 {
        click(&mut rig, "Hide code");
        assert!(!labelled(&rig, "Finding phone address…"));
        click(&mut rig, "Pair Phone");
        assert!(calls.try_recv().is_err());
    }
    click(&mut rig, "Hide code");
    answer(held);
    // allow the hidden result to be consumed without appearing
    rig.pump();
    assert!(!labelled(&rig, PAIR_ADDRESS));
    click(&mut rig, "Pair Phone");
    if let Ok(next) = calls.try_recv() {
        answer(next);
    }
    until(&mut rig, "the warning is visible", |rig| {
        labelled(rig, "Show code")
    });
    let qr = {
        let geometry = rig.script.handler().geometry();
        let address = geometry
            .iter()
            .find(|node| node.label() == PAIR_ADDRESS)
            .unwrap();
        let panel = geometry.node(address.parent().unwrap()).unwrap();
        ev_ui::Id::within(panel.id(), ev_ui::Id::new("qr"))
    };
    let has_qr = |rig: &Rig| rig.script.handler().geometry().get(qr).is_some();
    assert!(!has_qr(&rig));
    assert!(labelled(
        &rig,
        "Anyone who sees the code gets the token. Off a tailnet, the connection uses plain HTTP."
    ));
    click(&mut rig, "Show code");
    assert!(has_qr(&rig));
    rig.script.advance(Duration::from_secs(31));
    rig.pump();
    assert!(!has_qr(&rig));
    click(&mut rig, "Show code");
    assert!(has_qr(&rig));
    click(&mut rig, "Hide code");
    assert!(!has_qr(&rig));
    assert_eq!(rig.desk().machine_page(), Some("alpha"));

    click(&mut rig, "Pair Phone");
    answer(calls.try_recv().unwrap());
    until(&mut rig, "a new confirmation", |rig| {
        labelled(rig, "Show code")
    });
    click(&mut rig, "Show code");
    assert!(has_qr(&rig));
    rig.desk().close_machine_page();
    rig.nudge();
    assert!(rig.desk().machine_page().is_none());
    assert!(!has_qr(&rig));
}

const MACHINE_FACT: &str = "The deploy host is reached over the VPN.";
const SESSION_FACT: &str = "This session keeps the old greeting.";

fn store() -> Store {
    Store {
        facts: vec![
            fact("m1", LEVEL_MACHINE, MACHINE_FACT),
            fact("s1", LEVEL_SESSION, SESSION_FACT),
        ],
        ..Store::default()
    }
}

#[test]
fn the_machine_filter_opens_the_page_of_its_machine_with_its_memory() {
    let (mut rig, _server) = memory_rig::rig(store());
    rig.settle("the machine is listed", |desk| {
        !desk.sidebar().snapshot().machines.is_empty()
    });
    // the filter offers the page once it is set to a machine
    click(&mut rig, "Filter sessions");
    assert!(!labelled(&rig, "Machine page"), "no machine chosen yet");
    click(&mut rig, "alpha");
    click(&mut rig, "Filter sessions");
    click(&mut rig, "Machine page");
    assert_eq!(rig.desk().machine_page(), Some("alpha"));
    rig.settle("the page's memory is listed", |desk| desk.memory_listed());
    rig.pump();
    assert!(labelled(&rig, MEMORY_HELP));
    assert!(labelled(&rig, MACHINE_FACT), "the machine's fact");
    assert!(!labelled(&rig, SESSION_FACT), "not a session's");
    common::rest::assert_rests(&mut rig, "the machine page");
    click(&mut rig, "Back to app");
    assert_eq!(rig.desk().machine_page(), None);
    assert!(!labelled(&rig, MACHINE_FACT), "the page is gone");
}

#[test]
fn a_fact_remembered_on_the_page_belongs_to_the_machine() {
    let (mut rig, server) = memory_rig::rig(store());
    rig.desk().open_machine_page("alpha");
    rig.nudge();
    rig.settle("the page's memory is listed", |desk| desk.memory_listed());
    rig.pump();
    click(&mut rig, "Remember something");
    assert!(labelled(&rig, HINT));
    rig.type_text("Builds run on the M4 runner.");
    rig.enter(false);
    until(&mut rig, "the fact is listed", |rig| {
        labelled(rig, "Builds run on the M4 runner.")
    });
    let draft = server
        .writes()
        .into_iter()
        .find_map(|w| match w {
            MemoryRequest::Add(draft) => Some(draft),
            _ => None,
        })
        .expect("an add");
    assert_eq!(
        (draft.level.as_str(), draft.scope.as_str()),
        (LEVEL_MACHINE, "")
    );
    until(&mut rig, "the notice", |rig| {
        let geometry = rig.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .any(|n| n.label().contains("Remembered for this machine"))
    });
}
