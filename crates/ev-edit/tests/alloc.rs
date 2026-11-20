//! Steady editor frames allocate nothing. Painting a selection costs the lines
//! in view, however many lines are selected. The footer's column lookup on a
//! long line allocates nothing. Counts the measuring thread's allocations.

#![allow(clippy::assert_is_empty)]

use ev_edit::{doc::Document, testing::Rig};
use ev_gauge::alloc::{Counting, installed, thread_counts};
use ev_host::{Key, Modifiers};

#[global_allocator]
static ALLOC: Counting = Counting;

fn lines(n: usize) -> String {
    "abcdefghij\n".repeat(n)
}

/// Allocations of one steady frame, after a few that settle the caches.
fn steady_allocs(rig: &mut Rig) -> u64 {
    for _ in 0..4 {
        rig.nudge();
    }
    let before = thread_counts().0;
    rig.nudge();
    thread_counts().0 - before
}

#[test]
fn a_moved_caret_counts_long_columns_without_allocating() {
    assert!(installed());
    let mut doc = Document::new(&format!("é\r\n{}!", "x".repeat(1 << 20)));
    let start = doc.buffer().line_start(1);
    assert_eq!(start, "é\r\n".len());
    for offset in [(1 << 20) - 2, (1 << 20) - 1, 1 << 20] {
        doc.place_cursor(start + offset);
        let before = thread_counts();
        let column = std::hint::black_box(&doc).column();
        let after = thread_counts();
        assert_eq!(column, offset);
        assert_eq!(
            (after.0 - before.0, after.1 - before.1),
            (0, 0),
            "allocations and bytes requested for column {column}"
        );
    }
}

#[test]
fn a_steady_frame_with_clipboard_text_allocates_nothing() {
    assert!(installed());
    let mut rig = Rig::new("a.txt", &lines(1000), 800.0, 400.0);
    rig.press('y');
    rig.press('y');
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("abcdefghij\n"));
    assert_eq!(steady_allocs(&mut rig), 0);
}

#[test]
fn a_steady_frame_with_an_ordinary_selection_allocates_nothing() {
    assert!(installed());
    let mut rig = Rig::new("a.txt", &lines(1000), 800.0, 400.0);
    rig.press('v');
    for _ in 0..5 {
        rig.press('l');
    }
    rig.nudge();
    assert!(!rig.editor().document().selection_ranges().is_empty());
    assert_eq!(steady_allocs(&mut rig), 0);
    assert_eq!(rig.editor().stats().selection_lines, 1);
}

#[test]
fn a_steady_frame_with_a_huge_block_selection_costs_the_lines_in_view() {
    assert!(installed());
    // 60 rows of 20 px, and the footer
    let mut rig = Rig::new("a.txt", &lines(100_000), 800.0, 1240.0);
    rig.key(Key::char('v'), Modifiers::CTRL);
    rig.press('G');
    rig.press('l');
    // the selection spans every line; the window is 50,000 lines down
    let all = rig.editor().document().selection_ranges();
    assert!(all.len() >= 100_000);
    rig.editor_mut().scroll_to_line(50_000);
    assert_eq!(steady_allocs(&mut rig), 0);
    let in_view = rig.editor().visible_lines();
    assert!(in_view.len() >= 55, "{in_view:?}");
    let work = rig.editor().stats().selection_lines as usize;
    assert!(
        work > 0 && work <= in_view.len() + 2,
        "{work} lines for {} in view",
        in_view.len()
    );
    // the full selection is still there for copying and editing
    assert!(rig.editor().document().selection_ranges().len() >= 100_000);
}
