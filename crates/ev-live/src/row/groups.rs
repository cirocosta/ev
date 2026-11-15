//! Activity groups: a run of at least two consecutive tool calls and
//! thinking segments, nested under one header.
//!
//! A group keeps running totals (`Agg`) so that an item joining it, or a
//! result arriving for one of its items, costs the same whatever the
//! group's size: the item's [`Contrib`] is added or swapped, and the head
//! is built again from the totals.

use std::sync::Arc;

use ev_protocol::Time;

use super::model::{Fold, GroupHead};
use super::tools::{count_tests, noun, plural};

/// How many nouns activity counts tell apart.
const NOUNS: usize = 14;
/// The parts a tally keeps before it sums the rest.
const PARTS: usize = 3;
/// The memory actions a memory group tallies apart.
const ACTIONS: [(&str, &str); 4] = [
    ("add", "added"),
    ("update", "updated"),
    ("forget", "forgotten"),
    ("search", "searched"),
];

/// The index of a tool's noun, in the order of [`NOUN_NAMES`].
fn noun_index(name: &str) -> u8 {
    match name {
        "shell" => 0,
        "read_file" => 1,
        "write_file" | "edit_file" => 2,
        "machines" => 3,
        "glob_files" | "grep_files" => 4,
        "subagent" => 5,
        "codemode" => 6,
        "skill" => 7,
        "memory" => 8,
        "browser" => 9,
        "mcp_search" => 10,
        "mcp_select_tool" => 11,
        n if n.starts_with("mcp__") => 12,
        _ => 13,
    }
}

const NOUN_NAMES: [&str; NOUNS] = [
    "shell",
    "read_file",
    "edit_file",
    "machines",
    "grep_files",
    "subagent",
    "codemode",
    "skill",
    "memory",
    "browser",
    "mcp_search",
    "mcp_select_tool",
    "mcp__x__y",
    "other",
];

/// What one item adds to its group.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent facts of one call
pub struct Contrib {
    /// 0 for an item that is not a member, 1 for a call, 2 for a thought.
    pub kind: u8,
    noun: u8,
    shell: bool,
    memory: bool,
    pub failed: bool,
    pub live: bool,
    skipped: bool,
    /// When the call ran by the server's measure; none for a call that
    /// has not finished or has no measure.
    pub run: Option<(Time, Time)>,
    /// 1 to 4 for a memory action that succeeded, as in `ACTIONS`.
    mem_action: u8,
    pub added: u64,
    pub removed: u64,
    pub tests: (u64, u64),
}

pub const CALL: u8 = 1;
pub const THOUGHT: u8 = 2;

impl Contrib {
    pub fn thought(live: bool) -> Self {
        Self {
            kind: THOUGHT,
            live,
            ..Self::default()
        }
    }

    /// A call's share. `ok` says it ran and took effect.
    pub fn call(name: &str, action: &str, ok: bool, skipped: bool) -> Self {
        let mem_action = if name == "memory" && ok {
            ACTIONS
                .iter()
                .position(|(a, _)| *a == action)
                .map_or(0, |at| u8::try_from(at).map_or(0, |n| n + 1))
        } else {
            0
        };
        Self {
            kind: CALL,
            noun: noun_index(name),
            shell: matches!(name, "shell" | "experiment"),
            memory: name == "memory",
            skipped,
            mem_action,
            ..Self::default()
        }
    }
}

/// The running totals of a group.
#[derive(Clone, Debug, Default)]
pub struct Agg {
    pub calls: u32,
    pub thoughts: u32,
    non_shell: u32,
    non_memory: u32,
    pub failed: u32,
    pub live: u32,
    skipped: u32,
    pub added: u64,
    pub removed: u64,
    tests: (u64, u64),
    nouns: [u32; NOUNS],
    /// The nouns that have calls, in order of first appearance.
    order: Vec<u8>,
    actions: [u32; 4],
    other: u32,
    other_skipped: u32,
    /// Calls with no measured run, which leave the group untimed.
    untimed: u32,
    /// The earliest start and the latest end of the measured runs. A
    /// result only ever turns an untimed call into a timed one, so the
    /// span grows and never has to shrink.
    span: Option<(Time, Time)>,
}

impl Agg {
    pub fn add(&mut self, c: &Contrib) {
        match c.kind {
            CALL => {
                self.calls += 1;
                self.non_shell += u32::from(!c.shell);
                self.non_memory += u32::from(!c.memory);
                self.skipped += u32::from(c.skipped);
                match c.run {
                    Some((a, b)) => {
                        self.span = Some(self.span.map_or((a, b), |(s, e)| (s.min(a), e.max(b))));
                    }
                    None => self.untimed += 1,
                }
                if c.skipped {
                    // a skipped call is counted apart from the nouns.
                } else {
                    let n = c.noun as usize;
                    if !self.order.contains(&c.noun) {
                        self.order.push(c.noun);
                    }
                    self.nouns[n] += 1;
                }
                if c.mem_action > 0 {
                    self.actions[c.mem_action as usize - 1] += 1;
                } else if c.memory {
                    self.other += 1;
                    self.other_skipped += u32::from(c.skipped);
                }
            }
            THOUGHT => self.thoughts += 1,
            _ => return,
        }
        self.failed += u32::from(c.failed);
        self.live += u32::from(c.live);
        self.added += c.added;
        self.removed += c.removed;
        self.tests.0 += c.tests.0;
        self.tests.1 += c.tests.1;
    }

    /// Swaps an item's old share for its new one. A noun keeps its place
    /// in the order of first appearance unless no call of it is left.
    pub fn replace(&mut self, old: &Contrib, new: &Contrib) {
        self.sub(old);
        self.add(new);
        let nouns = self.nouns;
        self.order.retain(|&n| nouns[n as usize] > 0);
    }

    fn sub(&mut self, c: &Contrib) {
        match c.kind {
            CALL => {
                self.calls -= 1;
                self.non_shell -= u32::from(!c.shell);
                self.non_memory -= u32::from(!c.memory);
                self.skipped -= u32::from(c.skipped);
                self.untimed -= u32::from(c.run.is_none());
                if !c.skipped {
                    let n = c.noun as usize;
                    // the noun stays in `order` until `replace` has
                    // seen whether it came back.
                    self.nouns[n] -= 1;
                }
                if c.mem_action > 0 {
                    self.actions[c.mem_action as usize - 1] -= 1;
                } else if c.memory {
                    self.other -= 1;
                    self.other_skipped -= u32::from(c.skipped);
                }
            }
            THOUGHT => self.thoughts -= 1,
            _ => return,
        }
        self.failed -= u32::from(c.failed);
        self.live -= u32::from(c.live);
        self.added -= c.added;
        self.removed -= c.removed;
        self.tests.0 -= c.tests.0;
        self.tests.1 -= c.tests.1;
    }

    /// How long the group's calls took, from the first start to the last
    /// end, when the server measured every one of them (the old viewer
    /// shows no total otherwise).
    pub fn elapsed_ms(&self) -> Option<u64> {
        let (start, end) = self.span.filter(|_| self.untimed == 0)?;
        Some((end - start).num_milliseconds().max(0).cast_unsigned())
    }

    /// How many items the group holds.
    pub fn items(&self) -> u32 {
        self.calls + self.thoughts
    }

    /// "3 commands", "5 tool calls", "2 thoughts".
    fn label(&self) -> String {
        if self.calls == 0 {
            return plural(self.thoughts, "thought", "thoughts");
        }
        let (one, many) = if self.non_memory == 0 {
            ("memory action", "memory actions")
        } else if self.non_shell == 0 {
            ("command", "commands")
        } else {
            ("tool call", "tool calls")
        };
        plural(self.calls, one, many)
    }

    /// A short tally of the calls and their test results; empty when it
    /// would only repeat the label.
    fn tally(&self, label: &str) -> String {
        if self.calls == 0 {
            return String::new();
        }
        let mut parts: Vec<String> = Vec::new();
        if self.non_shell == 0 {
            // commands have no tally, but their tests do.
        } else if self.non_memory == 0 {
            for ((_, word), count) in ACTIONS.iter().zip(self.actions) {
                if count > 0 {
                    parts.push(format!("{count} {word}"));
                }
            }
            if self.other > 0 {
                let mut other = Vec::new();
                let ran = self.other - self.other_skipped;
                if ran > 0 {
                    other.push(plural(ran, "memory action", "memory actions"));
                }
                if self.other_skipped > 0 {
                    other.push(format!(
                        "{} skipped",
                        plural(self.other_skipped, "call", "calls")
                    ));
                }
                parts.push(bounded(&other));
            }
        } else {
            let mut list: Vec<String> = self
                .order
                .iter()
                .map(|&n| {
                    let (one, many) = noun(NOUN_NAMES[n as usize]);
                    plural(self.nouns[n as usize], one, many)
                })
                .collect();
            if self.skipped > 0 {
                list.push(format!("{} skipped", plural(self.skipped, "call", "calls")));
            }
            parts.push(bounded(&list));
        }
        let mut tally = parts.join(" · ");
        if tally == label {
            tally.clear();
        }
        if self.tests.0 > 0 {
            if !tally.is_empty() {
                tally.push_str(" · ");
            }
            tally.push_str(&count_tests(self.tests.0, self.tests.1));
        }
        tally
    }

    /// The head row. `preview` is the last call's hint while it runs.
    pub fn head(
        &self,
        preview: Option<Arc<str>>,
        started: Option<Time>,
        elapsed_ms: Option<u64>,
    ) -> GroupHead {
        let label = self.label();
        let tally = if preview.is_some() {
            String::new()
        } else {
            self.tally(&label)
        };
        GroupHead {
            label: label.into(),
            calls: self.calls,
            thoughts: self.thoughts,
            preview,
            tally: tally.into(),
            failed: self.failed,
            added: self.added,
            removed: self.removed,
            elapsed_ms,
            started,
            running: self.live > 0,
            // the product folds every group while Compact is on, whatever
            // runs or streams, and opens every group while it is off.
            compact_on: Fold::Closed,
            compact_off: Fold::Open,
        }
    }
}

/// The first parts of a tally, with the rest summed: `A · B · 3 other
/// calls`.
fn bounded(list: &[String]) -> String {
    if list.len() <= PARTS {
        return list.join(" · ");
    }
    let other: usize = list[2..]
        .iter()
        .filter_map(|part| part.split_once(' ')?.0.parse::<usize>().ok())
        .sum();
    format!("{} · {} · {other} other calls", list[0], list[1])
}
