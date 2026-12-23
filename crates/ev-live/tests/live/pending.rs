//! Inputs that have not run yet, and removing them: the snapshot shows
//! what this client sent (sending, then recorded), `Command::Discard`
//! reaches the server without claiming control, and the row goes only
//! when the server's `discard` event arrives. Through a real hub and the
//! production source against a fake server.

use crate::fake_server;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_live::{
    ClientConfig, ClientSource, Command, Config, Hub, Outcome, RequestId, SessionKey, SessionSnap,
    Slot, Source, Status, SubmitMode, Wakes,
};
use fake_server::FakeServer;
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(10);

fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < WAIT, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn line(seq: usize, kind: &str, payload: &Value) -> String {
    json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind, kind: payload}).to_string()
}

struct Rig {
    server: FakeServer,
    hub: Hub,
    key: SessionKey,
    slot: Slot<SessionSnap>,
    /// The `seq` of the last journal line.
    seq: std::cell::Cell<usize>,
}

fn rig() -> Rig {
    let server = FakeServer::start("local");
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    server.set_journal(
        "s1",
        vec![
            line(
                1,
                "session",
                &json!({"id": "s1", "cwd": "/w", "incarnation":"first"}),
            ),
            line(2, "turn.start", &json!({"id": "t1"})),
            line(
                3,
                "message",
                &json!({"role": "user", "text": "go", "input": "first"}),
            ),
        ],
    );
    server.set_sessions(&[fake_server::session(
        "s1",
        "one",
        "running",
        "2026-10-18T10:00:00Z",
    )]);
    let mut config = ClientConfig::new("test-client").socket(server.path());
    config.list_interval = Duration::from_millis(40);
    config.discover_interval = Duration::from_millis(200);
    let source = Arc::new(ClientSource::new(config));
    let hub = Hub::new(
        source as Arc<dyn Source>,
        Wakes::new(|| {}),
        Config {
            workers: 2,
            client: "test-client".into(),
            shutdown_grace: Duration::from_millis(500),
            ..Config::default()
        },
    );
    let key = SessionKey::new("local", "s1");
    let slot = hub.open(key.clone());
    wait_for("the session is live", || slot.load().status == Status::Live);
    Rig {
        server,
        hub,
        key,
        slot,
        seq: std::cell::Cell::new(3),
    }
}

impl Rig {
    fn submit(&self, id: &str, text: &str, mode: SubmitMode) -> RequestId {
        self.hub.request(
            &self.key,
            Command::Submit {
                text: text.into(),
                id: id.into(),
                mode,
                attachments: Vec::new(),
                take_control: false,
            },
        )
    }

    fn outcome(&self, id: RequestId) -> Outcome {
        let requests = self.hub.requests();
        wait_for("an outcome", || {
            requests
                .load()
                .outcome(&self.key, id)
                .is_some_and(|o| *o != Outcome::Pending)
        });
        requests.load().outcome(&self.key, id).cloned().unwrap()
    }

    fn record(&self, kind: &str, payload: &Value) {
        let seq = self.seq.get() + 1;
        self.seq.set(seq);
        self.server.push("s1", &line(seq, kind, payload));
    }

    fn pending(&self) -> Vec<(String, bool, bool, bool)> {
        self.slot
            .load()
            .pending
            .iter()
            .map(|p| (p.id.to_string(), p.mine, p.recorded, p.removing))
            .collect()
    }
}

#[test]
fn a_submitted_input_shows_as_sending_then_recorded_and_mine() {
    let rig = rig();
    let id = rig.submit("in1", "write the tests\nand the docs", SubmitMode::Queue);
    assert_eq!(rig.outcome(id), Outcome::Accepted);
    wait_for("the sending row", || {
        rig.pending() == [("in1".into(), true, false, false)]
    });
    assert_eq!(
        &*rig.slot.load().pending[0].text,
        "write the tests\nand the docs"
    );
    assert_eq!(rig.slot.load().pending[0].mode, SubmitMode::Queue);

    rig.record(
        "input",
        &json!({"id": "in1", "text": "write the tests\nand the docs", "mode": "queue"}),
    );
    wait_for("the recorded row", || {
        rig.pending() == [("in1".into(), true, true, false)]
    });
    // another client's input is recorded and not ours.
    rig.record(
        "input",
        &json!({"id": "theirs", "text": "from elsewhere", "mode": "steer"}),
    );
    wait_for("both rows", || rig.pending().len() == 2);
    let theirs = rig.slot.load().pending[1].clone();
    assert!(!theirs.mine && theirs.recorded);
    assert_eq!(theirs.mode, SubmitMode::Steer);
    rig.hub.close(&rig.key);
}

#[test]
fn a_failed_submit_leaves_no_row() {
    let rig = rig();
    rig.server
        .fault([fake_server::Fault::Refuse(400, "invalid")]);
    let id = rig.submit("bad", "nope", SubmitMode::Queue);
    assert!(matches!(rig.outcome(id), Outcome::Failed(_)));
    wait_for("no row", || rig.pending().is_empty());
}

#[test]
fn a_discard_waits_for_the_event_and_claims_nothing() {
    let rig = rig();
    rig.record(
        "input",
        &json!({"id": "q1", "text": "later", "mode": "queue"}),
    );
    wait_for("the queued row", || {
        rig.pending() == [("q1".into(), false, true, false)]
    });
    let before = rig.server.commands("s1").len();
    let id = rig
        .hub
        .request(&rig.key, Command::Discard { input: "q1".into() });
    assert_eq!(rig.outcome(id), Outcome::Accepted);
    // the server took it; the row stays until its event arrives.
    wait_for("removing", || {
        rig.pending() == [("q1".into(), false, true, true)]
    });
    let commands = rig.server.commands("s1");
    assert_eq!(commands.len(), before + 1);
    assert_eq!(commands[before]["type"], "input.discard");
    assert_eq!(commands[before]["input"], "q1");
    assert!(
        commands.iter().all(|c| c["type"] != "control.claim"),
        "a discard never claims control"
    );
    // a second discard of the same input is refused at once.
    let again = rig
        .hub
        .request(&rig.key, Command::Discard { input: "q1".into() });
    assert!(matches!(rig.outcome(again), Outcome::Failed(_)));
    assert_eq!(rig.server.commands("s1").len(), before + 1);

    rig.record("discard", &json!({"input": "q1"}));
    wait_for("the row is gone", || rig.pending().is_empty());
}

#[test]
fn a_discard_of_an_input_not_recorded_is_refused_locally() {
    let rig = rig();
    let sent = rig.submit("in2", "still sending", SubmitMode::Queue);
    assert_eq!(rig.outcome(sent), Outcome::Accepted);
    wait_for("the sending row", || rig.pending().len() == 1);
    let before = rig.server.commands("s1").len();
    let id = rig.hub.request(
        &rig.key,
        Command::Discard {
            input: "in2".into(),
        },
    );
    let Outcome::Failed(error) = rig.outcome(id) else {
        panic!("refused");
    };
    assert!(error.to_string().contains("not recorded"), "{error}");
    let unknown = rig.hub.request(
        &rig.key,
        Command::Discard {
            input: "zzz".into(),
        },
    );
    assert!(matches!(rig.outcome(unknown), Outcome::Failed(_)));
    assert_eq!(rig.server.commands("s1").len(), before, "nothing was sent");
}

#[test]
fn another_clients_control_fails_a_discard_and_the_row_stays() {
    let rig = rig();
    rig.record(
        "input",
        &json!({"id": "q1", "text": "later", "mode": "queue"}),
    );
    wait_for("the queued row", || rig.pending().len() == 1);
    rig.server.set_controller("s1", "someone-else");
    let id = rig
        .hub
        .request(&rig.key, Command::Discard { input: "q1".into() });
    let Outcome::Failed(error) = rig.outcome(id) else {
        panic!("refused");
    };
    assert!(error.is_not_controller());
    assert_eq!(
        rig.server.controller("s1"),
        "someone-else",
        "nothing claimed"
    );
    wait_for("the row stays, not removing", || {
        rig.pending() == [("q1".into(), false, true, false)]
    });
}

#[test]
fn a_long_input_is_cut_to_its_first_lines() {
    let rig = rig();
    let text = "one\ntwo\nthree\nfour\nfive";
    rig.record("input", &json!({"id": "q1", "text": text, "mode": "queue"}));
    wait_for("the row", || rig.pending().len() == 1);
    assert_eq!(&*rig.slot.load().pending[0].text, "one\ntwo\nthree...");
}

#[test]
fn a_queued_input_the_assistant_wrote_says_so() {
    let rig = rig();
    let from = format!("delegated/{}/{}", "a".repeat(32), "b".repeat(32));
    rig.record(
        "input",
        &json!({"id": "theirs", "text": "report what is left", "mode": "queue", "from": from}),
    );
    wait_for("the queued row", || rig.pending().len() == 1);
    assert_eq!(
        &*rig.slot.load().pending[0].text,
        "From the assistant: report what is left"
    );
}

#[test]
fn a_queued_scheduled_run_says_so() {
    let rig = rig();
    rig.record(
        "input",
        &json!({"id": "run", "text": "check the build", "mode": "queue", "from": "schedule"}),
    );
    wait_for("the queued row", || rig.pending().len() == 1);
    assert_eq!(
        &*rig.slot.load().pending[0].text,
        "Scheduled run: check the build"
    );
}
