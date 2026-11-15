//! The toolbar's change totals: the lines the session's file edits
//! added and removed, as the old bar words them.

use crate::common;

use common::{Rig, journal};

/// The labels of the nodes in the toolbar's strip that look like totals.
fn totals(rig: &Rig) -> Vec<String> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|n| n.rect().y < 46.0)
        .map(|n| n.label().to_owned())
        .filter(|l| l.starts_with('+') && l.contains(','))
        .collect()
}

/// A human save after the turn, as the summary counts it.
fn save(seq: u64, added: u64, removed: u64) -> String {
    serde_json::json!({
        "seq": seq, "time": "2026-10-18T10:00:00Z", "type": "file.edit",
        "file_edit": {"client": "person", "edit": {"path": "/w/a.rs",
            "added": added, "removed": removed,
            "before_hash": "a".repeat(16), "after_hash": "b".repeat(16)}}
    })
    .to_string()
}

#[test]
fn a_session_with_edits_shows_what_they_added_and_removed() {
    let text = format!(
        "{}\n{}\n{}",
        journal(&[("hello", "hi")]),
        save(7, 10, 12),
        save(8, 3, 0)
    );
    let mut rig = Rig::with_journal(&text);
    rig.settle("the summary counts the saves", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().summary.edits.added == 13)
    });
    assert_eq!(totals(&rig), ["+13,-12"]);
}

#[test]
fn a_session_without_edits_shows_plus_zero_zero() {
    let rig = Rig::with_journal(&journal(&[("hello", "hi")]));
    assert_eq!(totals(&rig), ["+0,0"]);
}
