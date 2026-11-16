//! Coalesced visibility demand over fixed sources and explicit completions.

use super::timeline_owner_tests::{
    done, events, live, owner, send, signals, snapshot, world, world_with_workers,
};
use super::*;
use crate::source::Signal;

async fn suspend(watch: &crate::TimelineWatch) {
    watch.set_active(false);
    done(
        "watch suspension",
        watch.probe().suspended(watch.demand_revision()),
    )
    .await;
    let work = watch.probe().work();
    assert_eq!((work.owned, work.working_rows), (0, 0));
}

async fn replay(out: &Sender<crate::Batch>, name: &str) {
    let mut all = vec![Signal::Connected];
    all.extend(signals(&events(name)));
    all.push(live());
    send(out, all).await;
}

fn extra(seq: u64, id: &str) -> Vec<Signal> {
    let time = "2026-10-18T22:20:00+02:00";
    [
        serde_json::json!({"type":"turn.start","turn_start":{"id":id}}),
        serde_json::json!({"type":"message","message":{"role":"user","text":id}}),
        serde_json::json!({"type":"turn.end","turn_end":{"id":id,"status":"done"}}),
    ]
    .into_iter()
    .enumerate()
    .map(|(n, mut event)| {
        event["seq"] = (seq + u64::try_from(n).expect("small")).into();
        event["time"] = time.into();
        Signal::Event(Box::new(serde_json::from_value(event).expect("event")))
    })
    .collect()
}

#[tokio::test]
async fn initially_paused_and_suspended_watches_own_no_derive_layout_or_index_work() {
    let (hub, mut streams) = world();
    let key = SessionKey::new("m", "initially-paused");
    let watch = hub.watch_timeline_paused(&key);
    done("initial pause", watch.probe().suspended(0)).await;
    assert_eq!(watch.slot().generation(), 0);
    let work = watch.probe().work();
    assert_eq!(
        (
            work.owned,
            work.builds,
            work.indexed_spans,
            work.working_rows
        ),
        (0, 0, 0, 0)
    );
    assert!(!hub.inner.follows.lock().by_key.contains_key(&key));
    assert!(streams.try_recv().is_err());
    watch.set_active(true);
    let (_, out) = done("first root demand", streams.recv())
        .await
        .expect("stream");
    replay(&out, "timed").await;
    snapshot(watch.slot(), |snap| snap.ready && snap.spans > 0).await;
    let ordinary = hub.open(key.clone());
    suspend(&watch).await;
    let before = owner(&hub, &key).await;
    assert!(!before.watching);
    let work = watch.probe().work();
    let generation = watch.slot().generation();
    send(&out, extra(15, "hidden append")).await;
    snapshot(&ordinary, |snap| snap.seq == 17).await;
    let after = owner(&hub, &key).await;
    assert_eq!(after.derivations, before.derivations);
    assert_eq!(watch.probe().work(), work);
    assert_eq!(watch.slot().generation(), generation);
    let probe = watch.probe();
    drop(watch);
    done("watch ended", probe.stopped()).await;
    hub.close(&key);
}

#[tokio::test]
async fn suspending_one_shared_root_and_child_consumer_leaves_the_other_active() {
    let (hub, mut streams) = world();
    let key = SessionKey::new("m", "shared-visibility");
    let root = hub.open(key.clone());
    let (_, out) = done("root source", streams.recv()).await.expect("source");
    let first = hub.watch_timeline(&key);
    let second = hub.watch_timeline(&key);
    replay(&out, "timed").await;
    snapshot(first.slot(), |snap| snap.ready).await;
    snapshot(second.slot(), |snap| snap.ready).await;
    first.set_details(true);
    second.set_details(true);
    let (child, child_out) = done("shared child source", streams.recv())
        .await
        .expect("source");
    replay(&child_out, "timed-child").await;
    snapshot(first.slot(), |snap| snap.details && snap.ready).await;
    snapshot(second.slot(), |snap| snap.details && snap.ready).await;
    assert_eq!(
        (first.probe().work().owned, second.probe().work().owned),
        (2, 2)
    );
    suspend(&first).await;
    assert!(owner(&hub, &key).await.watching && owner(&hub, &child).await.watching);
    assert_eq!(second.probe().work().owned, 2);
    let frozen = first.probe().work();
    let first_generation = first.slot().generation();
    let second_generation = second.slot().generation();
    send(&out, extra(15, "visible other consumer")).await;
    snapshot(&root, |snap| snap.seq == 17).await;
    snapshot(second.slot(), |snap| {
        snap.generation > second_generation && snap.ready
    })
    .await;
    assert_eq!(first.probe().work(), frozen);
    assert_eq!(first.slot().generation(), first_generation);
    suspend(&second).await;
    assert!(!owner(&hub, &key).await.watching && !owner(&hub, &child).await.watching);
    let a = first.probe();
    let b = second.probe();
    drop(first);
    drop(second);
    done("first ended", a.stopped()).await;
    done("second ended", b.stopped()).await;
    hub.close(&key);
}

#[tokio::test]
async fn reset_lost_resume_requires_fresh_root_and_child_receipts_and_cancels_held_waiters() {
    let (hub, mut streams) = world();
    let key = SessionKey::new("m", "resume-reset-lost");
    let root = hub.open(key.clone());
    let (_, out) = done("root source", streams.recv()).await.expect("source");
    let watch = hub.watch_timeline(&key);
    replay(&out, "timed").await;
    snapshot(watch.slot(), |snap| snap.ready && snap.spans > 0).await;
    suspend(&watch).await;
    send(
        &out,
        vec![Signal::Reset, Signal::Lost("replay held".into())],
    )
    .await;
    snapshot(&root, |snap| snap.reset_epoch == 1).await;
    for _ in 0..16 {
        let _held = crate::timeline::hold_first_look(&key.id);
        let seen = root.generation();
        watch.set_active(true);
        done("acquire consumed while replay held", root.changed(seen)).await;
        assert_eq!(owner(&hub, &key).await.pending, 1);
        suspend(&watch).await;
        assert_eq!(owner(&hub, &key).await.pending, 0);
        assert!(
            streams.try_recv().is_err(),
            "stale root must not discover children"
        );
    }
    watch.set_details(true);
    let latest = watch.demand_revision();
    done(
        "latest inactive details revision",
        watch.probe().suspended(latest),
    )
    .await;
    watch.set_active(true);
    let replay = events("timed");
    send(&out, signals(&replay[..3])).await;
    snapshot(watch.slot(), |snap| !snap.ready).await;
    send(&out, signals(&replay[3..])).await;
    send(&out, vec![live()]).await;
    let (_, child_out) = done("fresh root discovers child", streams.recv())
        .await
        .expect("child");
    let child_events = events("timed-child");
    send(&child_out, signals(&child_events[..5])).await;
    let partial = snapshot(watch.slot(), |snap| {
        snap.details
            && snap.rows.iter().any(|row| {
                row.iter()
                    .any(|span| span.nested && span.kind == crate::timeline::Kind::Model)
            })
    })
    .await;
    assert!(!partial.ready);
    send(&child_out, signals(&child_events[5..])).await;
    send(&child_out, vec![live()]).await;
    snapshot(watch.slot(), |snap| snap.details && snap.ready).await;
    suspend(&watch).await;
    let probe = watch.probe();
    drop(watch);
    done("watch ended", probe.stopped()).await;
    hub.close(&key);
}

#[tokio::test]
async fn hide_discards_a_prepared_candidate_without_releasing_its_probe_gate() {
    let (hub, mut streams) = world();
    let key = SessionKey::new("m", "held-prepared-candidate");
    let root = hub.open(key.clone());
    let (_, out) = done("root source", streams.recv()).await.expect("source");
    let watch = hub.watch_timeline(&key);
    replay(&out, "timed").await;
    snapshot(watch.slot(), |snap| snap.ready && snap.spans > 0).await;
    let gate = watch.probe().hold_next_build();
    let generation = watch.slot().generation();
    send(&out, extra(15, "held candidate")).await;
    done("candidate prepared", gate.entered()).await;
    suspend(&watch).await;
    assert_eq!(
        watch.slot().generation(),
        generation,
        "hidden candidate must be discarded"
    );
    let work = watch.probe().work();
    send(&out, extra(18, "after suspension")).await;
    snapshot(&root, |snap| snap.seq == 20).await;
    assert_eq!(watch.probe().work(), work);
    assert_eq!(watch.slot().generation(), generation);
    watch.set_active(true);
    watch.set_active(false);
    watch.set_details(true);
    watch.set_active(true);
    watch.set_active(false);
    done(
        "coalesced final pause",
        watch.probe().suspended(watch.demand_revision()),
    )
    .await;
    assert_eq!(watch.probe().work().owned, 0);
    assert_eq!(owner(&hub, &key).await.pending, 0);
    watch.set_active(true);
    let (_, child_out) = done("latest details demand preserved", streams.recv())
        .await
        .expect("child");
    replay(&child_out, "timed-child").await;
    snapshot(watch.slot(), |snap| {
        snap.generation > generation && snap.details && snap.ready
    })
    .await;
    suspend(&watch).await;
    let probe = watch.probe();
    drop(watch);
    done("watch ended", probe.stopped()).await;
    hub.close(&key);
}

#[tokio::test]
async fn dropping_during_owner_ack_wait_still_joins_and_balances_the_watch() {
    let (hub, mut streams) = world_with_workers(2);
    let key = SessionKey::new("m", "drop-pending-release");
    let root = hub.open(key.clone());
    let (_, out) = done("root source", streams.recv()).await.expect("source");
    let watch = hub.watch_timeline(&key);
    replay(&out, "timed").await;
    snapshot(watch.slot(), |snap| snap.ready && snap.spans > 0).await;
    let (entered, entering) = oneshot::channel();
    let (release_owner, held_owner) = std::sync::mpsc::channel();
    let (answered, mut answer) = oneshot::channel();
    hub.ask(
        &key,
        move |_| {
            let _ = entered.send(());
            // hold only the owner, outside the follows lock. the second
            // worker can cancel and join the watch while this ack is held.
            held_owner
                .recv_timeout(Duration::from_secs(10))
                .expect("owner gate released");
            Ok(())
        },
        move |result| {
            let _ = answered.send(result);
        },
    );
    done("owner query gate entered", entering)
        .await
        .expect("entered");
    watch.set_active(false);
    let probe = watch.probe();
    done(
        "joined and cleared, waiting for owner ack",
        probe.waiting_for_release(),
    )
    .await;
    assert!(probe.work().pending_releases > 0);
    assert!(
        probe.work().suspended.is_none(),
        "owner release is not yet acknowledged"
    );
    drop(watch);
    done(
        "whole watch future ended before owner gate release",
        probe.stopped(),
    )
    .await;
    assert!(matches!(
        answer.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    release_owner.send(()).expect("release owner");
    done("owner query answered", answer)
        .await
        .expect("answer")
        .expect("query");
    let state = owner(&hub, &key).await;
    assert!(!state.watching && state.pending == 0);
    assert_eq!(hub.inner.follows.lock().by_key[&key].timeline_watchers, 0);
    drop(root);
    hub.close(&key);
}
