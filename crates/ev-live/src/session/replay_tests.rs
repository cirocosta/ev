use super::*;
use crate::slot::Wakes;
use crate::timeline::control::held_replay;
use crate::timeline::{ReplayGate, hold_replay};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

const INPUT: &str = "0123456789abcdef0123456789abcdef";
const TEXT: &str = "while replaying";
const TIME: &str = "2026-10-18T22:10:00+02:00";
const FIRST: u64 = CHUNK as u64 - 1;
const LAST: u64 = 3 * CHUNK as u64;

fn frame(value: Value) -> Signal {
    Signal::Event(Box::new(serde_json::from_value(value).unwrap()))
}

fn replay() -> Vec<Signal> {
    let mut signals = vec![Signal::Connected];
    signals.extend(
        include_str!("../../../ev-protocol/tests/fixtures/timed.jsonl")
            .lines()
            .map(|line| Signal::Event(Box::new(serde_json::from_str(line).unwrap()))),
    );
    for seq in signals.len() as u64..LAST {
        signals.push(frame(json!({
            "seq":seq, "time":TIME, "type":"meta", "meta":{"title":"Replay fixture"}
        })));
    }
    signals.push(frame(json!({
        "seq":LAST, "time":TIME, "type":"input",
        "input":{"id":INPUT,"text":TEXT,"mode":"queue"}
    })));
    signals.push(frame(json!({"time":TIME,"type":"live","live":{}})));
    signals
}

fn delivery() -> [Signal; 2] {
    [
        frame(json!({
            "seq":LAST+1,"time":TIME,"type":"turn.start",
            "turn_start":{"id":"223344556677889900aabbccddeeff00"}
        })),
        frame(json!({
            "seq":LAST+2,"time":TIME,"type":"message",
            "message":{"role":"user","text":TEXT,"input":INPUT}
        })),
    ]
}

struct HeldFollow {
    gate: Arc<ReplayGate>,
    locals: UnboundedSender<Local>,
    slot: Slot<SessionSnap>,
    cancel: CancellationToken,
    task: JoinHandle<()>,
    source: mpsc::Sender<Batch>,
}

impl HeldFollow {
    async fn start(folder: Folder, signals: &[Signal], single_chunks: bool) -> Self {
        let key = Arc::clone(&folder.id);
        let gate = hold_replay(&key);
        let slot = Slot::new(
            Arc::new(SessionSnap::connecting(Arc::clone(&key))),
            &Wakes::new(|| {}),
        );
        let (source, batches) = mpsc::channel(8);
        let size = if single_chunks { CHUNK } else { 2 * CHUNK };
        for chunk in signals.chunks(size) {
            source.try_send(Batch::now(chunk.to_vec())).unwrap();
        }
        let (locals, received) = mpsc::unbounded_channel();
        let cancel = CancellationToken::new();
        let task = tokio::spawn(follow_counting(
            folder,
            batches,
            (locals.clone(), received),
            slot.clone(),
            cancel.clone(),
            FollowEnv {
                interval: Duration::from_millis(20),
                yields: Arc::default(),
                children: ChildHandle::none(),
                timeline_controls: mpsc::unbounded_channel().1,
                replay_gate: Some(held_replay(&key).unwrap()),
            },
        ));
        wait(gate.entered()).await;
        Self {
            gate,
            locals,
            slot,
            cancel,
            task,
            source,
        }
    }

    async fn snapshot(&self, matches: impl Fn(&SessionSnap) -> bool) -> Arc<SessionSnap> {
        wait(async {
            loop {
                let (snap, seen) = self.slot.load_with_generation();
                if matches(&snap) {
                    return snap;
                }
                self.slot.changed(seen).await;
            }
        })
        .await
    }

    async fn stop(self) {
        self.cancel.cancel();
        wait(self.task).await.unwrap();
    }
}

async fn wait<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(1), future)
        .await
        .expect("follow work timed out")
}

async fn query_and_echo_at_the_first_boundary(single_chunks: bool) {
    let id = if single_chunks {
        "single chunks"
    } else {
        "long batch"
    };
    let signals = replay();
    // leave all history chunks ready, withhold the durable input and live
    // marker until the optimistic publication has been observed.
    let (history, confirmation) = signals.split_at(3 * CHUNK);
    let follow = HeldFollow::start(Folder::new(id.into()), history, single_chunks).await;
    let admitted = Instant::now();
    follow
        .locals
        .send(Local::Sent {
            id: INPUT.into(),
            text: TEXT.into(),
            mode: SubmitMode::Queue,
        })
        .unwrap();
    let (reply, answered) = oneshot::channel();
    let snapshot = follow.slot.clone();
    follow
        .locals
        .send(Local::Ask(Box::new(move |folder| {
            let own = folder.own.iter().any(|own| &*own.id == INPUT);
            let seq = folder.transcript().state.last_seq;
            let _ = reply.send((seq, own, snapshot.load(), admitted.elapsed()));
        })))
        .unwrap();

    assert_eq!(follow.slot.generation(), 0);
    follow.gate.release();
    let (at, our_input, before_echo, reply_age) = wait(answered).await.unwrap();
    assert_eq!(at, FIRST, "query ran after another source chunk in {id}");
    assert!(our_input, "the query must see the preceding local submit");
    assert!(reply_age < REPLAY_INTERVAL);
    assert!(
        before_echo.pending.is_empty(),
        "the submit published eagerly"
    );
    tokio::time::advance(REPLAY_INTERVAL.saturating_sub(Duration::from_millis(1))).await;
    assert!(follow.slot.load().pending.is_empty());
    let echo = follow.snapshot(|snap| !snap.pending.is_empty()).await;
    let echo_age = admitted.elapsed();
    eprintln!(
        "{id}: query seq {at}, query age {reply_age:?}, echo seq {}, echo age {echo_age:?}",
        echo.seq
    );
    assert!(echo_age >= REPLAY_INTERVAL);
    assert_eq!(echo.status, Status::Replaying);
    assert!((FIRST..LAST).contains(&echo.seq));
    assert_eq!(echo.pending.len(), 1);
    assert_eq!(&*echo.pending[0].id, INPUT);
    assert!(echo.pending[0].mine && !echo.pending[0].recorded);

    follow
        .source
        .send(Batch::now(confirmation.to_vec()))
        .await
        .unwrap();
    let recorded = follow.snapshot(|snap| snap.seq == LAST).await;
    assert_eq!(recorded.status, Status::Live);
    assert_eq!(recorded.pending.len(), 1);
    assert_eq!(&*recorded.pending[0].id, INPUT);
    assert!(recorded.pending[0].mine && recorded.pending[0].recorded);

    let delivery = delivery();
    follow
        .source
        .send(Batch::now(delivery.to_vec()))
        .await
        .unwrap();
    let actual = follow.snapshot(|snap| snap.seq == LAST + 2).await;
    assert!(actual.pending.is_empty());
    let delivered = actual.rows.iter().filter(
        |row| matches!(&*row.body, crate::row::RowBody::Text(block) if &*block.text == TEXT),
    );
    assert_eq!(delivered.count(), 1);

    let mut reference = Folder::new(id.into());
    reference.sent(INPUT, TEXT, SubmitMode::Queue);
    reference.apply(signals.into_iter().chain(delivery));
    let expected = reference.snapshot(Duration::ZERO);
    assert_eq!((actual.seq, actual.events), (expected.seq, expected.events));
    assert_eq!(actual.title, expected.title);
    assert!(
        actual
            .rows
            .iter()
            .map(|row| (row.id, row.body.as_ref()))
            .eq(expected.rows.iter().map(|row| (row.id, row.body.as_ref())))
    );
    assert_eq!(actual.pending, expected.pending);
    follow.stop().await;
}

#[tokio::test(start_paused = true)]
async fn locals_run_inside_a_long_replay_batch() {
    query_and_echo_at_the_first_boundary(false).await;
}

#[tokio::test(start_paused = true)]
async fn locals_run_between_ready_single_chunk_batches() {
    query_and_echo_at_the_first_boundary(true).await;
}

#[tokio::test(start_paused = true)]
async fn queued_locals_leave_source_a_turn_and_stop_on_cancel() {
    let follow = HeldFollow::start(Folder::new("local flood".into()), &replay(), true).await;
    let (events, mut callbacks) = mpsc::unbounded_channel();
    let cancellation = 2 * LOCALS_PER_CHUNK + 1;
    for index in 0..4 * LOCALS_PER_CHUNK {
        let (events, cancel, slot) = (events.clone(), follow.cancel.clone(), follow.slot.clone());
        follow
            .locals
            .send(Local::Ask(Box::new(move |folder| {
                let seq = folder.transcript().state.last_seq;
                let _ = events.send((index, seq, slot.generation()));
                if index == cancellation {
                    cancel.cancel();
                }
            })))
            .unwrap();
    }
    drop(events);
    follow.gate.release();
    for expected in 0..=cancellation {
        let (index, seq, generation) = wait(callbacks.recv()).await.unwrap();
        assert_eq!(index, expected);
        assert_eq!(seq, FIRST + (index / LOCALS_PER_CHUNK * CHUNK) as u64);
        assert_eq!(generation, 0, "replay publication is still paced");
    }
    wait(follow.task).await.unwrap();
    assert!(
        wait(callbacks.recv()).await.is_none(),
        "a local ran after cancellation"
    );
}

/// One fold batch holding an early voice correction and a save (#1940):
/// the row shows the corrected words, the edit total is a full fold's,
/// and the saves before the correction are not walked again.
#[test]
fn a_batch_with_an_early_correction_and_a_save_rewinds_no_saves() {
    let utterance = |seq: u64, text: &str| {
        frame(json!({"seq": seq, "time": TIME, "type": "voice", "voice": {
            "action": "utterance", "room": "r", "generation": 1,
            "utterance_id": "1", "role": "user", "text": text}}))
    };
    let save = |seq: u64| {
        frame(
            json!({"seq": seq, "time": TIME, "type": "file.edit", "file_edit": {
            "client": "ev-desk-1", "edit": {"path": "/w/a.rs", "added": 1, "removed": 0,
            "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}}),
        )
    };
    let mut folder = Folder::new("s".into());
    let mut signals = vec![
        Signal::Connected,
        frame(
            json!({"seq": 1, "time": TIME, "type": "session", "session": {"id": "s", "cwd": "/w"}}),
        ),
        frame(json!({"seq": 2, "time": TIME, "type": "turn.start", "turn_start": {"id": "t1"}})),
        frame(
            json!({"seq": 3, "time": TIME, "type": "message", "message": {"role": "user", "text": "go"}}),
        ),
        frame(
            json!({"seq": 4, "time": TIME, "type": "turn.end", "turn_end": {"id": "t1", "status": "done"}}),
        ),
        utterance(5, "yeah"),
    ];
    let saves = 2_000;
    signals.extend((0..saves).map(|n| save(6 + n)));
    signals.push(frame(json!({"time": TIME, "type": "live", "live": {}})));
    folder.apply(signals);
    let before = folder.snapshot(Duration::ZERO);
    assert_eq!(before.summary.edits.added, saves);
    let walked = folder.summarizer.walked();

    // one batch: the early utterance revised, and one more save
    folder.apply([utterance(6 + saves, "yeah, that one"), save(7 + saves)]);
    let after = folder.snapshot(Duration::ZERO);
    let voice: Vec<&str> = after
        .rows
        .iter()
        .filter_map(|row| match row.body.as_ref() {
            crate::RowBody::Note(note) if note.kind == crate::row::NoteKind::Voice => {
                Some(&*note.detail)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        voice,
        ["yeah, that one"],
        "the row shows the corrected words"
    );
    assert_eq!(after.summary.edits.added, saves + 1, "a full fold's total");
    assert!(
        folder.summarizer.walked() - walked < 64,
        "the saves were walked again: {} entries",
        folder.summarizer.walked() - walked
    );
}

#[test]
fn a_refused_retry_keeps_an_earlier_uncertain_input() {
    let mut folder = Folder::new("s".into());
    folder.sent(INPUT, TEXT, SubmitMode::Queue);
    folder.unconfirmed(INPUT);
    folder.sent(INPUT, TEXT, SubmitMode::Queue);
    folder.unsent(INPUT);
    let snap = folder.snapshot(Duration::ZERO);
    assert!(
        snap.pending
            .iter()
            .any(|row| &*row.id == INPUT && row.uncertain)
    );
}
