//! The follow task: pacing, replay, loss, lag, and cancellation. Every
//! test runs on tokio's paused clock, so time moves only when the test
//! sleeps and nothing depends on machine load.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ev_live::session::{CHUNK, follow};
use ev_live::{Batch, Folder, RowBody, SessionSnap, Signal, Slot, Status, Wakes};
use ev_protocol::Event;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const INTERVAL: Duration = Duration::from_millis(20);

struct Harness {
    tx: mpsc::Sender<Batch>,
    slot: Slot<SessionSnap>,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

impl Harness {
    async fn send(&self, signals: Vec<Signal>) {
        self.tx.send(Batch::now(signals)).await.expect("send");
    }

    async fn stop(self) {
        self.cancel.cancel();
        self.task.await.expect("task");
    }
}

fn start() -> Harness {
    let wakes = Wakes::new(|| {});
    let slot = Slot::new(Arc::new(SessionSnap::connecting("s".into())), &wakes);
    let (tx, rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let task = tokio::spawn(follow(
        Folder::new("s".into()),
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

/// Lets the follow task run until `check` holds; a virtual second is
/// the limit.
async fn until(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "timed out: {what}"
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// A session at its live frame, four events in (an open turn).
async fn live_session() -> Harness {
    let h = start();
    let mut batch = vec![Signal::Connected];
    batch.extend(fixture("multiturn")[..4].iter().cloned());
    batch.push(live());
    h.send(batch).await;
    until("live", || h.slot.generation() == 1).await;
    h
}

#[tokio::test(start_paused = true)]
async fn a_replay_publishes_once_at_its_live_frame() {
    let h = start();
    let mut batch = vec![Signal::Connected];
    batch.extend(fixture("multiturn"));
    h.send(batch).await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(
        h.slot.generation(),
        0,
        "nothing is published before the live frame"
    );
    h.send(vec![live()]).await;
    until("the live publish", || h.slot.generation() == 1).await;
    let snap = h.slot.load();
    assert_eq!(snap.status, Status::Live);
    // the journal ends with `close`, which the reconnect does not undo.
    assert!(snap.closed);
    assert_eq!((snap.seq, snap.events), (40, 40));
    assert!(snap.rows.len() > 20);
    tokio::time::sleep(INTERVAL * 3).await;
    assert_eq!(
        h.slot.generation(),
        1,
        "a quiet stream publishes nothing more"
    );
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_long_replay_publishes_every_50_ms() {
    let h = start();
    h.send(vec![Signal::Connected]).await;
    let events = fixture("multiturn");
    let started = Instant::now();
    for chunk in events.chunks(8) {
        tokio::time::sleep(Duration::from_millis(25)).await;
        h.send(chunk.to_vec()).await;
    }
    let took = started.elapsed();
    tokio::time::sleep(Duration::from_millis(60)).await;
    // five chunks, 25 ms apart: publishes at the 50, 100 and 150 ms marks.
    assert_eq!(took, Duration::from_millis(125));
    assert_eq!(h.slot.generation(), 3, "publishes at 50, 100 and 150 ms");
    assert!(h.slot.load().closed, "the journal closed");
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_busy_stream_publishes_at_most_once_per_interval_and_never_lags_it() {
    let h = live_session().await;
    let started = Instant::now();
    let mut max_lag = Duration::ZERO;
    for offset in 0..200 {
        h.send(vec![delta(offset)]).await;
        tokio::time::sleep(Duration::from_millis(1)).await;
        max_lag = max_lag.max(h.slot.load().lag);
    }
    let busy = started.elapsed();
    // the last text must show within one interval of going quiet.
    until("the final stream text", || {
        let snap = h.slot.load();
        snap.rows.iter().any(
            |r| matches!(&*r.body, RowBody::Text(block) if block.live && block.text.len() == 200),
        )
    })
    .await;
    let publishes = h.slot.generation() - 1;
    let most = u64::try_from(busy.as_millis() / INTERVAL.as_millis()).expect("small") + 2;
    assert!(publishes <= most, "{publishes} publishes in {busy:?}");
    assert!(
        publishes >= 3,
        "{publishes} publishes: the stream was not shown while it ran"
    );
    assert!(max_lag <= INTERVAL, "lag {max_lag:?}");
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn the_first_state_after_quiet_is_published_at_once() {
    let h = live_session().await;
    tokio::time::sleep(INTERVAL * 2).await;
    h.send(vec![delta(0)]).await;
    let sent = Instant::now();
    until("the leading publish", || h.slot.generation() == 2).await;
    assert!(
        sent.elapsed() <= Duration::from_millis(1),
        "a quiet stream is not made to wait the interval"
    );
    assert_eq!(h.slot.load().lag, Duration::ZERO);
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_keep_alive_does_not_start_the_lag_clock() {
    let h = live_session().await;
    tokio::time::sleep(INTERVAL * 2).await;
    h.send(vec![delta(0)]).await; // publishes at once
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(h.slot.generation(), 2);
    tokio::time::sleep(Duration::from_millis(3)).await;
    h.send(vec![Signal::KeepAlive]).await; // 4 ms in
    tokio::time::sleep(Duration::from_millis(2)).await;
    h.send(vec![delta(1)]).await; // 6 ms in; waits for the timer
    tokio::time::sleep(INTERVAL).await;
    assert_eq!(h.slot.generation(), 3);
    // the text arrived at 6 ms and the timer fired at 20 ms; counting
    // from the keep-alive would say 16.
    assert_eq!(h.slot.load().lag, Duration::from_millis(14));
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn time_queued_in_the_channel_counts_toward_lag() {
    let h = live_session().await;
    tokio::time::sleep(INTERVAL * 2).await;
    let arrived = Instant::now() - Duration::from_millis(100);
    h.tx.send(Batch {
        signals: vec![delta(0)],
        received: arrived,
    })
    .await
    .expect("send");
    until("the leading publish", || h.slot.generation() == 2).await;
    assert!(
        h.slot.load().lag >= Duration::from_millis(100),
        "{:?}",
        h.slot.load().lag
    );
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_lost_connection_shows_at_once_and_a_reconnect_does_not_reopen_a_closed_session() {
    let h = start();
    let mut batch = vec![Signal::Connected];
    batch.extend(fixture("multiturn"));
    batch.push(live());
    h.send(batch).await;
    until("live", || h.slot.generation() == 1).await;
    assert!(h.slot.load().closed);
    h.send(vec![Signal::Lost("socket closed".into())]).await;
    until("lost", || matches!(h.slot.load().status, Status::Lost(_))).await;
    assert_eq!(h.slot.load().status, Status::Lost("socket closed".into()));
    assert!(h.slot.load().closed, "closed is not a connection state");
    assert!(
        h.slot.load().rows.len() > 20,
        "the rows stay while it reconnects"
    );
    h.send(vec![Signal::Connected, live()]).await;
    until("live again", || h.slot.load().status == Status::Live).await;
    assert!(h.slot.load().closed, "a reconnect does not reopen it");
    h.send(vec![Signal::Missing]).await;
    until("missing", || h.slot.load().status == Status::Missing).await;
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_reset_keeps_showing_the_rows_until_the_replay_arrives() {
    let h = start();
    let mut batch = vec![Signal::Connected];
    batch.extend(fixture("multiturn"));
    batch.push(live());
    h.send(batch).await;
    until("live", || h.slot.generation() == 1).await;
    let before = h.slot.load();
    assert!(before.closed && before.rows.len() > 20);

    h.send(vec![Signal::Reset, Signal::Connected]).await;
    until("the reset shows", || h.slot.generation() == 2).await;
    let reset = h.slot.load();
    assert_eq!(reset.status, Status::Replaying);
    assert_eq!(reset.rows.len(), before.rows.len(), "no empty feed");
    assert!(
        reset.rows.iter().zip(&before.rows).all(|(a, b)| a.same(b)),
        "the very rows"
    );

    // the replay's first events publish at the next 50 ms mark: until
    // then the old rows stay.
    let replay = fixture("shell");
    h.send(replay[..3].to_vec()).await;
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert_eq!(h.slot.load().rows.len(), before.rows.len());
    h.send(replay[3..].to_vec()).await;
    h.send(vec![live()]).await;
    until("the replay again", || h.slot.load().status == Status::Live).await;
    let snap = h.slot.load();
    assert_eq!((snap.seq, snap.events), (10, 10));
    assert_eq!(snap.rows.len(), 13, "the shell fixture's rows");
    assert!(!snap.closed, "the new replay did not close it");
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_long_batch_folds_in_chunks_that_let_other_tasks_run() {
    let h = start();
    let turns = Arc::new(AtomicU64::new(0));
    let seen = Arc::clone(&turns);
    let probe = tokio::spawn(async move {
        loop {
            seen.fetch_add(1, Ordering::Relaxed);
            tokio::task::yield_now().await;
        }
    });
    let mut batch = vec![Signal::Connected];
    batch.extend(std::iter::repeat_n(Signal::KeepAlive, 4 * CHUNK));
    batch.push(live());
    h.send(batch).await;
    // no timer here: a spinning probe keeps a paused clock from moving.
    for _ in 0..10_000 {
        if h.slot.load().status == Status::Live {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(h.slot.load().status, Status::Live);
    probe.abort();
    // the chunks let the probe run between them: without a yield it
    // would run once per await of the test, a handful of times in all.
    let before = turns.load(Ordering::Relaxed);
    assert!(before >= 4, "{before} turns of another task");
    h.stop().await;
}

#[tokio::test(start_paused = true)]
async fn cancel_ends_the_task_and_a_closed_source_flushes() {
    let h = start();
    h.send(vec![Signal::Connected]).await;
    h.cancel.cancel();
    tokio::time::timeout(Duration::from_millis(200), h.task)
        .await
        .expect("cancel is prompt")
        .expect("task");

    let h = start();
    let mut batch = vec![Signal::Connected];
    batch.extend(fixture("shell"));
    h.send(batch).await;
    drop(h.tx);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(h.slot.load().seq, 10, "what the replay held is published");
    h.cancel.cancel();
    tokio::time::timeout(Duration::from_millis(200), h.task)
        .await
        .expect("cancel is prompt after the source ended too")
        .expect("task");
}

/// Real time, since the point is a snapshot that really takes long: the
/// bounds are lower bounds, which load cannot break.
#[tokio::test]
async fn a_slow_snapshot_shows_in_lag_and_in_derive() {
    const SLOW: Duration = Duration::from_millis(60);
    let mut folder = Folder::new("s".into());
    folder.slow_snapshots(SLOW);
    let wakes = Wakes::new(|| {});
    let slot = Slot::new(Arc::new(SessionSnap::connecting("s".into())), &wakes);
    let (tx, rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let task = tokio::spawn(follow(folder, rx, slot.clone(), cancel.clone(), INTERVAL));
    let mut signals = fixture("shell");
    signals.push(live());
    tx.send(Batch::now(signals)).await.expect("send");
    let started = std::time::Instant::now();
    while slot.generation() == 0 {
        assert!(started.elapsed() < Duration::from_secs(10), "no publish");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    let snap = slot.load();
    assert!(snap.derive >= SLOW, "derive {:?}", snap.derive);
    assert!(
        snap.lag >= snap.derive,
        "the clock stops after the build: lag {:?}, derive {:?}",
        snap.lag,
        snap.derive
    );
    cancel.cancel();
    task.await.expect("task");
}
