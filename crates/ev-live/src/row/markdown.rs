//! Markdown to block rows.
//!
//! A message becomes a sequence of [`TextBlock`]s, one per Markdown block
//! (a paragraph, a heading, a list item, a table row, a code chunk of at
//! most 40 lines, ...). Lists and quotes are flattened: an item is a row
//! that carries its level. Inline markup becomes byte-range spans over the
//! block's text; hard breaks are `\n` and soft breaks are spaces.
//!
//! [`parse`] also returns where each top-level block starts in the source.
//! A top-level block never changes once the next one has begun, so a
//! streamed answer parses only from its last top-level block's line
//! ([`super::stream`]).
//!

#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
// row counts, byte offsets and line numbers of one row or one turn fit in
// 32 bits: a transcript string is far smaller than 4 GiB.

use std::ops::Range;
use std::sync::Arc;

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use super::blocks::{MAX_LINES, Parsed, Top, block, split_into};
use super::candidates::{Offer, Picker, candidate};
use super::html;
use super::model::{
    Align, BlockKind, Candidate, Role, Span, SpanStyle, TableColumn, TableShape, blank_cell,
    numeric_cell,
};

/// Bytes that Markdown does not read in a line that starts with a letter:
/// letters, digits, spaces, and a few marks of prose.
static PROSE: [bool; 256] = {
    let mut table = [false; 256];
    let mut b = 0;
    while b < 256 {
        let c = b as u8;
        table[b] = c.is_ascii_alphanumeric()
            || c >= 0x80
            || matches!(
                c,
                b' ' | b'.'
                    | b','
                    | b';'
                    | b':'
                    | b'\''
                    | b'"'
                    | b'?'
                    | b'!'
                    | b'('
                    | b')'
                    | b'/'
                    | b'%'
                    | b'$'
                    | b'@'
                    | b'-'
                    | b'+'
                    | b'='
            );
        b += 1;
    }
    table
};

/// The one paragraph of a single line of prose, which the parser would
/// read as exactly that (a line that starts with a letter and holds no
/// mark Markdown reads), without running the parser.
fn prose(src: &str, role: Role) -> Option<Parsed> {
    let block = prose_block(src, role)?;
    let mut out = Parsed::default();
    out.tops.push(Top { start: 0, first: 0 });
    out.blocks.push(block);
    Some(out)
}

/// The paragraph row of a single line of prose, when it is one (see
/// `prose`): a caller that wants the rows only skips the lists of a
/// [`Parsed`].
pub fn prose_block(src: &str, role: Role) -> Option<super::model::TextBlock> {
    let text = src.trim_end_matches(' ');
    plain_prose(text).then(|| block(role, BlockKind::Paragraph, 0, text, Vec::new()))
}

pub(super) fn plain_prose(text: &str) -> bool {
    text.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && text.bytes().all(|b| PROSE[b as usize])
}

/// A single bullet's emphasis and code spans cannot reach a sibling.
/// Keep block openers, links and reference definitions on the full parser.
pub(super) fn list_prose(text: &str) -> bool {
    let starts_inline = match text.as_bytes() {
        // Exclude nested bullets, thematic breaks and fenced code.
        [b'*', b'*', next, ..] | [b'*', next, ..] => !matches!(next, b' ' | b'*'),
        [b'_', b'_', next, ..] | [b'_', next, ..] => !matches!(next, b' ' | b'_'),
        [b'`', next, ..] => *next != b'`',
        [first, ..] => first.is_ascii_alphabetic(),
        [] => false,
    };
    starts_inline
        && text
            .bytes()
            .all(|b| PROSE[b as usize] || matches!(b, b'*' | b'`' | b'_'))
}

/// The rows of Markdown `src`.
pub fn parse(src: &str, role: Role) -> Parsed {
    #[cfg(feature = "perf")]
    work::add(src.len(), 0);
    prose(src, role).unwrap_or_else(|| parse_with_parser(src, role))
}

#[cfg(feature = "perf")]
pub(crate) mod work {
    use std::cell::Cell;

    thread_local! {
        static ACTIVE: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
    }

    pub fn start() {
        ACTIVE.set(Some((0, 0)));
    }

    pub fn finish() -> (usize, usize) {
        ACTIVE.take().expect("Markdown measurement started")
    }

    pub(super) fn add(bytes: usize, cells: usize) {
        if let Some((read, visited)) = ACTIVE.get() {
            ACTIVE.set(Some((read + bytes, visited + cells)));
        }
    }
}

/// The rows of Markdown `src` by the parser alone.
pub fn parse_with_parser(src: &str, role: Role) -> Parsed {
    build(src, Builder::new(role))
}

/// The rows of a Markdown document, such as a README or the body of a pull
/// request. Unlike an answer, where HTML is part of what was said, its
/// comments are hidden and [`html`]'s tags are read.
pub fn parse_document(src: &str) -> Parsed {
    #[cfg(feature = "perf")]
    work::add(src.len(), 0);
    prose(src, Role::Answer).unwrap_or_else(|| {
        let mut builder = Builder::new(Role::Answer);
        builder.reads_html = true;
        build(src, builder)
    })
}

fn build(src: &str, mut builder: Builder) -> Parsed {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut nest = 0usize;
    for (event, range) in Parser::new_ext(src, options).into_offset_iter() {
        match &event {
            Event::Start(_) | Event::Rule if nest == 0 => builder.top(range.start),
            _ => {}
        }
        match &event {
            Event::Start(_) => nest += 1,
            Event::End(_) => nest = nest.saturating_sub(1),
            _ => {}
        }
        builder.event(event);
    }
    builder.flush();
    builder.done
}

struct ListState {
    next: Option<u64>,
}

struct ItemMark {
    ordered: Option<u32>,
    task: Option<bool>,
    level: u8,
}

struct CodeState {
    lang: String,
    text: String,
}

struct TableState {
    aligns: Arc<[Align]>,
    /// shared by rows until `measure` gives them their final shape.
    unmeasured: Arc<TableShape>,
    header: bool,
    /// Where the table's first row is in `done.blocks`.
    first: usize,
}

struct Builder {
    role: Role,
    done: Parsed,
    text: String,
    list: Vec<Span>,
    style: u8,
    link: Option<Arc<str>>,
    cur: Option<(BlockKind, u8)>,
    lists: Vec<ListState>,
    quote: u8,
    item: Option<ItemMark>,
    code: Option<CodeState>,
    table: Option<TableState>,
    cells: Vec<Range<u32>>,
    cell_start: usize,
    image: Option<(Arc<str>, String)>,
    /// Whether HTML is read, not shown as text.
    reads_html: bool,
    /// The HTML block being read.
    html: Option<String>,
}

impl Builder {
    fn new(role: Role) -> Self {
        Self {
            role,
            done: Parsed::default(),
            text: String::new(),
            list: Vec::new(),
            style: 0,
            link: None,
            cur: None,
            lists: Vec::new(),
            quote: 0,
            item: None,
            code: None,
            table: None,
            cells: Vec::new(),
            cell_start: 0,
            image: None,
            reads_html: false,
            html: None,
        }
    }

    fn top(&mut self, start: usize) {
        self.done.tops.push(Top {
            start,
            first: self.done.blocks.len(),
        });
    }

    fn indent(&self) -> u8 {
        u8::try_from(self.lists.len() + usize::from(self.quote)).unwrap_or(u8::MAX)
    }

    /// Starts the block that text goes into, if none is open.
    fn begin_text(&mut self) {
        if self.cur.is_some() {
            return;
        }
        self.cur = Some(if let Some(item) = self.item.take() {
            (
                BlockKind::ListItem {
                    ordered: item.ordered,
                    task: item.task,
                    level: item.level,
                },
                0,
            )
        } else if self.quote > 0 {
            (BlockKind::Quote { level: self.quote }, 0)
        } else {
            (BlockKind::Paragraph, self.indent())
        });
    }

    /// Writes the open block, if it has anything.
    fn flush(&mut self) {
        let Some((kind, indent)) = self.cur.take() else {
            return;
        };
        let text = std::mem::take(&mut self.text);
        let list = std::mem::take(&mut self.list);
        if text.is_empty() && !matches!(kind, BlockKind::ListItem { .. } | BlockKind::Heading(_)) {
            return;
        }
        split_into(&mut self.done.blocks, self.role, kind, indent, &text, list);
    }

    /// A list item whose first child is not text still shows its marker.
    fn emit_pending_item(&mut self) {
        if let Some(item) = self.item.take() {
            self.done.blocks.push(block(
                self.role,
                BlockKind::ListItem {
                    ordered: item.ordered,
                    task: item.task,
                    level: item.level,
                },
                0,
                "",
                Vec::new(),
            ));
        }
    }

    fn add_span(&mut self, start: usize, end: usize, bits: u8) {
        if bits == 0 || start == end {
            return;
        }
        let (start, end) = (start as u32, end as u32);
        if let Some(last) = self.list.last_mut()
            && last.range.end == start
            && last.style.0 == bits
            && last.link == self.link
        {
            last.range.end = end;
            return;
        }
        self.list.push(Span {
            range: start..end,
            style: SpanStyle(bits),
            link: if bits & SpanStyle::LINK == 0 {
                None
            } else {
                self.link.clone()
            },
            target: None,
        });
    }

    fn inline(&mut self, text: &str, extra: u8) {
        self.begin_text();
        let start = self.text.len();
        self.text.push_str(text);
        self.add_span(start, self.text.len(), self.style | extra);
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => {
                if let Some(code) = &mut self.code {
                    code.text.push_str(&text);
                } else if let Some((_, alt)) = &mut self.image {
                    alt.push_str(&text);
                } else {
                    self.inline(&text, 0);
                }
            }
            Event::Code(text) => {
                if let Some((_, alt)) = &mut self.image {
                    alt.push_str(&text);
                } else {
                    self.inline(&text, SpanStyle::CODE);
                }
            }
            Event::Html(text) | Event::InlineHtml(text) => {
                if let Some(code) = &mut self.code {
                    code.text.push_str(&text);
                } else if self.image.is_some() {
                    self.image_text(&text);
                } else if let Some(html) = &mut self.html {
                    html.push_str(&text);
                } else if self.reads_html {
                    self.html(&text, false);
                } else {
                    self.inline(&text, 0);
                }
            }
            Event::FootnoteReference(name) => self.inline(&format!("[^{name}]"), 0),
            Event::SoftBreak | Event::HardBreak if self.image.is_some() => self.image_text(" "),
            // a `<br>` before it already broke the line.
            Event::SoftBreak if self.reads_html && self.text.ends_with('\n') => {}
            Event::SoftBreak => self.inline(" ", 0),
            Event::HardBreak => self.inline("\n", 0),
            Event::Rule => {
                self.flush();
                self.emit_pending_item();
                let indent = self.indent();
                self.done
                    .blocks
                    .push(block(self.role, BlockKind::Rule, indent, "", Vec::new()));
            }
            Event::TaskListMarker(checked) => {
                if let Some(item) = &mut self.item {
                    item.task = Some(checked);
                }
            }
            _ => {}
        }
    }

    fn image_text(&mut self, text: &str) {
        if let Some((_, alt)) = &mut self.image {
            alt.push_str(text);
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Heading { level, .. } => {
                self.flush();
                self.emit_pending_item();
                self.cur = Some((BlockKind::Heading(heading(level)), self.indent()));
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.emit_pending_item();
                self.quote = self.quote.saturating_add(1);
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                self.emit_pending_item();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some(CodeState {
                    lang,
                    text: String::new(),
                });
            }
            Tag::HtmlBlock => {
                self.flush();
                self.html = self.reads_html.then(String::new);
            }
            Tag::List(first) => {
                self.flush();
                self.emit_pending_item();
                self.lists.push(ListState { next: first });
            }
            Tag::Item => {
                self.flush();
                let level = u8::try_from(self.lists.len().saturating_sub(1)).unwrap_or(u8::MAX);
                let ordered = self.lists.last_mut().and_then(|list| {
                    let n = list.next?;
                    list.next = Some(n + 1);
                    Some(u32::try_from(n).unwrap_or(u32::MAX))
                });
                self.item = Some(ItemMark {
                    ordered,
                    task: None,
                    level,
                });
            }
            Tag::Table(aligns) => {
                self.flush();
                let aligns: Vec<Align> = aligns
                    .into_iter()
                    .map(|a| match a {
                        Alignment::None => Align::None,
                        Alignment::Left => Align::Left,
                        Alignment::Center => Align::Center,
                        Alignment::Right => Align::Right,
                    })
                    .collect();
                self.table = Some(TableState {
                    aligns: aligns.into(),
                    unmeasured: Arc::new(TableShape {
                        columns: Vec::new(),
                        widest: Vec::new(),
                        heads: Vec::new(),
                        candidates: Vec::new(),
                        rows: 0,
                        last: false,
                    }),
                    header: false,
                    first: self.done.blocks.len(),
                });
            }
            Tag::TableHead => {
                if let Some(table) = &mut self.table {
                    table.header = true;
                }
                self.row_start();
            }
            Tag::TableRow => self.row_start(),
            Tag::TableCell => self.cell_start = self.text.len(),
            Tag::Emphasis => self.style |= SpanStyle::ITALIC,
            Tag::Strong => self.style |= SpanStyle::BOLD,
            Tag::Strikethrough => self.style |= SpanStyle::STRIKE,
            Tag::Link { dest_url, .. } => {
                self.link = Some(dest_url.as_ref().into());
                self.style |= SpanStyle::LINK;
            }
            Tag::Image { dest_url, .. } => {
                self.image = Some((dest_url.as_ref().into(), String::new()));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph | TagEnd::Heading(_) => self.flush(),
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quote = self.quote.saturating_sub(1);
            }
            TagEnd::CodeBlock => {
                if let Some(code) = self.code.take() {
                    self.code_rows(&code);
                }
            }
            TagEnd::HtmlBlock => {
                if let Some(html) = self.html.take() {
                    self.html(&html, true);
                }
                while self.text.ends_with('\n') {
                    self.text.pop();
                }
                self.flush();
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
            }
            TagEnd::Item => {
                self.flush();
                self.emit_pending_item();
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.measure(&table);
                }
            }
            TagEnd::TableHead => {
                self.row_end();
                if let Some(table) = &mut self.table {
                    table.header = false;
                }
            }
            TagEnd::TableRow => self.row_end(),
            TagEnd::TableCell => {
                let end = self.text.len();
                self.cells.push(self.cell_start as u32..end as u32);
            }
            TagEnd::Emphasis => self.style &= !SpanStyle::ITALIC,
            TagEnd::Strong => self.style &= !SpanStyle::BOLD,
            TagEnd::Strikethrough => self.style &= !SpanStyle::STRIKE,
            TagEnd::Link => {
                self.link = None;
                self.style &= !SpanStyle::LINK;
            }
            TagEnd::Image => {
                if let Some((url, alt)) = self.image.take() {
                    if self.table.is_some() || matches!(self.cur, Some((BlockKind::Heading(_), _)))
                    {
                        // a separate row would invalidate cell offsets or split the heading
                        self.inline(&alt, 0);
                        return;
                    }
                    self.flush();
                    self.emit_pending_item();
                    let indent = self.indent();
                    self.done.blocks.push(block(
                        self.role,
                        BlockKind::Image { url },
                        indent,
                        &alt,
                        Vec::new(),
                    ));
                }
            }
            _ => {}
        }
    }

    /// Shows HTML, a block of its own or a tag inside a line.
    fn html(&mut self, html: &str, block: bool) {
        for piece in html::pieces(html) {
            match piece {
                html::Piece::Text(text) if block => {
                    let text = text.trim_matches('\n').trim_end();
                    if !text.trim().is_empty() {
                        self.inline(text, 0);
                        self.flush();
                    }
                }
                // a table's row is one line.
                html::Piece::Text(text) if self.table.is_some() => {
                    self.inline(&text.replace('\n', " "), 0);
                }
                html::Piece::Text(text) => self.inline(&text, 0),
                html::Piece::Summary(title) => {
                    self.inline(&title, SpanStyle::BOLD);
                    if block {
                        self.flush();
                    }
                }
                html::Piece::Image { url, alt } => {
                    self.image = Some((url.as_str().into(), alt));
                    self.end(TagEnd::Image);
                }
            }
        }
    }

    fn row_start(&mut self) {
        self.cur = Some((BlockKind::Paragraph, 0));
        self.cells.clear();
        self.text.clear();
        self.list.clear();
    }

    fn row_end(&mut self) {
        let Some(table) = &self.table else { return };
        #[cfg(feature = "perf")]
        work::add(0, self.cells.len());
        let kind = BlockKind::TableRow {
            header: table.header,
            cells: std::mem::take(&mut self.cells).into(),
            aligns: Arc::clone(&table.aligns),
            shape: Arc::clone(&table.unmeasured),
        };
        self.cur = None;
        let text = std::mem::take(&mut self.text);
        let list = std::mem::take(&mut self.list);
        self.done
            .blocks
            .push(block(self.role, kind, 0, &text, list));
    }

    /// Measures the rows of the table that just ended and gives each the
    /// one shape they share.
    fn measure(&mut self, table: &TableState) {
        let rows = &mut self.done.blocks[table.first..];
        let mut columns: Vec<TableColumn> = table
            .aligns
            .iter()
            .map(|&align| TableColumn {
                align,
                numeric: false,
                width: 0,
                chars: 0,
                prose_width: 0,
            })
            .collect();
        let mut widest: Vec<(u32, &str)> = vec![(0, ""); columns.len()];
        let mut heads: Vec<Candidate> = columns.iter().map(|_| Candidate::default()).collect();
        let mut pickers: Vec<Picker> = columns.iter().map(|_| Picker::default()).collect();
        // per column: every body cell so far is blank or numeric, and
        // one was numeric.
        let mut all_numeric: Vec<(bool, bool)> = vec![(true, false); columns.len()];
        for row in rows.iter() {
            let BlockKind::TableRow { cells, header, .. } = &row.kind else {
                continue;
            };
            for (at, cell) in cells.iter().enumerate() {
                if at == columns.len() {
                    columns.push(TableColumn {
                        align: Align::None,
                        numeric: false,
                        width: 0,
                        chars: 0,
                        prose_width: 0,
                    });
                    widest.push((0, ""));
                    pickers.push(Picker::default());
                    heads.push(Candidate::default());
                    all_numeric.push((true, false));
                }
                let text = row
                    .text
                    .get(cell.start as usize..cell.end as usize)
                    .unwrap_or_default();
                let column = &mut columns[at];
                let width = display_width(text);
                column.width = column.width.max(width);
                column.chars = column.chars.max(text.chars().count() as u32);
                if width > column.prose_width && text.split_whitespace().nth(1).is_some() {
                    column.prose_width = width;
                }
                if *header {
                    heads[at] = candidate(&Offer {
                        text,
                        spans: &row.spans,
                        cell: (cell.start, cell.end),
                        width,
                    });
                    continue;
                }
                if width > widest[at].0 {
                    widest[at] = (width, text);
                }
                pickers[at].offer(Offer {
                    text,
                    spans: &row.spans,
                    cell: (cell.start, cell.end),
                    width,
                });
                let (ok, any) = &mut all_numeric[at];
                let trimmed = text.trim();
                if *ok && !blank_cell(trimmed) {
                    if numeric_cell(trimmed) {
                        *any = true;
                    } else {
                        *ok = false;
                    }
                }
            }
        }
        for (column, (ok, any)) in columns.iter_mut().zip(&all_numeric) {
            column.numeric = *ok && *any;
        }
        let shape = Arc::new(TableShape {
            columns,
            widest: widest.into_iter().map(|(_, text)| text.into()).collect(),
            heads,
            candidates: pickers.into_iter().map(Picker::finish).collect(),
            rows: rows.len() as u32,
            last: false,
        });
        // the last row's shape is a copy that says so; the rows above
        // keep sharing one
        let end = TableShape {
            columns: shape.columns.clone(),
            widest: shape.widest.clone(),
            heads: shape.heads.clone(),
            candidates: shape.candidates.clone(),
            rows: shape.rows,
            last: true,
        };
        let end = Arc::new(end);
        let count = rows.len();
        for (at, row) in rows.iter_mut().enumerate() {
            if let BlockKind::TableRow { shape: own, .. } = &mut row.kind {
                *own = Arc::clone(if at + 1 == count { &end } else { &shape });
            }
        }
    }

    /// A code block as rows of at most 40 lines, or one diagram.
    fn code_rows(&mut self, code: &CodeState) {
        let indent = self.indent();
        let mut text = code.text.as_str();
        let owned;
        if text.contains('\r') {
            owned = text.replace("\r\n", "\n");
            text = &owned;
        }
        let text = text.strip_suffix('\n').unwrap_or(text);
        let lang: Arc<str> = code.lang.as_str().into();
        if code.lang.eq_ignore_ascii_case("mermaid") {
            self.done.blocks.push(block(
                self.role,
                BlockKind::Diagram { lang },
                indent,
                text,
                Vec::new(),
            ));
            return;
        }
        let mut from = 0usize;
        let mut first_line = 1u32;
        loop {
            let mut end = from;
            let mut seen = 0;
            let last = loop {
                match text[end..].find('\n') {
                    Some(at) if seen + 1 < MAX_LINES => {
                        end += at + 1;
                        seen += 1;
                    }
                    Some(at) => {
                        end += at;
                        break false;
                    }
                    None => {
                        end = text.len();
                        break true;
                    }
                }
            };
            self.done.blocks.push(block(
                self.role,
                BlockKind::Code {
                    lang: Arc::clone(&lang),
                    first_line,
                },
                indent,
                &text[from..end],
                Vec::new(),
            ));
            if last {
                break;
            }
            from = end + 1;
            first_line += MAX_LINES as u32;
        }
    }
}

/// The display columns of `text`.
pub(super) fn display_width(text: &str) -> u32 {
    if text.bytes().all(|byte| (b' '..=b'~').contains(&byte)) {
        return text.len() as u32;
    }
    unicode_width::UnicodeWidthStr::width(text) as u32
}

fn heading(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::display_width;
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn display_width_matches_unicode_width() {
        for text in [
            "",
            " !~",
            "a\r\nb",
            "a\tb",
            "\0\u{7f}",
            "你好",
            "e\u{301}",
            "👩‍💻",
        ] {
            assert_eq!(display_width(text), text.width() as u32, "{text:?}");
        }
    }
}
