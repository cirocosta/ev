//! outcome eviction must not add queued composer inputs or hide its approval.

use std::sync::mpsc;
use std::time::Duration;

use crate::common::approval_waits::Harness;
use ev_live::{Fate, RowBody};
use serde_json::json;

#[test]
fn evicting_an_outcome_keeps_the_approval_viewport_after_local_commands_are_folded() {
    let mut h = Harness::new(false, false);
    h.click(true);
    let request = h.next();
    let id = request.finish(&mut h.rig, Ok(()));
    h.evict_result(id);
    let key = h.rig.desk().active_key().expect("session").clone();
    assert!(matches!(
        h.rig.desk().hub().requests().load().fate(&key, id),
        Fate::Unknown
    ));

    // this query uses the same local FIFO as Submit's Local::Sent. Its
    // answer proves all prior local marker effects were folded; request
    // acceptance alone does not establish that order.
    let tool = h
        .rig
        .desk()
        .feed()
        .expect("feed")
        .snapshot()
        .rows
        .iter()
        .find(|row| matches!(&*row.body, RowBody::Tool(_)))
        .expect("shell call")
        .id;
    let (sent, received) = mpsc::channel();
    h.rig
        .desk()
        .hub()
        .shell_transcript(&key, tool, move |answer| {
            sent.send(answer).expect("barrier observer");
        });
    received
        .recv_timeout(Duration::from_secs(20))
        .expect("local FIFO barrier")
        .expect("actual shell query ran in the Folder");

    // a subsequent journal publication exposes that exact folded state,
    // even if local updates were still waiting for their publish interval.
    let seq = h.publish("voice", json!({"action":"start","by":"reader"}));
    let source = h.slot().load();
    assert_eq!(source.seq, seq);
    let pending: Vec<_> = source
        .pending
        .iter()
        .map(|input| input.id.to_string())
        .collect();
    if !pending.is_empty() {
        let expected: Vec<_> = (1..=ev_live::request::OUTCOMES)
            .map(|n| format!("evict-{n}"))
            .collect();
        assert_eq!(
            pending, expected,
            "all 64 marker inputs reached the real Folder publication"
        );
        assert!(
            source
                .pending
                .iter()
                .all(|input| input.mine && !input.recorded)
        );
    }
    h.journal_consumed(seq);
    assert!(
        h.rig
            .desk()
            .feed()
            .expect("feed")
            .composer
            .error()
            .is_some_and(|error| error.contains("unknown"))
    );
    let row = source.approval_row.expect("same approval").0;
    let view = h.rig.desk().feed().expect("feed").view();
    let viewport = view.surface().shown_viewport();
    let shown = view
        .surface()
        .shown_rows()
        .any(|shown| shown.id == row && shown.chunk.is_some());
    eprintln!(
        "after local FIFO + journal barrier: own_pending={} viewport={viewport:?} target_shown={shown} layout={:?}",
        pending.len(),
        view.layout()
    );
    if !pending.is_empty() {
        assert!(
            viewport.is_empty(),
            "marker rows consume the actual feed viewport"
        );
        assert!(!shown, "the approval cannot be shown in the collapsed feed");
        assert!(!view.layout().expect("layout").needs_frame);
    }
    assert!(
        pending.is_empty(),
        "outcome-eviction markers must not become pending input rows"
    );
    assert!(!viewport.is_empty() && shown);
    h.click(false);
    h.absence();
    let seq = h.publish("decision", json!({"approval":"a","approved":true}));
    h.journal_consumed(seq);
    let composer = &h.rig.desk().feed().expect("feed").composer;
    assert!(!composer.is_deciding() && composer.error().is_none());
}
