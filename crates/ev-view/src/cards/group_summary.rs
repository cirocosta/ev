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

pub(super) fn group_label(calls: &[&ToolCallItem], thinking: usize) -> String {
    if calls.is_empty() {
        tools::plural(thinking, "thought", "thoughts")
    } else {
        label(calls)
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
            parts.push(bounded(&tools::group_tally(&other)));
        }
        return distinct(calls, parts.join(" · "));
    }
    distinct(calls, bounded(&tools::group_tally(calls)))
}

/// The memory actions `tally` counts apart once they succeed.
const ACTIONS: [&str; 4] = ["add", "update", "forget", "search"];
/// The parts `bounded` keeps of a tally before it sums the rest.
const PARTS: usize = 3;

/// What `label` and `tally` say of a group, taken a call at a time. Two
/// groups hash alike exactly when both texts read alike, so a layout can
/// tell whether a header changed without building its texts: they cost
/// model.update.open some 44,000 allocations an event.
#[derive(Default)]
pub(super) struct Facts {
    calls: usize,
    /// calls closed before they ran.
    skipped: usize,
    /// some call is no memory action, or no command: `label` and `tally`
    /// word groups of only those on their own.
    beyond_memory: bool,
    beyond_commands: bool,
    /// memory actions that succeeded, in the order of `ACTIONS`.
    actions: [usize; ACTIONS.len()],
    /// the first nouns of the calls that ran, with how many each counts.
    nouns: [(&'static str, usize); PARTS],
    named: usize,
    /// a further noun: `bounded` sums whatever follows the second.
    more: bool,
}

impl Facts {
    pub(super) fn add(&mut self, call: &ToolCallItem) {
        let name = call.call.name.as_str();
        self.calls += 1;
        self.beyond_memory |= name != "memory";
        self.beyond_commands |= !matches!(name, "shell" | "experiment");
        if call.result.as_ref().is_some_and(|result| result.skipped) {
            self.skipped += 1;
            return;
        }
        if name == "memory" && tools::succeeded(call.result.as_ref()).is_some() {
            let action = call
                .call
                .arguments
                .get("action")
                .and_then(serde_json::Value::as_str);
            if let Some(action) = ACTIONS.iter().position(|a| Some(*a) == action) {
                self.actions[action] += 1;
            }
        }
        let (noun, _) = tools::activity_noun(name);
        let named = &mut self.nouns[..self.named];
        if let Some((_, count)) = named.iter_mut().find(|(n, _)| *n == noun) {
            *count += 1;
        } else if self.named < PARTS {
            self.nouns[self.named] = (noun, 1);
            self.named += 1;
        } else {
            self.more = true;
        }
    }
}

impl std::hash::Hash for Facts {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        // every label counts the calls, which also gives the count a
        // tally leaves out: other memory actions, or other calls.
        self.calls.hash(state);
        if !self.beyond_commands {
            // commands have no tally.
            state.write_u8(0);
        } else if !self.beyond_memory {
            state.write_u8(1);
            (self.actions, self.skipped).hash(state);
        } else {
            let nouns = &self.nouns[..self.named];
            let parts = nouns.len() + usize::from(self.more) + usize::from(self.skipped > 0);
            if parts > PARTS {
                state.write_u8(2);
                nouns[..PARTS - 1].hash(state);
            } else {
                state.write_u8(3);
                (nouns, self.skipped).hash(state);
            }
        }
    }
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

    /// a layout hashes `Facts` in place of the header's texts, so the hash
    /// must tell groups apart exactly as the texts do: over every group
    /// of up to five of these calls, in every order.
    #[test]
    fn facts_tell_groups_apart_exactly_as_the_texts_do() {
        use std::collections::HashMap;
        use std::hash::{Hash, Hasher};
        let kinds = [
            call("shell", "", "done"),
            call("experiment", "", "pending"),
            call("read_file", "", "done"),
            call("edit_file", "", "done"),
            // the noun of an edit, from another tool.
            call("write_file", "", "failed"),
            call("unknown", "", "interrupted"),
            call("grep_files", "", "skipped"),
            call("memory", "add", "done"),
            call("memory", "forget", "done"),
            call("memory", "add", "failed"),
            call("memory", "list", "done"),
            call("memory", "search", "skipped"),
        ];
        let mut by_text: HashMap<(String, String), u64> = HashMap::new();
        let mut by_facts: HashMap<u64, (String, String)> = HashMap::new();
        let mut group: Vec<&ToolCallItem> = Vec::new();
        // each index is a group in base `kinds.len()`, one more digit a round.
        for len in 0..=5 {
            for mut index in 0..kinds.len().pow(len) {
                group.clear();
                for _ in 0..len {
                    group.push(&kinds[index % kinds.len()]);
                    index /= kinds.len();
                }
                let mut facts = Facts::default();
                for call in &group {
                    facts.add(call);
                }
                let mut hash = std::hash::DefaultHasher::new();
                facts.hash(&mut hash);
                let (facts, text) = (hash.finish(), (label(&group), tally(&group)));
                let names = || group.iter().map(|c| &c.call.name).collect::<Vec<_>>();
                assert_eq!(
                    *by_text.entry(text.clone()).or_insert(facts),
                    facts,
                    "{text:?} reads as another group does, with other facts: {:?}",
                    names()
                );
                assert_eq!(
                    *by_facts.entry(facts).or_insert_with(|| text.clone()),
                    text,
                    "another group has these facts, and reads otherwise: {:?}",
                    names()
                );
            }
        }
        // the enumeration reached the bounded tally and each wording.
        for text in [
            ("5 tool calls", "1 command · 1 file read · 3 other calls"),
            ("2 memory actions", "1 added · 1 call skipped"),
            ("3 commands", ""),
            ("2 tool calls", ""),
        ] {
            assert!(
                by_text.contains_key(&(text.0.to_string(), text.1.to_string())),
                "{text:?}"
            );
        }
    }

    #[test]
    fn thinking_only_header_has_no_zero_tool_label() {
        assert_eq!(group_label(&[], 1), "1 thought");
        assert_eq!(group_label(&[], 9), "9 thoughts");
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
