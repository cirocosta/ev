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
use super::tools::{count_tests, plural};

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

    /// One sentence for the run, as the iOS app's `ToolSummary` says it:
    /// "Ran 3 commands, read 2 files", or "2 thoughts" for a run with no
    /// calls. Past three kinds the rest are summed: "Ran 3 commands, read
    /// 2 files, 4 other calls".
    fn label(&self) -> String {
        if self.calls == 0 {
            return plural(self.thoughts, "thought", "thoughts");
        }
        let mut list: Vec<String> = Vec::new();
        if self.non_memory == 0 {
            for ((verb, _), count) in ACTIONS.iter().zip(self.actions) {
                if count > 0 {
                    list.push(memory_phrase(verb, count));
                }
            }
            let ran = self.other - self.other_skipped;
            if ran > 0 {
                list.push(memory_phrase("", ran));
            }
            if self.other_skipped > 0 {
                list.push(format!(
                    "skipped {}",
                    plural(self.other_skipped, "call", "calls")
                ));
            }
        } else {
            for &n in &self.order {
                let count = self.nouns[n as usize];
                if count > 0 {
                    list.push(phrase(NOUN_NAMES[n as usize], count));
                }
            }
            if self.skipped > 0 {
                list.push(format!("skipped {}", plural(self.skipped, "call", "calls")));
            }
        }
        sentence(&bounded(&list))
    }

    /// The test results of the run's commands, once none runs; empty
    /// when it ran no tests.
    fn tally(&self) -> String {
        if self.calls == 0 || self.tests.0 == 0 {
            return String::new();
        }
        count_tests(self.tests.0, self.tests.1)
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
            self.tally()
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

/// The first parts of a sentence, with the rest summed: `A, B, 3 other
/// calls`.
fn bounded(list: &[String]) -> String {
    if list.len() <= PARTS {
        return list.join(", ");
    }
    // every phrase holds its count as its only number, or none for one
    let other: usize = list[2..]
        .iter()
        .map(|part| {
            part.split(' ')
                .find_map(|word| word.parse::<usize>().ok())
                .unwrap_or(1)
        })
        .sum();
    format!("{}, {}, {other} other calls", list[0], list[1])
}

/// `text` with its first letter in upper case.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// What `count` calls of the tool `name` did: "ran a command", "read 2
/// files". The iOS app says the same for the tools it names.
fn phrase(name: &str, count: u32) -> String {
    let (one, many) = match name {
        "shell" => ("ran a command", "ran {} commands"),
        "read_file" => ("read a file", "read {} files"),
        "edit_file" => ("edited a file", "edited {} files"),
        "machines" => ("looked up machines", "looked up machines {} times"),
        "grep_files" => ("searched once", "searched {} times"),
        "subagent" => ("used an agent", "used {} agents"),
        "codemode" => ("ran a program", "ran {} programs"),
        "skill" => ("loaded a skill", "loaded {} skills"),
        "memory" => ("used memory", "used memory {} times"),
        "browser" => ("used the browser", "used the browser {} times"),
        "mcp_search" => ("searched for tools", "searched for tools {} times"),
        "mcp_select_tool" => ("selected a tool", "selected {} tools"),
        n if n.starts_with("mcp__") => ("called an MCP tool", "called {} MCP tools"),
        _ => ("used a tool", "used {} tools"),
    };
    if count == 1 {
        one.to_owned()
    } else {
        many.replace("{}", &count.to_string())
    }
}

/// What `count` memory actions of the kind `verb` did; an empty `verb`
/// is any other action.
fn memory_phrase(verb: &str, count: u32) -> String {
    let (one, many) = match verb {
        "add" => ("added a memory", "added {} memories"),
        "update" => ("updated a memory", "updated {} memories"),
        "forget" => ("forgot a memory", "forgot {} memories"),
        "search" => ("searched memory", "searched memory {} times"),
        _ => ("used memory", "used memory {} times"),
    };
    if count == 1 {
        one.to_owned()
    } else {
        many.replace("{}", &count.to_string())
    }
}
