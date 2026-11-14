//! The follow task: pacing, replay, loss, and cancellation, in real time.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_live::session::follow;
use ev_live::{RowBody, SessionSnap, Signal, Slot, Status, Wakes};
use ev_protocol::Event;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

const INTERVAL: Duration = Duration::from_millis(20);

struct Harness {
    tx: mpsc::Sender<Vec<Signal>>,
    slot: Slot<SessionSnap>,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

fn start() -> Harness {
    let wakes = Wakes::new(|| {});
    let slot = Slot::new(Arc::new(SessionSnap::connecting("s".into())), &wakes);
    let (tx, rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let task = tokio::spawn(follow(
        "s".into(),
        rx,
        slot.clone(),
        cancel.clone(),
        INTERVAL,
    ));
    Harness {
        tx,
        slot,
        cancel,
        task,
    }
}

fn fixture(name: &str) -> Vec<Signal> {
    let path = format!(
        "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(path)
        .expect("fixture")
        .lines()
        .map(|line| {
            let event: Event = serde_json::from_str(line).expect("event");
            Signal::Event(Box::new(event))
        })
        .collect()
}

fn frame(value: serde_json::Value) -> Signal {
    Signal::Event(Box::new(serde_json::from_value(value).expect("event")))
}

fn live() -> Signal {
    frame(json!({"seq": 0, "time": "2026-10-18T22:21:56.587848+02:00", "type": "live", "live": {}}))
}

fn delta(offset: usize) -> Signal {
    frame(
        json!({"seq": 0, "time": "2026-10-18T22:21:56.587848+02:00", "type": "text",
        "text": {"turn": "t", "offset": offset, "delta": "x"}}),
    )
}

async fn until(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "timed out: {what}"
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replay_publishes_once_at_its_live_frame() {
    let h = start();
    let mut batch = vec![Signal::Connected];
    batch.extend(fixture("multiturn"));
    h.tx.send(batch).await.expect("send");
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(
        h.slot.generation(),
        0,
        "nothing is published before the live frame"
    );
    h.tx.send(vec![live()]).await.expect("send");
    until("the live publish", || h.slot.generation() == 1).await;
    let snap = h.slot.load();
    // the journal ends with `close`, which a later live frame keeps.
    assert_eq!(snap.status, Status::Closed);
    assert_eq!((snap.seq, snap.events), (40, 40));
    assert!(snap.rows.len() > 20);
    tokio::time::sleep(INTERVAL * 3).await;
    assert_eq!(
        h.slot.generation(),
        1,
        "a quiet stream publishes nothing more"
    );
    h.cancel.cancel();
    h.task.await.expect("task");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_replay_publishes_every_50_ms() {
    let h = start();
    h.tx.send(vec![Signal::Connected]).await.expect("send");
    let events = fixture("multiturn");
    let started = Instant::now();
    for chunk in events.chunks(8) {
        tokio::time::sleep(Duration::from_millis(25)).await;
        h.tx.send(chunk.to_vec()).await.expect("send");
    }
    let took = started.elapsed();
    tokio::time::sleep(Duration::from_millis(60)).await;
    let publishes = h.slot.generation();
    let expected = u64::try_from(took.as_millis() / 50).expect("small");
    assert!(
        publishes >= expected.max(1) && publishes <= expected + 2,
        "{publishes} publishes in {took:?}"
    );
    assert_eq!(h.slot.load().status, Status::Closed, "the journal closed");
    h.cancel.cancel();
    h.task.await.expect("task");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_busy_stream_publishes_at_most_once_per_interval_and_never_lags_it() {
    let h = start();
    let mut batch = vec![Signal::Connected];
    batch.extend(fixture("multiturn")[..4].iter().cloned());
    batch.push(live());
    h.tx.send(batch).await.expect("send");
    until("live", || h.slot.generation() == 1).await;

    let started = Instant::now();
    let mut max_lag = Duration::ZERO;
    for offset in 0..200 {
        h.tx.send(vec![delta(offset)]).await.expect("send");
        tokio::time::sleep(Duration::from_millis(1)).await;
        max_lag = max_lag.max(h.slot.load().lag);
    }
    let busy = started.elapsed();
    // the last text must show within one interval of going quiet.
    until("the final stream text", || {
        let snap = h.slot.load();
        snap.rows
            .iter()
            .any(|r| matches!(&*r.body, RowBody::Stream { text } if text.len() == 200))
    })
    .await;
    let publishes = h.slot.generation() - 1;
    let most = u64::try_from(busy.as_millis() / INTERVAL.as_millis()).expect("small") + 2;
    assert!(publishes <= most, "{publishes} publishes in {busy:?}");
    assert!(
        publishes >= 3,
        "{publishes} publishes: the stream was not shown while it ran"
    );
    assert!(
        max_lag <= INTERVAL + Duration::from_millis(30),
        "lag {max_lag:?}"
    );
    h.cancel.cancel();
    h.task.await.expect("task");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_state_after_quiet_is_published_at_once() {
    let h = start();
    let mut batch = vec![Signal::Connected];
    batch.extend(fixture("multiturn")[..4].iter().cloned());
    batch.push(live());
    h.tx.send(batch).await.expect("send");
    until("live", || h.slot.generation() == 1).await;
    tokio::time::sleep(INTERVAL * 2).await;
    let sent = Instant::now();
    h.tx.send(vec![delta(0)]).await.expect("send");
    until("the leading publish", || h.slot.generation() == 2).await;
    assert!(
        sent.elapsed() < INTERVAL,
        "a quiet stream is not made to wait the interval"
    );
    h.cancel.cancel();
    h.task.await.expect("task");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_connection_shows_at_once_and_a_reset_clears_the_rows() {
    let h = start();
    let mut batch = vec![Signal::Connected];
    batch.extend(fixture("multiturn"));
    batch.push(live());
    h.tx.send(batch).await.expect("send");
    until("live", || h.slot.generation() == 1).await;
    h.tx.send(vec![Signal::Lost("socket closed".into())])
        .await
        .expect("send");
    until("lost", || matches!(h.slot.load().status, Status::Lost(_))).await;
    assert_eq!(h.slot.load().status, Status::Lost("socket closed".into()));
    assert!(
        h.slot.load().rows.len() > 20,
        "the rows stay while it reconnects"
    );

    h.tx.send(vec![Signal::Reset, Signal::Connected])
        .await
        .expect("send");
    h.tx.send(fixture("shell")).await.expect("send");
    h.tx.send(vec![live()]).await.expect("send");
    until("the replay again", || h.slot.load().status == Status::Live).await;
    let snap = h.slot.load();
    assert_eq!((snap.seq, snap.events), (10, 10));
    assert_eq!(snap.rows.len(), 7);
    h.tx.send(vec![Signal::Missing]).await.expect("send");
    until("missing", || h.slot.load().status == Status::Missing).await;
    h.cancel.cancel();
    h.task.await.expect("task");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_ends_the_task_and_a_closed_source_flushes() {
    let h = start();
    h.tx.send(vec![Signal::Connected]).await.expect("send");
    h.cancel.cancel();
    tokio::time::timeout(Duration::from_millis(200), h.task)
        .await
        .expect("cancel is prompt")
        .expect("task");

    let h = start();
    let mut batch = vec![Signal::Connected];
    batch.extend(fixture("shell"));
    h.tx.send(batch).await.expect("send");
    drop(h.tx);
    tokio::time::timeout(Duration::from_millis(500), h.task)
        .await
        .expect("a closed source ends the follow")
        .expect("task");
    assert_eq!(h.slot.load().seq, 10, "what the replay held is published");
}
