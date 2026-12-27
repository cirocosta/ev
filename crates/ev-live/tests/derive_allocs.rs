//! What deriving rows costs in allocations: a batch of 256 events of the
//! default firehose, folded and published into a session that already holds
//! thousands of events. The row model builds rows from many small parts
//! (strings, lists, one `Arc` per row), so the count is a measure of
//! waste: a list made for each item where one serves the turn, a string
//! made twice, a name made again for each call. The perf case
//! `live.fold.batch` reports the same count with the time.
//!
//! This is its own test target, not a module of the combined binary: it
//! installs a global allocator that counts allocations, which no other
//! test may share.

use std::sync::Arc;
use std::time::Duration;

use ev_gauge::alloc::{Counting, installed};
use ev_gauge::measure;
use ev_live::directory::{Directory, Filter, SessionStatus, Summary};
use ev_live::{Firehose, Folder, Params, RowBody, SessionKey, SessionSnap, Signal, Source};
use serde_json::{Value, json};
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
    // Skipping both JSON decoders for plain shell output took the
    // average from 4.99 to 4.43 allocations per event.
    assert!(
        per_event < 4.8,
        "{per_event:.2} allocations per event over {events} events"
    );
}

fn events() -> impl FnMut(&str, Value) -> Signal {
    let mut seq = 0;
    move |kind, payload| {
        seq += 1;
        let mut value = json!({"seq":seq,"time":"2026-11-01T12:00:00Z","type":kind});
        value[kind.replace('.', "_")] = payload;
        Signal::Event(Box::new(serde_json::from_value(value).unwrap()))
    }
}

#[test]
fn publishing_a_batch_of_calls_shares_the_group_heading() {
    assert!(installed());
    let mut folder = Folder::new("s".into());
    let mut event = events();
    folder.apply([
        event("session", json!({"id":"s","cwd":"/work"})),
        event("turn.start", json!({"id":"t"})),
    ]);
    let mut call = |i: usize| {
        event(
            "message",
            json!({"role":"assistant","tool_calls":[
                {"id":format!("c{i}"),"name":"shell","arguments":{"command":"true"}}
            ]}),
        )
    };
    folder.apply([call(0), call(1)]);
    let before = folder.snapshot(Duration::ZERO);
    folder.apply((2..BATCH + 2).map(call));
    let (after, sample) = measure(|| folder.snapshot(Duration::ZERO));
    let calls = |snap: &SessionSnap| {
        snap.rows.iter().find_map(|row| match &*row.body {
            RowBody::Group(head) => Some(head.calls),
            _ => None,
        })
    };
    assert_eq!(calls(&before), Some(2));
    assert_eq!(calls(&after), Some(u32::try_from(BATCH + 2).unwrap()));
    // Refreshing the heading after each call took 2,130 allocations.
    // One refresh for the batch takes 1,365.
    assert!(sample.allocs < 1600, "{} allocations", sample.allocs);
}

#[test]
fn a_unicode_query_does_not_copy_ascii_titles_or_machine_names() {
    assert!(installed());
    let machine: Arc<str> = "alpha".into();
    let mut directory = Directory::new();
    let listing: Vec<_> = (0..1000)
        .map(|n| Summary {
            incarnation: None,
            key: SessionKey::new(&machine, &n.to_string()),
            title: if n == 0 {
                "CAFÉ workspace"
            } else {
                "ASCII workspace"
            }
            .into(),
            status: SessionStatus::Idle,
            updated_ms: n,
            parent: None,
            depth: 0,
            cwd: "".into(),
            activity: "".into(),
            last_turn: None,
            extra: None,
        })
        .collect();
    directory.relist(&machine, &listing);
    drop(directory.snapshot());
    let (snap, sample) = measure(|| {
        directory.set_filter(Filter {
            query: "É".into(),
            ..Filter::default()
        });
        directory.snapshot()
    });
    assert_eq!(snap.shown.len(), 1);
    assert_eq!(&*snap.shown.get(0).unwrap().summary.title, "CAFÉ workspace");
    eprintln!(
        "filtering 1,000 titles for É: {} allocations",
        sample.allocs
    );
    assert!(sample.allocs < 100, "{} allocations", sample.allocs);
}

#[test]
fn a_quiet_poll_does_not_allocate_with_the_process_history() {
    assert!(installed());
    let mut medians = Vec::new();
    for history in [64, 512, 4096] {
        let mut event = events();
        let mut folder = Folder::new("s".into());
        let call = |id: &str, arguments: Value| json!({"role":"assistant","tool_calls":[{"id":id,"name":"shell","arguments":arguments}]});
        let output = |id: &str| {
            let state = json!({"id":"sh","running":true,"output":""});
            json!({"role":"tool","tool_call_id":id,"text":state.to_string()})
        };
        folder.apply([
            event("session", json!({"id":"s","cwd":"/work"})),
            event("turn.start", json!({"id":"origin"})),
            event(
                "message",
                call("run", json!({"action":"run","command":"sleep 1"})),
            ),
            event("message", output("run")),
            event("turn.end", json!({"id":"origin","status":"done"})),
            event("turn.start", json!({"id":"history"})),
        ]);
        let mut poll = |folder: &mut Folder, n: usize| {
            let id = format!("poll-{n}");
            folder.apply([
                event("message", call(&id, json!({"action":"poll","id":"sh"}))),
                event("message", output(&id)),
            ]);
        };
        for n in 0..history {
            poll(&mut folder, n);
        }
        folder.apply([
            event("turn.end", json!({"id":"history","status":"done"})),
            event("turn.start", json!({"id":"comparison"})),
        ]);
        let mut snap = folder.snapshot(Duration::ZERO);
        let mut samples = Vec::with_capacity(9);
        for n in history..history + 9 {
            let id = format!("poll-{n}");
            folder.apply([
                event("message", call(&id, json!({"action":"poll","id":"sh"}))),
                event("message", output(&id)),
            ]);
            let (new, sample) = measure(|| folder.snapshot(Duration::ZERO));
            let originals = new.rows.iter().find_map(|r| match &*r.body {
                RowBody::Originals(head) => Some(head.count as usize),
                _ => None,
            });
            assert_eq!(originals, Some(n + 2));
            drop(std::mem::replace(&mut snap, new));
            samples.push((sample.alloc_bytes, sample.nanos));
        }
        samples.sort_unstable();
        let bytes = samples[samples.len() / 2].0;
        samples.sort_unstable_by_key(|sample| sample.1);
        let time = samples[samples.len() / 2].1;
        eprintln!("after {history:4} quiet polls: {bytes} allocation bytes, {time} ns median");
        medians.push(bytes);
    }
    assert!(medians[2] < medians[0] + 8192, "{medians:?}");
}
