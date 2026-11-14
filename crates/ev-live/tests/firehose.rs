//! The synthetic source as a consumer sees it.

use std::time::Duration;

use ev_live::{DirectoryUpdate, Firehose, Params, Signal, Source, SummaryChange};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

fn per_sec(count: u64, over: Duration) -> f64 {
    f64::from(u32::try_from(count).unwrap_or(u32::MAX)) / over.as_secs_f64()
}

fn params() -> Params {
    Params {
        seed: 42,
        sessions: 1000,
        summary_changes_per_sec: 2000.0,
        replay_events: 2000,
        events_per_sec: 1000.0,
    }
}

#[test]
fn summaries_are_deterministic_and_a_third_are_children() {
    let (a, b) = (Firehose::new(params()), Firehose::new(params()));
    let (sa, sb) = (a.summaries(), b.summaries());
    assert_eq!(sa, sb);
    assert_eq!(sa.len(), 1000);
    let children = sa.iter().filter(|s| s.parent.is_some()).count();
    assert!((200..=400).contains(&children), "{children} children");
    let keys: std::collections::HashSet<_> = sa.iter().map(|s| &s.key).collect();
    assert_eq!(keys.len(), 1000, "keys are unique");
    let other = Firehose::new(Params {
        seed: 43,
        ..params()
    });
    assert_ne!(other.summaries(), sa);
}

#[tokio::test(start_paused = true)]
async fn a_followed_session_replays_then_goes_live_at_its_rate() {
    let firehose = Firehose::new(params());
    let key = firehose.key(3).expect("key").clone();
    let (tx, mut rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let task = tokio::spawn(firehose.follow(key.clone(), 0, cancel.clone(), tx));

    assert_eq!(rx.recv().await.expect("batch").signals, [Signal::Connected]);
    let mut last_seq = 0;
    let mut live_at = None;
    let started = Instant::now();
    let (mut persisted_live, mut frames) = (0u64, 0u64);
    while started.elapsed() < Duration::from_millis(700) {
        let Some(batch) = rx.recv().await else { break };
        for signal in batch.signals {
            let Signal::Event(event) = signal else {
                panic!("only events follow");
            };
            if event.persisted() {
                assert_eq!(event.seq, last_seq + 1);
                last_seq = event.seq;
                persisted_live += u64::from(live_at.is_some());
            } else if event.kind == "live" {
                assert_eq!(last_seq, 2000, "the replay ended at replay_events");
                live_at = Some(Instant::now());
            } else {
                frames += 1;
            }
        }
    }
    let live = live_at.expect("a live frame");
    let rate = per_sec(persisted_live, live.elapsed());
    assert!((400.0..=1500.0).contains(&rate), "{rate} events/s live");
    assert!(frames > 0, "streamed text frames came with the events");
    assert_eq!(
        firehose.delivered(&key),
        last_seq.max(firehose.delivered(&key))
    );

    // pausing stops the events; cancelling ends the task.
    firehose.pause_live();
    tokio::time::sleep(Duration::from_millis(20)).await;
    while rx.try_recv().is_ok() {}
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(rx.try_recv().is_err(), "nothing while paused");
    cancel.cancel();
    tokio::time::timeout(Duration::from_millis(200), task)
        .await
        .expect("cancel is prompt")
        .expect("task");
}

#[tokio::test(start_paused = true)]
async fn the_directory_lists_everything_then_changes_at_its_rate() {
    let firehose = Firehose::new(params());
    let (tx, mut rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let task = tokio::spawn(firehose.watch(cancel.clone(), tx));
    // one listing per machine, together every session once.
    let mut listed = std::collections::HashSet::new();
    let mut machines = Vec::new();
    for _ in 0..3 {
        let Some(DirectoryUpdate::Listing { machine, sessions }) = rx.recv().await else {
            panic!("a listing per machine first");
        };
        assert!(sessions.iter().all(|s| s.key.machine == machine));
        listed.extend(sessions.into_iter().map(|s| s.key));
        machines.push(machine);
    }
    assert_eq!(listed.len(), 1000);
    assert_eq!(machines.len(), 3);
    let started = Instant::now();
    let mut changes = 0u64;
    while started.elapsed() < Duration::from_millis(500) {
        let Some(DirectoryUpdate::Changes(batch)) = rx.recv().await else {
            panic!("changes follow");
        };
        assert!(batch.iter().all(|c| matches!(c, SummaryChange::Upsert(_))));
        changes += u64::try_from(batch.len()).unwrap_or(0);
    }
    let rate = per_sec(changes, started.elapsed());
    assert!((1000.0..=3000.0).contains(&rate), "{rate} changes/s");
    cancel.cancel();
    tokio::time::timeout(Duration::from_millis(200), task)
        .await
        .expect("cancel is prompt")
        .expect("task");
}
