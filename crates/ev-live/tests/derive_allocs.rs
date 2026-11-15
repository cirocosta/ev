//! What deriving rows costs in allocations: a batch of 256 events of the
//! rich firehose, folded and published into a session that already holds
//! thousands of events. The row model builds rows from many small parts
//! (strings, lists, one `Arc` per row), so the count is a measure of
//! waste: a list made for each item where one serves the turn, a string
//! made twice, a name made again for each call. The perf case
//! `live.fold.batch` reports the same count with the time.
//!
//! This is its own test target, not a module of the combined binary: it
//! installs a global allocator that counts allocations, which no other
//! test may share.

use std::time::Duration;

use ev_gauge::alloc::{Counting, installed};
use ev_gauge::measure;
use ev_live::{Firehose, Folder, Params, Signal, Source};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[global_allocator]
static ALLOC: Counting = Counting;

const BATCH: usize = 256;

/// The persisted events of one firehose session, as signals.
fn replay(events: usize) -> Vec<Signal> {
    let firehose = Firehose::new(Params {
        seed: 7,
        sessions: 4,
        summary_changes_per_sec: 0.0,
        replay_events: events,
        events_per_sec: 1000.0,
        ..Params::default()
    });
    let key = firehose.key(0).expect("key").clone();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let (tx, mut rx) = mpsc::channel(8);
        let cancel = CancellationToken::new();
        let task = tokio::spawn(firehose.follow(key, 0, cancel.clone(), tx));
        let mut out = Vec::new();
        'replay: while let Some(batch) = rx.recv().await {
            for signal in batch.signals {
                let live = matches!(&signal, Signal::Event(e) if e.kind == "live");
                out.push(signal);
                if live {
                    break 'replay;
                }
            }
        }
        cancel.cancel();
        task.await.expect("task");
        out
    })
}

#[test]
fn a_batch_of_events_allocates_a_few_times_per_event() {
    assert!(installed());
    let mut signals = replay(30_000);
    // the live frame ends the replay; the rows are of persisted events.
    signals.pop();
    let rest = signals.split_off(20_000);
    let mut folder = Folder::new("s".into());
    folder.apply(vec![Signal::Connected]);
    folder.apply(signals);
    drop(folder.snapshot(Duration::ZERO));
    let (mut allocs, mut events) = (0u64, 0u64);
    let mut rest = rest.into_iter();
    loop {
        let batch: Vec<Signal> = rest.by_ref().take(BATCH).collect();
        if batch.len() < BATCH {
            break;
        }
        events += BATCH as u64;
        let (snap, sample) = measure(|| {
            folder.apply(batch);
            folder.snapshot(Duration::ZERO)
        });
        allocs += sample.allocs;
        drop(snap);
    }
    assert!(events >= 2_000, "{events} events measured");
    #[allow(clippy::cast_precision_loss)] // counts here are far below 2^52
    let per_event = allocs as f64 / events as f64;
    // 6.75 before the waste was taken out, 4.93 after.
    assert!(
        per_event < 5.5,
        "{per_event:.2} allocations per event over {events} events"
    );
}
