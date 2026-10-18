//! Sessions made up for tests and timings.

use ev_protocol::Event;
use serde_json::{Value, json};

/// A session of one turn that edits `edits` files, each change a diff of
/// `hunks` hunks of 23 lines, some of them long, as the server records
/// them.
pub fn diff_session(edits: usize, hunks: usize) -> Vec<Event> {
    diff_session_in(edits, hunks, "src")
}

/// `diff_session` with the files in `/w/DIR`.
pub fn diff_session_in(edits: usize, hunks: usize, dir: &str) -> Vec<Event> {
    let time = "2026-10-18T21:41:58Z";
    let mut values = vec![
        json!({"type": "session", "session": {"id": "d1ff", "cwd": "/w",
            "settings": {"model": "m", "permissions": "full-access"}}}),
        json!({"type": "input", "input": {"id": "i", "text": "Edit", "mode": "queue"}}),
        json!({"type": "turn.start", "turn_start": {"id": "t"}}),
        json!({"type": "message", "message": {"role": "user", "text": "Edit", "input": "i"}}),
    ];
    for edit in 0..edits {
        let path = format!("/w/{dir}/file{edit}.rs");
        let hunks: Vec<Value> = (0..hunks).map(hunk).collect();
        let call = format!("c{edit}");
        values.push(json!({"type": "message", "message": {"role": "assistant",
            "tool_calls": [{"id": call, "name": "edit_file",
                "arguments": {"path": path, "old_string": "a", "new_string": "b"}}]}}));
        values.push(json!({"type": "message", "message": {"role": "tool",
            "text": format!("edited {path}"), "tool_call_id": call,
            "facts": {"edit": {"path": path, "added": 10 * hunks.len(),
                "removed": 10 * hunks.len()}, "diff": {"path": path, "hunks": hunks}}}}));
    }
    values.push(json!({"type": "message", "message": {"role": "assistant", "text": "Done."}}));
    values.push(json!({"type": "turn.end", "turn_end": {"id": "t", "status": "done"}}));
    values
        .into_iter()
        .enumerate()
        .map(|(i, mut v)| {
            v["seq"] = (i as u64 + 1).into();
            v["time"] = time.into();
            serde_json::from_value(v).unwrap()
        })
        .collect()
}

/// Hunk `h` of a diff: a context line, 10 lines replaced by 10, one of
/// them long, and 2 context lines.
fn hunk(h: usize) -> Value {
    let start = 1 + h * 60;
    let mut lines = vec![format!(" fn context_{h}() {{")];
    lines.extend((0..10).map(|i| format!("-    let value_{i} = compute({i}, {h});")));
    lines.extend((0..10).map(|i| {
        let long = if i == 3 {
            "x".repeat(180)
        } else {
            String::new()
        };
        format!("+    let value_{i} = compute_faster({i}, {h}); {long}")
    }));
    lines.extend((0..2).map(|i| format!("     // unchanged {i}")));
    json!({"old_start": start, "old_lines": 13, "new_start": start,
        "new_lines": 13, "section": format!("impl Thing{h} {{"), "lines": lines})
}
