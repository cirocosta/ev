//! The text the model streams, as the same block rows its recorded
//! message will have.
//!
//! The rows get the ids the recorded answer's blocks will have (the
//! message's id and the block index), so when the message is recorded
//! the blocks that did not change keep their id, content and revision.
//! Only the blocks of the last top-level block carry `live`: a top-level
//! block never changes once the next one has begun, so the rows before it
//! are final.
//!
//! A delta parses only from the line where the last top-level block
//! starts, so its cost follows the size of that block, not of the answer.
//!
//! Long paragraphs resume after a sentence ending beyond [`CUT`] bytes.
//! In an open code fence the parser already made numbered rows. The next
//! delta resumes from the first row that could still change. SVGs stay
//! whole until their normalized source exceeds the renderer's limit.
//! Lists with single-line bullets and up to one level of children reuse
//! rows before the last parent group. Plain quotes keep the last paragraph
//! provisional. A table is read from its last row on (`table_tail`).
//! Complex syntax resumes at the original top-level boundary.

use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

use super::RowId;
use super::blocks::{MAX_LINES, Parsed, Top};
use super::markdown;
use super::model::{BlockKind, Fold, Role, Row, RowBody, TableShape, TextBlock};

mod plain_tail;
mod table_tail;
use plain_tail::PlainTail;
use table_tail::{TableTail, set_shape};

/// How many bytes of a live paragraph pass before a cut.
pub const CUT: usize = 2048;

/// How the text from `tail_from` is read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Resume {
    /// From the start of a top-level block.
    #[default]
    Fresh,
    /// From the middle of a paragraph: a paragraph of its own.
    Paragraph,
    /// From the middle of an open code fence: the fence's opening line,
    /// with its line end, goes before the text, and `lines` lines of code
    /// came before it.
    Fence { opener: String, lines: u32 },
}

/// The rows of the streaming text, and where the next parse starts.
#[derive(Default)]
pub struct StreamState {
    id: Option<RowId>,
    depth: u8,
    rows: Vec<Row>,
    /// The rows before the last top-level block.
    frozen: usize,
    /// The byte where the last top-level block's line starts.
    tail_from: usize,
    /// The bytes of the text already read.
    parsed: usize,
    resume: Resume,
    plain_tail: PlainTail,
    table: Option<TableTail>,
}

/// What a text that may hold a link reference definition holds: from one,
/// a link anywhere in the text gets its target.
const DEFINES: &str = "]:";

impl StreamState {
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn id(&self) -> Option<RowId> {
        self.id
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Forgets what was read, so the next text parses whole.
    pub fn reset(&mut self) {
        self.parsed = 0;
        self.id = None;
    }

    /// Brings the rows to `text`, the whole of the streamed text, which
    /// belongs to the message `id`. Returns the index of the first row
    /// that is new or changed, and the number of rows there were.
    pub fn update(
        &mut self,
        id: RowId,
        depth: u8,
        text: &str,
        rev: &mut impl FnMut() -> u32,
    ) -> (usize, usize) {
        let old_len = self.rows.len();
        let fresh = self.id != Some(id)
            || self.depth != depth
            || text.len() < self.parsed
            || !text.is_char_boundary(self.tail_from);
        if fresh {
            self.rows.clear();
            self.frozen = 0;
            self.tail_from = 0;
            self.parsed = 0;
            self.resume = Resume::Fresh;
            self.plain_tail = PlainTail::default();
            self.table = None;
            self.id = Some(id);
            self.depth = depth;
        } else if text.len() == self.parsed {
            return (old_len, old_len);
        }
        let mut out = Writer {
            rows: &mut self.rows,
            next: self.frozen,
            changed: None,
            id,
            depth,
            rev,
        };
        let (blocks, keep, next_from) = loop {
            if let Some((row, blocks)) = self.plain_tail.advance(text) {
                out.next = row;
                break (blocks, 0, self.tail_from);
            }
            if let Some(step) = self.table.as_mut().and_then(|table| table.advance(text)) {
                if let Some(shape) = step.reshape {
                    out.reshape(step.first_row..step.last_row, &shape);
                }
                out.next = step.last_row;
                break (step.blocks, 0, self.tail_from);
            }
            self.table = None;
            let (src, mut parsed, prefix_len) = parse_tail(&text[self.tail_from..], &self.resume);
            let last = provisional_top(&parsed, &src);
            let (keep, line) = match last {
                Some(top) if top.first > 0 => (
                    top.first,
                    // A closing fence can end with a bare CR before prose.
                    src[..top.start].rfind(['\n', '\r']).map_or(0, |at| at + 1),
                ),
                _ => (0, 0),
            };
            let rows = &parsed.blocks[keep..];
            let block = &src[line..];
            if let Some((frozen, at, resume)) = cut_fence(rows, block) {
                // The parser already built all numbered rows. Keep them
                // and advance once, even if a delta added many rows.
                self.resume = resume;
                self.plain_tail = PlainTail::default();
                break (
                    parsed.blocks,
                    keep + frozen,
                    self.tail_from + line + at - prefix_len,
                );
            }
            if let Some(at) = cut_paragraph(rows, block) {
                let prefix = markdown::parse(&block[..at], Role::Answer);
                for block in parsed.blocks.drain(..keep).chain(prefix.blocks) {
                    out.put(block);
                }
                // the cut is `at` bytes into the block, `line` into `src`,
                // and `prefix_len` of those are not in `text`.
                self.tail_from += line + at - prefix_len;
                self.resume = Resume::Paragraph;
                self.plain_tail = PlainTail::default();
                self.frozen = out.next;
                continue;
            }
            let next_from = if keep > 0 {
                self.resume = Resume::Fresh;
                self.tail_from + line - prefix_len
            } else {
                self.tail_from
            };
            if next_from != self.tail_from {
                self.plain_tail = PlainTail::default();
            }
            if self.resume == Resume::Fresh && last.is_some_and(|top| top.start == line) {
                let rows = &parsed.blocks[keep..];
                self.plain_tail
                    .seed(&src[line..], rows, next_from, out.next + keep);
                // a definition above the table is not in the next parse.
                if !src[..line].contains(DEFINES) {
                    self.table = TableTail::seed(&src[line..], rows, next_from, out.next + keep);
                }
            }
            break (parsed.blocks, keep, next_from);
        };
        let count = blocks.len();
        for (at, mut block) in blocks.into_iter().enumerate() {
            block.live = at + 1 == count;
            out.put(block);
        }
        // `frozen` is the rows before the last block's rows, which the
        // loop left after its cuts.
        self.frozen += keep;
        out.rows.truncate(out.next);
        let first = out.changed.unwrap_or(out.rows.len());
        self.tail_from = next_from;
        self.parsed = text.len();
        (first, old_len)
    }
}

/// Writes the rows from `next` on, and keeps those that say the same.
struct Writer<'a, F> {
    rows: &'a mut Vec<Row>,
    next: usize,
    /// The first row that is new or changed.
    changed: Option<usize>,
    id: RowId,
    depth: u8,
    rev: &'a mut F,
}

impl<F: FnMut() -> u32> Writer<'_, F> {
    fn put(&mut self, mut block: TextBlock) {
        let index = self.next;
        block.opens = index == 0;
        block.message_offset = index;
        self.next += 1;
        let body = RowBody::Text(block);
        let slot = match self.rows.get_mut(index) {
            Some(row) if *row.body == body && row.depth == self.depth => return,
            slot => slot,
        };
        self.changed.get_or_insert(index);
        let row = Row {
            id: self.id.part(index as u64),
            rev: (self.rev)(),
            depth: self.depth,
            fold: Fold::None,
            body: Arc::new(body),
        };
        match slot {
            Some(slot) => *slot = row,
            None => self.rows.push(row),
        }
    }

    /// Gives the table rows at `rows` the shape `shape`.
    fn reshape(&mut self, rows: Range<usize>, shape: &Arc<TableShape>) {
        self.next = rows.start;
        for index in rows {
            if let RowBody::Text(block) = &*self.rows[index].body {
                let mut block = block.clone();
                set_shape(&mut block, shape);
                self.put(block);
            }
        }
    }
}

/// Rows before this top-level block are final. Skip empty tops, such as
/// a new quote marker with no text yet.
fn provisional_top(parsed: &Parsed, src: &str) -> Option<Top> {
    let mut tops = parsed
        .tops
        .iter()
        .rev()
        .filter(|t| t.first < parsed.blocks.len());
    let last = *tops.next()?;
    let first = &parsed.blocks[last.first];
    // an ATX heading with text cannot turn into a lazy continuation.
    if first.indent == 0 && matches!(first.kind, BlockKind::Heading(_)) && !first.text.is_empty() {
        return Some(last);
    }
    match tops.next() {
        Some(previous) if may_join(&parsed.blocks[previous.first..last.first], src, last.start) => {
            Some(*previous)
        }
        _ => Some(last),
    }
}

/// Whether the block that starts at `start` is only an unfinished line
/// which more text can make part of the block before it, of kind `before`:
/// a bare pipe becomes a table row, `#` the paragraph text `#12`, and `2`
/// the next item of a numbered list.
fn may_join(before: &[TextBlock], src: &str, start: usize) -> bool {
    let Some(last) = before.last() else {
        return false;
    };
    let (lines, line) = src.rsplit_once('\n').unwrap_or(("", src));
    if start < src.len() - line.len() {
        return false;
    }
    // a number can start another list item even if the list ends in code.
    if matches!(before[0].kind, BlockKind::ListItem { .. })
        && line.trim().bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    // a quote can start with a heading and end with a paragraph.
    match last.kind {
        BlockKind::Code { .. } | BlockKind::Heading(_) | BlockKind::Rule => false,
        _ => !is_blank_line(lines.rsplit('\n').next().unwrap_or("")),
    }
}

// match pulldown-cmark's blank-line scan for a line split on LF.
fn is_blank_line(line: &str) -> bool {
    matches!(
        line.trim_start_matches([' ', '\t', '\x0b', '\x0c'])
            .as_bytes(),
        [] | [b'\r', ..]
    )
}

/// Parses the suffix and reports how many bytes were prepended for a resumed fence.
fn parse_tail<'a>(tail: &'a str, resume: &Resume) -> (Cow<'a, str>, Parsed, usize) {
    let (src, before, prefix_len) = match resume {
        Resume::Fence { opener, lines } => {
            (Cow::Owned(format!("{opener}{tail}")), *lines, opener.len())
        }
        _ => (Cow::Borrowed(tail), 0, 0),
    };
    // an open fence is read without the parser, whose fixed cost would
    // be paid again by every delta.
    let parsed = open_fence_rows(&src, before).unwrap_or_else(|| {
        if before == 0 {
            markdown::parse(&src, Role::Answer)
        } else {
            markdown::parse_fence_chunk(&src, before)
        }
    });
    (src, parsed, prefix_len)
}

/// Read an open fence directly when it still fits in one code row.
fn open_fence_rows(src: &str, before: u32) -> Option<Parsed> {
    let (opener, lang) = open_fence(src)?;
    // Let the parser decode language labels that may name a visual fence.
    if lang.eq_ignore_ascii_case("mermaid") || lang.contains(['&', '\\']) {
        return None;
    }
    let body = &src[opener.len()..];
    // The parser omits a final line that could still be the indentation
    // of a closing fence.
    if body.ends_with(' ') && matches!(body.rsplit('\n').next(), Some(" " | "  " | "   ")) {
        return None;
    }
    // Raw length is an upper bound. If normalization could bring a
    // longer SVG back within the limit, let the parser decide.
    let whole_svg = lang == "svg" && before == 0 && body.len() <= markdown::SVG_SOURCE_LIMIT;
    if !whole_svg && body.split_terminator('\n').nth(MAX_LINES).is_some() {
        return None;
    }
    let indent = opener.len() - opener.trim_start_matches(' ').len();
    let mut text = if indent == 0 {
        Cow::Borrowed(body)
    } else {
        let mut text = String::with_capacity(body.len());
        for line in body.split_inclusive('\n') {
            let strip = line.len() - line.trim_start_matches(' ').len();
            // Removing part of a tab changes the remaining columns to spaces.
            if strip < indent && line.as_bytes().get(strip) == Some(&b'\t') {
                return None;
            }
            text.push_str(&line[strip.min(indent)..]);
        }
        Cow::Owned(text)
    };
    if text.contains('\r') {
        text = Cow::Owned(text.replace("\r\n", "\n"));
        // A final CR can still become CRLF. Interior CRs need the
        // parser's line-ending and fence handling.
        if text.strip_suffix('\r').unwrap_or(&text).contains('\r') {
            return None;
        }
    }
    let text = text.strip_suffix('\n').unwrap_or(&text);
    let mut parsed = Parsed::default();
    parsed.tops.push(super::blocks::Top { start: 0, first: 0 });
    parsed.blocks.push(super::blocks::block(
        Role::Answer,
        BlockKind::Code {
            lang: lang.into(),
            first_line: before + 1,
        },
        0,
        text,
        Vec::new(),
    ));
    Some(parsed)
}

/// After the first sentence end at or past [`CUT`] bytes that is followed
/// by a space and a letter: there the remainder reads as a paragraph and
/// nothing Markdown reads at the start of a line can follow.
fn cut_paragraph(rows: &[TextBlock], src: &str) -> Option<usize> {
    // An unfinished line after the paragraph is not the paragraph's.
    if src.len() < CUT + 2
        || rows.first()?.indent != 0
        || !rows.iter().all(|row| row.kind == BlockKind::Paragraph)
    {
        return None;
    }
    let bytes = src.as_bytes();
    let at = (CUT..bytes.len() - 2).find(|&i| {
        matches!(bytes[i], b'.' | b'?' | b'!')
            && bytes[i + 1] == b' '
            && src[i + 2..].chars().next().is_some_and(char::is_alphabetic)
    })?;
    Some(at + 2)
}

/// The completed rows of an open fence, their source bytes and how to
/// resume. A one-row SVG can still become a picture, so it stays live.
fn cut_fence(rows: &[TextBlock], src: &str) -> Option<(usize, usize, Resume)> {
    let BlockKind::Code { lang, first_line } = &rows.first()?.kind else {
        return None;
    };
    if rows.len() < 2 {
        return None;
    }
    let (opener, _) = open_fence(src)?;
    let mark = opener.trim_start_matches(' ').as_bytes()[0];
    let line = src.rsplit('\n').next()?;
    let marks = line.trim_start_matches(' ');
    let partial_close =
        !marks.is_empty() && line.len() - marks.len() <= 3 && marks.bytes().all(|b| b == mark);
    let last = &rows.last()?.text;
    if lang.as_ref() == "svg" && *first_line == 1 && (partial_close || line.ends_with('\r')) {
        // A closing line can disappear, as can the CR of a split CRLF.
        // Count normalized bytes, including newlines between code rows.
        let bytes = rows.iter().map(|r| r.text.len()).sum::<usize>() + rows.len() - 1;
        let pending = if partial_close {
            last.rsplit('\n').next()?.len() + 1
        } else {
            1
        };
        if bytes <= markdown::SVG_SOURCE_LIMIT + pending {
            return None;
        }
    }
    // If the only line in the last row becomes the closing fence, the
    // preceding row must become live again.
    let frozen = rows.len() - 1 - usize::from(partial_close && !last.contains('\n'));
    if frozen == 0 {
        return None;
    }
    let BlockKind::Code { first_line, .. } = rows[frozen].kind else {
        return None;
    };
    let at = memchr::memchr_iter(b'\n', src.as_bytes()).nth(frozen * MAX_LINES)? + 1;
    Some((
        frozen,
        at,
        Resume::Fence {
            opener: opener.to_owned(),
            lines: first_line - 1,
        },
    ))
}

/// The opening line of `src` with its line end, and the fence's language,
/// when `src` starts with a code fence that no line of it closes.
fn open_fence(src: &str) -> Option<(&str, &str)> {
    let end = src.find('\n')? + 1;
    let (opener, rest) = src.split_at(end);
    let line = opener.trim_end();
    let indent = line.len() - line.trim_start_matches(' ').len();
    let marks = line.trim_start_matches(' ');
    let mark = marks.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let width = marks.chars().take_while(|&c| c == mark).count();
    let info = marks[width..].trim();
    if indent > 3 || width < 3 || (mark == '`' && info.contains('`')) {
        return None;
    }
    let closes = |line: &str| {
        let body = line.trim_end();
        let lead = body.len() - body.trim_start_matches(' ').len();
        let marks = body.trim_start_matches(' ');
        lead <= 3 && marks.len() >= width && marks.chars().all(|c| c == mark)
    };
    if rest.split('\n').any(closes) {
        return None;
    }
    Some((opener, info.split_whitespace().next().unwrap_or("")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fast read of an open fence is the parser's.
    #[test]
    fn an_open_fence_reads_as_the_parser_reads_it() {
        let bodies = [
            "",
            "x",
            "x\n",
            "a\nb\n",
            "a\n\nb",
            "  indented\n    more\n",
            "  α🦀",
            "  α🦀\n",
            "tab\tsep\n",
            "crlf\r\nlines\r\n",
            "trailing   \n   \n",
            "```not a close\n",
            "~~~\nmixed marks\n",
        ];
        for opener in [
            "```",
            "```rust",
            "```svg",
            "``` rust  ",
            "~~~ py",
            "  ```",
            "   ~~~c",
            "````",
        ] {
            for body in bodies {
                let src = format!("{opener}\n{body}");
                // a closing line makes the fence not open: not the fast read.
                let fast = open_fence_rows(&src, 0);
                let slow = markdown::parse(&src, Role::Answer);
                match fast {
                    Some(fast) => assert_eq!(fast.blocks, slow.blocks, "{src:?}"),
                    None => assert!(open_fence(&src).is_none(), "{src:?}"),
                }
            }
        }
    }

    /// Streams `text` a character at a time from byte `from` on: after each
    /// one the rows are those of a full parse.
    fn streams_as_parsed(text: &str, from: usize) {
        let mut stream = StreamState::default();
        let mut rev = 0;
        let ends = text.char_indices().map(|(at, _)| at).chain([text.len()]);
        for end in ends.filter(|&end| end > from) {
            stream.update(RowId(10), 1, &text[..end], &mut || {
                rev += 1;
                rev
            });
            let mut expected = markdown::parse(&text[..end], Role::Answer).blocks;
            for (index, block) in expected.iter_mut().enumerate() {
                block.message_offset = index;
            }
            if let Some(head) = expected.first_mut() {
                head.opens = true;
            }
            if let Some(last) = expected.last_mut() {
                last.live = true;
            }
            let rows = stream.rows().iter().map(|row| match &*row.body {
                RowBody::Text(block) => block.clone(),
                _ => panic!("a text row"),
            });
            assert_eq!(rows.collect::<Vec<_>>(), expected, "{:?}", &text[..end]);
        }
    }

    #[test]
    fn a_streamed_svg_stays_whole_past_the_code_row_limit() {
        for lang in ["svg", "&#115;vg"] {
            let source = format!(
                "<svg viewBox='0 0 10 10'>\n{}<rect width='10' height='10'/>\n</svg>",
                "\n".repeat(40)
            );
            let text = format!("```{lang}\n{source}\n```\n\nAfter the figure.");
            let parsed = markdown::parse(&text, Role::Answer);
            assert_eq!(parsed.blocks.len(), 2);
            assert_eq!(parsed.blocks[0].text.as_ref(), source);
            streams_as_parsed(&text, 0);
        }
    }

    #[test]
    fn a_streamed_svg_handles_a_bare_cr_like_the_parser() {
        let prefix = format!("~~~svg\n{}", "x\n".repeat(41));
        streams_as_parsed(&format!("{prefix}x\r\r\n"), prefix.len());
    }

    #[test]
    fn a_bare_cr_can_end_the_closing_fence_before_prose() {
        let prefix = format!("~~~svg\n{}~~~\r", "x\n".repeat(41));
        streams_as_parsed(&format!("{prefix}After"), prefix.len() - 1);
    }

    #[test]
    fn an_oversized_streamed_svg_resumes_numbered_code_rows() {
        for lang in ["svg", "&#115;vg"] {
            let mut text = format!("```{lang}\n");
            let opener = text.len();
            for _ in 0..256 {
                text.push_str(&" ".repeat(1023));
                text.push('\n');
            }
            text.push_str("tail\n");
            let closed = text.len();
            text.push_str("```\n\n```svg\n<svg>\n");
            text.push_str(&"\n".repeat(40));
            text.push_str("</svg>\n```");
            let ends = [opener + 40 * 1024, opener + 256 * 1024, closed, text.len()];
            streams_as_whole(&text, ends);

            let mut stream = StreamState::default();
            for end in ends[..3].iter().copied() {
                stream.update(RowId(10), 1, &text[..end], &mut || 1);
            }
            assert!(stream.tail_from > opener + 128 * 1024);
            assert_eq!(stream.rows().len(), 7);
            assert_eq!(markdown::parse(&text, Role::Answer).blocks.len(), 8);
        }
    }

    #[test]
    fn an_oversized_svg_advances_even_at_an_ambiguous_line_end() {
        let row = format!("{}\r\n", "x".repeat(3300));
        let prefix = format!("  ~~~svg\r\n{}", row.repeat(81));
        for end in ["x\r", " ", "   ~~"] {
            let text = format!("{prefix}{end}");
            let mut stream = StreamState::default();
            stream.update(RowId(10), 1, &text, &mut || 1);
            assert!(stream.tail_from > 256 * 1024, "stalled on {end:?}");
            let closed = format!("{text}\n~~~\n");
            streams_as_whole(&closed, [text.len(), closed.len()]);
        }
    }

    #[test]
    fn a_partial_close_at_a_code_row_boundary_can_still_disappear() {
        for count in [80, 81] {
            let prefix = format!("~~~rust\n{}", "line\n".repeat(count));
            for suffix in ["   ~~~\n", " ~~~\n"] {
                streams_as_parsed(&format!("{prefix}{suffix}"), prefix.len() - 1);
            }
        }
    }

    #[test]
    fn a_resumed_fence_strips_indentation_across_a_tab() {
        let prefix = format!("  ~~~rust\n{}", "line\n".repeat(81));
        streams_as_parsed(&format!("{prefix}\tcont\n~~~\n"), prefix.len() - 1);
    }

    #[test]
    fn an_svg_at_the_source_limit_can_close_across_deltas() {
        for (marks, indent, eol) in [("```", "", "\n"), ("~~~~", "  ", "\r\n")] {
            let mut body = format!("<svg viewBox='0 0 10 10'>\n{}<!--", "\n".repeat(40));
            let end = "--></svg>";
            body.push_str(&" ".repeat(256 * 1024 - body.len() - end.len()));
            body.push_str(end);
            let lines = body.replace('\n', &format!("{eol}{indent}"));
            let prefix = format!("{indent}{marks}svg{eol}{indent}{lines}{eol}");
            let text = format!("{prefix} {marks}\n\nAfter the figure.");
            assert_eq!(
                markdown::parse(&text, Role::Answer).blocks[0].text.len(),
                body.len()
            );
            let n = prefix.len();
            streams_as_whole(&text, (n..=n + 1 + marks.len()).chain([text.len()]));
        }
    }

    #[test]
    fn an_svg_at_the_source_limit_can_stream_a_split_crlf() {
        let mut body = format!("<svg viewBox='0 0 10 10'>\n{}<!--", "\n".repeat(40));
        let end = "--></svg>";
        body.push_str(&" ".repeat(256 * 1024 - body.len() - end.len()));
        body.push_str(end);
        let prefix = format!("```svg\n{body}");
        let text = format!("{prefix}\r\n```\n\nAfter the figure.");
        let mut stream = StreamState::default();
        for end in [prefix.len(), prefix.len() + 1, prefix.len() + 2, text.len()] {
            let input = &text[..end];
            stream.update(RowId(10), 1, input, &mut || 1);
            let parsed = markdown::parse(input, Role::Answer);
            assert_eq!(stream.rows().len(), parsed.blocks.len(), "byte {end}");
            let RowBody::Text(first) = &*stream.rows()[0].body else {
                panic!("expected an SVG row");
            };
            assert!(first.text == parsed.blocks[0].text, "byte {end}");
        }
    }

    /// The rows as they are when every delta parses the whole of the last
    /// top-level block, which is what the state must give at less cost.
    #[derive(Default)]
    struct Whole {
        rows: Vec<TextBlock>,
        frozen: usize,
        from: usize,
    }

    impl Whole {
        fn update(&mut self, text: &str) -> Vec<TextBlock> {
            let src = &text[self.from..];
            let (_, parsed, _) = parse_tail(src, &Resume::Fresh);
            self.rows.truncate(self.frozen);
            if let Some(top) = provisional_top(&parsed, src)
                && top.first > 0
            {
                self.frozen += top.first;
                self.from += src[..top.start].rfind(['\n', '\r']).map_or(0, |at| at + 1);
            }
            // a tail that is only a definition has no row to be live.
            let live = !parsed.blocks.is_empty();
            self.rows.extend(parsed.blocks);
            let mut rows = self.rows.clone();
            for (index, block) in rows.iter_mut().enumerate() {
                block.message_offset = index;
                block.opens = index == 0;
            }
            if let Some(last) = rows.last_mut() {
                last.live = live;
            }
            rows
        }
    }

    /// Streams `text`, cut after the character boundaries `ends` holds,
    /// and compares the rows with those of a whole parse at each step. A
    /// row before the first one reported keeps its body.
    fn streams_as_whole(text: &str, ends: impl IntoIterator<Item = usize>) {
        let mut stream = StreamState::default();
        let mut whole = Whole::default();
        let mut rev = 0;
        for end in ends.into_iter().filter(|&end| text.is_char_boundary(end)) {
            let read = &text[..end];
            let before = stream.rows().to_vec();
            let (first, old_len) = stream.update(RowId(10), 1, read, &mut || {
                rev += 1;
                rev
            });
            assert_eq!(old_len, before.len());
            let kept = first.min(stream.rows().len());
            assert!(
                before[..kept]
                    .iter()
                    .zip(stream.rows())
                    .all(|(old, new)| old.same(new)),
                "{read:?}"
            );
            let expected = whole.update(read);
            let rows = stream.rows().iter().map(|row| match &*row.body {
                RowBody::Text(block) => block.clone(),
                _ => panic!("a text row"),
            });
            let rows: Vec<_> = rows.collect();
            assert_eq!(rows, expected, "{read:?}");
            // equal shapes can differ in the row count, which the last has.
            let count = |rows: &[TextBlock]| match &rows.last()?.kind {
                BlockKind::TableRow { shape, .. } => Some(shape.rows),
                _ => None,
            };
            assert_eq!(count(&rows), count(&expected), "{read:?}");
        }
    }

    fn at_every_size(text: &str) {
        for size in 1..=text.len() {
            let steps = (1..text.len()).step_by(size).chain([text.len()]);
            streams_as_whole(text, steps);
        }
    }

    #[test]
    fn quoted_tables_keep_their_own_headers() {
        let prefix = "> | A | B |\n> |---|---|\n> | 1 | 2 |\n>\n> | C | D |\n> |---|---|\n> | 3 |";
        let text = format!("{prefix} 4 |");
        streams_as_whole(&text, [prefix.len(), text.len()]);
        at_every_size(&text);
    }

    #[test]
    fn a_reference_after_a_table_updates_earlier_cells_at_each_line_ending() {
        let prefix = "a|b\n--|--\n[r]|1\ns|2";
        for end in ["\r", "\r\n", "\n"] {
            let text = format!("{prefix}{end}{end}[r]: /local");
            streams_as_whole(&text, [prefix.len(), text.len()]);
            at_every_size(&text);
        }
    }

    #[test]
    fn a_table_read_from_its_last_row_is_the_whole_table() {
        let head = "| a | b |\n|:--|--:|\n| x | 1 |\n";
        for rest in [
            "| y | 2 |\n| wider | 30 |\n| z | no |\n\nAfter.\n",
            // a row of one, three and no cells, and rows without pipes.
            "| y\n| y | 2 | 3 |\n||\ny | 2\nplain\n12\n1.5 | 2\n",
            // escaped pipes, and pipes in code.
            "| a \\| b | `c | d` |\n| `a\\|b` | \\\\| 3 |\n| `open | 1 |\n| ` | 2 |\n",
            // marks and tags that stay open to the end of their row.
            "| **a | b** |\n| [a](/u \"t | x |\n| \" ) | <!-- |\n| --> | *c* |\n",
            "| ![alt](/i.png) | [l](/u) |\n| ~~s~~ `c` | caf\u{e9} \u{4f60} |\n",
            // what ends a table.
            "- item | x\n| y | 2 |\n",
            "| y | 2 |\n# Head | x\n| z | 3 |\n",
            "| y | 2 |\n> quote\n",
            "| y | 2 |\n---\n| z | 3 |\n",
            "| y | 2 |\n```\n| z | 3 |\n```\n",
            "| y | 2 |\n<div>\n| z | 3 |\n",
            "|\n| y | 2 |\n",
            "| y | 2 |\n   \n| z | 3 |\n|---|---|\n| w | 4 |\n",
            "| y | 2 |\n    | z | 3 |\n\t| w | 4 |\n",
            // line ends of other kinds.
            "| y | 2 |\r\n| z | 3 |\r\n|\r\n",
            "| y | 2 |\r| z | 3 |\n| w | 4 |\r\r\n| v | 5 |\n",
            // a definition after the table changes a cell in it.
            "| [r] | 2 |\n| [r][] | 3 |\n\n[r]: /url\n\nAfter [r].\n",
            "| [r] | 2 |\n[r]: /url\n| [r] | 3 |\n",
        ] {
            at_every_size(&format!("{head}{rest}"));
        }
        at_every_size("[r]: /u\n| [r] | b |\n|--|--|\n| [r] | 1 |\n| [r] | 2 |\n");
        at_every_size("One\n\n[r]: /u\n\n| [r] | b |\n|--|--|\n| [r] | 1 |\n| [r] | 2 |\n");
        at_every_size("Text\n| a | b |\n|--|--|\n| c | 1 |\n| d | 2 |\n| e | 3 |\n\nEnd");
        at_every_size("a | b\n--|--\nc | 1\n-5 | 2\n#6 | 3\n");
    }

    #[test]
    fn a_list_read_from_its_last_item_is_the_whole_list() {
        for text in [
            "- a\n  - b\n  - c\n- d\n  1. e\n  2. f\n- g\n",
            "- a\n\n  more\n- b\n\n- c\n\n\n- d\nlazy\n  - e\nlazy too\n- f\n",
            // numbers count on from the first, whatever is written.
            "3. a\n3. b\n   - x\n9. c\n1. d\n0. e\n\n1. f\n10. g\n2",
            "1. a\n2) b\n3) c\n5) d\n- e\n* f\n* g\n+ h\n",
            "- [ ] a\n- [x] b\n- [x]\n- [ ] c\n",
            // lines that start as an item and become something else.
            "- a\n- b\n- - -\n- c\n-d\n- e\n--\n- f\n---\n- g\n===\n",
            "* a\n* b\n* * *\n* c\n**bold** lazy\n* d\n",
            "1. a\n2. b\n3.5 is lazy\n3. c\n4\n",
            "- a\n-\n- b\n-\n\n  c\n- d\n-\n",
            // blocks inside an item.
            "- a\n  ```\n  - b\n  ```\n- ```\n  c\n- d\n      code\n- e\n",
            "- > q\n  > r\nlazy\n- # H\n- a\n  # H\n- ***\n- b\n",
            "- | a | b |\n  |--|--|\n  | c | d |\n- e\n  | a |\n  |--|\n  | c |\n- f\n",
            "- - a\n  - b\n- - - c\n- 1. d\n     - e\n- f\n",
            "- <div>\n  a\n- b <!-- c\n- d --> e\n- <!-- f\n- g -->\n",
            // inline marks that stay open.
            "- **a\n- b** `c\n- d` [e](/u \"t\n- f\") [g\n- h](/u)\n- i\\\n- j  \n- k\n",
            "- ![alt](/i.png) after\n- a ![alt](/i.png)\n- b\n",
            // indents and line ends.
            " - a\n  - b\n   - c\n    - d\n - e\n- f\n\t- g\n- h\n",
            "- a\r\n  - b\r\n- c\r\n- d\r- e\r\n- f\n",
            // what ends a list.
            "- a\n- b\n\nText\n- c\n- d\n# Head\n- e\n- f\n> q\n- g\n- h\n",
            "- a\n- b\n\n    code\n- c\n- d\n\n1\n\n2. e\n",
            // definitions reach back, from inside the list and after it.
            "- [r] a\n- b [r]\n\n  [r]: /u\n- c [r]\n- d [r]\n",
            "- [r] a\n- b\n- c\n\n[r]: /u\n\nAfter [r].\n\n- d [r]\n- e\n",
            "- [r] a\n- b\n- [r\n  s]: /u\n- [r s]\n- `x[0]:` c\n- d\n",
            "One\n\n[r]: /u\n\n- [r]\n- [r] b\n- c\n",
            "[r]: /u\n- [r]\n- [r] b\n- c\n",
        ] {
            at_every_size(text);
        }
    }

    /// Lines of lists and tables in random order, cut at random.
    #[test]
    fn random_lists_and_tables_stream_as_the_whole() {
        const LINES: [&str; 48] = [
            "- a",
            "- b",
            "  - c",
            "    - d",
            "* e",
            "1. f",
            "2. g",
            "7. h",
            "   - i",
            "1) j",
            "-",
            "  ",
            "",
            "",
            "lazy",
            "  more",
            "    deep",
            "# H",
            "  # H",
            "> q",
            "  > q",
            "---",
            "===",
            "```",
            "  ```",
            "| a | b |",
            "|---|--:|",
            "| c | 1 |",
            "| wide cell | 22 |",
            "| d | x |",
            "| `e | f` | 3 |",
            "| \\| | **g** |",
            "|",
            "| h",
            "i | 4",
            "||",
            "[r]: /u",
            "- [r]",
            "| [r] | [r] |",
            "  [r]: /v",
            "- [ ] t",
            "- `x",
            "- **y",
            "- z** `",
            "<div>",
            "<!--",
            "-->",
            "- <b> | \\",
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            usize::try_from(seed % n as u64).unwrap()
        };
        for case in 0..1000 {
            let mut text = String::new();
            // a table's head opens every other document.
            if case % 2 == 0 {
                text.push_str("| a | b |\n|--|--|\n| c | 1 |\n");
            }
            let (from, span) = [(0, 48), (25, 14), (0, 16), (0, 48)][next(4)];
            for _ in 0..3 + next(12) {
                text.push_str(LINES[from + next(span)]);
                text.push_str(["\n", "\n", "\n", "\n", "\n", "\n", "\r\n", "\n\n"][next(8)]);
            }
            let most = 1 + next(40);
            let mut ends = Vec::new();
            let mut end = 0;
            while end < text.len() {
                end = (end + 1 + next(most)).min(text.len());
                ends.push(end);
            }
            streams_as_whole(&text, 1..=text.len());
            streams_as_whole(&text, ends);
        }
    }

    #[test]
    fn an_unfinished_line_can_still_join_the_block_above() {
        for text in [
            // `#` alone is a heading, and `*` alone a list item.
            "Fixes two reports:\n#123 and\n#456 as well\n\nDone.",
            "> A quote\n*with emphasis* after it\n\nDone.",
            "> # Title\n> A quote\n#12 continues it, cafe\u{301}\n\nDone.",
            "- An item\n#12 continues it\n- Another item",
            // `1` alone is a paragraph.
            "1. One\n\n1. Two\n\n1. Three",
            "1.\n1.\n1. Three",
            // these lines do not join the block above.
            "# Head\n#1 is text\n\n```\ncode\n```\n#2 is text",
            "Text\n# A heading\n- An item",
        ] {
            streams_as_parsed(text, 0);
        }
    }

    #[test]
    fn a_long_paragraph_is_not_cut_in_the_unfinished_line_below_it() {
        let paragraph = "A sentence of the paragraph. ".repeat(CUT / 29);
        let below = "# A heading that passes the length of a cut. Then more of it.";
        let text = format!("{}\n{below}\n\nDone.", paragraph.trim_end());
        assert!(paragraph.len() < CUT && text.len() > CUT + 40);
        streams_as_parsed(&text, paragraph.len() - 1);
    }

    #[test]
    fn a_closed_or_long_fence_is_left_to_the_parser() {
        assert!(open_fence_rows("```\na\n```\n", 0).is_none());
        assert!(open_fence_rows("```\na\n````\nb", 0).is_none());
        assert!(open_fence_rows("```mermaid\na\n", 0).is_none());
        assert!(open_fence_rows("```Mermaid\na\n", 0).is_none());
        let long = format!("```\n{}", "x\n".repeat(41));
        assert!(open_fence_rows(&long, 0).is_none());
        let fits = format!("```\n{}", "x\n".repeat(40));
        assert!(open_fence_rows(&fits, 0).is_some());
    }

    #[test]
    fn rows_are_numbered_from_the_lines_before() {
        let rows = open_fence_rows("```rs\nlet a;\n", 80).expect("open");
        let BlockKind::Code { first_line, lang } = &rows.blocks[0].kind else {
            panic!("a code row");
        };
        assert_eq!((*first_line, &**lang), (81, "rs"));
    }
}

#[cfg(all(test, feature = "perf"))]
mod perf_tests {
    use super::*;

    #[test]
    fn crossing_the_svg_limit_parses_the_fence_once() {
        let line = format!("{}\n", "x".repeat(256));
        let mut text = format!("~~~svg\n{}", line.repeat(1024));
        let mut stream = StreamState::default();
        let half = text.len() - 512 * line.len();
        markdown::work::start();
        stream.update(RowId(10), 1, &text[..half], &mut || 1);
        assert_eq!(markdown::work::finish().0, 0);
        assert_eq!(stream.rows().len(), 1);
        markdown::work::start();
        stream.update(RowId(10), 1, &text, &mut || 2);
        let (read, _) = markdown::work::finish();
        assert_eq!(read, text.len());
        assert_eq!(stream.rows().len(), 26);
        text.push_str("next\r");
        markdown::work::start();
        stream.update(RowId(10), 1, &text, &mut || 3);
        assert_eq!(markdown::work::finish().0, 0);
    }

    #[test]
    fn an_atx_heading_does_not_reparse_the_list_above() {
        for history in [64, 4096] {
            let mut text = "- A settled list item.\n".repeat(history);
            let mut stream = StreamState::default();
            let mut rev = 0;
            let mut next_rev = || {
                rev += 1;
                rev
            };
            stream.update(RowId(10), 1, &text, &mut next_rev);
            for heading in ["#", "# A"] {
                text.truncate(text.rfind('\n').unwrap() + 1);
                text.push_str(heading);
                stream.update(RowId(10), 1, &text, &mut next_rev);
            }
            let old_rows = stream.rows().to_vec();
            text.push_str(" heading");
            markdown::work::start();
            let (first, old_len) = stream.update(RowId(10), 1, &text, &mut next_rev);
            let (read, _) = markdown::work::finish();
            assert_eq!(read, "# A heading".len(), "{history} items");
            assert_eq!((first, old_len), (history, history + 1));
            assert!(
                stream.rows()[..history]
                    .iter()
                    .zip(&old_rows)
                    .all(|(new, old)| new.same(old))
            );
        }
    }

    #[test]
    fn streaming_a_child_reparses_only_its_parent_group() {
        let group = "- **Parent**\n  - first\n  - second\n";
        for history in [64, 4096] {
            let mut text = group.repeat(history);
            let mut stream = StreamState::default();
            stream.update(RowId(10), 1, &text, &mut || 1);
            let settled = text.len() - group.len();
            for chunk in [" ", " ", "-", " ", "`", "third`\n", "- ", "next"] {
                text.push_str(chunk);
                markdown::work::start();
                stream.update(RowId(10), 1, &text, &mut || 2);
                let (read, _) = markdown::work::finish();
                assert_eq!(read, text.len() - settled, "{chunk:?}, {history} groups");
            }
            assert_eq!(stream.rows().len(), 3 * history + 2);
            text.push_str(" parent");
            markdown::work::start();
            stream.update(RowId(10), 1, &text, &mut || 3);
            assert_eq!(markdown::work::finish().0, "- next parent".len());
        }
    }

    #[test]
    fn a_split_underscore_label_reparses_only_the_warm_list_tail() {
        let item = "- __Status__: passed.\n";
        for history in [64, 4096] {
            let mut text = item.repeat(history);
            let tail = text.len() - item.len();
            let mut stream = StreamState::default();
            let id = RowId(10);
            let mut rev = 0;
            let mut next_rev = || {
                rev += 1;
                rev
            };
            stream.update(id, 1, &text, &mut next_rev);
            let settled = stream.rows()[..history - 1].to_vec();
            for chunk in ["-", " ", "_", "_", "Next__: repeat."] {
                text.push_str(chunk);
                markdown::work::start();
                stream.update(id, 1, &text, &mut next_rev);
                let (read, _) = markdown::work::finish();
                assert_eq!(read, text.len() - tail, "{chunk:?}, {history} rows");

                let expected = markdown::parse_with_parser(&text, Role::Answer).blocks;
                let count = expected.len();
                assert_eq!(stream.rows().len(), count);
                for (i, (row, mut block)) in stream.rows().iter().zip(expected).enumerate() {
                    block.opens = i == 0;
                    block.message_offset = i;
                    block.live = i + 1 == count;
                    assert_eq!(row.body.as_ref(), &RowBody::Text(block));
                    assert_eq!(row.id, id.part(i as u64));
                    if let Some(old) = settled.get(i) {
                        assert!(row.same(old));
                    }
                }
            }
        }
    }

    #[test]
    fn a_table_parses_its_head_and_its_last_row() {
        let head = "| name | n |\n|--|--:|\n";
        // the cells a painter measures, so that a narrower one is no news.
        let widest = [10, 11, 12, 13, 14]
            .map(|n| format!("| cell {n} | {n} |\n"))
            .concat();
        let row = "| **alpha** | 12 |\n";
        for history in [64, 4096] {
            let mut text = format!("{head}{widest}{}", row.repeat(history - 5));
            let mut stream = StreamState::default();
            let mut rev = 0;
            let mut update = |text: &str| {
                let before = stream.rows().to_vec();
                markdown::work::start();
                let (first, _) = stream.update(RowId(10), 1, text, &mut || {
                    rev += 1;
                    rev
                });
                let kept = before[..first].iter().zip(stream.rows());
                assert!(kept.into_iter().all(|(old, new)| old.same(new)));
                (markdown::work::finish().0, first, stream.rows().len())
            };
            update(&text);
            for (append, first, lines) in [
                ("|", history, 2),
                (" beta", history, 2),
                (" | 1 |\n", history + 1, 1),
                // a wider cell moves the columns of every row.
                ("| `a wider cell` | 1 |\n", 0, 2),
                ("| x | 1 |\n", history + 2, 2),
            ] {
                text.push_str(append);
                let last = text.split_inclusive('\n').rev().take(lines);
                let read = head.len() + last.map(str::len).sum::<usize>();
                let rows = text.lines().count() - 1 - usize::from(append == "|");
                let (bytes, at, len) = update(&text);
                assert_eq!((at, len), (first, rows + usize::from(append == "|")));
                assert_eq!(bytes, read, "{append:?}, {history} rows");
            }
        }
    }

    #[test]
    fn settled_rows_are_outside_the_next_parse() {
        for (item, append, prefixes) in [
            (
                "> A settled quote paragraph.\n>\n",
                "> A new paragraph.",
                &[][..],
            ),
            (
                "- A settled list item.\n",
                "- A new item.",
                &["-", "- "][..],
            ),
            (
                "- **Status**: passed `cargo test`.\n",
                "- **Next**: repeat.",
                &["-", "- ", "- *", "- **"][..],
            ),
            (
                "- __Status__: passed.\n",
                "- __Next__: repeat.",
                &["-", "- ", "- _", "- __"][..],
            ),
            (
                "- `cargo test` passed.\n",
                "- `cargo check` passed.",
                &["-", "- ", "- `"][..],
            ),
        ] {
            for history in [64, 4096] {
                let mut text = item.repeat(history);
                let mut stream = StreamState::default();
                let mut rev = 0;
                let mut next_rev = || {
                    rev += 1;
                    rev
                };
                for prefix in prefixes {
                    stream.update(RowId(10), 1, prefix, &mut next_rev);
                }
                stream.update(RowId(10), 1, &text, &mut next_rev);
                let old_rows = stream.rows().to_vec();
                text.push_str(append);
                markdown::work::start();
                let (first, old_len) = stream.update(RowId(10), 1, &text, &mut next_rev);
                let (read, _) = markdown::work::finish();
                assert_eq!(read, item.len() + append.len(), "{item:?}, {history} rows");
                assert_eq!((first, old_len), (history - 1, history));
                assert_eq!(stream.rows().len(), history + 1);
                assert!(
                    stream.rows()[..history - 1]
                        .iter()
                        .zip(&old_rows)
                        .all(|(new, old)| new.same(old))
                );
            }
        }
    }
}
