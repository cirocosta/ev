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

/// A session of `turns` turns, each a browser screenshot call whose
/// result carries the image of turn `t`, and a short answer.
#[cfg(feature = "perf")]
pub fn tool_image_session(turns: usize) -> Vec<Event> {
    let time = "2026-10-18T21:41:58Z";
    let mut values = vec![
        json!({"type": "session", "session": {"id": "b120", "cwd": "/w",
        "settings": {"model": "m", "permissions": "full-access"}}}),
    ];
    for t in 0..turns {
        let (width, height) = image_size(t);
        let attachment = json!({"ref": image_ref(t), "name": "Browser screenshot",
            "mime": "image/png", "size": 400_000 + t * 1000, "width": width, "height": height});
        values.push(json!({"type": "turn.start", "turn_start": {"id": format!("t{t}")}}));
        values.push(json!({"type": "message", "message": {"role": "assistant",
            "tool_calls": [{"id": format!("c{t}"), "name": "browser",
            "arguments": {"action": "screenshot"}}]}}));
        values.push(json!({"type": "message", "message": {"role": "tool",
            "tool_call_id": format!("c{t}"),
            "text": "Browser viewport screenshot (untrusted page content).",
            "attachments": [attachment]}}));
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

/// File reads whose compact previews hide most of each ordinary-sized result.
#[cfg(feature = "perf")]
pub fn output_session(lines: usize) -> Vec<Event> {
    use std::fmt::Write as _;

    let mut values = vec![
        json!({"type":"session","session":{"id":"0a17","cwd":"/synthetic",
            "settings":{"model":"fixture","permissions":"full-access"}}}),
        json!({"type":"turn.start","turn_start":{"id":"output-turn"}}),
        json!({"type":"message","message":{"role":"user","text":"Read these files."}}),
    ];
    for file in 0..20 {
        let id = format!("read-{file}");
        let text = (0..lines).fold(String::new(), |mut text, line| {
            writeln!(
                text,
                "{line}: file {file}: an ordinary source line with distinct numbered content"
            )
            .unwrap();
            text
        });
        values.push(json!({"type":"message","message":{"role":"assistant",
            "tool_calls":[{"id":id,"name":"read_file","arguments":{
                "path":format!("/synthetic/file{file}.rs"),"line_count":lines}}]}}));
        values.push(json!({"type":"message","message":{"role":"tool",
            "tool_call_id":id,"text":text}}));
    }
    values.push(json!({"type":"turn.end","turn_end":{"id":"output-turn","status":"done"}}));
    values
        .into_iter()
        .enumerate()
        .map(|(index, mut value)| {
            value["seq"] = json!(index + 1);
            value["time"] = json!("2026-10-20T12:00:00Z");
            serde_json::from_value(value).expect("synthetic output event")
        })
        .collect()
}

/// Synthetic MCP investigation, optionally left waiting for approval.
/// `result_bytes` exercises bounded inspection without real service data.
pub fn mcp_session(result_bytes: usize, pending: bool) -> Vec<Event> {
    let mut values = vec![
        json!({"type":"session","session":{"id":"5c09","cwd":"/synthetic",
            "settings":{"model":"fixture","permissions":"ask"}}}),
        json!({"type":"turn.start","turn_start":{"id":"mcp-turn"}}),
        json!({"type":"message","message":{"role":"user",
            "text":"Investigate DEMO-42 using synthetic service records."}}),
    ];
    let calls = [
        ("discovery", "mcp_search", "catalog", "search", json!({"query":"tickets chat traces"}), "Synthetic services discovered".to_string()),
        ("selection", "mcp_select_tool", "catalog", "select", json!({"server":"tickets","tool":"getJiraIssue"}), "Synthetic tool selected".to_string()),
        ("jira", "mcp__tickets__opaque", "tickets", "getJiraIssue", json!({"issueIdOrKey":"DEMO-42"}), json!({"key":"DEMO-42","description":"synthetic result ".repeat(result_bytes / 17 + 1)}).to_string()),
        ("slack", "mcp__chat__opaque", "chat", "search", json!({"query":"synthetic-private-query from:demo@example.invalid"}), "{\"matches\":[\"Synthetic discussion\"]}".to_string()),
        ("trace", "mcp__honeycomb__opaque", "honeycomb", "get_trace", json!({"trace_id":"0123456789abcdef0123456789abcdef","dataset":"synthetic"}), "{\"service\":\"demo\",\"duration_ms\":123}".to_string()),
        ("failed", "mcp__tickets__failed", "tickets", "getJiraIssue", json!({"issueIdOrKey":"DEMO-43"}), "Synthetic service unavailable".to_string()),
        ("interrupted", "mcp__honeycomb__interrupted", "honeycomb", "get_trace", json!({"trace_id":"abcdef0123456789abcdef0123456789"}), "Interrupted; remote outcome unknown".to_string()),
    ];
    for (id, name, server, tool, arguments, output) in calls {
        values.push(json!({"type":"message","message":{"role":"assistant",
            "tool_calls":[{"id":id,"name":name,"arguments":arguments}],
            "mcp_calls":{(id):{"server":server,"tool":tool}}}}));
        values.push(json!({"type":"message","message":{"role":"tool",
            "tool_call_id":id,"text":output,"failed":id == "failed" || id == "interrupted",
            "interrupted":id == "interrupted"}}));
    }
    if pending {
        values.push(json!({"type":"message","message":{"role":"assistant",
            "tool_calls":[{"id":"pending","name":"mcp__chat__pending",
                "arguments":{"query":"synthetic-sensitive-query"}}],
            "mcp_calls":{"pending":{"server":"chat","tool":"search"}}}}));
        values.push(json!({"type":"approval","approval":{"id":"mcp-approval",
            "call_id":"pending","tool":"mcp__chat__pending",
            "effect":"Search synthetic chat records"}}));
    } else {
        values.push(json!({"type":"turn.end","turn_end":{"id":"mcp-turn","status":"done"}}));
    }
    values
        .into_iter()
        .enumerate()
        .map(|(index, mut value)| {
            value["seq"] = json!(index + 1);
            value["time"] = json!("2026-10-20T12:00:00Z");
            serde_json::from_value(value).expect("synthetic MCP event")
        })
        .collect()
}
