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
    pub(crate) fn copy_mcp_original(
        &mut self,
        key: Key,
        arguments: bool,
        cx: &mut ev_gui::Context<Self>,
    ) {
        if let Some(text) = self
            .original_tool(key)
            .and_then(|tool| mcp_original(tool, arguments))
        {
            cx.write_to_clipboard(ev_gui::ClipboardItem::new_string(text));
        }
    }

    /// Copies the message at `key` as its copy button promises: a user
    /// message without the space around it, an answer as it came.
    pub(crate) fn copy_message(&mut self, key: Key, cx: &mut ev_gui::Context<Self>) {
        let Some(Entry::Turn(turn)) = self
            .transcript_of(key)
            .and_then(|transcript| transcript.entries.get(key.entry))
        else {
            return;
        };
        let text = match turn.items.get(key.item) {
            Some(Item::User { text, .. }) => text.trim(),
            Some(Item::Assistant { text, .. }) => text.as_str(),
            _ => return,
        };
        cx.write_to_clipboard(ev_gui::ClipboardItem::new_string(text.to_owned()));
    }

    /// Copies the answer so far. It is empty once it has landed, and a
    /// click before the next draw must not wipe the clipboard.
    pub(super) fn copy_stream(&mut self, cx: &mut ev_gui::Context<Self>) {
        if !self.streamed.text.is_empty() {
            cx.write_to_clipboard(ev_gui::ClipboardItem::new_string(
                self.streamed.text.clone(),
            ));
        }
    }

    pub(crate) fn copy_browser_original(&mut self, key: Key, cx: &mut ev_gui::Context<Self>) {
        let Some(tool) = self
            .original_tool(key)
            .filter(|tool| tool.call.name == "browser")
        else {
            return;
        };
        if let Some(result) = &tool.result {
            cx.write_to_clipboard(ev_gui::ClipboardItem::new_string(result.text.clone()));
        }
    }

    fn original_tool(&self, key: Key) -> Option<&ev_protocol::ToolCallItem> {
        let transcript = match key.call {
            Some(call) => &self.children.get(&call)?.transcript,
            None => &self.transcript,
        };
        let Entry::Turn(turn) = transcript.entries.get(key.entry)? else {
            return None;
        };
        match turn.items.get(key.item)? {
            Item::Tool(tool) => Some(tool),
            _ => None,
        }
    }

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
                let what = if tools::is_mcp(&tool.call) {
                    // only an explicit review quote includes remote arguments.
                    tool.call.arguments.to_string()
                } else {
                    match tools::body(&tool.call, None) {
                        tools::Body::Command { command, .. } => command,
                        tools::Body::Program(program) => program.source.clone(),
                        _ => tools::exact_hint(&tool.call),
                    }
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

fn mcp_original(tool: &ev_protocol::ToolCallItem, arguments: bool) -> Option<String> {
    if !tools::is_mcp(&tool.call) {
        return None;
    }
    if arguments {
        Some(tool.call.arguments.to_string())
    } else {
        tool.result.as_ref().map(|result| result.text.clone())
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
        Block::Frontmatter(metadata) => metadata.source.clone(),
        Block::Paragraph(inline) | Block::Heading(_, inline) => inline.text.to_string(),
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
        Block::Svg { source, .. } => source.trim_end().to_string(),
        Block::Table { head, rows, .. } => std::iter::once(head)
            .chain(rows)
            .map(|row| {
                let cells: Vec<&str> = row.iter().map(|c| c.text.as_str()).collect();
                format!("| {} |", cells.join(" | "))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Block::Image { alt, .. } => alt.clone(),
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
    use ev_gui::AppContext as _;

    fn mcp_tool() -> ev_protocol::ToolCallItem {
        ev_protocol::ToolCallItem {
            time: "2026-10-20T12:00:00Z".parse().unwrap(),
            call: ev_protocol::ToolCall {
                id: "remote".into(),
                name: "mcp__work__search".into(),
                arguments: serde_json::json!({"query": "private\n東京", "limit": 7}),
            },
            result: None,
            child: None,
        }
    }

    fn original_result() -> String {
        format!("  original\n{}\n\n", "東京 🦀\n".repeat(20_000))
    }

    fn completed_tool() -> ev_protocol::ToolCallItem {
        let mut tool = mcp_tool();
        tool.result = Some(ev_protocol::ToolResult {
            seq: 0,
            time: tool.time,
            text: original_result(),
            failed: false,
            interrupted: false,
            skipped: false,
            facts: None,
            run: None,
            attachments: None,
        });
        tool
    }

    #[test]
    fn mcp_original_preserves_exact_json_and_unbounded_result() {
        let tool = completed_tool();
        assert_eq!(
            mcp_original(&tool, true).as_deref(),
            Some("{\"limit\":7,\"query\":\"private\\n東京\"}")
        );
        assert_eq!(mcp_original(&tool, false), Some(original_result()));
    }

    #[test]
    fn mcp_original_pending_and_non_mcp_have_no_result() {
        let mut tool = mcp_tool();
        assert_eq!(mcp_original(&tool, false), None);
        assert_eq!(
            mcp_original(&tool, true),
            Some(tool.call.arguments.to_string())
        );
        tool.call.name = "shell".into();
        tool.result = completed_tool().result;
        assert_eq!(mcp_original(&tool, true), None);
        assert_eq!(mcp_original(&tool, false), None);
    }

    fn quoting_view(cx: &mut ev_gui::TestAppContext) -> ev_gui::Entity<SessionView> {
        cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            let batch = crate::session::batch(super::super::fixture::mcp_session(0, false));
            view.apply(batch, cx);
            view
        })
    }

    fn install_tool(view: &mut SessionView) -> Key {
        let (entry, turn) = view
            .transcript
            .entries
            .iter_mut()
            .enumerate()
            .find_map(|(i, e)| match e {
                Entry::Turn(turn) => Some((i, turn)),
                _ => None,
            })
            .unwrap();
        turn.items[1] = Item::Tool(completed_tool());
        Key::top(entry, 1)
    }

    #[ev_gui::test]
    fn program_whole_quote_uses_source_not_the_folded_preview(cx: &mut ev_gui::TestAppContext) {
        let view = quoting_view(cx);
        view.update(cx, |view, _| {
            let key = install_tool(view);
            let source = "\n (let rows [1 2 3]\n  ; retain this comment\n  (len rows)) \n";
            let Entry::Turn(turn) = &mut view.transcript.entries[key.entry] else {
                panic!("turn")
            };
            let Item::Tool(tool) = &mut turn.items[key.item] else {
                panic!("tool")
            };
            tool.call.name = "codemode".into();
            tool.call.arguments = serde_json::json!({"source":source});
            let quote = view
                .describe(
                    Spot {
                        entry: key.entry,
                        item: key.item,
                        part: Part::Whole,
                    },
                    None,
                    None,
                )
                .unwrap();
            assert_eq!(quote.quote, review::short(source, 2000));
        });
    }

    #[ev_gui::test]
    fn explicit_mcp_whole_quote_keeps_arguments_but_summaries_do_not(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let view = quoting_view(cx);
        view.update(cx, |view, _| {
            let key = install_tool(view);
            let quote = view
                .describe(
                    Spot {
                        entry: key.entry,
                        item: key.item,
                        part: Part::Whole,
                    },
                    None,
                    None,
                )
                .unwrap();
            let tool = mcp_tool();
            assert_eq!(quote.quote, tool.call.arguments.to_string());
            assert_eq!(quote.location, "The mcp__work__search call in turn 1");
            assert_eq!(tools::hint(&tool.call), "MCP call");
            assert_eq!(tools::exact_hint(&tool.call), "MCP call");
            assert_eq!(tools::display_hint(&tool), "search on work");
        });
    }

    #[ev_gui::test]
    fn mcp_disclosures_toggle_independently(cx: &mut ev_gui::TestAppContext) {
        let view = quoting_view(cx);
        view.update(cx, |view, cx| {
            let key = install_tool(view);
            view.folds.calls.insert(key);
            view.toggle_mcp_section(key, 0, cx);
            view.toggle_mcp_section(key, 1, cx);
            view.toggle_mcp_section(key, 2, cx);
            view.toggle_mcp_section(key, 1, cx);
            assert!(view.folds.mcp_sections.contains(&(key, 0)));
            assert!(!view.folds.mcp_sections.contains(&(key, 1)));
            assert!(view.folds.mcp_sections.contains(&(key, 2)));
            assert!(view.folds.calls.contains(&key));
        });
    }

    #[ev_gui::test]
    fn copy_mcp_original_resolves_top_and_child_keys(cx: &mut ev_gui::TestAppContext) {
        let view = quoting_view(cx);
        let key = view.update(cx, |view, _| {
            let key = install_tool(view);
            let mut child = crate::subagent::Child::new("remote".into(), "child".into());
            child.transcript = view.transcript.clone();
            view.children.insert((2, 3), child);
            let Entry::Turn(turn) = &mut view.transcript.entries[key.entry] else {
                panic!("turn")
            };
            let Item::Tool(tool) = &mut turn.items[key.item] else {
                panic!("tool")
            };
            tool.call.arguments = serde_json::json!({"top": "distinct"});
            tool.result.as_mut().unwrap().text = "top result".into();
            key
        });
        for (key, arguments, expected) in [
            (key, true, "{\"top\":\"distinct\"}".into()),
            (key, false, "top result".into()),
            (
                Key::child((2, 3), key.entry, key.item),
                true,
                mcp_tool().call.arguments.to_string(),
            ),
            (
                Key::child((2, 3), key.entry, key.item),
                false,
                original_result(),
            ),
        ] {
            view.update(cx, |view, cx| view.copy_mcp_original(key, arguments, cx));
            cx.update(|cx| {
                assert_eq!(
                    cx.read_from_clipboard().and_then(|item| item.text()),
                    Some(expected)
                );
            });
        }
    }

    #[ev_gui::test]
    fn copy_browser_original_preserves_uncapped_source_and_child_identity(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let view = quoting_view(cx);
        let original = format!(
            "  Page: https://example.test/\n{}\n\n",
            "- button \"東京\" [ref=e1]\n".repeat(1200)
        );
        let key = view.update(cx, |view, _| {
            let key = install_tool(view);
            let Entry::Turn(turn) = &mut view.transcript.entries[key.entry] else {
                panic!("turn")
            };
            let Item::Tool(tool) = &mut turn.items[key.item] else {
                panic!("tool")
            };
            tool.call.name = "browser".into();
            tool.result.as_mut().unwrap().text = original.clone();
            let mut child = crate::subagent::Child::new("remote".into(), "child".into());
            child.transcript = view.transcript.clone();
            view.children.insert((2, 3), child);
            let Entry::Turn(turn) = &mut view.transcript.entries[key.entry] else {
                panic!("turn")
            };
            let Item::Tool(tool) = &mut turn.items[key.item] else {
                panic!("tool")
            };
            tool.result.as_mut().unwrap().text = "top result".into();
            key
        });
        for (key, expected) in [
            (key, "top result".to_string()),
            (Key::child((2, 3), key.entry, key.item), original),
        ] {
            view.update(cx, |view, cx| view.copy_browser_original(key, cx));
            cx.update(|cx| {
                assert_eq!(
                    cx.read_from_clipboard().and_then(|item| item.text()),
                    Some(expected)
                );
            });
        }
        view.update(cx, |view, cx| {
            let Entry::Turn(turn) = &mut view.transcript.entries[key.entry] else {
                panic!("turn")
            };
            let Item::Tool(tool) = &mut turn.items[key.item] else {
                panic!("tool")
            };
            tool.call.name = "shell".into();
            cx.write_to_clipboard(ev_gui::ClipboardItem::new_string("sentinel".into()));
            view.copy_browser_original(key, cx);
        });
        cx.update(|cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("sentinel".into())
            );
        });
    }

    #[test]
    fn paths_read_from_the_session_directory() {
        assert_eq!(relative("/w/src/a.rs", "/w"), "src/a.rs");
        assert_eq!(relative("/w/src/a.rs", "/w/"), "src/a.rs");
        assert_eq!(relative("/other/a.rs", "/w"), "/other/a.rs");
        assert_eq!(relative("/wx/a.rs", "/w"), "/wx/a.rs");
    }

    #[test]
    fn svg_quotes_original_source() {
        let blocks = crate::markdown::parse("```svg\n<svg>\n  <text>hello</text>\n</svg>\n```\n");
        assert_eq!(
            block_text(&blocks[0], None),
            "<svg>\n  <text>hello</text>\n</svg>"
        );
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
