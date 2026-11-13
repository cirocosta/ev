//! The Markdown that models write, parsed into blocks the window draws:
//! paragraphs, headings, lists, quotes, code blocks, Mermaid diagrams,
//! rules, and tables, with bold, italic, code, links, and strikethrough
//! inside text. A link to `ev:ref/shN` is a ref: the claim it marks rests
//! on a shell run of the session, which the reader can see and open.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use ev_gui::{
    AnyElement, AnyView, App, AppContext, Context, ElementId, FontStyle, FontWeight,
    HighlightStyle, InteractiveElement, InteractiveText, IntoElement, ParentElement, Pixels,
    Render, SharedString, StatefulInteractiveElement, StrikethroughStyle, Styled, StyledText,
    UnderlineStyle, Window, div, px,
};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::selection::{Join, Selection};
use crate::{diagram, selection, theme};

mod code_text;
pub mod column;
pub mod document;
pub mod frontmatter;
mod html;
pub(crate) mod image;
pub use image::ImageBounds;
#[cfg(test)]
mod link_tests;
#[cfg(test)]
mod svg_tests;
pub(crate) mod table;

use table::TableBuild;
pub use table::{Align, Widths, use_text_system};

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Frontmatter(frontmatter::Frontmatter),
    Paragraph(Inline),
    Heading(u8, Inline),
    Code {
        language: String,
        /// Shared, so each frame hands it to its text element without a copy.
        text: SharedString,
    },
    /// `start` is the first number of an ordered list.
    List {
        start: Option<u64>,
        items: Vec<Vec<Block>>,
    },
    Quote(Vec<Block>),
    Rule,
    Image {
        source: String,
        alt: String,
        bounds: ImageBounds,
    },
    /// A closed ```` ```mermaid ```` fence: drawn as a diagram, or as its
    /// source with the reason it does not draw. A fence still open while
    /// the model streams is a code block until it closes.
    Diagram {
        source: String,
        hash: u64,
        problem: Option<String>,
    },
    /// A closed SVG fence; validation and rasterization belong to the worker.
    /// `size` is what its root tag says it shows at, when it says.
    Svg {
        source: Arc<str>,
        hash: u64,
        size: Option<(f32, f32)>,
    },
    /// A table of inline cells; every row has a cell per column.
    Table {
        aligns: Vec<Align>,
        head: Vec<Inline>,
        rows: Vec<Vec<Inline>>,
        widths: Widths,
    },
}

/// Text with styled ranges.
#[derive(Debug, Clone, Default, PartialEq)]
#[must_use]
pub struct Inline {
    /// Shared, so each frame hands it to its text element without a copy.
    pub text: SharedString,
    pub spans: Vec<(Range<usize>, Span)>,
    /// Browser or same-document fragment destinations, by their text byte ranges.
    pub links: Vec<(Range<usize>, String)>,
}

impl Inline {
    /// The start of the text, cut at the last space before `max`
    /// characters, with an ellipsis; spans past the cut end there.
    pub fn cut(&self, max: usize) -> Inline {
        let Some((limit, _)) = self.text.char_indices().nth(max) else {
            return self.clone();
        };
        let at = self.text[..limit].rfind(' ').unwrap_or(limit);
        let at = self.text[..at].trim_end().len();
        let spans = self
            .spans
            .iter()
            .filter(|(r, _)| r.start < at)
            .map(|(r, span)| (r.start..r.end.min(at), *span))
            .collect();
        Inline {
            text: format!("{}\u{2026}", &self.text[..at]).into(),
            spans,
            links: self
                .links
                .iter()
                .filter(|(r, _)| r.start < at)
                .map(|(r, url)| (r.start..r.end.min(at), url.clone()))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Span {
    Strong,
    Emphasis,
    Code,
    Link,
    Strike,
    /// A ref, by where its link starts in the message text, which is how
    /// the server's marks line up with it.
    Ref(usize),
}

const OPTIONS: Options = Options::ENABLE_STRIKETHROUGH.union(Options::ENABLE_TABLES);
/// The scheme of the links ev draws itself.
const EV: &str = "ev:";
const REF: &str = "ev:ref/";

pub fn parse(source: &str) -> Vec<Block> {
    build(source, Builder::default())
}

/// Parses a Markdown document for its preview, where images are blocks
/// of their own; in messages an image stays its alt text, in its line.
#[cfg(test)]
pub(crate) fn parse_document(source: &str) -> Vec<Block> {
    parse_document_with_limits(source, crate::file_preview::Limits::default())
}

pub(crate) fn parse_document_with_limits(
    source: &str,
    limits: crate::file_preview::Limits,
) -> Vec<Block> {
    let (metadata, body) = frontmatter::split(source).map_or((None, source), |(yaml, body)| {
        (Some(frontmatter::parse(yaml)), body)
    });
    let mut blocks = build(
        body,
        Builder {
            images: true,
            diagram_limits: Some(limits),
            ..Builder::default()
        },
    );
    if let Some(metadata) = metadata {
        blocks.insert(0, Block::Frontmatter(metadata));
    }
    blocks
}

fn build(source: &str, mut builder: Builder) -> Vec<Block> {
    let mut events = Parser::new_ext(source, OPTIONS).into_offset_iter();
    while let Some((event, range)) = events.next() {
        if builder.images
            && matches!(event, Event::Start(Tag::HtmlBlock))
            && let Some(end) = html::split_table_end(&source[range.start..], range.len())
        {
            let end = range.start + end;
            let line_end = source[end..]
                .find('\n')
                .map_or(source.len(), |offset| end + offset + 1);
            let mut depth = 1usize;
            let mut last = range.end;
            let mut buffered = Vec::new();
            let mut safe = true;
            for (event, next) in events.by_ref() {
                let fence = matches!(event, Event::Start(Tag::CodeBlock(_)));
                match event {
                    Event::Start(_) => depth += 1,
                    Event::End(_) => depth = depth.saturating_sub(1),
                    _ => {}
                }
                last = last.max(next.end);
                let crossed_boundary =
                    next.end > line_end || next.end.saturating_sub(range.start) > html::MAX_BYTES;
                buffered.push((event, next));
                if fence || crossed_boundary || buffered.len() >= 4096 {
                    safe = false;
                    break;
                }
                if depth == 0 && last >= end {
                    break;
                }
            }
            if !safe {
                builder.feed(event, range.start, &source[range]);
                for (event, range) in buffered {
                    builder.feed(event, range.start, &source[range]);
                }
                continue;
            }
            builder.event(Event::Start(Tag::HtmlBlock));
            builder.html = Some(source[range.start..last].to_string());
            builder.event(Event::End(TagEnd::HtmlBlock));
            continue;
        }
        builder.feed(event, range.start, &source[range]);
    }
    builder.finish()
}

/// The inline Markdown of a short text, such as a fact: code spans,
/// emphasis, and links of its one paragraph. Text that is not one
/// paragraph, such as a list, stays plain.
pub fn inline(source: &str) -> Inline {
    let mut blocks = parse(source).into_iter();
    match (blocks.next(), blocks.next()) {
        (Some(Block::Paragraph(inline)), None) => inline,
        _ => Inline {
            text: source.to_string().into(),
            spans: Vec::new(),
            links: Vec::new(),
        },
    }
}

/// Parses only matched code spans in a prompt; other Markdown stays literal.
pub fn code_spans(source: &str) -> Inline {
    if !source.contains('`') {
        return Inline {
            text: source.to_string().into(),
            spans: Vec::new(),
            links: Vec::new(),
        };
    }
    let mut text = String::with_capacity(source.len());
    let mut cursor = 0;
    let mut styled = Vec::new();
    for (event, range) in Parser::new_ext(source, Options::empty()).into_offset_iter() {
        let Event::Code(code) = event else {
            continue;
        };
        if range.start < cursor {
            continue;
        }
        text.push_str(&source[cursor..range.start]);
        let start = text.len();
        text.push_str(&code);
        styled.push((start..text.len(), Span::Code));
        cursor = range.end;
    }
    text.push_str(&source[cursor..]);
    Inline {
        text: text.into(),
        spans: styled,
        links: Vec::new(),
    }
}

/// Draws inline Markdown as an answer's paragraph draws it: code in mono
/// on a light fill, links in the link color.
pub fn render_text(inline: &Inline) -> AnyElement {
    render_inline(inline, &Diagrams::default())
}

pub fn render_text_selected(inline: &Inline, selection: Selection) -> AnyElement {
    render_inline(inline, &Diagrams::default().selectable(selection))
}

/// Markdown that grows at its end, as a model streams it. Top-level
/// blocks before the last two are final: text appended later does not
/// change them, except a link reference defined after its use, which
/// models do not write. Final blocks are parsed once; an update parses
/// the rest.
#[derive(Debug, Default)]
pub struct Growing {
    /// The blocks of `source[..kept_len]`, which are final.
    kept: Vec<Block>,
    kept_len: usize,
    /// The blocks of the rest of the source as last parsed.
    tail: Vec<Block>,
    parsed_len: usize,
}

impl Growing {
    /// Parses what `source` added since the last update; `source` must
    /// extend the source of the last update.
    pub fn update(&mut self, source: &str) {
        if source.len() < self.parsed_len || !source.is_char_boundary(self.kept_len) {
            *self = Self::default();
        }
        if source.len() == self.parsed_len && self.parsed_len > 0 {
            return;
        }
        let (mut blocks, cut) = parse_tail(&hide_open_mark(&source[self.kept_len..]));
        adopt_widths(&mut blocks, &self.tail);
        if let Some((offset, count)) = cut {
            self.tail = blocks.split_off(count);
            self.kept.append(&mut blocks);
            self.kept_len += offset;
        } else {
            self.tail = blocks;
        }
        self.parsed_len = source.len();
    }

    /// The final blocks, then the blocks that may still change.
    pub fn parts(&self) -> [&[Block]; 2] {
        [&self.kept, &self.tail]
    }
}

/// Hands the measured widths of the tables last parsed to the same
/// tables parsed again, so that a streaming table measures only the rows
/// that grew. Tables match in order by their heads.
fn adopt_widths(blocks: &mut [Block], old: &[Block]) {
    let mut old = old.iter().filter_map(|block| match block {
        Block::Table { head, widths, .. } => Some((head, widths)),
        _ => None,
    });
    for block in blocks {
        if let Block::Table { head, widths, .. } = block
            && let Some((_, measured)) = old.find(|(h, _)| *h == head)
        {
            *widths = measured.clone();
        }
    }
}

/// Shows an `ev:` link that is still streaming, `[words](ev:ref/sh`, as
/// its words, so that its syntax does not flash in the last paragraph.
/// Only the last line changes, which lies after any place `parse_tail`
/// cuts.
fn hide_open_mark(tail: &str) -> Cow<'_, str> {
    let Some(at) = tail.rfind("](ev:") else {
        return Cow::Borrowed(tail);
    };
    let rest = &tail[at..];
    if rest.contains(')') || rest.contains('\n') {
        return Cow::Borrowed(tail);
    }
    // only the last line: a block may start on any line before it.
    let line = tail[..at].rfind('\n').map_or(0, |p| p + 1);
    match tail[line..at].rfind('[') {
        Some(open) => {
            let open = line + open;
            Cow::Owned(format!("{}{}", &tail[..open], &tail[open + 1..at]))
        }
        None => Cow::Borrowed(tail),
    }
}

/// Parses `source` and finds the latest place to cut it at no later than
/// the start of the top-level block before the last: the byte offset and
/// the number of blocks before it, where the parse had nothing open.
fn parse_tail(source: &str) -> (Vec<Block>, Option<(usize, usize)>) {
    let mut builder = Builder::default();
    let mut starts: Vec<(usize, Option<usize>)> = Vec::new();
    let mut depth = 0usize;
    for (event, range) in Parser::new_ext(source, OPTIONS).into_offset_iter() {
        if depth == 0 && matches!(event, Event::Start(_) | Event::Rule) {
            starts.push((range.start, builder.settled()));
        }
        match event {
            Event::Start(_) => depth += 1,
            Event::End(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
        builder.feed(event, range.start, &source[range]);
    }
    // a cut at the start of the block before the last keeps the blocks
    // before it.
    let cut = starts[..starts.len().saturating_sub(1)]
        .iter()
        .skip(1)
        .rev()
        .find_map(|&(offset, count)| Some((offset, count?)));
    (builder.finish(), cut)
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

/// An [`Inline`] being parsed, whose text still grows.
#[derive(Default)]
struct Draft {
    text: String,
    spans: Vec<(Range<usize>, Span)>,
    links: Vec<(Range<usize>, String)>,
}

/// The finished draft, its text copied once into a shared string, and
/// its buffer kept in `spare` for the next draft.
fn take_inline(draft: &mut Option<Draft>, spare: &mut String) -> Option<Inline> {
    let Draft {
        mut text,
        spans,
        links,
    } = draft.take()?;
    let inline = Inline {
        text: SharedString::new(text.as_str()),
        spans,
        links,
    };
    text.clear();
    *spare = text;
    Some(inline)
}

#[derive(Default)]
struct Builder {
    diagram_limits: Option<crate::file_preview::Limits>,
    frames: Vec<Frame>,
    inline: Option<Draft>,
    /// The text buffer of the last finished draft, which the next reuses.
    spare: String,
    /// Open inline styles and where each started.
    open: Vec<(Span, usize)>,
    heading: Option<u8>,
    code: Option<(String, String)>,
    /// Whether the code block that ends next closed its fence.
    fence_closed: bool,
    table: Option<TableBuild>,
    /// The span each open link closes (`None` for an `ev:` link drawn
    /// as plain words), where its words start, and a browser link's
    /// destination.
    links: Vec<(Option<Span>, usize, Option<String>)>,
    /// Where the event being fed starts in the source.
    at: usize,
    /// Whether images become blocks (documents) or stay alt text.
    images: bool,
    html: Option<String>,
    /// The image being read: its source, its alt text so far, and how
    /// many images deep the alt text is.
    image: Option<(String, String, usize)>,
}

impl Builder {
    /// Takes an event and the source it spans.
    fn feed(&mut self, event: Event<'_>, at: usize, source: &str) {
        self.at = at;
        if let Event::End(TagEnd::CodeBlock) = event {
            self.fence_closed = ev_validate::fence_closed(source);
        }
        self.event(event);
    }

    fn event(&mut self, event: Event<'_>) {
        if self.frames.is_empty() {
            self.frames.push(Frame::default());
        }
        if self.images {
            match &event {
                Event::Start(Tag::HtmlBlock) => {
                    self.flush_inline();
                    self.html = Some(String::new());
                    return;
                }
                Event::Html(text) if self.html.is_some() => {
                    self.html.as_mut().unwrap().push_str(text);
                    return;
                }
                Event::End(TagEnd::HtmlBlock) if self.html.is_some() => {
                    let source = self.html.take().unwrap();
                    match html::parse(&source) {
                        Some(blocks) => {
                            for block in blocks {
                                self.push(block);
                            }
                        }
                        None => self.push(Block::Paragraph(Inline {
                            text: source.into(),
                            ..Inline::default()
                        })),
                    }
                    return;
                }
                _ => {}
            }
        }
        if let Some((_, alt, depth)) = &mut self.image {
            match event {
                Event::Start(Tag::Image { .. }) => *depth += 1,
                Event::End(TagEnd::Image) if *depth > 1 => *depth -= 1,
                Event::End(TagEnd::Image) => {
                    let (source, alt, _) = self.image.take().unwrap();
                    self.finish_image(source, alt, ImageBounds::default());
                }
                Event::Text(text) | Event::Code(text) => alt.push_str(&text),
                Event::SoftBreak | Event::HardBreak => alt.push(' '),
                _ => {}
            }
            return;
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
            Event::Html(html) | Event::InlineHtml(html) => {
                if let Some((source, alt, bounds)) = image::tag(&html).filter(|_| self.images) {
                    self.finish_image(source, alt, bounds);
                } else {
                    self.text(&html);
                }
            }
            Event::Rule => self.push(Block::Rule),
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        // a tight list item holds its text without a paragraph: a block
        // that starts inside it, such as a nested list, ends that text.
        if matches!(
            tag,
            Tag::List(_)
                | Tag::BlockQuote(_)
                | Tag::CodeBlock(_)
                | Tag::Heading { .. }
                | Tag::Table(_)
        ) {
            self.flush_inline();
        }
        match tag {
            Tag::Image { dest_url, .. } if self.images => {
                self.image = Some((dest_url.into_string(), String::new(), 1));
            }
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
            Tag::Table(aligns) => {
                self.table = Some(TableBuild {
                    aligns,
                    ..TableBuild::default()
                });
            }
            Tag::TableCell => {
                self.inline = None;
                self.open.clear();
            }
            Tag::Strong => self.open_span(Span::Strong),
            Tag::Emphasis => self.open_span(Span::Emphasis),
            Tag::Strikethrough => self.open_span(Span::Strike),
            Tag::Link { dest_url, .. } => self.open_link(&dest_url),
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush_inline(),
            TagEnd::Heading(_) => {
                let level = self.heading.take().unwrap_or(1);
                if let Some(inline) = self.take_inline() {
                    self.push(Block::Heading(level, inline));
                }
            }
            TagEnd::CodeBlock => {
                if let Some((language, mut text)) = self.code.take() {
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    if language.eq_ignore_ascii_case("mermaid") && self.fence_closed {
                        let hash = diagram::hash(&text);
                        let problem = self
                            .diagram_limits
                            .and_then(|limits| limits.diagram_problem(&text))
                            .or_else(|| diagram::check(&text, hash).err());
                        self.push(Block::Diagram {
                            source: text,
                            hash,
                            problem,
                        });
                    } else if language.eq_ignore_ascii_case("svg") && self.fence_closed {
                        let mut hasher = std::hash::DefaultHasher::new();
                        ("svg", text.as_str()).hash(&mut hasher);
                        self.push(Block::Svg {
                            size: crate::svg::size_hint(&text),
                            source: text.into(),
                            hash: hasher.finish(),
                        });
                    } else {
                        self.push(Block::Code {
                            language,
                            text: text.into(),
                        });
                    }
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
            TagEnd::TableCell => {
                let cell = self.take_inline().unwrap_or_default();
                self.open.clear();
                if let Some(table) = &mut self.table {
                    table.row.push(cell);
                }
            }
            TagEnd::TableHead => {
                if let Some(table) = &mut self.table {
                    table.head = std::mem::take(&mut table.row);
                }
            }
            TagEnd::TableRow => {
                if let Some(table) = &mut self.table {
                    let row = std::mem::take(&mut table.row);
                    table.rows.push(row);
                }
            }
            TagEnd::Table => self.flush_table(),
            TagEnd::Strong => self.close_span(Span::Strong),
            TagEnd::Emphasis => self.close_span(Span::Emphasis),
            TagEnd::Strikethrough => self.close_span(Span::Strike),
            TagEnd::Link => self.close_link(),
            _ => {}
        }
    }

    fn finish_image(&mut self, source: String, alt: String, bounds: ImageBounds) {
        if self.table.is_some() || self.heading.is_some() {
            // cells store styled text only, and splitting a heading would turn
            // its text into body text; keep selectable alt in its position.
            self.text(&alt);
        } else {
            self.split_image();
            self.push(Block::Image {
                source,
                alt,
                bounds,
            });
        }
    }

    fn split_image(&mut self) {
        let styles = self.open.clone();
        for (span, _) in &styles {
            self.close_span(*span);
        }
        let end = self.inline.as_ref().map_or(0, |draft| draft.text.len());
        let links: Vec<_> = self
            .links
            .iter_mut()
            .filter_map(|(_, start, url)| {
                let range = *start..end;
                *start = 0;
                url.as_ref()
                    .filter(|_| !range.is_empty())
                    .map(|url| (range, url.clone()))
            })
            .collect();
        self.inline().links.extend(links);
        self.flush_inline();
        for (span, _) in styles {
            self.open_span(span);
        }
    }

    fn inline(&mut self) -> &mut Draft {
        let spare = &mut self.spare;
        self.inline.get_or_insert_with(|| Draft {
            text: std::mem::take(spare),
            ..Draft::default()
        })
    }

    fn take_inline(&mut self) -> Option<Inline> {
        take_inline(&mut self.inline, &mut self.spare)
    }

    fn text(&mut self, text: &str) {
        self.inline().text.push_str(text);
    }

    fn open_span(&mut self, span: Span) {
        let at = self.inline().text.len();
        self.open.push((span, at));
    }

    /// Opens a link: a ref, another `ev:` link, which shows its words
    /// only, or an ordinary link.
    fn open_link(&mut self, dest: &str) {
        let span = if dest.starts_with(EV) {
            dest.starts_with(REF).then_some(Span::Ref(self.at))
        } else if browser_url(dest) || dest.starts_with('#') {
            Some(Span::Link)
        } else if !dest.contains("://") && !dest.starts_with("mailto:") {
            Some(Span::Ref(self.at))
        } else {
            Some(Span::Link)
        };
        if let Some(span) = span {
            self.open_span(span);
        }
        let start = self.inline().text.len();
        let url = (browser_url(dest) || dest.starts_with('#')).then(|| dest.to_owned());
        self.links.push((span, start, url));
    }

    /// Closes a link; supported destinations retain their click targets.
    fn close_link(&mut self) {
        let Some((span, start, url)) = self.links.pop() else {
            return;
        };
        if let Some(span) = span {
            self.close_span(span);
        }
        let end = self.inline().text.len();
        if let Some(url) = url.filter(|_| start < end) {
            self.inline().links.push((start..end, url));
        }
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
        // an image block can leave its paragraph's draft empty.
        if let Some(inline) = self.take_inline()
            && (!self.images || !inline.text.is_empty())
        {
            self.push(Block::Paragraph(inline));
        }
    }

    fn flush_table(&mut self) {
        if let Some(table) = self.table.take() {
            self.push(table.finish());
        }
    }

    fn push(&mut self, block: Block) {
        if let Some(frame) = self.frames.last_mut() {
            frame.blocks.push(block);
        }
    }

    /// The number of finished top-level blocks, when nothing is open.
    fn settled(&self) -> Option<usize> {
        let open = self.inline.is_some()
            || self.code.is_some()
            || self.table.is_some()
            || self.frames.len() > 1;
        match self.frames.first() {
            None => Some(0),
            Some(frame) if !open => Some(frame.blocks.len()),
            Some(_) => None,
        }
    }

    fn finish(mut self) -> Vec<Block> {
        if let Some(table) = &mut self.table
            && let Some(cell) = take_inline(&mut self.inline, &mut self.spare)
        {
            table.row.push(cell);
        }
        self.flush_table();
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

/// Switches a diagram, by its hash, between drawing and source.
pub type Toggle = Rc<dyn Fn(u64, &mut Window, &mut App)>;

pub type PreviewImages = Rc<HashMap<String, Result<Arc<ev_gui::RenderImage>, String>>>;

/// What a reader may do with a message's diagrams: see one as source,
/// by its hash, and switch between the two.
#[derive(Clone, Default)]
#[must_use]
pub struct Diagrams {
    pub sources: Rc<HashSet<u64>>,
    pub preview_width: Option<f32>,
    pub(crate) preview_namespace: Option<u64>,
    pub document: bool,
    pub images: Option<PreviewImages>,
    pub highlights: Option<Rc<HashMap<u64, Vec<crate::file_editor::syntax::Span>>>>,
    pub toggle: Option<Toggle>,
    pub expand: Option<Toggle>,
    pub expand_svg: Option<Toggle>,
    /// The message's refs, which the reader can see and open; `None`
    /// while it streams.
    pub refs: Option<Rc<Refs>>,
    /// File previews own same-document scrolling; other Markdown has no target.
    pub(crate) fragment: Option<Fragment>,
    /// The diagrams of the message, which share one scale; found when the
    /// message's blocks are drawn.
    group: Rc<[u64]>,
    selection: Option<Selection>,
    /// How many lists deep the blocks drawn now are, for a copy's markers.
    depth: usize,
    /// When the parts of the last paragraph drawn appeared, as a streamed
    /// answer's growing paragraph fades them in.
    pub reveal: Option<Rc<ev_gui::Reveal>>,
}

impl Diagrams {
    /// Reuses one selection across all blocks of an answer.
    pub fn selectable(&self, selection: Selection) -> Self {
        let mut diagrams = self.clone();
        diagrams.selection = Some(selection);
        diagrams
    }

    pub fn new(sources: Rc<HashSet<u64>>, toggle: Option<Toggle>) -> Self {
        Self {
            sources,
            preview_width: None,
            preview_namespace: None,
            document: false,
            images: None,
            highlights: None,
            toggle,
            expand: None,
            expand_svg: None,
            refs: None,
            fragment: None,
            group: Rc::new([]),
            selection: None,
            depth: 0,
            reveal: None,
        }
    }

    /// Nested technical blocks measure only the room their container leaves.
    fn inset(&self, amount: f32) -> Self {
        Self {
            preview_width: self.preview_width.map(|width| (width - amount).max(1.)),
            ..self.clone()
        }
    }

    /// These diagrams for a message of `parts`, whose diagrams share one
    /// scale. A caller that draws a message's blocks one by one groups
    /// them first; nested drawing keeps the message's group.
    pub fn grouped(&self, parts: &[&[Block]]) -> Self {
        let mut diagrams = self.clone();
        if diagrams.group.is_empty() {
            let hashes: Vec<u64> = parts.iter().flat_map(|p| diagram_hashes(p)).collect();
            diagrams.group = hashes.into();
        }
        diagrams
    }
}

/// The hashes of the diagrams that draw among `blocks`, nested ones too.
pub fn diagram_hashes(blocks: &[Block]) -> Vec<u64> {
    fn walk(blocks: &[Block], out: &mut Vec<u64>) {
        for block in blocks {
            match block {
                Block::Diagram {
                    hash,
                    problem: None,
                    ..
                } => out.push(*hash),
                Block::List { items, .. } => items.iter().for_each(|item| walk(item, out)),
                Block::Quote(inner) => walk(inner, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(blocks, &mut out);
    out
}

/// What the refs of a message name, by where each link starts in the
/// message text, and how to open one.
pub struct Refs {
    /// The run of each ref that names one.
    pub tips: HashMap<usize, RefTip>,
    pub open: Open,
}

/// Opens a ref's run, by where the ref's link starts.
pub type Open = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// The shell run a ref names, as its hover card shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct RefTip {
    pub command: SharedString,
    /// How the run ended, such as "exit 1 in 2.1 s".
    pub status: SharedString,
    /// The last lines of its output.
    pub excerpt: Vec<SharedString>,
}

/// The hover card of a ref.
struct RefCard(RefTip);

impl Render for RefCard {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let tip = &self.0;
        div()
            .max_w(px(520.))
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .rounded(px(6.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::raised())
            .shadow_md()
            .text_xs()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .text_color(theme::code())
                            .child(format!("$ {}", tip.command)),
                    )
                    .child(div().text_color(theme::faint()).child(tip.status.clone())),
            )
            .children(tip.excerpt.iter().map(|line| {
                div()
                    .font_family("Menlo")
                    .text_color(theme::muted())
                    .child(line.clone())
            }))
    }
}

/// Draws blocks as a column.
pub fn render(blocks: &[Block], diagrams: &Diagrams) -> AnyElement {
    render_parts(&[blocks], diagrams)
}

/// Draws the blocks of several parts as one column, as `render` draws
/// them joined.
pub fn render_parts(parts: &[&[Block]], diagrams: &Diagrams) -> AnyElement {
    if diagrams.selection.is_none() {
        return selection::scope(|selection| render_parts(parts, &diagrams.selectable(selection)))
            .into_any_element();
    }
    let diagrams = &diagrams.grouped(parts);
    div()
        .flex()
        .flex_col()
        .gap(px(if diagrams.document { 12. } else { 10. }))
        .line_height(ev_gui::relative(if diagrams.document {
            document::LINE_HEIGHT
        } else {
            1.5
        }))
        .children({
            // only the last block, when a paragraph, grows as it streams.
            let count = parts.iter().map(|p| p.len()).sum::<usize>();
            let still = diagrams.reveal.as_ref().map(|_| Diagrams {
                reveal: None,
                ..diagrams.clone()
            });
            parts
                .iter()
                .flat_map(|p| p.iter())
                .enumerate()
                .map(move |(ix, block)| {
                    let revealed = ix + 1 == count && matches!(block, Block::Paragraph(_));
                    match &still {
                        Some(still) if !revealed => render_block(block, still),
                        _ => render_block(block, diagrams),
                    }
                })
        })
        .into_any_element()
}

/// Draws one block, as `render` draws it in its column.
pub fn render_block(block: &Block, diagrams: &Diagrams) -> AnyElement {
    match block {
        Block::Frontmatter(metadata) => frontmatter::render(metadata, diagrams),
        Block::Paragraph(inline) => render_inline(inline, diagrams),
        Block::Heading(level, inline) if diagrams.document => {
            document::heading(*level, inline, diagrams).into_any_element()
        }
        Block::Heading(level, inline) => {
            let heading = div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(render_inline(inline, diagrams));
            match level {
                1 => heading.mt_2().text_size(px(15.)),
                2 => heading.mt_1().text_size(px(14.)),
                _ => heading,
            }
            .into_any_element()
        }
        // a code block fits its text instead of spanning the column.
        Block::Code { text, language } => div()
            .flex()
            .min_w_0()
            .child(code_block(text, diagrams, Some(language.as_str())))
            .into_any_element(),
        Block::Image {
            source,
            alt,
            bounds,
        } => image::render(source, alt, *bounds, diagrams),
        Block::Rule => div().h(px(1.)).bg(theme::border()).into_any_element(),
        Block::List { start, items } => list(*start, items, diagrams),
        Block::Quote(blocks) => quote(blocks, diagrams),
        Block::Diagram {
            source,
            hash,
            problem: Some(why),
        } => div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().flex().child(diagram_source(diagrams, |diagrams| {
                code_block(
                    &SharedString::new(shown_diagram_source(source, diagrams)),
                    diagrams,
                    None,
                )
                .into_any_element()
            })))
            .children(source_notice(source, diagrams))
            .child(
                div()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(format!("mermaid: {why}")),
            )
            .id(ElementId::NamedInteger("mermaid-error".into(), *hash))
            .into_any_element(),
        Block::Diagram {
            source,
            hash,
            problem: None,
        } => diagram_panel(source, *hash, diagrams),
        Block::Svg { source, hash, size } => {
            visual_panel(source, *hash, "svg", "svg-switch", diagrams, || {
                crate::svg::visual(source.clone(), *hash, *size)
                    .expandable(diagrams.expand_svg.clone())
                    .into_any_element()
            })
            .into_any_element()
        }
        Block::Table {
            aligns,
            head,
            rows,
            widths,
        } => table::render(aligns, head, rows, widths, diagrams),
    }
}

/// About how tall `block` draws in a column `width` wide, for a column
/// that has not laid it out at that width: from its text's length and
/// lines, as a guess, not a measure.
pub fn estimate(block: &Block, width: Pixels) -> Pixels {
    /// Lines of `len` bytes of text of `size` px in `width`, at an
    /// average glyph of `advance` ems.
    fn lines(len: usize, size: f32, advance: f32, width: f32) -> f32 {
        #[allow(clippy::cast_precision_loss)] // a guess
        let wide = len as f32 * size * advance;
        (wide / width.max(size)).ceil().max(1.)
    }
    let width = f32::from(width);
    let text = crate::theme::TEXT;
    let height = match block {
        Block::Frontmatter(metadata) => {
            #[allow(clippy::cast_precision_loss)] // bounded metadata, only a height guess
            let lines = metadata.source.lines().count() as f32;
            64. + lines * 24.
        }
        Block::Paragraph(inline) => lines(inline.text.len(), text, 0.5, width) * text * 1.5,
        Block::Heading(level, inline) => {
            let size = match level {
                1 => 15.,
                2 => 14.,
                _ => text,
            };
            lines(inline.text.len(), size, 0.55, width) * size * 1.5 + 8.
        }
        Block::Code { text: code, .. } => {
            let rows: f32 = code
                .trim_end()
                .lines()
                .map(|line| lines(line.len(), 12., 0.6, width - 24.))
                .sum();
            rows.max(1.) * 18. + 16.
        }
        Block::List { items, .. } => {
            #[allow(clippy::cast_precision_loss)] // a guess
            let gaps = items.len().saturating_sub(1) as f32 * 6.;
            items
                .iter()
                .flatten()
                .map(|b| f32::from(estimate(b, px(width - 22.))) + GAP_GUESS)
                .sum::<f32>()
                + gaps
        }
        Block::Quote(blocks) => blocks
            .iter()
            .map(|b| f32::from(estimate(b, px(width - 14.))) + GAP_GUESS)
            .sum(),
        Block::Image { .. } => 200.,
        Block::Rule => 1.,
        Block::Diagram { source, .. } => {
            #[allow(clippy::cast_precision_loss)] // a guess
            let rows = source.lines().count() as f32;
            (rows * 40.).clamp(120., 600.)
        }
        // the panel's label row and padding, then the visual.
        Block::Svg { size, .. } => 46. + crate::svg::shown_height(*size, width - 24.),
        Block::Table { rows, .. } => {
            #[allow(clippy::cast_precision_loss)] // a guess
            let rows = rows.len() as f32 + 1.;
            rows * 30. + 12.
        }
    };
    px(height)
}

/// The gap a guess adds after each nested block.
const GAP_GUESS: f32 = 6.;

/// A diagram on a soft panel across the column, with a faint label and a
/// switch to its source.
fn diagram_panel(source: &str, hash: u64, diagrams: &Diagrams) -> AnyElement {
    visual_panel(source, hash, "mermaid", "mermaid-switch", diagrams, || {
        diagram::canvas(hash, diagrams.group.clone())
            .expandable(diagrams.expand.clone())
            .into_any_element()
    })
    .into_any_element()
}

fn shown_diagram_source<'a>(source: &'a str, diagrams: &Diagrams) -> &'a str {
    if diagrams.document {
        document::diagram_source(source)
    } else {
        source.trim_end()
    }
}

fn source_notice(source: &str, diagrams: &Diagrams) -> Option<ev_gui::Div> {
    (shown_diagram_source(source, diagrams).len() < source.trim_end().len()).then(|| {
        div()
            .text_xs()
            .text_color(theme::faint())
            .child(document::SOURCE_NOTICE)
    })
}

fn visual_panel(
    source: &str,
    hash: u64,
    label: &'static str,
    switch_id: &'static str,
    diagrams: &Diagrams,
    visual: impl FnOnce() -> AnyElement,
) -> ev_gui::Div {
    let showing_source = diagrams.sources.contains(&hash);
    let mut switch = div()
        .id(ElementId::NamedInteger(switch_id.into(), hash))
        .debug_selector(move || switch_id.into())
        .px_1()
        .rounded_sm()
        .child(if showing_source { "Diagram" } else { "Source" });
    if let Some(toggle) = diagrams.toggle.clone() {
        switch = switch
            .cursor_pointer()
            .hover(|s| s.bg(theme::hover()).text_color(theme::muted()))
            .on_click(move |_, window, cx| {
                // the source switch must not also expand its enclosing panel.
                cx.stop_propagation();
                toggle(hash, window, cx);
            });
    }
    let header = div()
        .flex()
        .justify_between()
        .text_xs()
        .text_color(theme::faint())
        .child(div().font_family(theme::MONO).child(label))
        .children(diagrams.toggle.is_some().then_some(switch));
    let body = if showing_source {
        div()
            .font_family(theme::MONO)
            .text_xs()
            .line_height(ev_gui::relative(1.5))
            .text_color(theme::code())
            .child(diagram_source(diagrams, |diagrams| {
                let shown = if label == "mermaid" {
                    shown_diagram_source(source, diagrams)
                } else {
                    source.trim_end()
                };
                selectable_text(shown, diagrams, None)
            }))
            .children(
                (label == "mermaid")
                    .then(|| source_notice(source, diagrams))
                    .flatten(),
            )
            .into_any_element()
    } else {
        visual()
    };
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_2()
        .px_3()
        .pt_2()
        .pb_3()
        .rounded(px(10.))
        .bg(theme::diagram(ev_mermaid::Role::Canvas))
        .child(header)
        .child(body)
}

pub(crate) fn code_hash(language: Option<&str>, text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (language, text).hash(&mut hash);
    hash.finish()
}

/// Draws a diagram's source text. Transcript search texts leave diagram
/// sources out, so while searching they keep a selection of their own; the
/// document preview derives them as ordinary leaves.
fn diagram_source(diagrams: &Diagrams, build: impl FnOnce(&Diagrams) -> AnyElement) -> AnyElement {
    match &diagrams.selection {
        Some(selection) if selection.searching() && !diagrams.document => {
            selection::scope_as("search-diagram-source".into(), |selection| {
                build(&Diagrams {
                    selection: Some(selection),
                    ..diagrams.clone()
                })
            })
            .into_any_element()
        }
        _ => build(diagrams),
    }
}

fn selectable_text(text: &str, diagrams: &Diagrams, language: Option<&str>) -> AnyElement {
    selectable_text_exact(
        SharedString::new(text.trim_end()),
        diagrams,
        language.map(|language| (language, text)),
    )
}

/// A fence's text, the block's own unless trimming changes it.
fn selectable_code(text: &SharedString, diagrams: &Diagrams, language: Option<&str>) -> AnyElement {
    let shown = match text.trim_end() {
        shown if shown.len() == text.len() => text.clone(),
        shown => SharedString::new(shown),
    };
    selectable_text_exact(
        shown,
        diagrams,
        language.map(|language| (language, text.as_ref())),
    )
}

fn selectable_text_exact(
    text: SharedString,
    diagrams: &Diagrams,
    source: Option<(&str, &str)>,
) -> AnyElement {
    // a preview keys a fence's colors by its whole text; messages have none.
    let spans =
        source
            .zip(diagrams.highlights.as_ref())
            .and_then(|((language, text), highlights)| {
                highlights.get(&code_hash(Some(language), text))
            });
    let mut styled = StyledText::new(text.clone());
    if let Some(spans) = spans {
        styled = styled.with_highlights(spans.iter().filter_map(|span| {
            let range = span.range.start..span.range.end.min(text.len());
            let color = crate::file_editor::colors::color(span.kind, theme::code().into());
            (!range.is_empty()).then(|| {
                (
                    range,
                    HighlightStyle {
                        color: Some(color),
                        ..Default::default()
                    },
                )
            })
        }));
    }
    match &diagrams.selection {
        Some(selection) => selection.text(styled, text, selection.join()),
        None => styled.into_any_element(),
    }
}

fn code_block(text: &SharedString, diagrams: &Diagrams, language: Option<&str>) -> ev_gui::Div {
    if diagrams.document {
        return div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::border())
            .bg(theme::raised())
            .children(language.filter(|label| !label.is_empty()).map(|label| {
                div()
                    .px(px(18.))
                    .py_2()
                    .border_b_1()
                    .border_color(theme::border())
                    .text_size(px(12.))
                    .line_height(ev_gui::relative(1.5))
                    .text_color(theme::muted())
                    .child(label.to_string())
            }))
            .child(
                div()
                    .p(px(18.))
                    .font_family(theme::MONO)
                    .text_size(px(14.))
                    .line_height(ev_gui::relative(1.6))
                    .text_color(theme::code())
                    .child(selectable_code(text, diagrams, language)),
            );
    }
    div()
        .max_w_full()
        .bg(theme::code_bg())
        .rounded(px(8.))
        .px_3()
        .py_2()
        .font_family(theme::MONO)
        .text_xs()
        .line_height(ev_gui::relative(1.5))
        .text_color(theme::code())
        .child(selectable_code(text, diagrams, language))
}

fn list(start: Option<u64>, items: &[Vec<Block>], diagrams: &Diagrams) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(if diagrams.document { 10. } else { 6. }))
        .children(
            items
                .iter()
                .enumerate()
                .map(|(index, item)| render_item(start, index, item, diagrams)),
        )
        .into_any_element()
}

/// Item `index` of a list with its marker; a copy puts the item on a
/// line of its own, marked as drawn.
pub fn render_item(
    start: Option<u64>,
    index: usize,
    item: &[Block],
    diagrams: &Diagrams,
) -> ev_gui::Div {
    let mut diagrams = diagrams.inset(22.);
    if let Some(selection) = &diagrams.selection {
        let number = start.map(|first| first + index as u64);
        selection.join_next(Join::item(number, index == 0, diagrams.depth));
        diagrams.depth += 1;
    }
    list_item(start, index, render(item, &diagrams))
}

/// Item `index` of a list that starts at `start`, with its marker.
fn list_item(start: Option<u64>, index: usize, body: AnyElement) -> ev_gui::Div {
    let marker: SharedString = match start {
        Some(first) => format!("{}.", first + index as u64).into(),
        None => "•".into(),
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
        .child(div().flex_1().min_w_0().child(body))
}

fn quote(blocks: &[Block], diagrams: &Diagrams) -> AnyElement {
    let inset = if diagrams.document { 18. } else { 14. };
    crate::border::single(
        div()
            .pl(px(inset - 2.))
            .border_l_2()
            .border_color(theme::border())
            .text_color(theme::muted())
            .child(render(blocks, &diagrams.inset(inset))),
    )
    .into_any_element()
}

fn render_inline(inline: &Inline, diagrams: &Diagrams) -> AnyElement {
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
            // code takes its face and fill in `code_runs`.
            Span::Code => HighlightStyle::default(),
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
            // a ref reads as text with a faint underline, so an answer
            // with many stays calm.
            Span::Ref(_) => HighlightStyle {
                underline: Some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(theme::faint().into()),
                    wavy: false,
                }),
                ..Default::default()
            },
        };
        (range.clone(), style)
    });
    let highlights = flatten(&highlights.collect::<Vec<_>>());
    let code: Vec<Range<usize>> = inline
        .spans
        .iter()
        .filter(|(_, span)| *span == Span::Code)
        .map(|(range, _)| range.clone())
        .collect();
    // one shared copy of the text serves both the drawing and a copy.
    let shared = inline.text.clone();
    let selection = diagrams
        .selection
        .clone()
        .map(|selection| (selection.join(), selection));
    let reveal = diagrams.reveal.clone();
    let clicks = clicks(
        inline,
        diagrams.refs.as_ref(),
        diagrams.selection.as_ref(),
        diagrams.fragment.as_ref(),
    );
    if code.is_empty() {
        let text = StyledText::new(shared.clone()).with_highlights(highlights);
        let text = match reveal {
            Some(reveal) => text.reveal(reveal),
            None => text,
        };
        let layout = text.layout().clone();
        let element = match clicks {
            Some(clicks) => {
                let child = clicks.attach(text);
                match &selection {
                    Some((join, selection)) => selection.styled(shared, child, layout, *join),
                    None => child,
                }
            }
            None => match &selection {
                Some((join, selection)) => selection.text(text, shared, *join),
                None => text.into_any_element(),
            },
        };
        return element;
    }
    let fills = code.clone();
    // hold the text's place in reading order: its element is built at layout.
    let selection =
        selection.map(|(join, selection)| (selection.reserve(shared.clone(), join), selection));
    let text = code_text::CodeText::new(fills, shared.clone(), move |style| {
        let runs = code_runs(&shared, style, &highlights, &code);
        let text = StyledText::new(shared).with_runs(runs);
        let text = match &reveal {
            Some(reveal) => text.reveal(reveal.clone()),
            None => text,
        };
        let layout = text.layout().clone();
        let element = match clicks {
            Some(clicks) => clicks.attach(text),
            None => text.into_any_element(),
        };
        let element = match selection {
            Some((slot, selection)) => selection.place(slot, element, layout.clone()),
            None => element,
        };
        (element, layout)
    });
    text.into_any_element()
}

/// The runs of `text` in `style` with its highlights, code in the mono
/// face: regular, or medium where the text around it is bold.
fn code_runs(
    text: &str,
    style: &ev_gui::TextStyle,
    highlights: &[(Range<usize>, HighlightStyle)],
    code: &[Range<usize>],
) -> Vec<ev_gui::TextRun> {
    let mut cuts: Vec<usize> = highlights
        .iter()
        .flat_map(|(r, _)| [r.start, r.end])
        .chain(code.iter().flat_map(|r| [r.start, r.end]))
        .chain([0, text.len()])
        .filter(|&at| at <= text.len())
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .map(|w| {
            let at = w[0];
            let mut run = highlights
                .iter()
                .filter(|(r, _)| r.contains(&at))
                .fold(style.clone(), |s, (_, h)| s.highlight(*h));
            if code.iter().any(|r| r.contains(&at)) {
                run.font_weight = if run.font_weight >= FontWeight::SEMIBOLD {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                };
                run.font_family = theme::MONO.into();
            }
            run.to_run(w[1] - at)
        })
        .collect()
}

/// Splits nested styles, such as code inside a link, into runs that do
/// not overlap, in order, each with the styles that cover it: the text
/// element lays highlights out one after another.
fn flatten(styles: &[(Range<usize>, HighlightStyle)]) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut cuts: Vec<usize> = styles.iter().flat_map(|(r, _)| [r.start, r.end]).collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter_map(|w| {
            let run = w[0]..w[1];
            styles
                .iter()
                .filter(|(r, _)| r.start <= run.start && run.end <= r.end)
                .map(|(_, style)| *style)
                .reduce(HighlightStyle::highlight)
                .map(|style| (run, style))
        })
        .collect()
}

/// The refs of an inline: each range and where its link starts.
fn ref_ranges(inline: &Inline) -> Vec<(Range<usize>, usize)> {
    inline
        .spans
        .iter()
        .filter_map(|(range, span)| match span {
            Span::Ref(at) => Some((range.clone(), *at)),
            _ => None,
        })
        .collect()
}

/// Only hand web and email links to the OS, never model-supplied commands
/// or local files. File links and ev: refs keep their own handling.
fn browser_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once(':') else {
        return false;
    };
    !rest.is_empty()
        && !url.chars().any(char::is_control)
        && ["http", "https", "mailto"]
            .iter()
            .any(|s| scheme.eq_ignore_ascii_case(s))
}

pub(crate) type Fragment = Rc<dyn Fn(&str, &mut Window, &mut App)>;

enum LinkTarget {
    Browser(String),
    Fragment(String),
    Ref(usize),
}

/// What clicks on an inline's text open: browser links and refs, which
/// share one text element so both work side by side, also inside code.
pub(super) struct Clicks {
    id: ElementId,
    ranges: Vec<Range<usize>>,
    targets: Vec<LinkTarget>,
    /// The refs whose runs show on hover.
    tips: Vec<(Range<usize>, usize)>,
    refs: Option<Rc<Refs>>,
    fragment: Option<Fragment>,
    /// A drag that selects text ends in no click.
    selection: Option<Selection>,
}

/// The clicks of `inline`; `None` when nothing in it opens anything.
pub(super) fn clicks(
    inline: &Inline,
    refs: Option<&Rc<Refs>>,
    selection: Option<&Selection>,
    fragment: Option<&Fragment>,
) -> Option<Clicks> {
    let named: Vec<_> = match refs {
        Some(refs) => ref_ranges(inline)
            .into_iter()
            .filter(|(_, at)| refs.tips.contains_key(at))
            .collect(),
        None => Vec::new(),
    };
    if inline.links.is_empty() && named.is_empty() {
        return None;
    }
    let mut targets: Vec<_> = inline
        .links
        .iter()
        .filter_map(|(range, url)| {
            let target = if url.starts_with('#') {
                fragment?;
                LinkTarget::Fragment(url.clone())
            } else {
                LinkTarget::Browser(url.clone())
            };
            Some((range.clone(), target))
        })
        .chain(
            named
                .iter()
                .map(|(range, at)| (range.clone(), LinkTarget::Ref(*at))),
        )
        .collect();
    if targets.is_empty() {
        return None;
    }
    targets.sort_by_key(|(range, _)| range.start);
    // the first ref's place and the destinations tell apart paragraphs
    // with the same text.
    let first = named.first().map_or(0, |(_, at)| *at as u64);
    let seed = inline
        .links
        .iter()
        .fold(diagram::hash(&inline.text) ^ first, |seed, (_, url)| {
            seed.rotate_left(5) ^ diagram::hash(url)
        });
    let (ranges, targets) = targets.into_iter().unzip();
    Some(Clicks {
        id: ElementId::NamedInteger("links".into(), seed),
        ranges,
        targets,
        tips: named,
        refs: refs.cloned(),
        fragment: fragment.cloned(),
        selection: selection.cloned(),
    })
}

impl Clicks {
    /// `text`, opening its links on click and showing its refs on hover.
    pub(super) fn attach(self, text: StyledText) -> AnyElement {
        let Clicks {
            id,
            ranges,
            targets,
            tips,
            refs,
            fragment,
            selection,
        } = self;
        let open = refs.clone();
        InteractiveText::new(id, text)
            .on_click(ranges, move |ix, window, cx| {
                if selection.as_ref().is_some_and(Selection::dragged) {
                    return;
                }
                match &targets[ix] {
                    LinkTarget::Browser(url) => cx.open_url(url),
                    LinkTarget::Fragment(url) => {
                        if let Some(fragment) = &fragment {
                            fragment(url, window, cx);
                        }
                    }
                    LinkTarget::Ref(at) => {
                        if let Some(refs) = &open {
                            (refs.open)(*at, window, cx);
                        }
                    }
                }
            })
            .tooltip(move |index, _, cx| {
                let (_, at) = tips.iter().find(|(range, _)| range.contains(&index))?;
                let tip = refs.as_ref()?.tips.get(at)?.clone();
                Some(AnyView::from(cx.new(|_| RefCard(tip))))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use ev_gui::{MouseButton, TestAppContext, VisualTestContext, point};

    struct SelectableMarkdown {
        blocks: Vec<Block>,
        diagrams: Diagrams,
    }

    impl Render for SelectableMarkdown {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            // fixed width keeps these short paragraphs on one line.
            div().size_full().child(
                div()
                    .w(px(600.))
                    .child(render(&self.blocks, &self.diagrams)),
            )
        }
    }

    #[ev_gui::test]
    fn mermaid_source_switch_does_not_expand_the_panel(cx: &mut TestAppContext) {
        use std::cell::Cell;

        let toggles = Rc::new(Cell::new(0));
        let expansions = Rc::new(Cell::new(0));
        let toggle_calls = toggles.clone();
        let expand_calls = expansions.clone();
        let (view, cx) = cx.add_window_view(|_, _| SelectableMarkdown {
            blocks: parse("```mermaid\nflowchart LR\nA --> B\n```"),
            diagrams: Diagrams {
                toggle: Some(Rc::new(move |_, _, _| {
                    toggle_calls.set(toggle_calls.get() + 1);
                })),
                expand: Some(Rc::new(move |_, _, _| {
                    expand_calls.set(expand_calls.get() + 1);
                })),
                ..Diagrams::default()
            },
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let switch = cx.debug_bounds("mermaid-switch").unwrap();
        cx.simulate_click(switch.center(), ev_gui::Modifiers::default());
        assert_eq!(toggles.get(), 1);
        assert_eq!(expansions.get(), 0, "Source must not expand its parent");

        cx.simulate_click(point(px(100.), px(65.)), ev_gui::Modifiers::default());
        assert_eq!(expansions.get(), 1, "the drawing remains expandable");

        view.update(cx, |view, cx| {
            let Block::Diagram { hash, .. } = &view.blocks[0] else {
                panic!("expected diagram");
            };
            view.diagrams.sources = Rc::new(HashSet::from([*hash]));
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_click(point(px(100.), px(40.)), ev_gui::Modifiers::default());
        assert_eq!(expansions.get(), 1, "source text must not expand");
        let switch = cx.debug_bounds("mermaid-switch").unwrap();
        cx.simulate_click(switch.center(), ev_gui::Modifiers::default());
        assert_eq!(toggles.get(), 2, "Diagram still switches back");
        assert_eq!(expansions.get(), 1);
    }

    fn drag_markdown(cx: &mut VisualTestContext, from: (f32, f32), to: (f32, f32)) {
        cx.simulate_mouse_down(
            point(px(from.0), px(from.1)),
            MouseButton::Left,
            ev_gui::Modifiers::default(),
        );
        cx.simulate_mouse_move(
            point(px(to.0), px(to.1)),
            Some(MouseButton::Left),
            ev_gui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            point(px(to.0), px(to.1)),
            MouseButton::Left,
            ev_gui::Modifiers::default(),
        );
    }

    #[ev_gui::test]
    fn dragging_markdown_copies_display_text(cx: &mut TestAppContext) {
        for (source, expected) in [
            (
                "**Bold** and *italic* with `inline code`.\n\nNext ~~removed~~ and [label](https://example.com).",
                "Bold and italic with inline code.\n\nNext removed and label.",
            ),
            (
                "Before.\n\n```sh\necho hello\necho world\n```\n\n| Name | Value |\n| --- | --- |\n| **alpha** | `beta` |\n\nAfter.",
                "Before.\n\necho hello\necho world\n\nName\tValue\nalpha\tbeta\n\nAfter.",
            ),
            (
                "Steps:\n\n1. Build\n2. Test:\n   - unit\n   - live\n\n- one\n- two\n\nDone.",
                "Steps:\n\n1. Build\n2. Test:\n  - unit\n  - live\n\n- one\n- two\n\nDone.",
            ),
        ] {
            let (_, cx) = cx.add_window_view(|_, _| SelectableMarkdown {
                blocks: parse(source),
                diagrams: Diagrams::default(),
            });
            cx.update(|window, cx| window.draw(cx).clear());
            drag_markdown(cx, (0., 5.), (700., 700.));
            cx.simulate_keystrokes("cmd-c");
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some(expected.into())
            );
        }
    }

    #[ev_gui::test]
    fn dragging_across_a_link_selects_it_without_opening(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| SelectableMarkdown {
            blocks: parse("[documentation](https://example.com/docs)"),
            diagrams: Diagrams::default(),
        });
        cx.update(|window, cx| window.draw(cx).clear());
        drag_markdown(cx, (2., 8.), (60., 8.));
        cx.run_until_parked();
        assert_eq!(cx.opened_url(), None);
        cx.simulate_keystrokes("cmd-c");
        assert!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .is_some_and(|text| !text.is_empty())
        );
    }

    #[ev_gui::test]
    fn dragging_aligned_table_glyphs_copies_text(cx: &mut TestAppContext) {
        aligned_table_selection(cx, "---:", false);
        aligned_table_selection(cx, ":---:", true);
    }

    fn aligned_table_selection(cx: &mut TestAppContext, marker: &str, centered: bool) {
        let blocks = parse(&format!(
            "| A deliberately wide table heading |\n| {marker} |\n| abcdef |"
        ));
        let Block::Table {
            head, rows, widths, ..
        } = &blocks[0]
        else {
            panic!("expected table");
        };
        let width = widths.columns(head, rows)[0];
        let (_, cx) = cx.add_window_view(move |_, _| SelectableMarkdown {
            blocks,
            diagrams: Diagrams::default(),
        });
        cx.update(|window, cx| window.draw(cx).clear());
        let text_width = cx.update(|window, _| {
            let run = ev_gui::TextRun {
                len: 6,
                font: ev_gui::font(theme::SANS),
                color: theme::text().into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            f32::from(
                window
                    .text_system()
                    .shape_line("abcdef".into(), px(12.5), &[run], None)
                    .width,
            )
        });
        let left = if centered {
            (width - text_width) / 2.
        } else {
            width - text_width
        };
        // the header is 18 px high with 10 px padding and a 1 px rule.
        // select inside the painted glyphs, not the unaligned layout origin.
        drag_markdown(cx, (left + 1., 39.), (left + text_width - 1., 39.));
        cx.simulate_keystrokes("cmd-c");
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            // hit testing returns the byte at the last glyph's start.
            Some("abcde".into())
        );
    }

    #[ev_gui::test]
    fn markdown_ref_click_opens_but_drag_within_ref_only_selects(cx: &mut TestAppContext) {
        let opened = Rc::new(std::cell::RefCell::new(Vec::new()));
        let calls = opened.clone();
        let blocks = parse("[selectable reference label](ev:ref/sh1)");
        let Block::Paragraph(inline) = &blocks[0] else {
            panic!("expected paragraph")
        };
        let at = ref_ranges(inline)[0].1;
        let diagrams = Diagrams {
            refs: Some(Rc::new(Refs {
                tips: HashMap::from([(
                    at,
                    RefTip {
                        command: "echo hello".into(),
                        status: "exit 0".into(),
                        excerpt: Vec::new(),
                    },
                )]),
                open: Rc::new(move |at, _, _| calls.borrow_mut().push(at)),
            })),
            ..Diagrams::default()
        };
        let (_, cx) = cx.add_window_view(move |_, _| SelectableMarkdown { blocks, diagrams });
        cx.update(|window, cx| window.draw(cx).clear());
        cx.simulate_click(point(px(2.), px(5.)), ev_gui::Modifiers::default());
        assert_eq!(*opened.borrow(), vec![at]);
        // both endpoints lie inside this one reference, not outside its hit range.
        drag_markdown(cx, (2., 5.), (80., 5.));
        cx.simulate_keystrokes("cmd-c");
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("selected ref text");
        assert_ne!(copied, "");
        assert!("selectable reference label".contains(&copied), "{copied:?}");
        assert_eq!(
            *opened.borrow(),
            vec![at],
            "drag must not open the reference"
        );
        cx.simulate_click(point(px(2.), px(5.)), ev_gui::Modifiers::default());
        assert_eq!(
            *opened.borrow(),
            vec![at, at],
            "a later click must still open"
        );
    }

    #[test]
    fn code_spans_keep_other_prompt_markdown_verbatim() {
        let source = "**bold** # head\n- item [link](url) <b>x</b> with `inline`\n```sh\necho `literal`\n```";
        let inline = code_spans(source);
        assert_eq!(
            inline.text,
            "**bold** # head\n- item [link](url) <b>x</b> with inline\n```sh\necho `literal`\n```"
        );
        assert_eq!(spans_of(&inline), [("inline", Span::Code)]);
    }

    #[test]
    fn code_spans_match_embedded_delimiters_and_fold_span_newlines() {
        let source = "é `git ci` and ``a ` b`` then `open\nline` plus `unmatched";
        let inline = code_spans(source);
        assert_eq!(
            inline.text,
            "é git ci and a ` b then open line plus `unmatched"
        );
        assert_eq!(
            spans_of(&inline),
            [
                ("git ci", Span::Code),
                ("a ` b", Span::Code),
                ("open line", Span::Code),
            ]
        );
    }

    #[test]
    fn a_fact_keeps_its_code_and_emphasis() {
        let fact = inline("Run `TZ=UTC make test`; **never** edit files.");
        assert_eq!(fact.text, "Run TZ=UTC make test; never edit files.");
        let kinds: Vec<_> = fact.spans.iter().map(|(_, s)| *s).collect();
        assert!(kinds.contains(&Span::Code) && kinds.contains(&Span::Strong));
        // what is not one paragraph stays as written.
        assert_eq!(inline("- a\n- b").text, "- a\n- b");
    }

    #[test]
    fn a_long_fact_is_cut_at_a_word_with_its_code() {
        let fact = inline("Run `TZ=UTC make test` before every commit please");
        let short = fact.cut(24);
        assert_eq!(short.text, "Run TZ=UTC make test\u{2026}");
        assert_eq!(short.spans.len(), 1);
        assert_eq!(fact.cut(500), fact);
    }

    #[test]
    fn links_keep_byte_ranges_and_full_destinations_when_cut() {
        let text = inline(
            "é [**some** `code`](https://example.com/a?x=1&y=2) [last](http://localhost:8080)",
        );
        assert_eq!(text.text, "é some code last");
        assert_eq!(
            text.links,
            [
                (3..12, "https://example.com/a?x=1&y=2".into()),
                (13..17, "http://localhost:8080".into())
            ]
        );
        let short = text.cut(10);
        assert_eq!(short.text, "é some\u{2026}");
        assert_eq!(
            short.links,
            [(3..7, "https://example.com/a?x=1&y=2".into())]
        );
    }

    #[test]
    fn cut_links_do_not_include_trimmed_spaces_or_ellipsis() {
        let text = inline("[foo   bar](https://example.com)").cut(6);
        assert_eq!(text.text, "foo\u{2026}");
        assert_eq!(text.links, [(0..3, "https://example.com".into())]);
    }

    #[test]
    fn reference_links_and_autolinks_keep_their_destinations() {
        let text =
            inline("[docs][d] <https://example.com/auto>\n\n[d]: https://example.com/reference");
        assert_eq!(
            text.links,
            [
                (0..4, "https://example.com/reference".into()),
                (5..29, "https://example.com/auto".into())
            ]
        );
    }

    #[test]
    fn only_web_and_email_links_can_launch_external_handlers() {
        for url in [
            "https://example.com",
            "HTTP://localhost:80",
            "mailto:a@example.com",
            "MAILTO:a@example.com",
        ] {
            assert!(browser_url(url), "{url}");
        }
        for url in [
            "javascript:alert(1)",
            "file:///tmp/a",
            "data:text/html,hi",
            "ev:ref/sh1",
            "vscode://file/tmp/a",
            "https:",
            "https://example.com\n",
        ] {
            assert!(!browser_url(url), "{url}");
        }
        for source in [
            "[x](file:///tmp/a)",
            "[x](javascript:alert)",
            "[x](vscode://file/tmp/a)",
            "[x](ev:ref/sh1)",
            "[x](src/main.rs)",
        ] {
            assert!(inline(source).links.is_empty(), "{source}");
        }
    }

    fn paragraph(blocks: &[Block]) -> &Inline {
        match &blocks[0] {
            Block::Paragraph(inline) => inline,
            other => panic!("not a paragraph: {other:?}"),
        }
    }

    fn spans_of(inline: &Inline) -> Vec<(&str, Span)> {
        inline
            .spans
            .iter()
            .map(|(r, s)| (&inline.text[r.clone()], *s))
            .collect()
    }

    /// A list nested right under a tight item's text, without a blank
    /// line, is a list of its own after that text, as GitHub draws it.
    #[test]
    fn a_nested_list_ends_its_items_text() {
        let blocks = parse("- Run `make view-perf`.\n  1. nested item\n- next\n");
        let Block::List { items, .. } = &blocks[0] else {
            panic!("not a list: {blocks:?}");
        };
        assert_eq!(items.len(), 2);
        assert_eq!(paragraph(&items[0]).text, "Run make view-perf.");
        match &items[0][1] {
            Block::List { start, items } => {
                assert_eq!(*start, Some(1));
                assert_eq!(paragraph(&items[0]).text, "nested item");
            }
            other => panic!("not a nested list: {other:?}"),
        }
        assert_eq!(paragraph(&items[1]).text, "next");
    }

    #[test]
    fn nested_styles_flatten_into_ordered_runs() {
        let bold = HighlightStyle {
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        };
        let italic = HighlightStyle {
            font_style: Some(FontStyle::Italic),
            ..Default::default()
        };
        let runs = flatten(&[(4..6, italic), (2..10, bold)]);
        let ranges: Vec<_> = runs.iter().map(|(r, _)| r.clone()).collect();
        assert_eq!(ranges, vec![2..4, 4..6, 6..10]);
        assert_eq!(runs[1].1, bold.highlight(italic));
    }

    #[test]
    fn refs_know_where_their_links_start() {
        let blocks = parse(
            "It [failed](ev:ref/sh1), [maybe](ev:unsure \"x\") and [ran **twice**](ev:ref/sh2) \
             per [docs](https://x.dev).",
        );
        let inline = paragraph(&blocks);
        assert_eq!(inline.text, "It failed, maybe and ran twice per docs.");
        assert_eq!(
            spans_of(inline),
            vec![
                ("failed", Span::Ref(3)),
                ("twice", Span::Strong),
                ("ran twice", Span::Ref(52)),
                ("docs", Span::Link)
            ]
        );
    }

    #[test]
    fn hiding_a_streaming_ref_keeps_earlier_blocks() {
        let mut growing = Growing::default();
        growing.update("# A [x\n# B\nC ](ev:ref/s");
        let done = "# A [x\n# B\nC ](ev:ref/sh1) and more.\n";
        growing.update(done);
        let [kept, tail] = growing.parts();
        let blocks: Vec<_> = kept.iter().chain(tail).cloned().collect();
        assert_eq!(blocks, parse(done));
    }

    #[test]
    fn a_streaming_ref_shows_only_its_words() {
        let mut growing = Growing::default();
        growing.update("First.\n\nThe suite [failed](ev:ref/s");
        let [kept, tail] = growing.parts();
        let blocks: Vec<_> = kept.iter().chain(tail).cloned().collect();
        assert_eq!(paragraph(&blocks[1..]).text, "The suite failed");
        growing.update("First.\n\nThe suite [failed](ev:ref/sh1) here.");
        let [kept, tail] = growing.parts();
        let blocks: Vec<_> = kept.iter().chain(tail).cloned().collect();
        assert_eq!(
            blocks,
            parse("First.\n\nThe suite [failed](ev:ref/sh1) here.")
        );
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
    fn a_heading_keeps_its_text_around_images() {
        for (source, text) in [
            ("# Before ![alt](pic.png) After", "Before alt After"),
            ("# ev ![b](b.svg) ![c](c.svg)", "ev b c"),
        ] {
            let blocks = parse_document(source);
            assert!(
                matches!(&blocks[..], [Block::Heading(1, i)] if i.text == text),
                "{source}: {blocks:?}"
            );
        }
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

    /// Every prefix of a document, grown in steps of a few bytes, parses
    /// as the whole prefix does.
    #[test]
    fn growing_markdown_parses_as_the_whole() {
        let doc = "# Title\n\nFirst *para*\ncontinues.\n\nSetext\n---\n\n1. one\n2. two\n\n   more of two\n3. three\n\n- a\n  - nested\n- b\n\n```rust\nfn main() {}\n\n// blank above\n```\n\n> quoted\n> more\n\n***\n\n<div>html</div>\n\n| Tool | Runs | Note |\n|---|---:|---|\n| `shell` | 12 | **often** |\n| read | 3 |\n\nLast **bold** line with `code` and [a link](http://x).\n";
        for step in [1, 3, 7, 16] {
            let mut growing = Growing::default();
            let mut end = 0;
            while end < doc.len() {
                end = (end + step).min(doc.len());
                growing.update(&doc[..end]);
                let [kept, tail] = growing.parts();
                let joined: Vec<Block> = kept.iter().chain(tail).cloned().collect();
                assert_eq!(joined, parse(&doc[..end]), "step {step}, prefix {end}");
            }
            assert!(
                !growing.parts()[0].is_empty(),
                "nothing kept at step {step}"
            );
        }
    }

    #[test]
    fn draws_closed_mermaid_fences_as_diagrams() {
        let blocks = parse(
            "Look:\n\n```mermaid\nflowchart LR\n  A --> B\n```\n\n```mermaid\nflowchart LR\n  A -> B\n```\n\n> ```mermaid\n> sequenceDiagram\n> A->>B: hi\n> ```\n",
        );
        assert!(
            matches!(&blocks[1], Block::Diagram { source, problem: None, .. }
            if source == "flowchart LR\n  A --> B")
        );
        assert!(
            matches!(&blocks[2], Block::Diagram { problem: Some(why), .. }
            if why == "line 2: unsupported or malformed edge")
        );
        assert!(matches!(&blocks[3], Block::Quote(inner)
            if matches!(&inner[0], Block::Diagram { problem: None, .. })));
    }

    #[test]
    fn draws_planning_diagram_families_in_closed_fences() {
        for source in [
            "eventmodeling\ntf 01 ui CartUI\ntf 02 cmd AddItem\ntf 03 evt ItemAdded",
            "gantt\ndateFormat YYYY-MM-DD\nBuild :2026-10-01, 3d",
            "swimlane-beta LR\nsubgraph Customer\nA[Request]\nend\nsubgraph Support\nB[Resolve]\nend\nA --> B",
        ] {
            let blocks = parse(&format!("```mermaid\n{source}\n```\n"));
            assert!(
                matches!(blocks.as_slice(), [Block::Diagram { problem: None, .. }]),
                "{source}: {blocks:?}"
            );
        }
    }

    /// A fence the model has not closed yet is code; once it closes, the
    /// streamed blocks hold the diagram, as the message will.
    #[test]
    fn streams_a_mermaid_fence_as_code_until_it_closes() {
        let doc = "Here:\n\n```mermaid\nflowchart TD\n  A --> B\n```\n\nDone.\n";
        let close = doc.find("```\n\nDone").expect("a closing fence") + 3;
        let mut growing = Growing::default();
        for end in (1..=doc.len()).filter(|&e| doc.is_char_boundary(e)) {
            growing.update(&doc[..end]);
            let [kept, tail] = growing.parts();
            let diagram = kept
                .iter()
                .chain(tail)
                .any(|b| matches!(b, Block::Diagram { .. }));
            assert_eq!(diagram, end >= close, "prefix {end}");
        }
    }

    /// A message drawn block by block still knows all of its diagrams, so
    /// that they share one scale.
    #[test]
    fn groups_the_diagrams_of_a_message() {
        let blocks = parse(
            "```mermaid\nflowchart LR\n  A --> B\n```\n\n- an item:\n\n  ```mermaid\n  flowchart TD\n    C --> D\n  ```\n",
        );
        let grouped = Diagrams::default().grouped(&[&blocks]);
        assert_eq!(
            grouped.group.len(),
            2,
            "the top-level and the nested diagram"
        );
        // drawing an item keeps the message's group.
        assert_eq!(grouped.grouped(&[&blocks[..1]]).group.len(), 2);
    }
}

#[cfg(test)]
mod regression_tests;
