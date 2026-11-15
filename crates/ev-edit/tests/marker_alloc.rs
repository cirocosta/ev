//! The git markers follow an ordinary edit without a temporary list of
//! markers (issue #880): a typed character, a new line and a deleted
//! line shift them in place.
//!
//! Its own test target: it installs a global allocator that counts
//! allocations, which no other test may share.

use std::time::{Duration, Instant};

use ev_edit::buffer::Buffer;
use ev_edit::changes::{Changes, Kind};
use ev_gauge::alloc::{Counting, thread_counts};

#[global_allocator]
static ALLOC: Counting = Counting;

/// Markers for `text` against itself, as the worker answers them.
fn answered(text: &str) -> (Changes, Buffer) {
    let mut changes = Changes::default();
    changes.set_head(Some(text));
    let buffer = Buffer::new(text);
    changes.request(buffer.snapshot(), buffer.revision());
    let started = Instant::now();
    while changes.poll().is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the worker answers"
        );
        std::thread::yield_now();
    }
    (changes, buffer)
}

/// Applies the edit `range` -> `text` to the markers, and returns the
/// allocations that took.
fn edit(
    changes: &mut Changes,
    buffer: &mut Buffer,
    range: std::ops::Range<usize>,
    text: &str,
) -> u64 {
    let revision = buffer.revision();
    buffer.replace(range, text);
    let before = thread_counts().0;
    for change in buffer.changes_since(revision).expect("the edit") {
        changes.apply(change);
    }
    thread_counts().0 - before
}

#[test]
fn markers_follow_an_edit_without_a_temporary_list() {
    let text = (0..50).fold(String::new(), |mut text, n| {
        use std::fmt::Write as _;
        let _ = writeln!(text, "line {n}");
        text
    });
    let (mut changes, mut buffer) = answered(&text);
    // a character typed in line 3
    let at = text.find("line 3\n").expect("line 3") + 2;
    assert_eq!(edit(&mut changes, &mut buffer, at..at, "x"), 0);
    assert_eq!(changes.marker(3).kind, Kind::Modified);
    assert_eq!(changes.marker(4).kind, Kind::Unchanged);
    // a line deleted after line 9: line 10 is gone, 9 carries the mark
    let from = buffer.line_start(10);
    assert_eq!(edit(&mut changes, &mut buffer, from - 1..from + 7, ""), 0);
    assert!(changes.marker(9).deleted);
    assert_eq!(changes.marker(10).kind, Kind::Unchanged);
    // a new line in the middle of what is line 19 now ("line 20"); the
    // markers grow by one
    let at = buffer.line_start(19) + 4;
    edit(&mut changes, &mut buffer, at..at, "\n");
    assert_eq!(changes.marker(19).kind, Kind::Modified);
    assert_eq!(changes.marker(20).kind, Kind::Added);
    assert_eq!(changes.marker(21).kind, Kind::Unchanged);
}
