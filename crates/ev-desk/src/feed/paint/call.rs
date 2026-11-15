//! The call an approval is about: what the reader is asked to allow.
//!
//! An approval row names the tool and the effect the server wrote
//! ("runs a command in the workspace"). What the reader needs to judge is
//! the command, or the path, of the call. The call is a `Tool` row of the
//! same tool, which carries the hint (a command's first statements, a
//! path), and for a command the full text in an `Output` row of kind
//! `Command` nested under it.
//!
//! **Model gap.** `ApprovalRow` carries no call id (the protocol's
//! `Approval` does), so the call is the nearest `Tool` row of the same
//! name that has not finished, searched back from the approval and then
//! forward. Two calls of one tool waiting at once would be told apart by
//! order only.

use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use ev_live::row::model::{Decision, OutputKind, ToolState};
use ev_live::{Row as LiveRow, RowBody, Tree};
use rustc_hash::FxHasher;

/// How far from the approval the call is looked for.
const NEAR: usize = 400;
/// How many rows under a call are read for its command.
const UNDER: usize = 24;

/// What an approval asks to allow.
#[derive(Debug, PartialEq, Eq)]
pub struct Call {
    /// The tool.
    pub tool: Arc<str>,
    /// The command, whole when the rows under the call hold it, else the
    /// call's hint; or the path.
    pub text: Arc<str>,
    /// The text is a shell command, not a path or a query.
    pub command: bool,
}

impl Call {
    /// A number that differs when the text does.
    pub fn print(&self) -> u32 {
        let mut hasher = FxHasher::default();
        self.text.hash(&mut hasher);
        #[allow(clippy::cast_possible_truncation)] // a hash
        let print = hasher.finish() as u32;
        print
    }

    /// How many logical lines the text has.
    pub fn lines(&self) -> usize {
        self.text.lines().count().max(1)
    }
}

/// The call the approval at `at` is about.
pub fn of_approval(rows: &Tree<LiveRow>, at: usize) -> Option<Arc<Call>> {
    let RowBody::Approval(approval) = &*rows.get(at)?.body else {
        return None;
    };
    let tool = |index: usize| {
        let row = rows.get(index)?;
        match &*row.body {
            RowBody::Tool(line) if line.name == approval.tool => Some((line, row.depth)),
            _ => None,
        }
    };
    let open = |state: ToolState| matches!(state, ToolState::Running | ToolState::Background);
    let back: Range<usize> = at.saturating_sub(NEAR)..at;
    let ahead: Range<usize> = at + 1..(at + 1 + NEAR).min(rows.len());
    let found = back
        .rev()
        .chain(ahead)
        .filter_map(|index| tool(index).map(|(line, depth)| (index, line, depth)))
        .find(|(_, line, _)| open(line.state))
        .or_else(|| {
            (at.saturating_sub(NEAR)..at)
                .rev()
                .find_map(|index| tool(index).map(|(line, depth)| (index, line, depth)))
        })?;
    let (index, line, depth) = found;
    // a command's whole text sits in the first Command output under it
    let mut full = None;
    for row in rows.range(index + 1..(index + 1 + UNDER).min(rows.len())) {
        if row.depth <= depth {
            break;
        }
        if let RowBody::Output(chunk) = &*row.body
            && chunk.kind == OutputKind::Command
        {
            full = Some(chunk.text().to_owned());
            break;
        }
    }
    let command = full.is_some();
    let text: Arc<str> = full.map_or_else(|| Arc::clone(&line.hint), Arc::from);
    Some(Arc::new(Call {
        tool: Arc::clone(&line.name),
        text,
        command,
    }))
}

/// The call of the approval that waits, the last in `rows`.
pub fn pending(rows: &Tree<LiveRow>) -> Option<Arc<Call>> {
    let at = (0..rows.len()).rev().take(NEAR).find(|&index| {
        rows.get(index).is_some_and(
            |row| matches!(&*row.body, RowBody::Approval(a) if a.decision == Decision::Pending),
        )
    })?;
    of_approval(rows, at)
}

/// The most logical lines of a call that show before "Show all".
pub const SHOWN_LINES: usize = 6;
/// The most characters that show before "Show all": a command is often
/// one long line.
pub const SHOWN_CHARS: usize = 480;

/// What of `text` shows unless the reader asks for all of it, and how
/// many more lines (at least one when only characters were cut) there are.
pub fn shown(text: &str, full: bool) -> (String, usize) {
    let text = text.trim_end();
    let lines = text.lines().count();
    if full || (lines <= SHOWN_LINES && text.chars().count() <= SHOWN_CHARS) {
        return (text.to_owned(), 0);
    }
    let mut kept = String::new();
    let mut used = 0;
    for (n, line) in text.lines().take(SHOWN_LINES).enumerate() {
        let room = SHOWN_CHARS.saturating_sub(used);
        if room == 0 {
            break;
        }
        if n > 0 {
            kept.push('\n');
        }
        let cut: String = line.chars().take(room).collect();
        used += cut.chars().count();
        kept.push_str(&cut);
        if cut.chars().count() < line.chars().count() {
            kept.push('\u{2026}');
            break;
        }
    }
    let shown_lines = kept.lines().count();
    (kept, lines.saturating_sub(shown_lines).max(1))
}

impl Call {
    /// The text is more than shows at first.
    pub fn is_long(&self) -> bool {
        shown(&self.text, false).1 > 0
    }

    /// The server's effect already says it: the effect of a shell call is
    /// `run COMMAND in DIRECTORY` and of an edit `edit PATH`. A hint that
    /// was cut with an ellipsis counts by its start.
    pub fn is_in(&self, effect: &str) -> bool {
        // a path relative to the directory is in the effect's absolute one
        let text = self
            .text
            .trim_end_matches('\u{2026}')
            .trim()
            .trim_start_matches("./");
        !text.is_empty() && effect.contains(text)
    }
}

/// What a pending approval shows besides its tool, and how many lines it
/// leaves out unless the reader opens it: the effect, and the call when
/// the effect does not already say it.
pub fn detail(effect: &str, call: Option<&Call>, full: bool) -> (String, Option<String>, usize) {
    let (effect_text, hidden) = shown(effect, full);
    let extra = call.filter(|c| !c.is_in(effect));
    let (call_text, call_hidden) = extra.map_or((None, 0), |c| {
        let (text, hidden) = shown(&c.text, full);
        (Some(text), hidden)
    });
    (effect_text, call_text, hidden + call_hidden)
}
