use std::collections::HashMap;

use ev_protocol::ToolCallItem;

/// Successful reads of one workspace file, with the latest read's location.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadActivity {
    pub count: usize,
    /// One-based displayed turn number.
    pub turn: usize,
    /// Inclusive lines reported by the latest read, not its requested range.
    pub lines: Option<(u64, u64)>,
    /// Persisted completion event order, authoritative over wall-clock time.
    pub seq: u64,
    /// Completion time for presentation and synthetic results.
    pub completed: ev_protocol::Time,
}

impl ReadActivity {
    /// These reads, then `later`'s, as adding them one by one counts them.
    pub(super) fn then(self, later: Self) -> Self {
        let latest = if (later.seq, later.completed) >= (self.seq, self.completed) {
            later
        } else {
            self
        };
        Self {
            count: self.count + later.count,
            ..latest
        }
    }
}

pub(super) fn add(
    reads: &mut HashMap<String, ReadActivity>,
    tool: &ToolCallItem,
    turn: usize,
    cwd: &str,
) {
    if tool.call.name != "read_file" {
        return;
    }
    let Some(result) = tool.result.as_ref() else {
        return;
    };
    if result.failed || result.interrupted || result.skipped {
        return;
    }
    let read = result.facts.as_ref().and_then(|facts| facts.read.as_ref());
    let path = read
        .map(|read| read.path.as_str())
        .filter(|path| !path.is_empty())
        .or_else(|| tool.call.arguments.get("path")?.as_str());
    let Some(path) = path.and_then(|path| relative(path, cwd)) else {
        return;
    };
    let lines = read
        .filter(|read| read.start > 0 && read.end >= read.start)
        .map(|read| (read.start, read.end));
    let activity = reads.entry(path).or_insert(ReadActivity {
        count: 0,
        turn,
        lines,
        seq: result.seq,
        completed: result.time,
    });
    activity.count += 1;
    if (result.seq, result.time) >= (activity.seq, activity.completed) {
        activity.seq = result.seq;
        activity.turn = turn;
        activity.lines = lines;
        activity.completed = result.time;
    }
}

// sessions can run on another machine; normalization must not consult the filesystem.
// walked in place: a running turn's reads are summarized on every event.
fn relative(path: &str, cwd: &str) -> Option<String> {
    fn parts(path: &str) -> impl Iterator<Item = &str> {
        path.split('/').filter(|part| !matches!(*part, "" | "."))
    }
    // a symlink before `..` changes resolution; remote identity is unknown.
    let parent = |path| parts(path).any(|part| part == "..");
    if parent(path) {
        return None;
    }
    let mut rest = parts(path);
    if path.starts_with('/') {
        if !cwd.starts_with('/') || parent(cwd) {
            return None;
        }
        for part in parts(cwd) {
            if rest.next() != Some(part) {
                return None;
            }
        }
    }
    let mut out = String::with_capacity(path.len());
    for part in rest {
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(part);
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::{Facts, ToolCall, ToolResult};
    use serde_json::json;

    fn tool(path: &str, facts: serde_json::Value) -> ToolCallItem {
        let time = chrono::DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").unwrap();
        ToolCallItem {
            time,
            call: ToolCall {
                id: "read".into(),
                name: "read_file".into(),
                arguments: json!({"path":path,"start_line":100}),
            },
            child: None,
            result: Some(ToolResult {
                seq: 0,
                attachments: None,
                time,
                text: String::new(),
                failed: false,
                interrupted: false,
                skipped: false,
                run: None,
                facts: Some(Box::new(serde_json::from_value::<Facts>(facts).unwrap())),
            }),
        }
    }

    #[test]
    fn only_successful_reads_count() {
        for status in [
            "pending",
            "failed",
            "interrupted",
            "skipped",
            "success",
            "other",
        ] {
            let mut tool = tool("file", json!({}));
            match status {
                "pending" => tool.result = None,
                "failed" => tool.result.as_mut().unwrap().failed = true,
                "interrupted" => tool.result.as_mut().unwrap().interrupted = true,
                "skipped" => tool.result.as_mut().unwrap().skipped = true,
                "other" => tool.call.name = "write_file".into(),
                _ => {}
            }
            let mut reads = HashMap::new();
            add(&mut reads, &tool, 1, "/workspace");
            assert_eq!(reads.len(), usize::from(status == "success"), "{status}");
        }
    }

    #[test]
    fn aliases_merge_and_latest_read_replaces_location() {
        let mut reads = HashMap::new();
        add(
            &mut reads,
            &tool(
                "ignored",
                json!({"read":{"path":"/workspace/./file","start":3,"end":8,"total":10}}),
            ),
            1,
            "/workspace",
        );
        add(&mut reads, &tool("./file", json!({})), 2, "/workspace");
        assert_eq!(
            reads["file"],
            ReadActivity {
                count: 2,
                turn: 2,
                lines: None,
                seq: 0,
                completed: tool("file", json!({})).result.unwrap().time,
            }
        );
        add(
            &mut reads,
            &tool(
                "file",
                json!({"read":{"path":"","start":4,"end":7,"total":10}}),
            ),
            3,
            "/workspace",
        );
        assert_eq!(
            reads["file"],
            ReadActivity {
                count: 3,
                turn: 3,
                lines: Some((4, 7)),
                seq: 0,
                completed: tool("file", json!({})).result.unwrap().time,
            }
        );
        for (start, end) in [(0, 0), (8, 7)] {
            add(
                &mut reads,
                &tool(
                    "file",
                    json!({"read":{"path":"file","start":start,"end":end,"total":10}}),
                ),
                4,
                "/workspace",
            );
            assert_eq!(reads["file"].lines, None);
        }
        add(
            &mut reads,
            &tool(
                "file",
                json!({"read":{"path":"/outside/file","start":1,"end":2,"total":2}}),
            ),
            5,
            "/workspace",
        );
        assert_eq!(reads["file"].count, 5);
    }

    #[test]
    fn nested_live_reads_match_memo_fresh_and_child_invalidations() {
        use crate::summary::{Memo, summarize, summarize_with};
        use ev_protocol::{Event, Transcript};

        let messages = [
            json!({"type":"session","session":{"id":"session","cwd":"/workspace"}}),
            json!({"type":"turn.start","turn_start":{"id":"first"}}),
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"outer","name":"codemode","arguments":{}}]}}),
            json!({"type":"codemode.call","codemode_call":{"parent":"outer","call":{"id":"nested","name":"read_file","arguments":{"path":"./file"}}}}),
            json!({"type":"codemode.result","codemode_result":{"parent":"outer","call":"nested","text":"read","facts":{"read":{"path":"/workspace/file","start":2,"end":3,"total":3}}}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"outer","text":"done"}}),
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"child","name":"subagent","arguments":{}}]}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"child","text":"done"}}),
            json!({"type":"turn.end","turn_end":{"id":"first","status":"done"}}),
            json!({"type":"turn.start","turn_start":{"id":"second"}}),
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"next","name":"read_file","arguments":{"path":"file"}}]}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"next","text":"read"}}),
            json!({"type":"turn.end","turn_end":{"id":"second","status":"done"}}),
        ];
        let mut transcript = Transcript::default();
        let mut memo = Memo::default();
        let now = chrono::DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").unwrap();
        for (index, mut value) in messages.into_iter().enumerate() {
            value["seq"] = json!(index + 1);
            value["time"] = json!("2030-01-01T00:00:00Z");
            let event: Event = serde_json::from_value(value).unwrap();
            transcript.push(&event);
            let summary = summarize_with(&transcript, now, &mut memo);
            assert_eq!(summary, summarize(&transcript, now), "event {index}");
            assert_eq!(summary, summarize_with(&transcript, now, &mut memo));
            memo.children_changed();
            assert_eq!(summary, summarize_with(&transcript, now, &mut memo));
            if index >= 4 {
                let second = index >= 11;
                assert_eq!(
                    summary.read("file").unwrap(),
                    ReadActivity {
                        count: if second { 2 } else { 1 },
                        turn: if second { 2 } else { 1 },
                        lines: if second { None } else { Some((2, 3)) },
                        seq: if second { 12 } else { 5 },
                        completed: now,
                    }
                );
            } else {
                assert_eq!(summary.read("file"), None);
            }
        }
        let empty = Transcript::default();
        assert_eq!(
            summarize_with(&empty, now, &mut memo),
            summarize(&empty, now)
        );
        assert_eq!(
            summarize_with(&transcript, now, &mut memo),
            summarize(&transcript, now)
        );
    }

    #[test]
    fn equal_timestamp_parallel_results_use_persisted_completion_order() {
        use crate::summary::{Memo, summarize, summarize_with};
        use ev_protocol::{Event, Transcript};

        let events = [
            json!({"type":"session","session":{"id":"session","cwd":"/workspace"}}),
            json!({"type":"turn.start","turn_start":{"id":"turn"}}),
            json!({"type":"message","message":{"role":"assistant","tool_calls":[
                {"id":"a","name":"read_file","arguments":{"path":"file"}},
                {"id":"b","name":"read_file","arguments":{"path":"file"}}
            ]}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"b","facts":{"read":{"path":"file","start":2,"end":3}}}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"a","facts":{"read":{"path":"file","start":8,"end":9}}}}),
        ];
        let now = chrono::DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").unwrap();
        let mut transcript = Transcript::default();
        let mut memo = Memo::default();
        for (index, mut value) in events.into_iter().enumerate() {
            value["seq"] = json!(index + 1);
            value["time"] = json!(now);
            let event: Event = serde_json::from_value(value).unwrap();
            transcript.push(&event);
            assert_eq!(
                summarize_with(&transcript, now, &mut memo),
                summarize(&transcript, now),
            );
        }
        let summary = summarize_with(&transcript, now, &mut memo);
        let read = summary.read("file").unwrap();
        assert_eq!((read.count, read.lines, read.seq), (2, Some((8, 9)), 5));
    }

    #[test]
    fn persisted_sequence_overrides_wall_clock_order() {
        let mut a = tool("file", json!({"read":{"path":"file","start":8,"end":9}}));
        let mut b = tool("file", json!({"read":{"path":"file","start":2,"end":3}}));
        a.result.as_mut().unwrap().seq = 5;
        b.result.as_mut().unwrap().seq = 4;
        b.result.as_mut().unwrap().time += chrono::Duration::seconds(1);
        let mut reads = HashMap::new();
        add(&mut reads, &a, 1, "/workspace");
        add(&mut reads, &b, 1, "/workspace");
        assert_eq!(reads["file"].count, 2);
        assert_eq!(reads["file"].lines, Some((8, 9)));
    }

    /// a summary keeps a running turn's reads apart and joins them on
    /// lookup: that must count as adding every read in turn does.
    #[test]
    fn joined_reads_count_as_reads_added_in_turn() {
        // (seq, seconds, start line): ties in both, and either order.
        let reads = [
            (5, 0, 1),
            (4, 1, 2),
            (5, 0, 3),
            (6, 0, 4),
            (6, 0, 5),
            (2, 9, 6),
        ];
        let reads = reads.map(|(seq, seconds, line)| {
            let mut read = tool(
                "file",
                json!({"read":{"path":"file","start":line,"end":line}}),
            );
            let result = read.result.as_mut().unwrap();
            result.seq = seq;
            result.time += chrono::Duration::seconds(seconds);
            read
        });
        for order in [[0, 1, 2, 3, 4, 5], [5, 4, 3, 2, 1, 0], [3, 0, 4, 2, 5, 1]] {
            let mut all = HashMap::new();
            for (turn, &read) in order.iter().enumerate() {
                add(&mut all, &reads[read], turn, "/workspace");
            }
            for split in 1..order.len() {
                let (mut finished, mut running) = (HashMap::new(), HashMap::new());
                for (turn, &read) in order.iter().enumerate() {
                    let part = if turn < split {
                        &mut finished
                    } else {
                        &mut running
                    };
                    add(part, &reads[read], turn, "/workspace");
                }
                let joined = finished["file"].then(running["file"]);
                assert_eq!(joined, all["file"], "{order:?} split at {split}");
            }
        }
    }

    #[test]
    fn latest_location_uses_completion_not_call_order() {
        let mut earlier_call = tool("file", json!({"read":{"path":"file","start":8,"end":9}}));
        let later_call = tool("file", json!({"read":{"path":"file","start":2,"end":3}}));
        earlier_call.result.as_mut().unwrap().time += chrono::Duration::seconds(1);
        let mut reads = HashMap::new();
        add(&mut reads, &earlier_call, 1, "/workspace");
        add(&mut reads, &later_call, 1, "/workspace");
        assert_eq!(reads["file"].count, 2);
        assert_eq!(reads["file"].lines, Some((8, 9)));
    }

    #[test]
    fn paths_stay_inside_workspace() {
        for path in [
            "../file",
            "a/../../file",
            "link/../file",
            "/workspace/link/../file",
            "/workspace-other/file",
            "/outside/file",
            "",
            ".",
            "/workspace",
        ] {
            assert_eq!(relative(path, "/workspace"), None, "{path}");
        }
        for path in ["./file", "/workspace/./file", "file"] {
            assert_eq!(relative(path, "/workspace"), Some("file".into()));
        }
        for (path, cwd) in [
            ("a//b/./c/", "/workspace"),
            ("/work/space//a/b/c", "/work/./space/"),
            ("/a/b/c", "/"),
        ] {
            assert_eq!(relative(path, cwd), Some("a/b/c".into()), "{path} {cwd}");
        }
        for (path, cwd) in [
            ("/workspace/file", "workspace"),
            ("/workspace/file", "/workspace/../workspace"),
            ("/work", "/work/space"),
            ("/workspacefile", "/workspace"),
        ] {
            assert_eq!(relative(path, cwd), None, "{path} {cwd}");
        }
        // a relative path never reads the workspace's.
        assert_eq!(relative("file", "../odd"), Some("file".into()));
    }
}
