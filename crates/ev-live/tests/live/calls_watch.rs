//! The call index is kept only while someone watches it: an unwatched
//! session records no call, a watch builds the index once from the
//! transcript and keeps it, and the hub counts its watchers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_live::summary::{Call, summarize_watched};
use ev_live::{
    Batch, BoxFuture, Config, DirectoryUpdate, Folder, Hub, SessionKey, Signal, Source, Status,
    Wakes,
};
use ev_protocol::{Event, Transcript};
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

fn raw(seq: u64, kind: &str, payload: &Value) -> Event {
    let time = format!("2026-10-18T22:{:02}:{:02}+02:00", (seq / 60) % 60, seq % 60);
    let mut value = json!({"seq": seq, "time": time, "type": kind});
    value[kind.replace('.', "_")] = payload.clone();
    serde_json::from_value(value).expect("event")
}

/// The journal of `turns` turns of `per` calls each; the last turn stays
/// open when `open`.
fn journal(turns: usize, per: usize, open: bool) -> Vec<Event> {
    let mut events = vec![raw(1, "session", &json!({"id": "s", "cwd": "/w"}))];
    let mut seq = 2;
    for turn in 0..turns {
        let id = format!("t{turn}");
        events.push(raw(seq, "turn.start", &json!({ "id": id })));
        events.push(raw(
            seq + 1,
            "message",
            &json!({"role": "user", "text": "go"}),
        ));
        seq += 2;
        for n in 0..per {
            let call = format!("c{turn}-{n}");
            let name = if n % 2 == 0 { "read_file" } else { "shell" };
            let arguments = json!({"path": format!("/w/f{n}.rs"), "cwd": "/w/sub"});
            events.push(raw(
                seq,
                "message",
                &json!({"role": "assistant", "tool_calls": [{
                    "id": call, "name": name, "arguments": arguments}]}),
            ));
            events.push(raw(
                seq + 1,
                "message",
                &json!({"role": "tool", "text": "ok", "tool_call_id": call}),
            ));
            seq += 2;
        }
        if !(open && turn + 1 == turns) {
            events.push(raw(seq, "turn.end", &json!({"id": id, "status": "done"})));
            seq += 1;
        }
    }
    events
}

fn signals(events: &[Event]) -> Vec<Signal> {
    events
        .iter()
        .map(|event| Signal::Event(Box::new(event.clone())))
        .collect()
}

fn summary_of(events: &[Event]) -> ev_live::summary::SessionSummary {
    let now = chrono::DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").expect("a time");
    summarize_watched(&Transcript::from_events(events), now)
}

fn all_calls(summary: &ev_live::summary::SessionSummary) -> Vec<(String, Vec<Call>)> {
    summary
        .tools
        .iter()
        .map(|(name, _)| {
            let calls = summary.calls_of(name).expect("calls");
            (name.to_string(), calls.iter_from(0).cloned().collect())
        })
        .collect()
}

#[test]
fn an_unwatched_session_holds_no_calls_and_folding_one_records_nothing() {
    let events = journal(4, 6, false);
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events));
    let snap = folder.snapshot(Duration::ZERO);
    assert!(!snap.summary.calls_watched);
    assert!(snap.summary.calls.is_empty());
    assert!(snap.summary.calls_of("read_file").is_none());
    // the counts are there all the same
    assert_eq!(
        snap.summary
            .tools
            .iter()
            .map(|(_, n)| *n as usize)
            .sum::<usize>(),
        24
    );
    assert_eq!(folder.calls_recorded(), 0);
    // and a call folded later costs none of it
    let more = journal(5, 6, false);
    folder.apply(signals(&more[events.len()..]));
    let snap = folder.snapshot(Duration::ZERO);
    assert_eq!(snap.totals.turns, 5);
    assert_eq!(folder.calls_recorded(), 0);
}

#[test]
fn watching_builds_the_list_the_eager_version_built() {
    let events = journal(5, 7, false);
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events));
    folder.snapshot(Duration::ZERO);
    folder.watch_calls(true);
    let snap = folder.snapshot(Duration::ZERO);
    assert!(snap.summary.calls_watched);
    assert_eq!(all_calls(&snap.summary), all_calls(&summary_of(&events)));
    assert_eq!(folder.calls_recorded(), 35, "one pass, one record a call");
}

#[test]
fn a_watch_that_starts_in_a_live_turn_sees_the_calls_made_and_those_that_follow() {
    let events = journal(3, 5, true);
    // the open turn's third call is the last before the watch
    let cut = events.len() - 4;
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events[..cut]));
    folder.snapshot(Duration::ZERO);
    folder.watch_calls(true);
    let snap = folder.snapshot(Duration::ZERO);
    assert_eq!(
        all_calls(&snap.summary),
        all_calls(&summary_of(&events[..cut]))
    );
    // the rest of the turn arrives one event at a time, then it ends
    let mut all = events.clone();
    all.push(raw(
        10_000,
        "turn.end",
        &json!({"id": "t2", "status": "done"}),
    ));
    for at in cut..all.len() {
        folder.apply(signals(&all[at..=at]));
        let snap = folder.snapshot(Duration::ZERO);
        assert_eq!(
            all_calls(&snap.summary),
            all_calls(&summary_of(&all[..=at])),
            "after event {at}"
        );
    }
    let total: usize = all_calls(&folder.snapshot(Duration::ZERO).summary)
        .iter()
        .map(|(_, calls)| calls.len())
        .sum();
    assert_eq!(total, 15, "none missing, none doubled");
}

#[test]
fn unwatching_drops_the_list_and_stops_recording() {
    let events = journal(3, 4, false);
    let mut folder = Folder::new(Arc::from("s"));
    folder.watch_calls(true);
    folder.apply(signals(&events));
    assert!(folder.snapshot(Duration::ZERO).summary.calls_watched);
    let recorded = folder.calls_recorded();
    assert_eq!(recorded, 12);
    folder.watch_calls(false);
    let snap = folder.snapshot(Duration::ZERO);
    assert!(!snap.summary.calls_watched);
    assert!(snap.summary.calls.is_empty());
    folder.apply(signals(&journal(4, 4, false)[events.len()..]));
    folder.snapshot(Duration::ZERO);
    assert_eq!(folder.calls_recorded(), recorded, "nothing recorded");
    // watching again builds from the whole transcript
    folder.watch_calls(true);
    let snap = folder.snapshot(Duration::ZERO);
    assert_eq!(
        all_calls(&snap.summary),
        all_calls(&summary_of(&journal(4, 4, false)))
    );
}

struct Journal(Vec<Event>);

impl Source for Journal {
    fn follow(
        &self,
        _session: SessionKey,
        _after: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let mut all = vec![Signal::Connected];
        all.extend(signals(&self.0));
        all.push(Signal::Event(Box::new(
            serde_json::from_value(json!({"time":"2026-11-01T12:00:00Z","type":"live",
                "live":{"controller":"","status":{"activity":""},"text":""}}))
            .expect("live"),
        )));
        Box::pin(async move {
            let _ = out.send(Batch::now(all)).await;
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

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(10), "never {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn watchers_are_counted_and_the_last_to_leave_drops_the_index() {
    let hub = Hub::new(
        Arc::new(Journal(journal(3, 4, false))),
        Wakes::new(|| {}),
        Config {
            workers: 2,
            publish_interval: Duration::from_millis(2),
            ..Config::default()
        },
    );
    let key = SessionKey::new("m", "s");
    assert!(
        hub.watch_calls(&key).is_none(),
        "not open: nothing to watch"
    );
    let slot = hub.open(key.clone());
    until("live", || slot.load().status == Status::Live);
    assert!(!slot.load().summary.calls_watched);

    let first = hub.watch_calls(&key).expect("open");
    let second = hub.watch_calls(&key).expect("open");
    until("watched", || slot.load().summary.calls_watched);
    let snap = slot.load();
    assert_eq!(
        snap.summary
            .calls_of("read_file")
            .map(ev_live::summary::ToolCalls::len),
        Some(6)
    );

    drop(first);
    // the follow answers a question after it took every message sent
    // before it, and publishes each at once: a leave that dropped the
    // index would show by now
    let (tx, rx) = std::sync::mpsc::channel();
    hub.call_rows(&key, Vec::new(), move |answer| {
        let _ = tx.send(answer);
    });
    rx.recv_timeout(Duration::from_secs(10))
        .expect("an answer")
        .expect("rows");
    assert!(slot.load().summary.calls_watched, "one watcher is left");

    drop(second);
    until("unwatched", || !slot.load().summary.calls_watched);
    assert!(slot.load().summary.calls_of("read_file").is_none());
    assert_eq!(
        slot.load()
            .summary
            .tools
            .iter()
            .map(|(_, n)| n)
            .sum::<u32>(),
        12,
        "the counts stay"
    );
    hub.shutdown();
}
