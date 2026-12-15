//! Fixed source journals and exact owner/job/publication completions.

use super::timeline_owner_tests::{done, events, live, owner, send, signals, snapshot, world};
use super::*;
use crate::timeline::graph::{GraphPhase, GraphQuery};
use crate::{Signal, Status};

fn query(ticket: u64) -> GraphQuery {
    GraphQuery {
        grouping: crate::timeline::graph::Grouping::Turns,
        ticket,
        range: None,
        as_of: 0,
    }
}

async fn replay(out: &Sender<crate::Batch>, name: &str) {
    let mut all = vec![Signal::Connected];
    all.extend(signals(&events(name)));
    all.push(live());
    send(out, all).await;
}

async fn study(
    id: &str,
) -> (
    Hub,
    SessionKey,
    Slot<SessionSnap>,
    crate::TimelineWatch,
    Sender<crate::Batch>,
) {
    let (hub, mut streams) = world();
    let key = SessionKey::new("m", id);
    let root = hub.open(key.clone());
    let (_, out) = done("root source", streams.recv()).await.expect("stream");
    replay(&out, "timeline-study").await;
    snapshot(&root, |s| s.status == Status::Live).await;
    let watch = hub.watch_timeline_paused(&key);
    done("initial pause", watch.probe().suspended(0)).await;
    (hub, key, root, watch, out)
}

async fn stop(watch: crate::TimelineWatch) {
    watch.set_active(false);
    let probe = watch.probe();
    done(
        "joined Graph, waiters and owner releases",
        probe.suspended(watch.demand_revision()),
    )
    .await;
    assert_eq!(
        (
            watch.graph_probe().work().active,
            watch.graph_probe().work().retained
        ),
        (0, false)
    );
    drop(watch);
    done("whole watch future stopped", probe.stopped()).await;
}

#[tokio::test]
async fn query_changes_coalesce_without_root_lease_churn_or_overlapping_jobs() {
    let (hub, key, root, watch, _out) = study("graph-query-intent").await;
    watch.set_graph(Some(query(1)));
    watch.set_active(true);
    snapshot(watch.graph_slot(), |s| s.ready).await;
    let before = owner(&hub, &key).await;
    let probe = watch.graph_probe();
    let jobs = probe.work().jobs;
    let gate = probe.hold_next(GraphPhase::Sort);
    watch.set_graph(Some(query(2)));
    done("second query sorting", gate.entered()).await;
    watch.set_graph(Some(query(3)));
    watch.set_graph(Some(query(4)));
    done(
        "latest small descriptor consumed",
        probe.observed(watch.demand_revision()),
    )
    .await;
    assert_eq!(
        (
            probe.work().jobs,
            probe.work().active,
            probe.work().peak_active
        ),
        (jobs + 1, 1, 1)
    );
    assert_eq!(owner(&hub, &key).await.revision, before.revision);
    gate.release();
    let snap = snapshot(watch.graph_slot(), |s| s.ready && s.query == Some(query(4))).await;
    assert_eq!(
        probe.work().jobs,
        jobs + 2,
        "no input capture/job for intermediate query3"
    );
    let expected = crate::timeline::graph::aggregate(&key, &root.load().timeline, &[], None, 0);
    assert_eq!(
        (snap.aggregate_ms, snap.inclusive_ms),
        (expected.aggregate_ms, expected.inclusive_ms)
    );
    let jobs = probe.work().jobs;
    let other = hub.watch_timeline(&key);
    snapshot(other.slot(), |s| s.ready).await;
    done(
        "higher owner control revision observed",
        probe.consumed(root.generation()),
    )
    .await;
    assert_eq!(
        probe.work().jobs,
        jobs,
        "receipt control is a lower bound, not equality"
    );
    let other_probe = other.probe();
    drop(other);
    done("other consumer released", other_probe.stopped()).await;
    done(
        "release publication observed",
        probe.consumed(root.generation()),
    )
    .await;
    assert_eq!(probe.work().jobs, jobs);
    stop(watch).await;
    hub.close(&key);
}

#[tokio::test]
async fn a_new_fold_between_capture_and_start_cannot_qualify_old_timing() {
    let (hub, mut streams) = world();
    let key = SessionKey::new("m", "graph-same-snapshot-race");
    let root = hub.open(key.clone());
    let (_, out) = done("source", streams.recv()).await.expect("stream");
    replay(&out, "timeline-study").await;
    snapshot(&root, |s| s.status == Status::Live).await;
    let watch = hub.watch_timeline_paused(&key);
    watch.set_graph(Some(query(1)));
    watch.set_active(true);
    let old = snapshot(watch.graph_slot(), |s| s.ready).await;
    assert_eq!(old.inclusive_ms, 73_000);
    let gate = watch.graph_probe().hold_capture(2);
    watch.set_graph(Some(query(2)));
    done("timing and facts captured from fold0", gate.entered()).await;
    let mut replacement = events("timeline-study");
    for event in &mut replacement {
        if event.kind == "turn.end" {
            event.time += chrono::Duration::seconds(100);
        }
    }
    let mut reset = vec![Signal::Reset];
    reset.extend(signals(&replacement));
    reset.push(live());
    send(&out, reset).await;
    snapshot(&root, |s| {
        s.reset_epoch == 1 && s.status == Status::Live && s.timeline.watched
    })
    .await;
    gate.release();
    let current = snapshot(watch.graph_slot(), |s| s.ready && s.query == Some(query(2))).await;
    assert_eq!(
        current.inclusive_ms, 273_000,
        "fold1 qualification must not be paired with the captured fold0 spans"
    );
    stop(watch).await;
    hub.close(&key);
}

#[tokio::test]
async fn cancellation_inside_a_long_walk_joins_without_releasing_its_gate() {
    let (hub, mut streams) = world();
    let key = SessionKey::new("m", "graph-long-walk");
    let root = hub.open(key.clone());
    let (_, out) = done("source", streams.recv()).await.expect("stream");
    // prepare the entire fixed journal before sending it; no live generator.
    let mut journal = crate::firehose::journal::Journal::new(7, &key.id, "/work");
    let mut all = vec![Signal::Connected];
    while journal.seq() < 5_000 {
        journal.step(&mut all, false);
    }
    all.push(live());
    send(&out, all).await;
    snapshot(&root, |s| s.status == Status::Live).await;
    let watch = hub.watch_timeline_paused(&key);
    done("initial pause", watch.probe().suspended(0)).await;
    let _first_look = crate::timeline::hold_first_look(&key.id);
    let probe = watch.graph_probe();
    let gate = probe.hold_next(GraphPhase::Walk);
    watch.set_graph(Some(query(1)));
    watch.set_active(true);
    done("inside item128 of aggregation", gate.entered()).await;
    assert!(probe.work().visited >= 128);
    watch.set_active(false);
    done(
        "internal cancellation and all waiter joins",
        watch.probe().suspended(watch.demand_revision()),
    )
    .await;
    assert_eq!(
        (
            probe.work().jobs,
            probe.work().joined,
            probe.work().cancelled,
            probe.work().active
        ),
        (1, 1, 1, 0)
    );
    assert!(!probe.work().retained);
    let state = owner(&hub, &key).await;
    assert!(!state.watching && state.pending == 0);
    stop(watch).await;
    hub.close(&key);
}

#[tokio::test]
async fn synchronous_result_drop_must_finish_before_suspension_is_acknowledged() {
    let (hub, key, _root, watch, _out) = study("graph-drop-residual").await;
    let probe = watch.graph_probe();
    let result = probe.hold_next(GraphPhase::Result);
    let dropping = probe.hold_next(GraphPhase::Drop);
    watch.set_graph(Some(query(1)));
    watch.set_active(true);
    done("complete private aggregate", result.entered()).await;
    watch.set_active(false);
    done("synchronous result destruction entered", dropping.entered()).await;
    assert_eq!((probe.work().joined, probe.work().active), (0, 1));
    assert!(watch.probe().work().suspended.is_none());
    assert!(
        !owner(&hub, &key).await.watching,
        "all releases queued before joining"
    );
    dropping.release();
    done(
        "join and actual owner acknowledgment",
        watch.probe().suspended(watch.demand_revision()),
    )
    .await;
    assert_eq!(
        (
            probe.work().joined,
            probe.work().active,
            probe.work().retained
        ),
        (1, 0, false)
    );
    stop(watch).await;
    hub.close(&key);
}

#[tokio::test]
async fn dropping_the_watch_still_joins_a_held_result_before_its_future_ends() {
    let (hub, key, _root, watch, _out) = study("graph-drop-watch").await;
    let graph = watch.graph_probe();
    let result = graph.hold_next(GraphPhase::Result);
    let dropping = graph.hold_next(GraphPhase::Drop);
    watch.set_graph(Some(query(1)));
    watch.set_active(true);
    done("complete private result", result.entered()).await;
    let slot = watch.graph_slot().clone();
    slot.watch(true);
    let seen = slot.generation();
    let stopped = watch.probe();
    drop(watch);
    done(
        "canceled result held in synchronous disposal",
        dropping.entered(),
    )
    .await;
    assert!(!slot.is_watched());
    tokio::select! {
        biased;
        () = stopped.stopped() => panic!("owner ended before joining its blocking child"),
        () = std::future::ready(()) => {},
    }
    assert_eq!((graph.work().joined, graph.work().active), (0, 1));
    dropping.release();
    done(
        "whole owner future after real child join",
        stopped.stopped(),
    )
    .await;
    assert_eq!((graph.work().joined, graph.work().active), (1, 0));
    assert_eq!(
        slot.generation(),
        seen,
        "no rejected-result publication after close"
    );
    assert!(!owner(&hub, &key).await.watching);
    hub.close(&key);
}

#[tokio::test]
async fn coalesced_hide_show_retires_the_old_ownership_epoch_before_resume() {
    let (hub, key, root, watch, _out) = study("graph-epoch").await;
    let probe = watch.graph_probe();
    let gate = probe.hold_next(GraphPhase::Sort);
    watch.set_graph(Some(query(1)));
    watch.set_active(true);
    done("old epoch sorting", gate.entered()).await;
    // hold the only runtime worker so the watch reads one demand change.
    let (entered, entering) = tokio::sync::oneshot::channel();
    let (release, held) = std::sync::mpsc::channel();
    hub.ask(
        &key,
        move |_| {
            let _ = entered.send(());
            let _ = held.recv_timeout(std::time::Duration::from_secs(10));
            Ok(())
        },
        |_| {},
    );
    done("runtime held for both visibility updates", entering)
        .await
        .expect("owner entered");
    watch.set_active(false);
    watch.set_active(true);
    release.send(()).expect("release owner");
    done(
        "coalesced transition consumed",
        probe.observed(watch.demand_revision()),
    )
    .await;
    // observing demand does not acknowledge the session owner's release.
    snapshot(&root, |s| !s.timeline.watched).await;
    assert_eq!((probe.work().active, probe.work().jobs), (1, 1));
    assert!(!owner(&hub, &key).await.watching);
    gate.release();
    let snap = snapshot(watch.graph_slot(), |s| s.ready && s.ownership_epoch == 3).await;
    assert_eq!(snap.query, Some(query(1)));
    assert_eq!((probe.work().jobs, probe.work().peak_active), (2, 1));
    stop(watch).await;
    hub.close(&key);
}

#[tokio::test]
async fn coalesced_chart_details_cannot_lose_an_unpublished_candidate() {
    let (hub, key, _root, watch, _out) = study("chart-unpublished-intent").await;
    let gate = watch.probe().hold_next_build();
    watch.set_active(true);
    done("unpublished Chart candidate", gate.entered()).await;
    let before = owner(&hub, &key).await.revision;
    watch.set_details(true);
    watch.set_details(false);
    snapshot(watch.slot(), |s| s.ready && !s.details).await;
    assert_eq!(
        owner(&hub, &key).await.revision,
        before,
        "Chart intent keeps root lease"
    );
    stop(watch).await;
    hub.close(&key);
}

#[tokio::test]
async fn paused_and_acknowledged_hidden_graphs_do_no_owned_work_on_source_append() {
    let (hub, key, root, watch, out) = study("graph-hidden-idle").await;
    watch.set_graph(Some(query(1)));
    done(
        "paused Graph intent consumed",
        watch.probe().suspended(watch.demand_revision()),
    )
    .await;
    assert_eq!(
        (
            watch.probe().work().owned,
            watch.graph_probe().work().jobs,
            watch.graph_slot().generation()
        ),
        (0, 0, 0)
    );
    watch.set_active(true);
    let visible = snapshot(watch.graph_slot(), |s| s.ready).await;
    let frame = Arc::downgrade(visible.flame.as_ref().expect("visible breakdown"));
    drop(visible);
    watch.graph_slot().watch(true);
    watch.set_active(false);
    done(
        "numeric suspension",
        watch.probe().suspended(watch.demand_revision()),
    )
    .await;
    assert!(!watch.graph_slot().is_watched());
    assert!(watch.graph_slot().load().flame.is_none());
    assert!(frame.upgrade().is_none());
    let work = watch.graph_probe().work();
    let generation = watch.graph_slot().generation();
    let before = owner(&hub, &key).await;
    let appended = [
        serde_json::json!({"type":"turn.start","turn_start":{"id":"hidden"}}),
        serde_json::json!({"type":"message","message":{"role":"user","text":"hidden append"}}),
        serde_json::json!({"type":"turn.end","turn_end":{"id":"hidden","status":"done"}}),
    ]
    .into_iter()
    .enumerate()
    .map(|(n, mut event)| {
        event["seq"] = (27 + n).into();
        event["time"] = "2026-11-02T11:00:00Z".into();
        Signal::Event(Box::new(serde_json::from_value(event).unwrap()))
    })
    .collect();
    send(&out, appended).await;
    snapshot(&root, |s| s.seq == 29).await;
    assert_eq!(owner(&hub, &key).await.derivations, before.derivations);
    assert_eq!(watch.graph_probe().work(), work);
    assert_eq!(watch.graph_slot().generation(), generation);
    stop(watch).await;
    hub.close(&key);
}

#[tokio::test]
async fn reset_lost_resume_requires_fresh_root_and_child_replay_before_graph_ready() {
    let (hub, mut streams) = world();
    let key = SessionKey::new("m", "graph-reset-receipts");
    let root = hub.open(key.clone());
    let (_, out) = done("root source", streams.recv()).await.expect("stream");
    let watch = hub.watch_timeline_paused(&key);
    watch.set_graph(Some(query(1)));
    watch.set_active(true);
    replay(&out, "timed").await;
    let (child, child_out) = done("child source", streams.recv()).await.expect("stream");
    let child_slot = hub.open(child.clone());
    replay(&child_out, "timed-child").await;
    let old = snapshot(watch.graph_slot(), |s| s.ready).await;
    watch.set_active(false);
    done(
        "all old receipts released",
        watch.probe().suspended(watch.demand_revision()),
    )
    .await;
    for sender in [&out, &child_out] {
        send(
            sender,
            vec![Signal::Reset, Signal::Lost("held replay".into())],
        )
        .await;
    }
    snapshot(&root, |s| s.reset_epoch == 1).await;
    snapshot(&child_slot, |s| s.reset_epoch == 1).await;
    let jobs = watch.graph_probe().work().jobs;
    for _ in 0..3 {
        let _first_look = crate::timeline::hold_first_look(&key.id);
        let seen = root.generation();
        watch.set_active(true);
        done("acquire consumed during held replay", root.changed(seen)).await;
        assert_eq!(owner(&hub, &key).await.pending, 1);
        assert_ne!(old.ownership_epoch, watch.ownership_epoch());
        watch.set_active(false);
        done(
            "canceled activation joined and released",
            watch.probe().suspended(watch.demand_revision()),
        )
        .await;
        assert_eq!(owner(&hub, &key).await.pending, 0);
        assert_eq!(watch.graph_probe().work().jobs, jobs);
        assert!(
            streams.try_recv().is_err(),
            "no child discovery from carried stale root"
        );
    }
    watch.set_graph(Some(query(2)));
    watch.set_active(true);
    let root_events = events("timed");
    send(&out, signals(&root_events[..3])).await;
    snapshot(watch.graph_slot(), |s| {
        s.query == Some(query(2)) && s.qualified && !s.ready
    })
    .await;
    let seen = child_slot.generation();
    let mut rest = signals(&root_events[3..]);
    rest.push(live());
    send(&out, rest).await;
    done(
        "child acquisition control consumed",
        child_slot.changed(seen),
    )
    .await;
    assert_eq!(owner(&hub, &child).await.pending, 1);
    let before = watch.graph_slot().load().input_revision;
    let child_events = events("timed-child");
    send(&child_out, signals(&child_events[..5])).await;
    let partial = snapshot(watch.graph_slot(), |s| {
        s.query == Some(query(2))
            && s.qualified
            && !s.ready
            && s.input_revision > before
            && s.qualified_children == 1
            && s.replayed_children == 0
    })
    .await;
    let mut rest = signals(&child_events[5..]);
    rest.push(live());
    send(&child_out, rest).await;
    let ready = snapshot(watch.graph_slot(), |s| s.query == Some(query(2)) && s.ready).await;
    assert!(ready.input_revision > partial.input_revision);
    assert_eq!(ready.ownership_epoch, watch.ownership_epoch());
    stop(watch).await;
    hub.close(&key);
    hub.close(&child);
}

#[tokio::test]
async fn graph_demands_children_independently_of_details_and_releases_them_in_chart() {
    let (hub, mut streams) = world();
    let key = SessionKey::new("m", "graph-shared-child");
    let root = hub.open(key.clone());
    let (_, out) = done("root source", streams.recv()).await.expect("stream");
    let watch = hub.watch_timeline_paused(&key);
    watch.set_graph(Some(query(1)));
    watch.set_active(true);
    replay(&out, "timed").await;
    let (child, child_out) = done("Graph child without details", streams.recv())
        .await
        .expect("child");
    replay(&child_out, "timed-child").await;
    snapshot(watch.graph_slot(), |s| s.ready).await;
    let other = hub.watch_timeline(&key);
    other.set_details(true);
    snapshot(other.slot(), |s| s.ready && s.details).await;
    let probe = watch.graph_probe();
    done(
        "shared consumer publication consumed",
        probe.consumed(root.generation()),
    )
    .await;
    let jobs = probe.work().jobs;
    watch.set_details(true);
    watch.set_details(false);
    done("details consumed", probe.observed(watch.demand_revision())).await;
    assert_eq!(probe.work().jobs, jobs);
    watch.set_graph(None);
    snapshot(watch.graph_slot(), |s| s.query.is_none()).await;
    snapshot(watch.slot(), |s| s.ready && !s.details).await;
    assert_eq!(watch.probe().work().owned, 1);
    assert!(
        owner(&hub, &child).await.watching,
        "another child consumer stays active"
    );
    stop(watch).await;
    let other_probe = other.probe();
    drop(other);
    done("other released", other_probe.stopped()).await;
    assert!(!owner(&hub, &child).await.watching);
    hub.close(&key);
}
