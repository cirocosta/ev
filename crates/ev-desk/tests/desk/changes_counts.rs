//! A count of zero is not drawn: `+24`, not `+24 -0`, in the Changes
//! tab and the list's rows, as a file call in the feed writes it.

use crate::common;

use common::{Bus, Rig};
use ev_live::changes::ListRow;

/// A finished session in `/w` whose one turn edits each of `edits` (a
/// path under `/w`, lines added, lines removed).
fn journal(edits: &[(&str, u64, u64)]) -> String {
    use serde_json::json;
    let mut lines = vec![
        json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{
            "id":"0123456789abcdef0123456789abcdef","cwd":"/w","title":"Counts",
            "settings":{"model":"m","permissions":"ask"}}})
        .to_string(),
    ];
    let mut seq = 1;
    let mut push = |kind: &str, body: serde_json::Value| {
        seq += 1;
        let mut line = json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind});
        line[kind.replace('.', "_")] = body;
        lines.push(line.to_string());
    };
    push("input", json!({"id": "i0", "text": "go", "mode": "queue"}));
    push("turn.start", json!({"id": "t0"}));
    push(
        "message",
        json!({"role": "user", "text": "go", "input": "i0"}),
    );
    for (n, (path, added, removed)) in edits.iter().enumerate() {
        let id = format!("e{n}");
        let path = format!("/w/{path}");
        push(
            "message",
            json!({"role": "assistant", "tool_calls": [{"id": id, "name": "edit_file",
                "arguments": {"path": path, "old": "a", "new": "b"}}]}),
        );
        let mut hunk: Vec<String> = (0..*removed).map(|i| format!("-old {i}")).collect();
        hunk.extend((0..*added).map(|i| format!("+line {i}")));
        push(
            "message",
            json!({"role": "tool", "tool_call_id": id, "text": "edited",
                "facts": {"edit": {"path": path, "added": added, "removed": removed},
                    "diff": {"path": path, "hunks": [{"old_start": 1, "old_lines": removed,
                        "new_start": 1, "new_lines": added, "lines": hunk}]}}}),
        );
    }
    push("message", json!({"role": "assistant", "text": "done"}));
    push(
        "turn.end",
        json!({"id": "t0", "status": "done", "usage": {"input_tokens": 10, "output_tokens": 5}}),
    );
    lines.join("\n")
}

/// Opens the Changes view and waits until its list is drawn.
fn listed(rig: &mut Rig, bus: &Bus, files: usize) {
    rig.desk().show_changes();
    rig.settle("the server is asked", |_| !bus.changes_calls().is_empty());
    rig.settle("the list is drawn", |desk| {
        desk.views()
            .shown_changes()
            .is_some_and(|v| v.snapshot().files.len() == files && v.list_drawn())
    });
}

/// What the list painted on the row of the file `name`, left to right.
fn painted(rig: &mut Rig, name: &str) -> String {
    let view = rig.desk().views().shown_changes().expect("changes");
    let snap = view.snapshot();
    let surface = view.list_view().surface();
    let mut texts: Vec<(f32, String)> = surface
        .shown_rows()
        .filter(|row| match snap.rows.get(row.index) {
            Some(ListRow::File(f)) => snap.files[*f as usize].name() == name,
            _ => false,
        })
        .filter_map(|row| row.chunk)
        .flat_map(|chunk| chunk.texts().iter())
        .map(|text| {
            let words = text
                .shaped
                .glyphs()
                .iter()
                .filter_map(|g| char::from_u32(g.glyph))
                .collect::<String>();
            (text.origin.x, words)
        })
        .collect();
    texts.sort_by(|a, b| a.0.total_cmp(&b.0));
    texts.into_iter().map(|t| t.1).collect::<Vec<_>>().join(" ")
}

fn in_strip(rig: &Rig, label: &str) -> bool {
    rig.rect_of(label).is_some_and(|(_, y, _, _)| y < 40.0)
}

#[test]
fn a_change_that_only_adds_says_plus_and_no_minus_zero() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("README.md", 3, 0), ("src/new.rs", 2, 0)]));
    listed(&mut rig, &bus, 2);
    assert!(in_strip(&rig, "+5"), "the tab's total");
    assert!(!in_strip(&rig, "-0"), "no -0 in the tab");
    assert_eq!(painted(&mut rig, "README.md"), "README.md +3");
    assert_eq!(painted(&mut rig, "new.rs"), "new.rs +2");
}

#[test]
fn a_change_that_only_removes_says_minus_and_no_plus_zero() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("old.rs", 0, 4), ("keep.rs", 1, 1)]));
    listed(&mut rig, &bus, 2);
    assert!(in_strip(&rig, "+1") && in_strip(&rig, "-5"), "both totals");
    assert_eq!(painted(&mut rig, "old.rs"), "old.rs -4");
    assert_eq!(painted(&mut rig, "keep.rs"), "keep.rs +1 -1");
}

/// The narrow diff's back row: "‹ N files" starts on the text edge of the
/// path under it, 24 in from the pane.
#[test]
fn the_back_row_of_a_narrow_diff_starts_on_the_paths_edge() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("README.md", 3, 0), ("src/new.rs", 2, 0)]));
    listed(&mut rig, &bus, 2);
    bus.answer_changes(0, Ok(vec![common::changes::net("/w/README.md", "a", "b")]));
    rig.desk().shown_changes_mut().expect("changes").detail = true;
    rig.nudge();
    rig.settle("the narrow diff shows", |desk| {
        desk.views()
            .shown_changes()
            .is_some_and(|v| v.detail && !v.diff_rows().is_empty())
    });
    rig.pump();
    // the words of a label or a button: the narrowest node so labeled
    let words = |rig: &Rig, label: &str| {
        let geometry = rig.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .filter(|n| n.label() == label)
            .map(|n| n.rect())
            .min_by(|a, b| a.w.total_cmp(&b.w))
            .unwrap_or_else(|| panic!("{label} is on screen"))
    };
    let back = words(&rig, "\u{2039} 2 files");
    let path = words(&rig, "README.md");
    assert!(
        (back.x - path.x).abs() < 0.5,
        "the back row's words at {}, the path at {}",
        back.x,
        path.x
    );
}
