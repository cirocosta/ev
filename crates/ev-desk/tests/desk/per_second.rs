//! Work the window does on a timer must not grow with what it holds.

use std::sync::Arc;

use ev_desk::sidebar::{SeenIndex, seen_copies};
use ev_live::SessionKey;

fn key(n: usize) -> SessionKey {
    SessionKey::new("alpha", &format!("session-{n}"))
}

/// An index of `n` sessions, and the entries one more mark copies.
fn cost_of_a_mark(n: usize) -> (Arc<SeenIndex>, usize) {
    let mut index = Arc::new(SeenIndex::default());
    for at in 0..n {
        index = index.with(&key(at), 1_000 + i64::try_from(at).expect("small"));
    }
    let before = seen_copies();
    let marked = index.with(&key(0), 9_999);
    let cost = seen_copies() - before;
    assert_eq!(marked.last(&key(0)), Some(9_999));
    assert_eq!(index.last(&key(0)), Some(1_000), "the old index is intact");
    (marked, cost)
}

#[test]
fn marking_a_session_seen_copies_a_number_of_entries_that_does_not_grow_with_the_index() {
    let (_, small) = cost_of_a_mark(500);
    let (big, large) = cost_of_a_mark(50_000);
    assert!(
        large <= small + 8,
        "500 sessions copy {small}, 50,000 {large}"
    );
    assert!(large < 400, "a mark copied {large} entries");
    // and the 50,000 are all still there
    for at in [1, 777, 49_999] {
        assert_eq!(
            big.last(&key(at)),
            Some(1_000 + i64::try_from(at).expect("small"))
        );
    }
    assert!(big.unread(&key(3), i64::MAX));
}
