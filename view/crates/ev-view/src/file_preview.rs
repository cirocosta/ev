//! Immutable, bounded Markdown preview of the current file draft.

use std::{collections::HashSet, rc::Rc};

use gpui::{
    App, Context, FocusHandle, ListAlignment, ListState, Task, Window, div, list, prelude::*, px,
};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag};

use crate::{
    markdown::{self, Block, Diagrams},
    selection, theme,
};

#[cfg(feature = "perf")]
pub mod perf;
mod prepared;
#[cfg(test)]
mod tests;

pub struct FilePreview {
    blocks: Vec<Block>,
    status: Option<String>,
    list: ListState,
    focus: FocusHandle,
    sources: Rc<HashSet<u64>>,
    parsing: Option<Task<()>>,
}

impl FilePreview {
    pub fn new(content: String, cx: &mut Context<Self>) -> Self {
        let parsing = cx.spawn(async move |this, cx| {
            let parsed = cx
                .background_executor()
                .spawn(async move { prepare(&content) })
                .await;
            let _ = this.update(cx, |preview, cx| {
                match parsed {
                    Ok(blocks) => {
                        preview.blocks = blocks
                            .into_iter()
                            .map(prepared::Prepared::restore)
                            .collect();
                        preview.status = preview
                            .blocks
                            .is_empty()
                            .then(|| "Empty Markdown document".into());
                        preview.list.reset(preview.blocks.len());
                    }
                    Err(reason) => {
                        preview.status = Some(format!("Preview unavailable: {reason}. Use Edit."));
                    }
                }
                preview.parsing = None;
                cx.notify();
            });
        });
        Self {
            blocks: Vec::new(),
            status: Some("Preparing preview...".into()),
            list: ListState::new(0, ListAlignment::Top, px(400.)),
            focus: cx.focus_handle(),
            sources: Rc::default(),
            parsing: Some(parsing),
        }
    }

    pub fn focus(&self, window: &mut Window, _: &App) {
        window.focus(&self.focus);
    }
}

impl Render for FilePreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity().downgrade();
        let toggle = Rc::new(move |hash, _: &mut Window, cx: &mut App| {
            let _ = me.update(cx, |preview, cx| {
                let sources = Rc::make_mut(&mut preview.sources);
                if !sources.remove(&hash) {
                    sources.insert(hash);
                }
                // a source toggle can change a row's measured height.
                preview.list.reset(preview.blocks.len());
                cx.notify();
            });
        });
        let diagrams = Diagrams::new(self.sources.clone(), Some(toggle)).grouped(&[&self.blocks]);
        let me = cx.entity().downgrade();
        let state = self.list.clone();
        let body = selection::scope(move |selection| {
            let diagrams = diagrams.selectable(selection);
            list(state, move |index, _, cx| {
                me.update(cx, |preview, _| {
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .px_4()
                        .py_2()
                        .child(
                            div()
                                .w_full()
                                .max_w(px(theme::MEASURE))
                                .line_height(gpui::relative(1.5))
                                .child(markdown::render_block(&preview.blocks[index], &diagrams)),
                        )
                        .into_any_element()
                })
                .unwrap_or_else(|_| div().into_any_element())
            })
            .size_full()
            .into_any_element()
        });
        div()
            .id("file-preview")
            .size_full()
            .min_h_0()
            .track_focus(&self.focus)
            .bg(theme::panel())
            .text_color(theme::text())
            .font_family(theme::SANS)
            .text_size(px(12.5))
            .children(
                self.status
                    .as_ref()
                    .map(|status| div().p_4().text_color(theme::muted()).child(status.clone())),
            )
            .children(self.status.is_none().then_some(body))
    }
}

const MAX_BYTES: usize = 256 * 1024;
const MAX_LINES: usize = 4000;
const MAX_DEPTH: usize = 32;

fn prepare(source: &str) -> Result<Vec<prepared::Prepared>, &'static str> {
    preflight(source)?;
    let blocks = markdown::parse(source);
    blocks
        .iter()
        .map(|block| complexity(block, 0))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(blocks.into_iter().map(prepared::Prepared::take).collect())
}

/// Reject pathological indentation and quote chains before invoking the parser.
fn preflight(source: &str) -> Result<(), &'static str> {
    if source.len() > MAX_BYTES {
        return Err("document exceeds 256 KiB");
    }
    if source.lines().count() > MAX_LINES {
        return Err("document exceeds 4000 lines");
    }
    for line in source.lines() {
        let prefix = line.chars().take_while(|c| c.is_whitespace() || *c == '>');
        let mut indent = 0;
        let mut quotes = 0;
        for c in prefix {
            if c == '>' {
                quotes += 1;
            } else {
                indent += if c == '\t' { 4 } else { 1 };
            }
        }
        if quotes > MAX_DEPTH || indent > MAX_DEPTH * 2 {
            return Err("nesting exceeds preview limits");
        }
    }
    event_limits(source)
}

/// Count parser events before the shared builder can parse a Mermaid fence.
fn event_limits(source: &str) -> Result<(), &'static str> {
    let mut depth = 0;
    let mut diagrams = 0;
    let mut mermaid = false;
    let mut diagram_bytes = 0;
    let mut diagram_marks = 0;
    for event in Parser::new_ext(
        source,
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH,
    ) {
        match event {
            Event::Start(tag) => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err("nesting exceeds 32 levels");
                }
                if let Tag::CodeBlock(CodeBlockKind::Fenced(info)) = tag {
                    mermaid = info
                        .split_whitespace()
                        .next()
                        .is_some_and(|s| s.eq_ignore_ascii_case("mermaid"));
                    if mermaid {
                        diagrams += 1;
                        diagram_bytes = 0;
                        diagram_marks = 0;
                        if diagrams > 8 {
                            return Err("more than 8 Mermaid diagrams");
                        }
                    }
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                mermaid = false;
            }
            Event::Text(text) if mermaid => {
                diagram_bytes += text.len();
                diagram_marks += text
                    .chars()
                    .filter(|c| matches!(c, '\n' | ';' | '-' | '[' | '(' | '{'))
                    .count();
                if diagram_bytes > 2048 || diagram_marks > 96 {
                    return Err("Mermaid diagram exceeds preview complexity limits");
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Each virtualized row must itself remain cheap to draw.
fn complexity(block: &Block, depth: usize) -> Result<usize, &'static str> {
    if depth > MAX_DEPTH {
        return Err("nesting exceeds 32 levels");
    }
    let size = match block {
        Block::List { items, .. } => {
            if items.len() > 128 {
                return Err("list exceeds 128 items");
            }
            items
                .iter()
                .flatten()
                .map(|b| complexity(b, depth + 1))
                .collect::<Result<Vec<_>, _>>()?
                .iter()
                .sum::<usize>()
                + items.len()
        }
        Block::Quote(blocks) => blocks
            .iter()
            .map(|b| complexity(b, depth + 1))
            .collect::<Result<Vec<_>, _>>()?
            .iter()
            .sum(),
        Block::Table { head, rows, .. } => {
            if rows.len() > 128 || head.len() > 16 {
                return Err("table exceeds 128 rows or 16 columns");
            }
            head.iter()
                .chain(rows.iter().flatten())
                .map(|cell| cell.text.len() + cell.spans.len() * 16)
                .sum()
        }
        Block::Paragraph(text) | Block::Heading(_, text) => text.text.len() + text.spans.len() * 16,
        Block::Code { text, .. } => text.len(),
        Block::Diagram { source, .. } => source.len(),
        Block::Svg { source, .. } => source.len(),
        Block::Rule => 1,
    };
    if size > 16 * 1024 {
        return Err("a Markdown block exceeds preview complexity limits");
    }
    Ok(size)
}
