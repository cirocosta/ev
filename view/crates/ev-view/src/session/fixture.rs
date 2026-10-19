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

/// A session of `turns` turns, each a question with one image of its own,
/// sized from wide to tall, and a short answer.
#[cfg(feature = "perf")]
pub fn image_session(turns: usize) -> Vec<Event> {
    let time = "2026-10-18T21:41:58Z";
    let mut values = vec![
        json!({"type": "session", "session": {"id": "1a6e", "cwd": "/w",
        "settings": {"model": "m", "permissions": "full-access"}}}),
    ];
    for t in 0..turns {
        let (width, height) = image_size(t);
        let input = format!("i{t}");
        let attachment = json!({"ref": image_ref(t), "name": format!("Screenshot {}", t + 1),
            "mime": "image/png", "size": 400_000 + t * 1000, "width": width, "height": height});
        values.push(
            json!({"type": "input", "input": {"id": input, "text": "What is wrong here?",
            "mode": "queue", "attachments": [attachment]}}),
        );
        values.push(json!({"type": "turn.start", "turn_start": {"id": format!("t{t}")}}));
        values.push(json!({"type": "message", "message": {"role": "user",
            "text": "What is wrong here?", "input": input, "attachments": [attachment]}}));
        values.push(json!({"type": "message", "message": {"role": "assistant",
            "text": "The button overlaps the label; give the row a gap."}}));
        values.push(
            json!({"type": "turn.end", "turn_end": {"id": format!("t{t}"),
            "status": "done"}}),
        );
    }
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

/// A session of `turns` turns, each a short question and `answer`.
#[cfg(feature = "perf")]
pub fn answer_session(turns: usize, answer: &str) -> Vec<Event> {
    let time = "2026-10-18T21:41:58Z";
    let mut values = vec![
        json!({"type": "session", "session": {"id": "a115", "cwd": "/w",
        "settings": {"model": "m", "permissions": "full-access"}}}),
    ];
    for t in 0..turns {
        let input = format!("i{t}");
        values.push(
            json!({"type": "input", "input": {"id": input, "text": "Explain it.",
            "mode": "queue"}}),
        );
        values.push(json!({"type": "turn.start", "turn_start": {"id": format!("t{t}")}}));
        values.push(json!({"type": "message", "message": {"role": "user",
            "text": "Explain it.", "input": input}}));
        values.push(json!({"type": "message", "message": {"role": "assistant",
            "text": answer}}));
        values.push(
            json!({"type": "turn.end", "turn_end": {"id": format!("t{t}"),
            "status": "done"}}),
        );
    }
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

/// The ref of the image of turn `t`.
#[cfg(feature = "perf")]
pub fn image_ref(t: usize) -> String {
    format!("{t:064x}")
}

/// The size of the image of turn `t`: screenshots of many shapes.
#[cfg(feature = "perf")]
pub fn image_size(t: usize) -> (u32, u32) {
    [
        (2048, 1280),
        (1280, 2048),
        (800, 600),
        (2048, 400),
        (600, 1600),
    ][t % 5]
}
