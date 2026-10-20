//! What a comment is about, for the model: its kind, where it is, and
//! the words or lines it quotes.

use std::rc::Rc;

use ev_protocol::{Entry, Item};

use super::reviewing::Composing;
use super::{Key, SessionView};
use crate::diff::{self, Line};
use crate::markdown::Block;
use crate::review::{self, Part, Spot};
use crate::tools;

/// The longest quote of words a comment keeps.
const QUOTE_CHARS: usize = 300;

impl SessionView {
    /// The diff a call shows, if it shows one.
    pub(super) fn diff_at(&self, entry: usize, item: usize) -> Option<Rc<diff::Diff>> {
        let Some(Entry::Turn(turn)) = self.transcript.entries.get(entry) else {
            return None;
        };
        let Some(Item::Tool(tool)) = turn.items.get(item) else {
            return None;
        };
        match &self.tool_view(Key::top(entry, item), tool).body {
            tools::Body::Diff(diff) => Some(Rc::clone(diff)),
            _ => None,
        }
    }

    /// What a comment at `spot` is about, for the model: its kind, where
    /// it is, and the words or lines it quotes.
    pub(super) fn describe(
        &self,
        spot: Spot,
        from: Option<usize>,
        path: Option<String>,
    ) -> Option<Composing> {
        if let (Some(path), Part::Line(end)) = (path, spot.part) {
            let diff = self.net_diff_of(&path)?;
            let (location, quote) = self.quote_lines(&diff, &path, from, end)?;
            return Some(Composing {
                spot,
                from,
                editing: None,
                kind: ev_protocol::COMMENT_DIFF,
                location,
                quote,
                shape: 0,
                net_path: Some(path),
            });
        }
        let Some(Entry::Turn(turn)) = self.transcript.entries.get(spot.entry) else {
            return None;
        };
        let n = self.turn_number(spot.entry);
        let item = turn.items.get(spot.item)?;
        let (location, quote) = match (spot.part, item) {
            (Part::Line(end), Item::Tool(tool)) => self.describe_lines(spot, tool, from, end)?,
            (Part::Block(block, list), Item::Assistant { text, .. }) => {
                let blocks = self.blocks(Key::top(spot.entry, spot.item), text);
                let text = block_text(blocks.get(block)?, list);
                (
                    format!("Your answer in turn {n}"),
                    review::short(&text, QUOTE_CHARS),
                )
            }
            (Part::Whole, Item::User { text, .. }) => (
                format!("My prompt in turn {n}"),
                review::short(text, QUOTE_CHARS),
            ),
            (Part::Whole, Item::Tool(tool)) => {
                let what = match tools::body(&tool.call, None) {
                    tools::Body::Command { command, .. } => command,
                    _ => tools::exact_hint(&tool.call),
                };
                (
                    format!("The {} call in turn {n}", tool.call.name),
                    review::short(&what, 2000),
                )
            }
            (Part::Whole, Item::Question { question, .. }) => {
                let asked: Vec<&str> = question
                    .questions
                    .iter()
                    .map(|q| q.question.as_str())
                    .collect();
                (
                    format!("Your question in turn {n}"),
                    review::short(&asked.join("\n"), QUOTE_CHARS),
                )
            }
            (Part::Test(file, case), Item::Tool(tool)) => {
                let view = self.tool_view(Key::top(spot.entry, spot.item), tool);
                let f = view.tests.as_ref()?.files.get(file)?;
                match case.and_then(|c| f.cases.get(c)) {
                    Some(c) => (
                        format!("The test {} in {}", c.name, f.name),
                        review::short(&c.message, 1500),
                    ),
                    None => (format!("The tests of {}", f.name), f.summary.clone()),
                }
            }
            (Part::Step(step), _) => {
                let plan = turn.plan()?;
                let text = &plan.steps.get(step)?.text;
                (format!("Step {} of the plan", step + 1), text.clone())
            }
            _ => return None,
        };
        Some(Composing {
            spot,
            from,
            editing: None,
            kind: review::kind(&self.transcript, spot),
            location,
            quote,
            shape: 0,
            net_path: None,
        })
    }

    /// Diff lines `from` to `end` of a call: where they are in the file,
    /// as `path:12-14`, and the lines with their markers.
    fn describe_lines(
        &self,
        spot: Spot,
        tool: &ev_protocol::ToolCallItem,
        from: Option<usize>,
        end: usize,
    ) -> Option<(String, String)> {
        let diff = self.diff_at(spot.entry, spot.item)?;
        let path = tool
            .call
            .arguments
            .get("path")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        self.quote_lines(&diff, path, from, end)
    }

    /// Lines `from` to `end` of `diff` of the file at `path`: where they
    /// are, as `path:12-14`, and the lines with their markers.
    fn quote_lines(
        &self,
        diff: &diff::Diff,
        path: &str,
        from: Option<usize>,
        end: usize,
    ) -> Option<(String, String)> {
        let mut numbers = Vec::new();
        let mut quote = Vec::new();
        for ix in from.unwrap_or(end)..=end {
            if let Some(Line::Code(code)) = diff.lines.get(ix) {
                let marker = match code.kind {
                    diff::Kind::Added => '+',
                    diff::Kind::Removed => '-',
                    diff::Kind::Context => ' ',
                };
                quote.push(format!("{marker}{}", code.text));
                numbers.extend(match code.kind {
                    diff::Kind::Removed => code.old,
                    _ => code.new,
                });
            }
        }
        if quote.is_empty() {
            return None;
        }
        let path = relative(path, &self.transcript.state.session.cwd);
        let location = match (numbers.first(), numbers.last()) {
            (Some(a), Some(b)) if a == b => format!("{path}:{a}"),
            (Some(a), Some(b)) => format!("{path}:{}-{}", a.min(b), a.max(b)),
            _ => path,
        };
        Some((location, quote.join("\n")))
    }
}

/// `path` relative to the session's directory when it is inside it.
fn relative(path: &str, cwd: &str) -> String {
    let cwd = cwd.trim_end_matches('/');
    match path.strip_prefix(cwd).and_then(|p| p.strip_prefix('/')) {
        Some(rest) if !cwd.is_empty() => rest.to_string(),
        _ => path.to_string(),
    }
}

/// The words of a block, or of item `list` of a list block.
fn block_text(block: &Block, list: Option<usize>) -> String {
    match block {
        Block::Paragraph(inline) | Block::Heading(_, inline) => inline.text.clone(),
        Block::Code { text, .. } => text.trim_end().to_string(),
        Block::List { items, .. } => match list.and_then(|i| items.get(i)) {
            Some(item) => blocks_text(item),
            None => items
                .iter()
                .map(|i| blocks_text(i))
                .collect::<Vec<_>>()
                .join("\n"),
        },
        Block::Quote(blocks) => blocks_text(blocks),
        Block::Diagram { source, .. } => source.trim_end().to_string(),
        Block::Table { head, rows, .. } => std::iter::once(head)
            .chain(rows)
            .map(|row| {
                let cells: Vec<&str> = row.iter().map(|c| c.text.as_str()).collect();
                format!("| {} |", cells.join(" | "))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Block::Rule => String::new(),
    }
}

fn blocks_text(blocks: &[Block]) -> String {
    blocks
        .iter()
        .map(|b| block_text(b, None))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_read_from_the_session_directory() {
        assert_eq!(relative("/w/src/a.rs", "/w"), "src/a.rs");
        assert_eq!(relative("/w/src/a.rs", "/w/"), "src/a.rs");
        assert_eq!(relative("/other/a.rs", "/w"), "/other/a.rs");
        assert_eq!(relative("/wx/a.rs", "/w"), "/wx/a.rs");
    }

    #[test]
    fn blocks_quote_their_words() {
        let blocks =
            crate::markdown::parse("Intro **bold**.\n\n- one\n- two `x`\n\n```\ncode\n```\n");
        assert_eq!(block_text(&blocks[0], None), "Intro bold.");
        assert_eq!(block_text(&blocks[1], Some(1)), "two x");
        assert_eq!(block_text(&blocks[2], None), "code");
    }
}
