//! A Markdown file as the file preview shows it: the feed's own text rows
//! (the same parser as an answer, so a README reads as an answer does),
//! the fields of its front matter, and notes under a block.
//!
//! [`derive`] is a pure function of the text: the window runs it off its
//! thread and shows the result only for the revision it was asked for.
//! Each piece has an id made from its content, so a piece an edit did not
//! touch keeps its id and the window's surface keeps its prepared chunk;
//! [`changed`] finds the one region two documents differ in.
//!
//! Every piece knows the line of the file it starts on (from 0): exact at
//! the start of each top-level block and for each chunk of a code block,
//! spread evenly over the lines of a list, a table or a quote between
//! them. Switching between the editor and the preview maps through it.

#![allow(clippy::cast_possible_truncation)]
// line numbers and piece counts of one document fit in 32 bits: a
// previewed document is at most 2.5 MiB.

use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHasher};

use super::markdown::parse_document;
use super::model::{BlockKind, Role, Span, SpanStyle, TextBlock};
use super::{Fold, Row, RowBody, RowId};
use crate::tree::Tree;

mod limits;
pub use limits::{Limits, SOURCE_NOTICE, diagram_source};

/// One field of the front matter: a top-level key and its value, on one
/// line (a nested value's lines are joined).
#[derive(Debug, PartialEq, Eq)]
pub struct Field {
    pub key: Arc<str>,
    pub value: Arc<str>,
}

/// What the preview shows at one place, in order.
#[derive(Clone, Debug)]
pub enum Piece {
    /// The row at this index of [`Document::rows`].
    Row(u32),
    /// A field of the front matter.
    Field(Arc<Field>),
    /// A note under the block before it, in one line.
    Notice(Arc<str>),
}

/// A derived document.
#[derive(Clone)]
pub struct Document {
    /// The feed's rows of the body, in order.
    pub rows: Tree<Row>,
    /// What shows, in order: the fields, then the rows with their notes.
    pub pieces: Arc<[Piece]>,
    /// The id of each piece.
    pub ids: Arc<[u64]>,
    /// The line of the file each piece starts on, from 0; never falls.
    pub lines: Arc<[u32]>,
    /// The headings by their link fragment (`#install` is `install`), to
    /// the index of their piece.
    pub anchors: Arc<FxHashMap<String, u32>>,
    /// Whole fence payloads for bounded code fallbacks, keyed by their head.
    full_code: Arc<[(u64, Arc<str>)]>,
    /// A lifetime witness for probe builds; last, after the data fields.
    #[cfg(feature = "probe")]
    #[doc(hidden)]
    pub drop_probe: Option<Arc<DropProbe>>,
}

/// Reports which thread released an observed document's last data owner.
#[cfg(feature = "probe")]
#[doc(hidden)]
pub struct DropProbe(std::sync::mpsc::Sender<std::thread::ThreadId>);

#[cfg(feature = "probe")]
impl Drop for DropProbe {
    fn drop(&mut self) {
        let _ = self.0.send(std::thread::current().id());
    }
}

impl Default for Document {
    fn default() -> Self {
        Self {
            rows: Tree::new(),
            pieces: Arc::from(Vec::new()),
            ids: Arc::from(Vec::new()),
            lines: Arc::from(Vec::new()),
            anchors: Arc::new(FxHashMap::default()),
            full_code: Arc::default(),
            #[cfg(feature = "probe")]
            drop_probe: None,
        }
    }
}

impl Document {
    /// The full payload of a code excerpt beginning at `head`, if retained.
    pub fn full_code_source(&self, head: u64) -> Option<&str> {
        self.full_code
            .iter()
            .find_map(|(id, source)| (*id == head).then_some(&**source))
    }

    /// Observes final destruction in a lifetime test, before sharing.
    #[cfg(feature = "probe")]
    #[doc(hidden)]
    pub fn track_drop(&mut self, sender: std::sync::mpsc::Sender<std::thread::ThreadId>) {
        self.drop_probe = Some(Arc::new(DropProbe(sender)));
    }

    /// How many pieces show.
    pub fn len(&self) -> usize {
        self.pieces.len()
    }

    /// Whether nothing shows: an empty document.
    pub fn is_empty(&self) -> bool {
        self.pieces.is_empty()
    }

    /// The last piece that starts on or before `line`, or the first.
    pub fn piece_at_line(&self, line: u32) -> usize {
        self.lines.partition_point(|&l| l <= line).saturating_sub(1)
    }

    /// The piece a link's fragment names (`#install`, percent-encoded),
    /// when a heading has it; `#` alone is the top.
    pub fn anchor(&self, link: &str) -> Option<usize> {
        let slug = decode_fragment(link)?;
        if slug.is_empty() {
            return (!self.is_empty()).then_some(0);
        }
        self.anchors.get(&slug).map(|&at| at as usize)
    }
}

/// The front matter of `src` and where the body starts: only a closed
/// envelope at the very start (after a byte order mark) counts, a `---`
/// line, then lines up to a closing `---` or `...` line.
pub fn split_front(src: &str) -> Option<(&str, usize)> {
    let bom = if src.starts_with('\u{feff}') { 3 } else { 0 };
    let source = &src[bom..];
    let mut lines = source.split_inclusive('\n');
    if lines.next()?.trim_end_matches(['\r', '\n', ' ', '\t']) != "---" {
        return None;
    }
    let start = source.find('\n')? + 1;
    let mut end = start;
    for line in lines {
        if matches!(
            line.trim_end_matches(['\r', '\n', ' ', '\t']),
            "---" | "..."
        ) {
            return Some((&source[start..end], bom + end + line.len()));
        }
        end += line.len();
    }
    None
}

/// The fields of a front matter, with the line (from 0, within it) each
/// starts on: every top-level line is `key: value`; the indented lines
/// and list items under a key are its value, joined by `, `. `None` when a
/// top-level line is not a field: the front matter then shows as source.
pub fn fields(front: &str) -> Option<Vec<(Field, u32)>> {
    let mut out: Vec<(String, String, u32)> = Vec::new();
    for (at, line) in front.lines().enumerate() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if line.starts_with([' ', '\t', '-']) {
            let (_, value, _) = out.last_mut()?;
            let item = line.trim().trim_start_matches('-').trim();
            if !value.is_empty() {
                value.push_str(", ");
            }
            value.push_str(unquote(item));
            continue;
        }
        let (key, value) = line.split_once(':')?;
        if key.trim().is_empty() {
            return None;
        }
        out.push((
            key.trim().to_owned(),
            unquote(value.trim()).to_owned(),
            at as u32,
        ));
    }
    Some(
        out.into_iter()
            .map(|(key, value, line)| {
                (
                    Field {
                        key: key.into(),
                        value: value.into(),
                    },
                    line,
                )
            })
            .collect(),
    )
}

fn unquote(value: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = value.strip_prefix(q).and_then(|v| v.strip_suffix(q)) {
            return inner;
        }
    }
    value
}

/// Whether a link of a preview responds to a click: a web or mail link,
/// or a heading of the document (`#install`). Every other link shows its
/// text and does nothing.
pub fn responds(link: &str) -> bool {
    if link.starts_with('#') {
        return true;
    }
    let Some((scheme, _)) = link.split_once(':') else {
        return false;
    };
    !scheme.contains(['/', '?', '#'])
        && ["http", "https", "mailto"]
            .iter()
            .any(|s| s.eq_ignore_ascii_case(scheme))
}

/// The heading a link's fragment names, decoded once: percent-encoded
/// UTF-8, `+` kept. `None` when `link` is not a fragment or is malformed.
pub fn decode_fragment(link: &str) -> Option<String> {
    let mut input = link.strip_prefix('#')?.bytes();
    let mut decoded = Vec::new();
    while let Some(byte) = input.next() {
        decoded.push(if byte == b'%' {
            let high = char::from(input.next()?).to_digit(16)?;
            let low = char::from(input.next()?).to_digit(16)?;
            u8::try_from(high * 16 + low).ok()?
        } else {
            byte
        });
    }
    String::from_utf8(decoded).ok()
}

/// A heading's fragment before collisions: lowercase, letters, digits,
/// `-` and `_`, a space as `-` (the documentation check's rule).
fn slug(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

/// The pieces as they are built, before they are shared.
#[derive(Default)]
struct Build {
    rows: Vec<Row>,
    pieces: Vec<Piece>,
    ids: Vec<u64>,
    lines: Vec<u32>,
    full_code: Vec<(u64, Arc<str>)>,
    /// How often each content hash was seen, so equal blocks differ.
    seen: FxHashMap<u64, u32>,
    /// The fingerprint of each table, by the address of the shape its
    /// rows share (the last row has a copy of its own).
    tables: FxHashMap<usize, u64>,
}

impl Build {
    fn id(&mut self, hash: u64) -> u64 {
        let n = self.seen.entry(hash).or_default();
        let id = RowId::of(
            super::Kind::Part,
            hash ^ u64::from(*n).wrapping_mul(0x9e37_79b9),
        );
        *n += 1;
        id.0
    }

    fn field(&mut self, field: Field, line: u32) {
        let mut h = FxHasher::default();
        "field".hash(&mut h);
        field.key.hash(&mut h);
        field.value.hash(&mut h);
        let id = self.id(h.finish());
        self.pieces.push(Piece::Field(Arc::new(field)));
        self.ids.push(id);
        self.lines.push(line);
    }

    fn row(&mut self, block: TextBlock, line: u32, full_code: Option<Arc<str>>) {
        let mut h = FxHasher::default();
        let table = match &block.kind {
            BlockKind::TableRow { aligns, shape, .. } => {
                let at = Arc::as_ptr(shape) as usize;
                Some(
                    *self
                        .tables
                        .entry(at)
                        .or_insert_with(|| table_print(aligns, shape)),
                )
            }
            _ => None,
        };
        table.hash(&mut h);
        block_key(&block, &mut h);
        if let Some(source) = &full_code {
            // a queued Copy code click must belong to the payload it saw
            source.hash(&mut h);
        }
        let id = self.id(h.finish());
        if let Some(source) = full_code {
            self.full_code.push((id, source));
        }
        let index = self.rows.len() as u32;
        self.rows.push(Row {
            id: RowId(id),
            rev: 1,
            depth: 0,
            fold: Fold::None,
            body: Arc::new(RowBody::Text(block)),
        });
        self.pieces.push(Piece::Row(index));
        self.ids.push(id);
        self.lines.push(line);
    }

    fn notice(&mut self, text: &str) {
        let mut h = FxHasher::default();
        "notice".hash(&mut h);
        self.ids.last().hash(&mut h);
        text.hash(&mut h);
        let id = self.id(h.finish());
        let line = self.lines.last().copied().unwrap_or(0);
        self.pieces.push(Piece::Notice(text.into()));
        self.ids.push(id);
        self.lines.push(line);
    }

    /// Literal source rows, never re-entered into the Markdown parser:
    /// metadata and diagram source may contain arbitrary fence text.
    fn code(
        &mut self,
        lang: &str,
        source: &str,
        indent: u8,
        line: u32,
        mut full_code: Option<Arc<str>>,
    ) {
        let lines: Vec<_> = if full_code.is_some() {
            source.split('\n').collect()
        } else {
            source.lines().collect()
        };
        for (at, chunk) in lines.chunks(super::blocks::MAX_LINES).enumerate() {
            let offset = (at * super::blocks::MAX_LINES) as u32;
            self.row(
                super::blocks::block(
                    Role::Answer,
                    BlockKind::Code {
                        lang: lang.into(),
                        first_line: 1 + offset,
                    },
                    indent,
                    &chunk.join("\n"),
                    Vec::new(),
                ),
                line + offset,
                full_code.take(),
            );
        }
    }
}

/// What every row of a table paints from besides its own cells: the
/// alignments and the columns the painter lays out from the whole table
/// (their widths and numeric flags, the widest and candidate cells, the
/// header cells). Changing `:---` to `---:` or widening a cell far from a
/// row changes how that row paints, so its id must change with it.
fn table_print(aligns: &[super::model::Align], shape: &super::model::TableShape) -> u64 {
    let mut h = FxHasher::default();
    let candidate = |c: &super::model::Candidate, h: &mut FxHasher| {
        c.text.hash(h);
        for span in c.spans.iter() {
            (span.range.start, span.range.end, span.style.0).hash(h);
        }
    };
    for align in aligns {
        (*align as u8).hash(&mut h);
    }
    shape.columns.len().hash(&mut h);
    for column in &shape.columns {
        (
            column.align as u8,
            column.numeric,
            column.width,
            column.chars,
        )
            .hash(&mut h);
    }
    shape.widest.hash(&mut h);
    for head in &shape.heads {
        candidate(head, &mut h);
    }
    for column in &shape.candidates {
        column.len().hash(&mut h);
        for c in column.iter() {
            candidate(c, &mut h);
        }
    }
    h.finish()
}

/// What makes a block what it is, for its id: its kind, its place in a
/// list or quote, and its text. A table row adds its table's print (see
/// `table_print`).
fn block_key(block: &TextBlock, h: &mut FxHasher) {
    match &block.kind {
        BlockKind::Paragraph => 1u8.hash(h),
        BlockKind::Heading(level) => (2u8, *level).hash(h),
        BlockKind::Code { lang, first_line } => (3u8, &**lang, *first_line).hash(h),
        BlockKind::ListItem {
            ordered,
            task,
            level,
        } => (4u8, *ordered, *task, *level).hash(h),
        BlockKind::Quote { level } => (5u8, *level).hash(h),
        BlockKind::TableRow {
            header,
            cells,
            shape,
            ..
        } => {
            // the last row draws no rule under it and carries the count
            (6u8, *header, shape.last, shape.last.then_some(shape.rows)).hash(h);
            for cell in cells.iter() {
                (cell.start, cell.end).hash(h);
            }
        }
        BlockKind::Rule => 7u8.hash(h),
        BlockKind::Image { url } => (8u8, &**url).hash(h),
        BlockKind::Diagram { lang } => (9u8, &**lang).hash(h),
    }
    block.indent.hash(h);
    block.text.hash(h);
    for span in block.spans.iter() {
        (span.range.start, span.range.end, span.style.0).hash(h);
        span.link.as_deref().hash(h);
    }
}

/// The block with the links that do not respond in a preview made inert:
/// they keep their look and lose their destination, so the painter puts
/// no hit region on them.
fn inert_links(mut block: TextBlock) -> TextBlock {
    let dead = |s: &Span| s.link.as_deref().is_some_and(|link| !responds(link));
    if block.spans.iter().any(dead) {
        let spans: Vec<Span> = block
            .spans
            .iter()
            .map(|s| {
                let mut s = s.clone();
                if dead(&s) {
                    s.link = None;
                    s.style = SpanStyle(s.style.0 | SpanStyle::LINK);
                }
                s
            })
            .collect();
        block.spans = spans.into();
    }
    block
}

/// The byte offset each line of `src` starts at.
fn line_starts(src: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(src.match_indices('\n').map(|(at, _)| at + 1))
        .collect()
}

/// The document of the Markdown text `src`.
pub fn derive(src: &str) -> Document {
    derive_body(src, None, false)
}

/// Derives a file preview with the product's document, container and
/// Mermaid budgets, checking bytes, lines and indentation before parsing.
pub fn derive_with_limits(src: &str, limits: Limits) -> Result<Document, String> {
    limits::check(src, limits, limits::Budget::FILE)?;
    Ok(derive_body(src, Some(limits), true))
}

/// Derives one review body with the tighter budgets for non-virtualized prose.
pub fn derive_review_body(src: &str) -> Result<Document, String> {
    let limits = Limits {
        max_mermaid_diagrams: 50,
        ..Limits::default()
    };
    limits::check(src, limits, limits::Budget::REVIEW)?;
    Ok(derive_body(src, Some(limits), false))
}

fn derive_body(src: &str, limits: Option<Limits>, bound_fields: bool) -> Document {
    let mut build = Build::default();
    let starts = line_starts(src);
    let line_of = |offset: usize| (starts.partition_point(|&s| s <= offset) - 1) as u32;
    let mut body_at = 0;
    if let Some((front, body)) = split_front(src) {
        body_at = body;
        // the front matter's first line is the one after the opening `---`
        if let Some(list) = fields(front).filter(|list| {
            !bound_fields
                || list
                    .iter()
                    .all(|(field, _)| field.key.len() + field.value.len() <= limits::MAX_ROW)
        }) {
            for (field, line) in list {
                build.field(field, line + 1);
            }
        } else {
            // metadata stays literal, even when it contains fences
            let end = front.floor_char_boundary(8 * 1024);
            build.code("yaml", &front[..end], 0, 1, None);
            if end < front.len() {
                build.notice("Source excerpt. Use Edit for the complete frontmatter.");
            }
        }
    }
    let body = &src[body_at..];
    let parsed = parse_document(body);
    let blocks = parsed.blocks;
    let tops = parsed.tops;
    let mut blocks = blocks.into_iter().enumerate().peekable();
    for (t, top) in tops.iter().enumerate() {
        let first_line = line_of(body_at + top.start);
        let (end, end_line) = match tops.get(t + 1) {
            Some(next) => (next.first, line_of(body_at + next.start)),
            None => (usize::MAX, line_of(src.len())),
        };
        let count = end.min(top.first + blocks.len().max(1)) - top.first;
        while let Some((at, block)) = blocks.next_if(|(at, _)| *at < end) {
            // a code block's chunk knows its first line (the fence is the
            // top's line); the other rows of a top share its lines evenly
            let line = if let BlockKind::Code { first_line: n, .. } = block.kind {
                first_line + n
            } else {
                // many inline images can emit more rows than source lines
                let k = (at - top.first) as u64;
                let span = u64::from(end_line.saturating_sub(first_line));
                first_line + (k * span / count.max(1) as u64) as u32
            };
            let line = line.min(end_line.max(first_line));
            if let Some(reason) = limits.and_then(|limits| {
                matches!(block.kind, BlockKind::Diagram { .. })
                    .then(|| limits.problem(&block.text))
                    .flatten()
            }) {
                let excerpt = diagram_source(&block.text);
                build.code(
                    "mermaid",
                    excerpt,
                    block.indent,
                    line,
                    Some(Arc::clone(&block.text)),
                );
                build.notice(&reason);
                if excerpt.len() < block.text.len() {
                    build.notice(SOURCE_NOTICE);
                }
            } else {
                build.row(inert_links(block), line, None);
            }
        }
    }
    // rows before the first top (none in practice) keep their order
    for (_, block) in blocks {
        let line = build.lines.last().copied().unwrap_or(0);
        build.row(inert_links(block), line, None);
    }
    // a line never falls: a code chunk's line is exact, the rows around
    // it are spread, and they must not cross
    for at in 1..build.lines.len() {
        if build.lines[at] < build.lines[at - 1] {
            build.lines[at] = build.lines[at - 1];
        }
    }
    let anchors = anchors(&build);
    Document {
        rows: build.rows.into_iter().collect(),
        pieces: build.pieces.into(),
        ids: build.ids.into(),
        lines: build.lines.into(),
        anchors: Arc::new(anchors),
        full_code: build.full_code.into(),
        #[cfg(feature = "probe")]
        drop_probe: None,
    }
}

/// The headings by their fragment: repeated ones take `-1`, `-2`, ...
fn anchors(build: &Build) -> FxHashMap<String, u32> {
    let mut out: FxHashMap<String, u32> = FxHashMap::default();
    let mut next: FxHashMap<String, usize> = FxHashMap::default();
    for (at, piece) in build.pieces.iter().enumerate() {
        let Piece::Row(index) = piece else { continue };
        let RowBody::Text(block) = &*build.rows[*index as usize].body else {
            continue;
        };
        if !matches!(block.kind, BlockKind::Heading(_)) {
            continue;
        }
        let base = slug(&block.text);
        let suffix = next.entry(base.clone()).or_default();
        let mut name = if *suffix == 0 {
            base.clone()
        } else {
            format!("{base}-{suffix}")
        };
        while out.contains_key(&name) {
            *suffix += 1;
            name = format!("{base}-{suffix}");
        }
        *suffix += 1;
        out.insert(name, at as u32);
    }
    out
}

/// The one region where the pieces `new` differ from `old`: the old
/// range and the new one, each widened by a piece on both sides where the
/// lists have one (a row's painter reads its neighbors). `None` when they
/// are the same.
pub fn changed(old: &[u64], new: &[u64]) -> Option<(Range<usize>, Range<usize>)> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if prefix == old.len() && prefix == new.len() {
        return None;
    }
    let room = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    let before = usize::from(prefix > 0);
    let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
    let after = usize::from(suffix > 0);
    Some((
        prefix - before..old_end + after,
        prefix - before..new_end + after,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(doc: &Document) -> Vec<String> {
        doc.pieces
            .iter()
            .map(|p| match p {
                Piece::Row(at) => match &*doc.rows.get(*at as usize).expect("row").body {
                    RowBody::Text(b) => format!("{:?}:{}", b.kind, b.text)
                        .split_once(['{', '(', ':'])
                        .map_or_else(String::new, |(k, _)| format!("{}:{}", k.trim(), b.text)),
                    _ => "?".into(),
                },
                Piece::Field(f) => format!("field:{}={}", f.key, f.value),
                Piece::Notice(n) => format!("notice:{n}"),
            })
            .collect()
    }

    #[test]
    fn github_html_reads_as_github_shows_it() {
        let shown = |src: &str| kinds(&derive_review_body(src).expect("a body"));
        assert_eq!(
            shown("<!-- note -->\n\nOne <!-- two --> three<br>\nfour\n"),
            ["Paragraph:One  three\nfour"]
        );
        assert_eq!(
            shown("- <!-- a -->\n- b\n\n<img alt=\"Shot\" src=\"a.png\">\n"),
            ["ListItem:", "ListItem:b", "Image:Shot"]
        );
        assert_eq!(
            shown("| a |\n| --- |\n| b<br>c |\n"),
            ["TableRow:a", "TableRow:b c"]
        );
        // code keeps every character, and other tags stay as written
        assert_eq!(
            shown("`<br>` <kbd>x</kbd>\n\n```\n<!-- c -->\n```\n"),
            ["Paragraph:<br> <kbd>x</kbd>", "Code:<!-- c -->"]
        );
    }

    #[test]
    fn front_matter_is_fields_and_the_body_is_the_feeds_rows() {
        let doc =
            derive("---\ntitle: \"Plan\"\ntags:\n  - a\n  - b\n---\n# Heading\n\nSome *text*.\n");
        assert_eq!(
            kinds(&doc),
            [
                "field:title=Plan",
                "field:tags=a, b",
                "Heading:Heading",
                "Paragraph:Some text."
            ]
        );
        // the lines: title on 1, tags on 2, the heading on 6, the text on 8
        assert_eq!(&*doc.lines, &[1, 2, 6, 8]);
    }

    #[test]
    fn a_front_matter_that_is_not_fields_shows_as_yaml_source() {
        let doc = derive("---\n- one\n- two\n---\nbody\n");
        assert_eq!(kinds(&doc)[0], "Code:- one\n- two");
        assert_eq!(doc.len(), 2);
        // no envelope, no front matter: a rule and text
        assert!(split_front("---\nno end\n").is_none());
        assert!(split_front("text\n---\n").is_none());
        assert_eq!(
            split_front("\u{feff}---\na: b\n...\nx"),
            Some(("a: b\n", 16))
        );
    }

    #[test]
    fn lines_are_exact_at_blocks_and_spread_in_a_list() {
        let src = "# A\n\n- one\n- two\n- three\n- four\n\n```\nx\n```\n\npara\n";
        let doc = derive(src);
        assert_eq!(&*doc.lines, &[0, 2, 3, 4, 5, 8, 11]);
        assert_eq!(doc.piece_at_line(4), 3);
        assert_eq!(doc.piece_at_line(9), 5);
        assert_eq!(doc.piece_at_line(100), 6);
    }

    #[test]
    fn an_edit_keeps_the_ids_of_the_blocks_it_did_not_touch() {
        let before = derive("# A\n\none\n\ntwo\n\nthree\n");
        let after = derive("# A\n\none\n\nTWO\n\nthree\n");
        assert_eq!(before.ids[0], after.ids[0]);
        assert_eq!(before.ids[1], after.ids[1]);
        assert_ne!(before.ids[2], after.ids[2]);
        assert_eq!(before.ids[3], after.ids[3]);
        // the region, widened by one piece on each side
        assert_eq!(changed(&before.ids, &after.ids), Some((1..4, 1..4)));
        assert_eq!(changed(&before.ids, &before.ids), None);
        // two equal paragraphs have two ids
        let twice = derive("same\n\nsame\n");
        assert_ne!(twice.ids[0], twice.ids[1]);
        // an insertion and a deletion at the ends
        assert_eq!(changed(&[1, 2], &[1, 2, 3]), Some((1..2, 1..3)));
        assert_eq!(changed(&[1, 2, 3], &[2, 3]), Some((0..2, 0..1)));
    }

    #[test]
    fn flipping_a_columns_alignment_changes_every_row_of_its_table() {
        let left = derive("| a | b |\n| :--- | --- |\n| 1 | 2 |\n| 3 | 4 |\n");
        let right = derive("| a | b |\n| ---: | --- |\n| 1 | 2 |\n| 3 | 4 |\n");
        assert_eq!(left.len(), 3);
        for at in 0..3 {
            assert_ne!(left.ids[at], right.ids[at], "row {at} paints aligned anew");
        }
        assert_eq!(changed(&left.ids, &right.ids), Some((0..3, 0..3)));
    }

    #[test]
    fn widening_a_distant_cell_changes_the_rows_that_share_its_column() {
        let rows = |last: &str| {
            use std::fmt::Write as _;
            let mut src = String::from("intro\n\n| name | n |\n| --- | --- |\n");
            for n in 0..6 {
                let _ = writeln!(src, "| row {n} | {n} |");
            }
            let _ = write!(src, "| {last} | 9 |\n\nafter\n");
            derive(&src)
        };
        let narrow = rows("x");
        let wide = rows("a cell much wider than every other cell of the column");
        // the first body row is far from the edit, and its column is wider
        assert_ne!(narrow.ids[2], wide.ids[2]);
        // the text around the table is untouched
        assert_eq!(narrow.ids[0], wide.ids[0]);
        assert_eq!(narrow.ids.last(), wide.ids.last());
    }

    #[test]
    fn headings_have_fragments_and_repeats_are_numbered() {
        let doc = derive("## Café 日本語_foo  bar!\n\n## Foo\n\n## Foo\n\n## Foo-1\n\ntext\n");
        assert_eq!(doc.anchor("#café-日本語_foo--bar"), Some(0));
        assert_eq!(
            doc.anchor("#caf%C3%A9-%E6%97%A5%E6%9C%AC%E8%AA%9E_foo--bar"),
            Some(0)
        );
        assert_eq!(doc.anchor("#foo"), Some(1));
        assert_eq!(doc.anchor("#foo-1"), Some(2));
        assert_eq!(doc.anchor("#foo-1-1"), Some(3));
        assert_eq!(doc.anchor("#"), Some(0));
        assert_eq!(doc.anchor("#nothing"), None);
        assert_eq!(doc.anchor("#%gg"), None);
    }

    #[test]
    fn only_web_mail_and_heading_links_respond() {
        let doc = derive(
            "[w](https://a.b) [m](mailto:x@y) [h](#top) [f](docs/a.md) [j](javascript:x) [e](ev:ref/sh1)\n",
        );
        let Piece::Row(at) = doc.pieces[0] else {
            panic!("a row")
        };
        let RowBody::Text(block) = &*doc.rows.get(at as usize).expect("row").body else {
            panic!("text")
        };
        let links: Vec<Option<&str>> = block.spans.iter().map(|s| s.link.as_deref()).collect();
        assert_eq!(
            links,
            [
                Some("https://a.b"),
                Some("mailto:x@y"),
                Some("#top"),
                None,
                None,
                None
            ]
        );
        // the inert ones keep the look of a link
        assert!(block.spans.iter().all(|s| s.style.has(SpanStyle::LINK)));
    }
}
