//! cache identity includes actions, not only their note text.

use super::*;
use ev_live::RowId;
use ev_live::row::{ApprovalRow, Decision};

fn rows() -> Tree<LiveRow> {
    (1..=2)
        .map(|id| LiveRow {
            id: RowId(id),
            rev: 1,
            depth: 1,
            fold: Fold::None,
            body: Arc::new(RowBody::Approval(ApprovalRow {
                tool: "shell".into(),
                effect: "effect".into(),
                call_id: "same-call".into(),
                call: None,
                subject: "".into(),
                required: false,
                decision: Decision::Pending,
                reason: "".into(),
            })),
        })
        .collect()
}

#[test]
fn root_target_and_busy_changes_revise_only_the_target_rows_and_reader_context() {
    let base = FeedList::new(rows(), Arc::default());
    let note: Arc<str> = "the same note".into();
    let ready = base
        .with_waits(Waits {
            approval: Some(RowId(1)),
            note: Some(Arc::clone(&note)),
            ..Waits::default()
        })
        .expect("root context");
    assert!(!base.same_reader_state(&ready));
    assert!(ready.get(0).expect("root").can_answer());
    assert!(!ready.get(1).expect("other").can_answer());
    assert_eq!(
        base.get(1).expect("other").rev(),
        ready.get(1).expect("other").rev()
    );
    assert!(
        ready.with_waits((*ready.waits).clone()).is_none(),
        "unchanged inputs keep the context allocation"
    );
    let busy = ready
        .with_waits(Waits {
            busy: Some(RowId(1)),
            ..(*ready.waits).clone()
        })
        .expect("busy without a text change");
    assert!(!busy.same_reader_state(&ready));
    assert_ne!(
        busy.get(0).expect("root").rev(),
        ready.get(0).expect("root").rev()
    );
    assert!(busy.get(0).expect("root").answering());
    let moved = busy
        .with_waits(Waits {
            approval: Some(RowId(2)),
            busy: None,
            ..(*busy.waits).clone()
        })
        .expect("new target");
    assert!(!moved.get(0).expect("departed target").can_answer());
    assert!(moved.get(0).expect("departed target").note().is_none());
    assert!(moved.get(1).expect("new target").can_answer());
    assert_eq!(
        moved.get(1).expect("new target").note().map(|s| &**s),
        Some("the same note")
    );
}
