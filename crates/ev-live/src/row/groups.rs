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

    /// One sentence for the run, in the iOS app's `ToolSummary` words:
    /// "Ran 3 commands, read 2 files", or "2 thoughts" for a run with no
    /// calls. Past three kinds the rest are summed: "Ran 3 commands, read
    /// 2 files, 4 other calls". Unlike iOS, "and thought" ends a run that
    /// also thought, so the thinking it holds is not hidden.
    fn label(&self) -> String {
        if self.calls == 0 {
            return plural(self.thoughts, "thought", "thoughts");
        }
        // the parts as counts with their words; written once below
        let mut parts = [(("", ""), 0u32); NOUNS + 2];
        let mut len = 0;
        let mut add = |words: (&'static str, &'static str), count: u32| {
            if count > 0 {
                parts[len] = (words, count);
                len += 1;
            }
        };
        if self.non_memory == 0 {
            for ((verb, _), count) in ACTIONS.iter().zip(self.actions) {
                add(memory_words(verb), count);
            }
            add(memory_words(""), self.other - self.other_skipped);
            add(SKIPPED, self.other_skipped);
        } else {
            for &n in &self.order {
                add(words(NOUN_NAMES[n as usize]), self.nouns[n as usize]);
            }
            add(SKIPPED, self.skipped);
        }
        let parts = &parts[..len];
        let mut out = String::with_capacity(64);
        let (shown, rest) = if parts.len() <= PARTS {
            (parts, 0)
        } else {
            (&parts[..2], parts[2..].iter().map(|(_, n)| *n).sum())
        };
        for (at, &((one, many), count)) in shown.iter().enumerate() {
            if at > 0 {
                out.push_str(", ");
            }
            put(&mut out, (one, many), count);
        }
        if rest > 0 {
            out.push_str(", ");
            put(&mut out, ("1 other call", "{} other calls"), rest);
        }
        // the thinking the run holds is said too, once, however often
        if self.thoughts > 0 {
            out.push_str(" and thought");
        }
        // every phrase starts with an ASCII letter
        if let Some(first) = out.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        out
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

/// The words of skipped calls.
const SKIPPED: (&str, &str) = ("skipped a call", "skipped {} calls");

/// Writes `count` with its words: the first for one, the second, with
/// the count for `{}`, for more.
fn put(out: &mut String, (one, many): (&str, &str), count: u32) {
    use std::fmt::Write as _;
    if count == 1 {
        out.push_str(one);
        return;
    }
    let (before, after) = many.split_once("{}").unwrap_or((many, ""));
    let _ = write!(out, "{before}{count}{after}");
}

/// What calls of the tool `name` did, for one call and for more: "ran a
/// command", "read {} files". The iOS app says the same for the tools it
/// names.
fn words(name: &str) -> (&'static str, &'static str) {
    match name {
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
    }
}

/// What memory actions of the kind `verb` did; an empty `verb` is any
/// other action.
fn memory_words(verb: &str) -> (&'static str, &'static str) {
    match verb {
        "add" => ("added a memory", "added {} memories"),
        "update" => ("updated a memory", "updated {} memories"),
        "forget" => ("forgot a memory", "forgot {} memories"),
        "search" => ("searched memory", "searched memory {} times"),
        _ => ("used memory", "used memory {} times"),
    }
}
