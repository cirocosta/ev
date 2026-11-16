use super::*;
use crate::timeline::TimelineLog;

#[test]
fn cancellable_and_public_accounting_keep_the_pinned_slice_oracles() {
    let events: Vec<ev_protocol::Event> =
        include_str!("../../../../ev-protocol/tests/fixtures/timeline-study.jsonl")
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
    let now = events.last().unwrap().time;
    let transcript = ev_protocol::Transcript::from_events(&events);
    let mut log = TimelineLog::default();
    log.watch(true);
    let own = log.current(&transcript, now);
    let start = own.turns.get(0).unwrap().nodes[0].span.start;
    let key = SessionKey::new("m", "root");
    let cancel = tokio_util::sync::CancellationToken::new();
    for (from, to, expected) in [
        (0, 10_000, 10_000),
        (8_100, 11_100, 3_000),
        (28_000, 36_000, 12_000),
        (100_000, 120_000, 0),
    ] {
        let range = Some((start + from, start + to));
        let public = aggregate(&key, &own, &[], range, now.timestamp_millis());
        let private = aggregate_walk(
            &key,
            &own,
            &[],
            range,
            now.timestamp_millis(),
            &mut Walk::new(Some(&cancel)),
        )
        .unwrap();
        assert_eq!(public, private);
        assert_eq!(private.aggregate_ms, expected);
    }
    let full = aggregate_walk(
        &key,
        &own,
        &[],
        None,
        now.timestamp_millis(),
        &mut Walk::new(Some(&cancel)),
    )
    .unwrap();
    assert_eq!(full.inclusive_ms, 73_000);
    cancel.cancel();
    assert!(
        aggregate_walk(
            &key,
            &own,
            &[],
            None,
            now.timestamp_millis(),
            &mut Walk::new(Some(&cancel))
        )
        .is_err()
    );
}
