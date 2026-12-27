//! What the composer's two send keys put on the wire during a running
//! turn: the client source over the data plane's fake ev server, which
//! records the body of every command it receives.
//!
//! The real server cannot hold a turn open here (a turn needs provider
//! credentials, and `real_server.rs` runs none), so the turn is the
//! recorded journal the fake serves; what is real is everything between
//! the keys and the socket: the window, the composer, the hub, the client
//! source and `ev-client`'s `Input` body.

use crate::common;
use crate::fake_server;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::Rig;
use ev_desk::app::Setup;
use ev_host::{Key, Modifiers, code};
use ev_live::{ClientConfig, ClientSource, Firehose, Params, SessionKey};
use fake_server::{FakeServer, fixture};

const ID: &str = "0123456789abcdef0123456789abcdef";

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(20), "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn decline_requires_guarded_answer_support_and_never_claims() {
    let server = FakeServer::start("alpha");
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    let journal = fixture("question")
        .into_iter()
        .take(6)
        .collect::<Vec<_>>()
        .join("\n");
    server.set_journal(
        ID,
        common::with_incarnation(&journal)
            .lines()
            .map(str::to_owned)
            .collect(),
    );
    let mut setup = Setup::new(Arc::new(ClientSource::new(
        ClientConfig::new("ev-desk-test").socket(server.path()),
    )));
    setup.open = vec![SessionKey::new("alpha", ID)];
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 1,
        ..common::calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the blocking question is shown", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().question.is_some())
    });
    rig.click_label("Decline to answer");
    rig.settle("the old server gets an upgrade notice", |desk| {
        desk.feed()
            .unwrap()
            .composer
            .error()
            .is_some_and(|err| err.contains("Upgrade the server"))
    });
    assert_eq!(server.commands(ID), [] as [serde_json::Value; 0]);

    server.set_capabilities(&[
        ev_protocol::SESSION_INPUTS_CAPABILITY,
        ev_protocol::GUARDED_ANSWER_CAPABILITY,
    ]);
    server.fault([fake_server::Fault::Refuse(409, "not_controller")]);
    rig.click_label("Decline to answer");
    rig.settle("the controller refusal is shown", |desk| {
        desk.feed()
            .unwrap()
            .composer
            .error()
            .is_some_and(|err| err.contains("Another client took control"))
    });
    assert_eq!(
        server.commands(ID),
        [serde_json::json!({
            "type": "question.answer",
            "question": "q1",
            "guard": {"expected_incarnation": "fixture-life", "turn": "t1"},
            "reason": "The user declined to answer."
        })]
    );
}

#[test]
fn enter_steers_and_cmd_enter_queues_on_the_observed_lineage() {
    let server = FakeServer::start("alpha");
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    // the journal up to the turn's start: a turn that runs
    let mut journal: Vec<_> = fixture("idle").into_iter().take(4).collect();
    let mut session: serde_json::Value = serde_json::from_str(&journal[0]).unwrap();
    session["session"]["incarnation"] = "wire-incarnation".into();
    journal[0] = session.to_string();
    server.set_journal(ID, journal);
    let mut config = ClientConfig::new("ev-desk-test").socket(server.path());
    config.list_interval = Duration::from_millis(40);
    config.discover_interval = Duration::from_millis(200);
    let mut setup = Setup::new(Arc::new(ClientSource::new(config)));
    setup.open = vec![SessionKey::new("alpha", ID)];
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 1,
        ..common::calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the running turn is live", |desk| {
        desk.feed().is_some_and(|f| {
            let snap = f.snapshot();
            snap.running
                && snap.status == ev_live::Status::Live
                && snap.lineage.as_deref() == Some("fixture-life")
        })
    });
    assert!(
        rig.center_of("Stop").is_none(),
        "the running composer remains input-only"
    );
    assert!(
        rig.center_of("Steer the running turn, or / for commands")
            .is_some()
    );

    rig.cmd('l', code::L);
    rig.type_text("change course");
    rig.enter(false);
    wait("the first input arrived", || server.commands(ID).len() == 1);
    rig.settle("the first was accepted", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
    rig.type_text("for later");
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    wait("the queued input arrived", || {
        server.commands(ID).len() >= 2
    });
    rig.settle("the queue was accepted", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
    let bodies = server.commands(ID);
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0]["type"], "input.submit");
    assert_eq!(bodies[0]["text"], "change course");
    assert_eq!(bodies[0]["mode"], "steer", "Enter steers the running turn");
    assert_eq!(bodies[0]["turn"], "t1", "steer targets the observed turn");
    let queue = &bodies[1];
    assert_eq!(queue["type"], "input.submit_plan");
    assert_eq!(queue["lineage"], "fixture-life");
    assert_eq!(queue["expected_planning"], false);
    assert_eq!(queue["input"]["expected_incarnation"], "wire-incarnation");
    assert_eq!(queue["input"]["text"], "for later");
    assert_eq!(queue["input"]["mode"], "queue");
    assert!(queue["input"].get("turn").is_none());
}
