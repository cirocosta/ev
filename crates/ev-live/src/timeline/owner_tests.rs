//! Owner controls under held replay, shared demand and fold replacement.

use super::*;
use crate::source::{Batch, BoxFuture, Signal, Source};
use crate::timeline::{hold_first_look, hold_replay};
use ev_protocol::Event;
use std::future::Future;

type Stream = (SessionKey, Sender<Batch>);
struct Served(UnboundedSender<Stream>);
impl Source for Served {
    fn follow(
        &self,
        key: SessionKey,
        _after: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        self.0.send((key, out)).expect("stream receiver");
        Box::pin(async move { cancel.cancelled().await })
    }
    fn watch(
        &self,
        cancel: CancellationToken,
        _out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }
}

pub(super) fn world() -> (Hub, UnboundedReceiver<Stream>) {
    world_with_workers(1)
}

pub(super) fn world_with_workers(workers: usize) -> (Hub, UnboundedReceiver<Stream>) {
    let (sent, received) = mpsc::unbounded_channel();
    (
        Hub::new(
            Arc::new(Served(sent)),
            Wakes::new(|| {}),
            Config {
                workers,
                publish_interval: Duration::ZERO,
                ..Config::default()
            },
        ),
        received,
    )
}

pub(super) async fn done<T>(what: &str, future: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), future)
        .await
        .unwrap_or_else(|error| panic!("waiting for {what}: {error}"))
}

pub(super) async fn snapshot<T>(slot: &Slot<T>, mut matches: impl FnMut(&T) -> bool) -> Arc<T> {
    done("named snapshot", async {
        loop {
            let seen = slot.generation();
            let snap = slot.load();
            if matches(&snap) {
                return snap;
            }
            slot.changed(seen).await;
        }
    })
    .await
}

pub(super) fn events(name: &str) -> Vec<Event> {
    std::fs::read_to_string(format!(
        "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture")
    .lines()
    .map(|line| serde_json::from_str(line).expect("event"))
    .collect()
}
pub(super) fn signals(events: &[Event]) -> Vec<Signal> {
    events
        .iter()
        .cloned()
        .map(|event| Signal::Event(Box::new(event)))
        .collect()
}
pub(super) fn live() -> Signal {
    Signal::Event(Box::new(serde_json::from_value(serde_json::json!({"type":"live","time":"2026-10-18T12:00:00Z","live":{"controller":"","status":{"activity":""},"text":""}})).expect("live")))
}
pub(super) async fn send(out: &Sender<Batch>, signals: Vec<Signal>) {
    done("source send", out.send(Batch::now(signals)))
        .await
        .expect("owner");
}
fn acquire(hub: &Hub, key: &SessionKey) -> TimelineLease {
    TimelineHub {
        inner: Arc::downgrade(&hub.inner),
    }
    .open_timeline(key)
    .expect("lease")
}
async fn activate(lease: &mut TimelineLease) -> Activation {
    let receipt = done(
        "current-fold activation",
        lease.activation.take().expect("receiver"),
    )
    .await
    .expect("receipt");
    lease.acquired = Some(receipt);
    receipt
}
pub(super) async fn owner(hub: &Hub, key: &SessionKey) -> crate::timeline::OwnerState {
    done("owner control consumption", hub.timeline_owner(key))
        .await
        .expect("owner")
}

#[tokio::test]
async fn a_shared_idle_acquisition_forces_current_publication_and_releases_once() {
    let (hub, mut streams) = world();
    let key = SessionKey::new("m", "shared-idle");
    let root = hub.open(key.clone());
    let (_, out) = done("root stream", streams.recv()).await.expect("stream");
    let mut replay = vec![Signal::Connected];
    replay.extend(signals(&events("timed")));
    replay.push(live());
    send(&out, replay).await;
    snapshot(&root, |snap| snap.status == crate::Status::Live).await;
    let mut first = acquire(&hub, &key);
    let a = activate(&mut first).await;
    let original = first.slot.load();
    assert!(first.qualifies(&original));
    let mut second = acquire(&hub, &key);
    let b = activate(&mut second).await;
    let fresh = second.slot.load();
    assert!(b.generation > a.generation);
    assert!(b.provenance.control_revision > a.provenance.control_revision);
    assert!(second.qualifies(&fresh));
    assert!(
        Arc::ptr_eq(&original.timeline, &fresh.timeline),
        "idle spans are retained"
    );
    done("first release consumed", first.release())
        .await
        .expect("ack");
    assert!(
        owner(&hub, &key).await.watching,
        "the second consumer remains active"
    );
    done("last release consumed", second.release())
        .await
        .expect("ack");
    let final_state = owner(&hub, &key).await;
    assert!(!final_state.watching && final_state.pending == 0);
    assert_eq!(hub.inner.follows.lock().by_key[&key].opened, 1);
    hub.close(&key);
}

#[tokio::test]
async fn release_controls_run_while_the_next_replay_chunk_is_held() {
    let key = SessionKey::new("m", "held-owner-release");
    let gate = hold_replay(&key.id);
    let (hub, mut streams) = world();
    let root = hub.open(key.clone());
    let (_, out) = done("root stream", streams.recv()).await.expect("stream");
    let mut lease = acquire(&hub, &key);
    activate(&mut lease).await;
    let mut batch = vec![Signal::Connected];
    for seq in 1..=1024 {
        batch.push(Signal::Event(Box::new(serde_json::from_value(serde_json::json!({"seq":seq,"type":"message","time":"2026-10-18T12:00:00Z","message":{"role":"user","text":"fixed replay"}})).expect("message"))));
    }
    send(&out, batch).await;
    done("first replay chunk held", gate.entered()).await;
    let before = owner(&hub, &key).await;
    assert_eq!(before.seq, 127);
    done("release consumed while data held", lease.release())
        .await
        .expect("ack");
    let after = owner(&hub, &key).await;
    assert!(!after.watching && after.pending == 0);
    assert_eq!(
        after.seq, before.seq,
        "release did not require another data chunk"
    );
    gate.release();
    snapshot(&root, |snap| snap.seq == 1024).await;
    hub.close(&key);
}

#[tokio::test]
async fn reset_lost_carried_data_cannot_activate_and_canceled_acquires_are_pruned() {
    let (hub, mut streams) = world();
    let key = SessionKey::new("m", "reset-owner");
    let root = hub.open(key.clone());
    let (_, out) = done("root stream", streams.recv()).await.expect("stream");
    let mut replay = vec![Signal::Connected];
    replay.extend(signals(&events("timed")));
    replay.push(live());
    send(&out, replay).await;
    let mut original = acquire(&hub, &key);
    activate(&mut original).await;
    let current = snapshot(&root, |snap| {
        snap.timeline_provenance.is_some_and(|p| p.replay_complete)
    })
    .await;
    send(
        &out,
        vec![Signal::Reset, Signal::Lost("held replay".into())],
    )
    .await;
    let carried = snapshot(&root, |snap| {
        snap.reset_epoch == 1 && matches!(snap.status, crate::Status::Lost(_))
    })
    .await;
    assert!(Arc::ptr_eq(&current.timeline, &carried.timeline));
    assert_eq!(carried.timeline_provenance, current.timeline_provenance);
    assert!(
        !original.qualifies(&carried),
        "a newer public epoch cannot restamp carried spans"
    );
    for n in 0..32 {
        let lease = acquire(&hub, &key);
        let pending = owner(&hub, &key).await;
        assert_eq!(
            pending.pending, 1,
            "only this live unactivated acquisition is pending"
        );
        if n % 2 == 0 {
            done("cancel release consumed", lease.release())
                .await
                .expect("ack");
        } else {
            drop(lease);
        }
        assert_eq!(owner(&hub, &key).await.pending, 0);
    }
    let mut abandoned = acquire(&hub, &key);
    assert_eq!(owner(&hub, &key).await.pending, 1);
    abandoned.activation.take();
    assert_eq!(
        owner(&hub, &key).await.pending,
        0,
        "closed receivers are pruned before release too"
    );
    done("abandoned receiver's lease release", abandoned.release())
        .await
        .expect("ack");
    assert_eq!(hub.inner.follows.lock().by_key[&key].timeline_watchers, 1);
    let mut resumed = acquire(&hub, &key);
    assert_eq!(owner(&hub, &key).await.pending, 1);
    let replay = events("timed");
    send(&out, signals(&replay[..3])).await;
    let receipt = activate(&mut resumed).await;
    assert_eq!(receipt.provenance.fold_epoch, 1);
    assert!(!receipt.provenance.replay_complete);
    let partial = root.load();
    assert!(resumed.qualifies(&partial));
    assert!(
        !partial
            .timeline_provenance
            .expect("current partial fold")
            .replay_complete
    );
    send(&out, signals(&replay[3..])).await;
    send(&out, vec![live()]).await;
    snapshot(&root, |snap| {
        snap.timeline_provenance
            .is_some_and(|p| p.fold_epoch == 1 && p.replay_complete)
    })
    .await;
    done("resumed release", resumed.release())
        .await
        .expect("ack");
    done("original release", original.release())
        .await
        .expect("ack");
    hub.close(&key);
}

#[tokio::test]
async fn root_and_child_replay_must_both_be_current_and_complete() {
    let (hub, mut streams) = world();
    let key = SessionKey::new("m", "details-owner");
    let root = hub.open(key.clone());
    let (_, out) = done("root stream", streams.recv()).await.expect("stream");
    let watch = hub.watch_timeline(&key);
    let mut replay = vec![Signal::Connected];
    replay.extend(signals(&events("timed")));
    replay.push(live());
    send(&out, replay).await;
    snapshot(watch.slot(), |snap| snap.ready && snap.spans > 0).await;
    watch.set_details(true);
    let (child, child_out) = done("child demand", streams.recv())
        .await
        .expect("child stream");
    let child_events = events("timed-child");
    let mut partial = vec![Signal::Connected];
    partial.extend(signals(&child_events[..5]));
    send(&child_out, partial).await;
    let shown_partial = snapshot(watch.slot(), |snap| {
        snap.details
            && snap.rows.iter().any(|row| {
                row.iter()
                    .any(|span| span.nested && span.kind == crate::timeline::Kind::Model)
            })
    })
    .await;
    assert!(
        !shown_partial.ready,
        "shown child work is still a partial replay"
    );
    send(&child_out, signals(&child_events[5..])).await;
    send(&child_out, vec![live()]).await;
    snapshot(watch.slot(), |snap| snap.details && snap.ready).await;
    let child_slot = hub.open(child.clone());
    send(
        &child_out,
        vec![Signal::Reset, Signal::Lost("child replay held".into())],
    )
    .await;
    snapshot(&child_slot, |snap| snap.reset_epoch == 1).await;
    snapshot(watch.slot(), |snap| snap.details && !snap.ready).await;
    send(&child_out, signals(&child_events)).await;
    let partial = snapshot(&child_slot, |snap| {
        snap.timeline_provenance.is_some_and(|p| p.fold_epoch == 1)
    })
    .await;
    assert!(
        !partial
            .timeline_provenance
            .expect("partial")
            .replay_complete
    );
    send(&child_out, vec![live()]).await;
    snapshot(watch.slot(), |snap| snap.details && snap.ready).await;
    send(
        &out,
        vec![Signal::Reset, Signal::Lost("root replay held".into())],
    )
    .await;
    snapshot(&root, |snap| snap.reset_epoch == 1).await;
    snapshot(watch.slot(), |snap| !snap.ready).await;
    assert!(
        !owner(&hub, &child).await.watching,
        "stale root releases child demand"
    );
    let probe = watch.probe();
    drop(watch);
    done("watch owner and waiters ended", probe.stopped()).await;
    hub.close(&child);
    hub.close(&key);
}

#[tokio::test]
async fn dropping_a_watch_cancels_its_first_look_and_activation_waits() {
    let key = SessionKey::new("m", "cancel-first-look-owner");
    let _held = hold_first_look(&key.id);
    let (hub, mut streams) = world();
    let root = hub.open(key.clone());
    let (_, out) = done("root stream", streams.recv()).await.expect("stream");
    let mut replay = vec![Signal::Connected];
    replay.extend(signals(&events("timed")));
    replay.push(live());
    send(&out, replay).await;
    let mut original = acquire(&hub, &key);
    activate(&mut original).await;
    send(
        &out,
        vec![Signal::Reset, Signal::Lost("held activation".into())],
    )
    .await;
    snapshot(&root, |snap| snap.reset_epoch == 1).await;
    let seen = root.generation();
    let watch = hub.watch_timeline(&key);
    // only this acquisition can cause another root publication while
    // replay is held; its carried provenance cannot activate the watch.
    done("watch acquisition consumed", root.changed(seen)).await;
    assert_eq!(owner(&hub, &key).await.pending, 1);
    assert_eq!(watch.slot().generation(), 0);
    let probe = watch.probe();
    drop(watch);
    done(
        "gated waiter and activation canceled without a permit",
        probe.stopped(),
    )
    .await;
    let state = owner(&hub, &key).await;
    assert!(
        state.watching && state.pending == 0,
        "the shared original lease remains"
    );
    done("original lease released", original.release())
        .await
        .expect("ack");
    assert!(!owner(&hub, &key).await.watching);
    hub.close(&key);
}

#[tokio::test]
async fn queued_timeline_controls_precede_an_already_ready_source_batch() {
    let key = SessionKey::new("m", "ready-batch-owner");
    let folder = Folder::for_session(&key, "".into());
    let slot = Slot::new(
        Arc::new(SessionSnap::connecting(key.id.clone())),
        &Wakes::new(|| {}),
    );
    let (source, batches) = mpsc::channel(1);
    let mut replay = vec![Signal::Connected];
    replay.extend(signals(&events("timed")));
    replay.push(live());
    source.send(Batch::now(replay)).await.expect("ready batch");
    let (controls, received) = mpsc::unbounded_channel();
    let (activation, activated) = oneshot::channel();
    let (release, released) = oneshot::channel();
    let (inspect, inspected) = oneshot::channel();
    controls
        .send(TimelineControl::Acquire {
            lease: 1,
            revision: 1,
            reply: activation,
        })
        .expect("acquire");
    controls
        .send(TimelineControl::Release {
            lease: 1,
            revision: 2,
            keep: false,
            reply: release,
        })
        .expect("release");
    controls
        .send(TimelineControl::Inspect(inspect))
        .expect("inspect");
    let cancel = CancellationToken::new();
    let locals = mpsc::unbounded_channel();
    let task = tokio::spawn(session::follow_counting(
        folder,
        batches,
        locals,
        slot,
        cancel.clone(),
        session::FollowEnv {
            interval: Duration::ZERO,
            yields: Arc::new(AtomicU64::new(0)),
            children: ChildHandle::none(),
            timeline_controls: received,
            replay_gate: None,
        },
    ));
    let state = done("queued controls before data", inspected)
        .await
        .expect("inspection");
    assert_eq!(
        state.seq, 0,
        "the ready batch must not run before queued timeline controls"
    );
    assert!(!state.watching && state.pending == 0);
    assert_eq!(
        done("activation publication", activated)
            .await
            .expect("activation")
            .provenance
            .control_revision,
        1
    );
    done("release mutation", released).await.expect("release");
    cancel.cancel();
    done("owner ended", task).await.expect("task");
}
