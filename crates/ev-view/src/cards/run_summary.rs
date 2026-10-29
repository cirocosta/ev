//! bounded group labels keep status and links from competing with inventories.

use crate::tools;
use ev_protocol::ToolCallItem;

pub(super) fn label(calls: &[&ToolCallItem]) -> String {
    let (one, many) = if calls.iter().all(|c| c.call.name == "memory") {
        ("memory action", "memory actions")
    } else if calls
        .iter()
        .all(|c| matches!(c.call.name.as_str(), "shell" | "experiment"))
    {
        ("command", "commands")
    } else {
        ("tool call", "tool calls")
    };
    tools::plural(calls.len(), one, many)
}

pub(super) fn group_label(calls: &[&ToolCallItem], thinking: Option<usize>) -> String {
    match thinking {
        Some(count) if calls.is_empty() => tools::plural(count, "thought", "thoughts"),
        _ => label(calls),
    }
}

pub(super) fn tally(calls: &[&ToolCallItem]) -> String {
    if calls
        .iter()
        .all(|c| matches!(c.call.name.as_str(), "shell" | "experiment"))
    {
        return String::new();
    }
    if calls.iter().all(|c| c.call.name == "memory") {
        let actions = [
            ("add", "added"),
            ("update", "updated"),
            ("forget", "forgotten"),
            ("search", "searched"),
        ];
        let mut parts = actions
            .into_iter()
            .filter_map(|(action, label)| {
                let count = calls
                    .iter()
                    .filter(|c| {
                        c.call
                            .arguments
                            .get("action")
                            .and_then(serde_json::Value::as_str)
                            == Some(action)
                            && tools::succeeded(c.result.as_ref()).is_some()
                    })
                    .count();
                (count > 0).then(|| format!("{count} {label}"))
            })
            .collect::<Vec<_>>();
        // retain a neutral inventory for unfinished, unsuccessful or unknown actions.
        let other: Vec<_> = calls
            .iter()
            .copied()
            .filter(|c| {
                tools::succeeded(c.result.as_ref()).is_none()
                    || !matches!(
                        c.call
                            .arguments
                            .get("action")
                            .and_then(serde_json::Value::as_str),
                        Some("add" | "update" | "forget" | "search")
                    )
            })
            .collect();
        if !other.is_empty() {
            parts.push(bounded(&tools::activity_run_tally(&other)));
        }
        return distinct(calls, parts.join(" · "));
    }
    distinct(calls, bounded(&tools::activity_run_tally(calls)))
}

fn distinct(calls: &[&ToolCallItem], tally: String) -> String {
    if tally == label(calls) {
        String::new()
    } else {
        tally
    }
}

fn bounded(tally: &str) -> String {
    let parts: Vec<_> = tally.split(" · ").collect();
    if parts.len() <= 3 {
        return tally.to_string();
    }
    let other: usize = parts[2..]
        .iter()
        .filter_map(|part| part.split_once(' ')?.0.parse::<usize>().ok())
        .sum();
    format!("{} · {} · {other} other calls", parts[0], parts[1])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, action: &str, outcome: &str) -> ToolCallItem {
        let time = chrono::DateTime::parse_from_rfc3339("2026-10-20T12:00:00Z").unwrap();
        ToolCallItem {
            time,
            call: ev_protocol::ToolCall {
                id: "fixture".into(),
                name: name.into(),
                arguments: serde_json::json!({"action":action}),
            },
            result: (outcome != "pending").then(|| ev_protocol::ToolResult {
                seq: 1,
                time,
                text: String::new(),
                failed: outcome == "failed",
                interrupted: outcome == "interrupted",
                skipped: outcome == "skipped",
                facts: None,
                run: None,
                attachments: None,
            }),
            child: None,
        }
    }

    #[test]
    fn feed_summary_uses_singular_and_avoids_duplicate_inventory() {
        for (name, noun) in [
            ("memory", "memory action"),
            ("shell", "command"),
            ("unknown", "tool call"),
        ] {
            let call = call(name, "search", "done");
            assert_eq!(label(&[&call]), format!("1 {noun}"));
        }
        let unknown = call("unknown", "", "done");
        assert_eq!(tally(&[&unknown, &unknown, &unknown]), "");
        let mixed = call("read_file", "", "done");
        assert_eq!(tally(&[&unknown, &mixed]), "1 tool call · 1 file read");
    }

    #[test]
    fn feed_summary_counts_only_completed_memory_actions() {
        let added = call("memory", "add", "done");
        assert_eq!(tally(&[&added]), "1 added");
        for outcome in ["pending", "failed", "interrupted"] {
            let other = call("memory", "forget", outcome);
            assert_eq!(tally(&[&other]), "", "{outcome}");
            assert_eq!(
                tally(&[&added, &other]),
                "1 added · 1 memory action",
                "{outcome}"
            );
        }
        let skipped = call("memory", "forget", "skipped");
        assert_eq!(tally(&[&added, &skipped]), "1 added · 1 call skipped");
    }

    #[test]
    fn activity_labels_use_singular_only_for_one_call() {
        let time = chrono::DateTime::from_timestamp(0, 0)
            .unwrap()
            .fixed_offset();
        for (names, expected) in [
            (vec!["shell"], "1 command"),
            (vec!["experiment"], "1 command"),
            (vec!["memory"], "1 memory action"),
            (vec!["read_file"], "1 tool call"),
            (vec!["shell", "shell"], "2 commands"),
            (vec!["shell", "experiment"], "2 commands"),
            (vec!["memory", "memory"], "2 memory actions"),
            (vec!["read_file", "read_file"], "2 tool calls"),
            (vec!["memory", "shell"], "2 tool calls"),
            (vec![], "0 memory actions"),
        ] {
            let calls: Vec<_> = names
                .into_iter()
                .map(|name| ToolCallItem {
                    time,
                    call: ev_protocol::ToolCall {
                        id: "label-test".into(),
                        name: name.into(),
                        arguments: serde_json::json!({}),
                    },
                    result: None,
                    child: None,
                })
                .collect();
            let calls: Vec<_> = calls.iter().collect();
            assert_eq!(label(&calls), expected);
            assert_eq!(group_label(&calls, None), expected);
            if !calls.is_empty() {
                assert_eq!(group_label(&calls, Some(2)), expected);
            }
        }
    }

    #[test]
    fn thinking_only_header_has_no_zero_tool_label() {
        assert_eq!(group_label(&[], Some(1)), "1 thought");
        assert_eq!(group_label(&[], Some(9)), "9 thoughts");
    }

    #[test]
    fn long_inventories_leave_room_for_status() {
        assert_eq!(
            bounded("17 files read · 6 searches · 1 machine lookup · 1 memory action · 2 edits"),
            "17 files read · 6 searches · 4 other calls"
        );
        assert_eq!(bounded("3 commands · 2 edits"), "3 commands · 2 edits");
    }
}
