//! The Markdown that models write, parsed into blocks the window draws:
//! paragraphs, headings, lists, quotes, code blocks, and rules, with
//! bold, italic, code, links, and strikethrough inside text.

use std::ops::Range;

use gpui::{
    AnyElement, FontStyle, FontWeight, HighlightStyle, IntoElement, ParentElement,
    StrikethroughStyle, Styled, StyledText, UnderlineStyle, div, px,
};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::theme;

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Paragraph(Inline),
    Heading(u8, Inline),
    Code {
        language: String,
        text: String,
    },
    /// `start` is the first number of an ordered list.
    List {
        start: Option<u64>,
        items: Vec<Vec<Block>>,
    },
    Quote(Vec<Block>),
    Rule,
}

/// Text with styled ranges.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Inline {
    pub text: String,
    pub spans: Vec<(Range<usize>, Span)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Span {
    Strong,
    Emphasis,
    Code,
    Link,
    Strike,
}

pub fn parse(source: &str) -> Vec<Block> {
    let mut builder = Builder::default();
    for event in Parser::new_ext(source, Options::ENABLE_STRIKETHROUGH) {
        builder.event(event);
    }
    builder.finish()
}

/// A container being filled: the document, a list item, or a quote.
#[derive(Default)]
struct Frame {
    blocks: Vec<Block>,
    kind: FrameKind,
}

#[derive(Default)]
enum FrameKind {
    #[default]
    Document,
    Item,
    Quote,
    List {
        start: Option<u64>,
        items: Vec<Vec<Block>>,
    },
}

#[derive(Default)]
struct Builder {
    frames: Vec<Frame>,
    inline: Option<Inline>,
    /// Open inline styles and where each started.
    open: Vec<(Span, usize)>,
    heading: Option<u8>,
    code: Option<(String, String)>,
}

impl Builder {
    fn event(&mut self, event: Event<'_>) {
        if self.frames.is_empty() {
            self.frames.push(Frame::default());
        }
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => match &mut self.code {
                Some((_, code)) => code.push_str(&text),
                None => self.text(&text),
            },
            Event::Code(text) => {
                let start = self.inline().text.len();
                self.text(&text);
                let end = self.inline().text.len();
                self.inline().spans.push((start..end, Span::Code));
            }
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.text("\n"),
            Event::Html(html) | Event::InlineHtml(html) => self.text(&html),
            Event::Rule => self.push(Block::Rule),
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Heading { level, .. } => self.heading = Some(level as u8),
            Tag::CodeBlock(kind) => {
                let language = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().unwrap_or("").to_string()
                    }
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some((language, String::new()));
            }
            Tag::List(start) => self.frames.push(Frame {
                blocks: Vec::new(),
                kind: FrameKind::List {
                    start,
                    items: Vec::new(),
                },
            }),
            Tag::Item => self.frames.push(Frame {
                blocks: Vec::new(),
                kind: FrameKind::Item,
            }),
            Tag::BlockQuote(_) => self.frames.push(Frame {
                blocks: Vec::new(),
                kind: FrameKind::Quote,
            }),
            Tag::Strong => self.open_span(Span::Strong),
            Tag::Emphasis => self.open_span(Span::Emphasis),
            Tag::Strikethrough => self.open_span(Span::Strike),
            Tag::Link { .. } => self.open_span(Span::Link),
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush_inline(),
            TagEnd::Heading(_) => {
                let level = self.heading.take().unwrap_or(1);
                if let Some(inline) = self.inline.take() {
                    self.push(Block::Heading(level, inline));
                }
            }
            TagEnd::CodeBlock => {
                if let Some((language, text)) = self.code.take() {
                    let text = text.strip_suffix('\n').unwrap_or(&text).to_string();
                    self.push(Block::Code { language, text });
                }
            }
            TagEnd::Item => {
                // a tight list item holds its text without a paragraph.
                self.flush_inline();
                let item = self.frames.pop().map(|f| f.blocks).unwrap_or_default();
                if let Some(Frame {
                    kind: FrameKind::List { items, .. },
                    ..
                }) = self.frames.last_mut()
                {
                    items.push(item);
                }
            }
            TagEnd::List(_) => {
                if let Some(Frame {
                    kind: FrameKind::List { start, items },
                    ..
                }) = self.frames.pop()
                {
                    self.push(Block::List { start, items });
                }
            }
            TagEnd::BlockQuote(_) => {
                self.flush_inline();
                let blocks = self.frames.pop().map(|f| f.blocks).unwrap_or_default();
                self.push(Block::Quote(blocks));
            }
            TagEnd::Strong => self.close_span(Span::Strong),
            TagEnd::Emphasis => self.close_span(Span::Emphasis),
            TagEnd::Strikethrough => self.close_span(Span::Strike),
            TagEnd::Link => self.close_span(Span::Link),
            _ => {}
        }
    }

    fn inline(&mut self) -> &mut Inline {
        self.inline.get_or_insert_with(Inline::default)
    }

    fn text(&mut self, text: &str) {
        self.inline().text.push_str(text);
    }

    fn open_span(&mut self, span: Span) {
        let at = self.inline().text.len();
        self.open.push((span, at));
    }

    fn close_span(&mut self, span: Span) {
        if let Some(index) = self.open.iter().rposition(|(s, _)| *s == span) {
            let (_, start) = self.open.remove(index);
            let end = self.inline().text.len();
            if end > start {
                self.inline().spans.push((start..end, span));
            }
        }
    }

    fn flush_inline(&mut self) {
        if let Some(inline) = self.inline.take() {
            self.push(Block::Paragraph(inline));
        }
    }

    fn push(&mut self, block: Block) {
        if let Some(frame) = self.frames.last_mut() {
            frame.blocks.push(block);
        }
    }

    fn finish(mut self) -> Vec<Block> {
        self.flush_inline();
        // close anything a truncated message left open.
        while self.frames.len() > 1 {
            let frame = self.frames.pop().unwrap_or_default();
            match frame.kind {
                FrameKind::List { start, mut items } => {
                    if !frame.blocks.is_empty() {
                        items.push(frame.blocks);
                    }
                    self.push(Block::List { start, items });
                }
                FrameKind::Quote => self.push(Block::Quote(frame.blocks)),
                FrameKind::Item | FrameKind::Document => {
                    for block in frame.blocks {
                        self.push(block);
                    }
                }
            }
        }
        self.frames.pop().map(|f| f.blocks).unwrap_or_default()
    }
}

/// Draws blocks as a column.
pub fn render(blocks: &[Block]) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .line_height(gpui::relative(1.5))
        .children(blocks.iter().map(render_block))
        .into_any_element()
}

fn render_block(block: &Block) -> AnyElement {
    match block {
        Block::Paragraph(inline) => render_inline(inline),
        Block::Heading(level, inline) => {
            let heading = div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(render_inline(inline));
            match level {
                1 => heading.mt_2().text_size(px(15.)),
                2 => heading.mt_1().text_size(px(14.)),
                _ => heading,
            }
            .into_any_element()
        }
        // a code block fits its text instead of spanning the column.
        Block::Code { text, .. } => div().flex().child(code_block(text)).into_any_element(),
        Block::Rule => div().h(px(1.)).bg(theme::border()).into_any_element(),
        Block::List { start, items } => list(*start, items),
        Block::Quote(blocks) => quote(blocks),
    }
}

fn code_block(text: &str) -> gpui::Div {
    div()
        .max_w_full()
        .bg(theme::code_bg())
        .rounded(px(8.))
        .px_3()
        .py_2()
        .font_family(theme::MONO)
        .text_xs()
        .line_height(gpui::relative(1.5))
        .text_color(theme::code())
        .child(text.trim_end().to_string())
}

fn list(start: Option<u64>, items: &[Vec<Block>]) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .children(items.iter().enumerate().map(|(index, item)| {
            let marker = match start {
                Some(first) => format!("{}.", first + index as u64),
                None => "•".to_string(),
            };
            div()
                .flex()
                .child(
                    div()
                        .w(px(22.))
                        .flex_none()
                        .text_color(theme::faint())
                        .child(marker),
                )
                .child(div().flex_1().min_w_0().child(render(item)))
        }))
        .into_any_element()
}

fn quote(blocks: &[Block]) -> AnyElement {
    div()
        .pl_3()
        .border_l_2()
        .border_color(theme::border())
        .text_color(theme::muted())
        .child(render(blocks))
        .into_any_element()
}

fn render_inline(inline: &Inline) -> AnyElement {
    let highlights = inline.spans.iter().map(|(range, span)| {
        let style = match span {
            Span::Strong => HighlightStyle {
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            },
            Span::Emphasis => HighlightStyle {
                font_style: Some(FontStyle::Italic),
                ..Default::default()
            },
            Span::Code => HighlightStyle {
                color: Some(theme::code().into()),
                background_color: Some(theme::code_bg().into()),
                ..Default::default()
            },
            Span::Link => HighlightStyle {
                color: Some(theme::link().into()),
                underline: Some(UnderlineStyle {
                    thickness: px(1.),
                    ..Default::default()
                }),
                ..Default::default()
            },
            Span::Strike => HighlightStyle {
                strikethrough: Some(StrikethroughStyle {
                    thickness: px(1.),
                    ..Default::default()
                }),
                ..Default::default()
            },
        };
        (range.clone(), style)
    });
    div()
        .child(StyledText::new(inline.text.clone()).with_highlights(highlights))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paragraph(blocks: &[Block]) -> &Inline {
        match &blocks[0] {
            Block::Paragraph(inline) => inline,
            other => panic!("not a paragraph: {other:?}"),
        }
    }

    #[test]
    fn styles_inline_text() {
        let blocks = parse("Picked **xps**: run `nproc` and *see* [docs](http://x).");
        let inline = paragraph(&blocks);
        assert_eq!(inline.text, "Picked xps: run nproc and see docs.");
        let styled: Vec<_> = inline
            .spans
            .iter()
            .map(|(r, s)| (&inline.text[r.clone()], *s))
            .collect();
        assert_eq!(
            styled,
            [
                ("xps", Span::Strong),
                ("nproc", Span::Code),
                ("see", Span::Emphasis),
                ("docs", Span::Link)
            ]
        );
    }

    #[test]
    fn parses_lists_code_and_quotes() {
        let blocks = parse(
            "# Plan\n\n1. one\n2. two `x`\n\n- a\n  - nested\n\n```go\nfmt.Println()\n```\n\n> said\n\n---\n",
        );
        assert!(matches!(&blocks[0], Block::Heading(1, i) if i.text == "Plan"));
        match &blocks[1] {
            Block::List {
                start: Some(1),
                items,
            } => assert_eq!(items.len(), 2),
            other => panic!("{other:?}"),
        }
        match &blocks[2] {
            Block::List { start: None, items } => {
                assert!(
                    matches!(items[0].last(), Some(Block::List { .. })),
                    "nested list"
                );
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            blocks[3],
            Block::Code {
                language: "go".into(),
                text: "fmt.Println()".into()
            }
        );
        assert!(matches!(&blocks[4], Block::Quote(inner) if inner.len() == 1));
        assert_eq!(blocks[5], Block::Rule);
    }

    #[test]
    fn keeps_text_of_a_truncated_message() {
        let blocks = parse("- first\n- second **unfinished");
        match &blocks[0] {
            Block::List { items, .. } => assert_eq!(items.len(), 2),
            other => panic!("{other:?}"),
        }
    }
}
