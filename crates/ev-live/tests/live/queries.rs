//! Questions a snapshot cannot hold: the whole prompt of a turn, asked of
//! a followed session through the hub and answered on the runtime.

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use ev_live::{
    Batch, BoxFuture, Config, DirectoryUpdate, Hub, RequestError, RowBody, RowId, SessionKey,
    Signal, Source, Status, TurnPrompt, Wakes,
};
use ev_protocol::Event;
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

fn raw(seq: u64, kind: &str, payload: Value) -> Event {
    let mut event =
        json!({"seq":seq,"time":format!("2026-11-01T12:00:{:02}Z", seq % 60),"type":kind});
    event[kind.replace('.', "_")] = payload;
    serde_json::from_value(event).expect("event")
}

/// A source whose sessions replay a fixed journal, then stay live.
struct Journals(Vec<Event>);

impl Source for Journals {
    fn follow(
        &self,
        _session: SessionKey,
        _after: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let mut signals = vec![Signal::Connected];
        signals.extend(self.0.iter().map(|e| Signal::Event(Box::new(e.clone()))));
        signals.push(Signal::Event(Box::new(
            serde_json::from_value(json!({"time":"2026-11-01T12:00:00Z","type":"live",
                "live":{"controller":"","status":{"activity":""},"text":""}}))
            .expect("live"),
        )));
        Box::pin(async move {
            let _ = out.send(Batch::now(signals)).await;
            cancel.cancelled().await;
        })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _out = out;
            cancel.cancelled().await;
        })
    }
}

fn journal() -> Vec<Event> {
    let long = "x".repeat(300);
    vec![
        raw(1, "session", json!({"id":"s","cwd":"/w"})),
        raw(2, "turn.start", json!({"id":"t1"})),
        raw(
            3,
            "prompt",
            json!({"turn":"t1","instructions":"Be brief.\nUse tools.","scope":"system",
                "tools":[{"name":"shell"}]}),
        ),
        raw(
            4,
            "message",
            json!({"role":"user","text":format!("first line\n{long}")}),
        ),
        raw(5, "message", json!({"role":"assistant","text":"ok"})),
        raw(6, "message", json!({"role":"user","text":"and also this"})),
        raw(7, "turn.end", json!({"id":"t1","status":"done"})),
        raw(8, "turn.start", json!({"id":"t2"})),
        raw(9, "message", json!({"role":"user","text":"second"})),
    ]
}

fn hub(events: Vec<Event>) -> Hub {
    Hub::new(
        Arc::new(Journals(events)),
        Wakes::new(|| {}),
        Config {
            workers: 2,
            publish_interval: Duration::from_millis(2),
            ..Config::default()
        },
    )
}

fn live(hub: &Hub, key: &SessionKey) -> Arc<ev_live::SessionSnap> {
    let slot = hub.open(key.clone());
    let start = std::time::Instant::now();
    while slot.load().status != Status::Live {
        assert!(start.elapsed() < Duration::from_secs(10), "never live");
        std::thread::sleep(Duration::from_millis(2));
    }
    slot.load()
}

fn turn_rows(snap: &ev_live::SessionSnap) -> Vec<RowId> {
    snap.rows
        .iter()
        .filter(|r| matches!(&*r.body, RowBody::Turn(_)))
        .map(|r| r.id)
        .collect()
}

fn ask(hub: &Hub, key: &SessionKey, row: RowId) -> (Result<TurnPrompt, RequestError>, String) {
    let (tx, rx) = mpsc::channel();
    let caller = std::thread::current().id();
    hub.turn_prompt(key, row, move |answer| {
        let name = std::thread::current().name().unwrap_or_default().to_owned();
        assert_ne!(std::thread::current().id(), caller, "never the caller's");
        let _ = tx.send((answer, name));
    });
    rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
}

#[test]
fn a_turns_prompt_is_whole_and_comes_from_the_runtime() {
    let hub = hub(journal());
    let key = SessionKey::new("m", "s");
    let snap = live(&hub, &key);
    let turns = turn_rows(&snap);
    assert_eq!(turns.len(), 2);

    let (answer, thread) = ask(&hub, &key, turns[0]);
    assert_eq!(thread, "ev-live", "computed on the runtime");
    let prompt = answer.expect("the first turn's prompt");
    assert_eq!(prompt.number, 1);
    assert!(
        prompt.prompt.starts_with("first line\nxxx"),
        "{:?}",
        prompt.prompt
    );
    assert_eq!(prompt.prompt.len(), "first line\n".len() + 300, "not cut");
    assert_eq!(prompt.steered, ["and also this"]);
    assert_eq!(prompt.revisions.len(), 1);
    assert_eq!(&*prompt.revisions[0].instructions, "Be brief.\nUse tools.");
    assert!(prompt.revisions[0].tools.contains("\"shell\""));
    assert!(prompt.sources.starts_with("Instruction files"));

    // cannot reconstruct it.
    let (answer, _) = ask(&hub, &key, turns[1]);
    let second = answer.expect("the second turn answers too");
    assert_eq!(second.number, 2);
    // an unchanged prompt is recorded once, by the turn before: the
    // second turn's range opens with that record.
    assert_eq!(second.revisions.len(), 1);
    assert_eq!(second.revisions[0].seq, 3);
    assert_eq!(second.prompt, "second");
    assert_eq!(second.steered, Vec::<String>::new());
    hub.shutdown();
}

#[test]
fn a_question_that_cannot_be_answered_says_why() {
    let hub = hub(journal());
    let key = SessionKey::new("m", "s");
    let snap = live(&hub, &key);
    let row = snap
        .rows
        .iter()
        .find(|r| !matches!(&*r.body, RowBody::Turn(_)))
        .map(|r| r.id)
        .expect("a row that is not a turn");
    let (answer, _) = ask(&hub, &key, row);
    assert_eq!(answer.unwrap_err().to_string(), "that row is not a turn");
    let (answer, _) = ask(&hub, &SessionKey::new("m", "other"), row);
    assert_eq!(answer.unwrap_err().to_string(), "the session is not open");
    // a follow that goes away answers too, from the runtime.
    hub.close(&key);
    let (answer, _) = ask(&hub, &key, row);
    assert!(answer.is_err());
    hub.shutdown();
}

fn fixture(name: &str) -> Vec<Event> {
    let path = format!(
        "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(path)
        .expect("fixture")
        .lines()
        .map(|line| serde_json::from_str(line).expect("event"))
        .collect()
}

fn transcript_of(
    hub: &Hub,
    key: &SessionKey,
    row: RowId,
) -> Result<ev_live::ShellTranscript, RequestError> {
    let (tx, rx) = mpsc::channel();
    hub.shell_transcript(key, row, move |answer| {
        let _ = tx.send(answer);
    });
    rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
}

#[test]
fn a_shell_transcript_is_the_command_with_every_recorded_observation() {
    let hub = hub(fixture("continuous-shell"));
    let key = SessionKey::new("m", "s");
    let snap = live(&hub, &key);
    // the call that started the process is the first `Tool` row with a
    // surface; its transcript is the command and every observation.
    let started = snap
        .rows
        .iter()
        .find_map(|r| match &*r.body {
            RowBody::Tool(t) if t.process.is_some() => Some(r.id),
            _ => None,
        })
        .expect("the call that started a process");
    let copy = transcript_of(&hub, &key, started).expect("a transcript");
    assert_eq!(copy.command, "cargo test -p terminal-study -- --nocapture");
    assert!(
        copy.transcript
            .starts_with("$ cargo test -p terminal-study -- --nocapture\n   Compiling")
    );
    assert!(copy.transcript.contains("test synthetic::case_15 ... ok"));
    assert!(copy.transcript.contains("scroll_anchor ... FAILED"));
    // the original result is that call's own text, not the process's.
    let original = copy.result.expect("the call has a result");
    assert!(original.contains("Compiling terminal-study"));
    assert!(!original.contains("case_15"));
    assert!(copy.arguments.contains("\"action\": \"run\""));

    // a row that is not a call says so.
    let turn = snap
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Turn(_)))
        .map(|r| r.id)
        .unwrap();
    assert_eq!(
        transcript_of(&hub, &key, turn).unwrap_err().to_string(),
        "that row is not a call"
    );
    hub.shutdown();
}
