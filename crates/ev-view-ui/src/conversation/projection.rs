//! Canonical activity grouping and shell visibility, shared by conversation clients.
use ev_protocol::{Entry, Item, ToolCall, ToolCallItem, ToolResult, Transcript, Turn};
/// source ranges, not rendered rows, define counts and stable first-item keys.
pub fn activity_ranges(turn: &Turn) -> Vec<(usize, usize)> {
    let eligible = |item: &Item| activity_eligible(turn, item);
    let mut ranges = Vec::new();
    let mut start = None;
    let plan = first_plan(turn).filter(|_| turn.plan().is_some());
    for (i, item) in turn.items.iter().enumerate() {
        // later plan updates have no row and are transparent to inner runs too.
        if is_plan(item) && Some(i) != plan {
            continue;
        }
        if eligible(item) {
            start.get_or_insert(i);
        } else if let Some(first) = start.take() {
            ranges.push((first, i));
        }
    }
    if let Some(first) = start {
        ranges.push((first, turn.items.len()));
    }
    ranges
}

pub fn activity_eligible(turn: &Turn, item: &Item) -> bool {
    match item {
        Item::Thinking { text, .. } => !text.trim().is_empty(),
        Item::Tool(_) => !is_plan(item) && !shown_as_question(turn, item),
        _ => false,
    }
}

/// Whether an item is an ask call whose questions the turn shows.
pub fn shown_as_question(turn: &Turn, item: &Item) -> bool {
    let Item::Tool(tool) = item else { return false };
    tool.call.name == "ask"
        && turn.items.iter().any(
            |i| matches!(i, Item::Question { question, .. } if question.call_id == tool.call.id),
        )
}

pub fn is_plan(item: &Item) -> bool {
    matches!(item, Item::Tool(tool) if tool.is_plan())
}

/// The turn's first plan call, where its plan shows; later plan calls
/// update that plan in place.
pub fn first_plan(turn: &Turn) -> Option<usize> {
    turn.items.iter().position(is_plan)
}

pub fn activity_summary(
    turn: &Turn,
    start: usize,
    mut facts: impl FnMut(usize, &ToolCallItem) -> Option<ToolState>,
) -> ActivitySummary<'_> {
    let plan = first_plan(turn).filter(|_| turn.plan().is_some());
    let end = turn.items[start..]
        .iter()
        .enumerate()
        .position(|(n, item)| {
            !activity_eligible(turn, item) && (!is_plan(item) || Some(start + n) == plan)
        })
        .map_or(turn.items.len(), |n| start + n);
    let (mut calls, mut thinking, mut failed, mut live) = (Vec::new(), 0, 0, false);
    for (index, item) in turn.items[start..end].iter().enumerate() {
        let index = start + index;
        match item {
            Item::Thinking { ended, .. } => {
                thinking += 1;
                live |= !ended;
            }
            Item::Tool(tool) if !is_plan(item) => {
                let Some(state) = facts(index, tool) else {
                    continue;
                };
                calls.push(tool);
                let tool_failed = state.failed;
                let running = state.running;
                failed += usize::from(tool_failed);
                live |= running;
            }
            _ => {}
        }
    }
    ActivitySummary {
        calls,
        thinking,
        failed,
        live,
    }
}

pub struct ActivitySummary<'a> {
    pub calls: Vec<&'a ToolCallItem>,
    pub thinking: usize,
    pub failed: usize,
    pub live: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ToolState {
    pub failed: bool,
    pub running: bool,
}

/// Lifetime events override an observation; later exits still belong to the origin.
pub fn shell_state(
    t: &Transcript,
    at: (usize, usize),
    mut failed: bool,
    fallback_running: bool,
) -> ToolState {
    let process = t.shells.process(at);
    let lifetime = process.and_then(|p| t.state.shell_processes.get(&p.id));
    let last = process.and_then(|p| p.observations.last());
    let running = if let Some(life) = lifetime {
        if let Some(ev_protocol::ShellEnd::Exited { exit_code, .. }) = &life.end {
            failed |= *exit_code != 0;
        }
        life.end.is_none()
    } else if let Some(last) = last {
        failed |= last.exit_code.is_some_and(|code| code != 0);
        last.running == Some(true)
    } else {
        fallback_running
    };
    ToolState { failed, running }
}
pub fn consumed(
    t: &Transcript,
    at: (usize, usize),
    originals: bool,
    original_open: impl Fn((usize, usize)) -> bool,
) -> bool {
    let Some(process) = t.shells.process(at) else {
        return false;
    };
    if originals || process.origin == at || original_open(process.origin) {
        return false;
    }
    // errors, structured tests, and attachments still get their ordinary rows.
    let Some(Entry::Turn(turn)) = t.entries.get(at.0) else {
        return false;
    };
    !matches!(turn.items.get(at.1), Some(Item::Tool(tool)) if tool.result.as_ref().is_some_and(|r|
        r.failed || r.interrupted || r.skipped || r.attachments.as_ref().is_some_and(|a| !a.is_empty()) || r.facts.as_ref().is_some_and(|f| f.tests.is_some())))
}
/// Activity counts exclude calls closed before execution and name them separately.
pub fn activity_run_tally(calls: &[&ToolCallItem]) -> String {
    let tally = activity_tally(
        calls
            .iter()
            .filter(|call| !call.result.as_ref().is_some_and(|result| result.skipped))
            .map(|call| call.call.name.as_str()),
    );
    let skipped_calls = calls
        .iter()
        .filter(|call| call.result.as_ref().is_some_and(|result| result.skipped))
        .count();
    match (tally.is_empty(), skipped_calls) {
        (_, 0) => tally,
        (true, n) => format!("{} skipped", plural(n, "call", "calls")),
        (false, n) => format!("{tally} · {} skipped", plural(n, "call", "calls")),
    }
}

/// Noun-based activity counts, ordered by first appearance.
pub fn activity_tally<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let mut groups: Vec<((&str, &str), usize)> = Vec::new();
    for name in names {
        let nouns = match name {
            "shell" => ("command", "commands"),
            "read_file" => ("file read", "files read"),
            "write_file" | "edit_file" => ("edit", "edits"),
            "machines" => ("machine lookup", "machine lookups"),
            "glob_files" | "grep_files" => ("search", "searches"),
            "subagent" => ("subagent", "subagents"),
            "codemode" => ("program", "programs"),
            "skill" => ("skill", "skills"),
            "memory" => ("memory action", "memory actions"),
            "browser" => ("browser action", "browser actions"),
            "mcp_search" => ("tool search", "tool searches"),
            "mcp_select_tool" => ("tool selection", "tool selections"),
            name if name.starts_with("mcp__") => ("MCP call", "MCP calls"),
            _ => ("tool call", "tool calls"),
        };
        if let Some((_, n)) = groups.iter_mut().find(|(key, _)| *key == nouns) {
            *n += 1;
        } else {
            groups.push((nouns, 1));
        }
    }
    groups
        .into_iter()
        .map(|((one, many), n)| plural(n, one, many))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// `n` and its noun, singular for one: `1 file`, `3 files`.
pub fn plural<N: Copy + std::fmt::Display + PartialEq + From<u8>>(
    n: N,
    one: &str,
    many: &str,
) -> String {
    let noun = if n == N::from(1) { one } else { many };
    format!("{n} {noun}")
}

/// The result of a call that finished and took effect: neither failed
/// nor interrupted.
pub fn succeeded(result: Option<&ToolResult>) -> Option<&ToolResult> {
    result.filter(|r| !r.failed && !r.interrupted && !r.skipped)
}

#[derive(serde::Deserialize)]
struct ShellOutcome<'a> {
    #[serde(default, borrow)]
    id: std::borrow::Cow<'a, str>,
    #[serde(default)]
    running: bool,
    exit_code: Option<i64>,
}

/// grouping needs only failure, without cloning shell output or status labels.
pub fn failed(call: &ToolCall, result: Option<&ToolResult>) -> bool {
    let Some(result) = result else { return false };
    if result.interrupted || result.failed && !result.skipped {
        return true;
    }
    if result.skipped || call.name != "shell" {
        return false;
    }
    if let Some(shell) = result.facts.as_deref().and_then(|f| f.shell.as_ref()) {
        return !shell.background && shell.exit_code.is_some_and(|code| code != 0);
    }
    serde_json::from_str::<ShellOutcome<'_>>(&result.text).is_ok_and(|exit| {
        !exit.id.is_empty() && !exit.running && exit.exit_code.is_some_and(|code| code != 0)
    })
}

/// Fallback for calls without a canonical process observation.
pub fn tool_state(tool: &ToolCallItem) -> ToolState {
    let running = tool.result.as_ref().is_none_or(|r| {
        if r.interrupted || r.failed || r.skipped {
            return false;
        }
        if tool.call.name == "subagent" {
            return ev_protocol::delegation_pending(&r.text);
        }
        if tool.call.name != "shell" {
            return false;
        }
        if let Some(f) = r.facts.as_deref().and_then(|f| f.shell.as_ref()) {
            return f.background;
        }
        serde_json::from_str::<RunningOutcome<'_>>(&r.text)
            .is_ok_and(|o| !o.id.is_empty() && o.running)
    });
    ToolState {
        failed: failed(&tool.call, tool.result.as_ref()),
        running,
    }
}
/// The lines a file call added and removed: the server's count, else one
/// from the call's arguments that skips common head and tail lines.
pub fn changes(call: &ToolCall, result: Option<&ToolResult>) -> (u64, u64) {
    let Some(result) = succeeded(result) else {
        return (0, 0);
    };
    if let Some(edit) = result.facts.as_deref().and_then(|f| f.edit.as_ref()) {
        return (edit.added, edit.removed);
    }
    match call.name.as_str() {
        "edit_file" => line_changes(argument(call, "old_string"), argument(call, "new_string")),
        "write_file" => (argument(call, "content").lines().count() as u64, 0),
        _ => (0, 0),
    }
}

pub fn line_changes(old: &str, new: &str) -> (u64, u64) {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (
        (new.len() - head - tail) as u64,
        (old.len() - head - tail) as u64,
    )
}

/// The lines a run of calls added and removed, summed.
pub fn run_changes(calls: &[&ToolCallItem]) -> (u64, u64) {
    calls.iter().fold((0, 0), |(added, removed), c| {
        let (a, r) = changes(&c.call, c.result.as_ref());
        (added + a, removed + r)
    })
}

fn argument<'a>(call: &'a ToolCall, name: &str) -> &'a str {
    call.arguments
        .get(name)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
}

// Validate the same optional output and exit fields as ev's rich status parser,
// without allocating the output merely to determine background liveness.
#[derive(serde::Deserialize)]
struct RunningOutcome<'a> {
    #[serde(default, borrow)]
    id: std::borrow::Cow<'a, str>,
    #[serde(default)]
    running: bool,
    #[serde(default, rename = "exit_code")]
    _exit_code: Option<i64>,
    #[serde(default, borrow, rename = "output")]
    _output: std::borrow::Cow<'a, str>,
}
