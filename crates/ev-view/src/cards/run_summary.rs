//! bounded group labels keep status and links from competing with inventories.

use crate::tools;
use ev_protocol::ToolCallItem;

pub(super) fn label(calls: &[&ToolCallItem]) -> String {
    let noun = if calls.iter().all(|c| c.call.name == "memory") {
        "memory actions"
    } else if calls
        .iter()
        .all(|c| matches!(c.call.name.as_str(), "shell" | "experiment"))
    {
        "commands"
    } else {
        "tool calls"
    };
    format!("{} {noun}", calls.len())
}

pub(super) fn group_label(calls: &[&ToolCallItem], thinking: Option<usize>) -> String {
    match thinking {
        Some(count) if calls.is_empty() => format!("{count} thinking"),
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
        let parts = actions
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
                            && !c.result.as_ref().is_some_and(|r| r.skipped)
                    })
                    .count();
                (count > 0).then(|| format!("{count} {label}"))
            })
            .collect::<Vec<_>>();
        // unknown actions and skipped calls retain the exact generic tally.
        let known: usize = calls
            .iter()
            .filter(|c| {
                matches!(
                    c.call
                        .arguments
                        .get("action")
                        .and_then(serde_json::Value::as_str),
                    Some("add" | "update" | "forget" | "search")
                ) && !c.result.as_ref().is_some_and(|r| r.skipped)
            })
            .count();
        if known == calls.len() {
            return parts.join(" · ");
        }
    }
    bounded(&tools::activity_run_tally(calls))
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
    #[test]
    fn thinking_only_header_has_no_zero_tool_label() {
        assert_eq!(group_label(&[], Some(1)), "1 thinking");
        assert_eq!(group_label(&[], Some(2)), "2 thinking");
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
