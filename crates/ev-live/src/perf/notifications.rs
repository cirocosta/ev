//! The case of the notification inbox: an edit costs the edit, not the
//! number of notifications held.

use std::hint::black_box;

use ev_client::{Notification, NotifySignal};
use ev_gauge::Run;

use crate::notifications::{Msg, State};

fn notification(n: u32, read: bool, minute_of_day: u32) -> Notification {
    let (hour, minute) = (minute_of_day / 60 % 24, minute_of_day % 60);
    let day = 1 + n / 1440 % 28;
    let at = format!("2026-10-{day:02}T{hour:02}:{minute:02}:00Z");
    serde_json::from_value(serde_json::json!({
        "id": format!("session/{n:08x}"), "kind": "approval",
        "level": if n.is_multiple_of(7) { "quiet" } else { "important" },
        "title": "Approval needed", "created": at, "updated": at, "read": read,
    }))
    .unwrap_or_else(|e| panic!("a notification: {e}"))
}

/// 100,000 unread notifications held; each sample has ten updated (each
/// moves to the front) and one removed, and takes the snapshot the slot
/// would publish: 11 edits at about 3 us each (measured, p95 33 us for
/// the sample), which must not grow with the 100,000 held.
pub(super) fn upsert_remove_100k(run: &mut Run) {
    const HELD: u32 = 100_000;
    let mut state = State::default();
    let all: Vec<Notification> = (0..HELD)
        .map(|n| notification(n, false, n.wrapping_mul(7919) % 40_000))
        .collect();
    state.apply(Msg::Signal("m".into(), NotifySignal::Snapshot(all)));
    let mut published = state.snapshot();
    let mut clock = 40_000;
    for round in 0..300u32 {
        let changes: Vec<Notification> = (0..10u32)
            .map(|k| {
                clock += 1;
                notification((round * 10 + k) * 331 % HELD, false, clock)
            })
            .collect();
        let gone = (round * 17 + 3) * 977 % HELD;
        let removed = format!("session/{gone:08x}");
        published = run.sample(|| {
            for change in changes.iter().cloned() {
                state.apply(Msg::Signal(
                    "m".into(),
                    NotifySignal::Upsert(Box::new(change)),
                ));
            }
            state.apply(Msg::Signal(
                "m".into(),
                NotifySignal::Remove(removed.clone()),
            ));
            state.snapshot()
        });
    }
    black_box(published);
}
