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
//! A last block that is one long paragraph or one open code fence would
//! still grow with the answer, so a live one is cut: once its source
//! passes [`CUT`] bytes (an open code fence: 40 lines, the rule's own row)
//! the part before a sentence end (or the 40th line) becomes final rows
//! of its own, and the parse goes on from the
//! cut over the remainder. A delta then costs the size of the remainder,
//! at most about [`CUT`] bytes plus one sentence or line, and the rows
//! before it are never built again. The cut is the shape the 40-line
//! rule already gives a long block (rows one after another, code rows
//! numbered by `first_line`), so a painter sees nothing new. The cut
//! belongs to the live rows only: inline marks do not span it, and the
//! recorded message, which parses whole, replaces the rows when it comes.
//! Lists with single-line bullets and up to one level of children reuse
//! rows before the last parent group. Plain quotes keep the last paragraph
//! provisional. Complex syntax resumes at the original top-level boundary.

use std::borrow::Cow;
use std::sync::Arc;

use super::RowId;
use super::blocks::{MAX_LINES, Parsed, Top};
use super::markdown;
use super::model::{BlockKind, Fold, Role, Row, RowBody, TextBlock};

mod plain_tail;
use plain_tail::PlainTail;

/// How many bytes of a live paragraph or code block pass before a cut.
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

/// A cut of the last block: the rows before it, and how to read on.
struct Cut {
    /// Bytes of the block's source before the cut.
    at: usize,
    rows: Vec<TextBlock>,
    resume: Resume,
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
}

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
            self.id = Some(id);
            self.depth = depth;
        } else if text.len() == self.parsed {
            return (old_len, old_len);
        }
        let mut next = self.frozen;
        let mut changed = None;
        let mut build = |mut block: TextBlock, next: &mut usize| {
            let index = *next;
            block.opens = index == 0;
            block.message_offset = index;
            *next += 1;
            let body = RowBody::Text(block);
            let slot = match self.rows.get_mut(index) {
                Some(row) if *row.body == body && row.depth == depth => return,
                slot => slot,
            };
            changed.get_or_insert(index);
            let row = Row {
                id: id.part(index as u64),
                rev: rev(),
                depth,
                fold: Fold::None,
                body: Arc::new(body),
            };
            match slot {
                Some(slot) => *slot = row,
                None => self.rows.push(row),
            }
        };
        let (blocks, keep, next_from) = loop {
            if let Some((row, blocks)) = self.plain_tail.advance(text) {
                next = row;
                break (blocks, 0, self.tail_from);
            }
            let (src, mut parsed, prefix_len) = parse_tail(&text[self.tail_from..], &self.resume);
            let last = provisional_top(&parsed, &src);
            let (keep, line) = match last {
                Some(top) if top.first > 0 => (
                    top.first,
                    src[..top.start].rfind('\n').map_or(0, |at| at + 1),
                ),
                _ => (0, 0),
            };
            // a block that begins here is fresh, whatever came before.
            let resume = if keep > 0 {
                &Resume::Fresh
            } else {
                &self.resume
            };
            if let Some(cut) = cut(&parsed.blocks[keep..], &src[line..], resume) {
                for block in parsed.blocks.drain(..keep).chain(cut.rows) {
                    build(block, &mut next);
                }
                // the cut is `at` bytes into the block, `line` into `src`,
                // and `prefix_len` of those are not in `text`.
                self.tail_from += line + cut.at - prefix_len;
                self.resume = cut.resume;
                self.plain_tail = PlainTail::default();
                self.frozen = next;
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
                self.plain_tail
                    .seed(&src[line..], &parsed.blocks[keep..], next_from, next + keep);
            }
            break (parsed.blocks, keep, next_from);
        };
        let count = blocks.len();
        for (at, mut block) in blocks.into_iter().enumerate() {
            block.live = at + 1 == count;
            build(block, &mut next);
        }
        // `frozen` is the rows before the last block's rows, which the
        // loop left after its cuts.
        self.frozen += keep;
        self.rows.truncate(next);
        self.tail_from = next_from;
        self.parsed = text.len();
        (changed.unwrap_or(self.rows.len()), old_len)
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
        let mut parsed = markdown::parse(&src, Role::Answer);
        number_from(&mut parsed, before);
        parsed
    });
    (src, parsed, prefix_len)
}

/// Numbers the code rows of the block a resumed fence continues from
/// line `lines` + 1.
fn number_from(parsed: &mut Parsed, lines: u32) {
    let end = parsed.tops.get(1).map_or(parsed.blocks.len(), |t| t.first);
    for block in &mut parsed.blocks[..end] {
        if let BlockKind::Code { first_line, .. } = &mut block.kind {
            *first_line += lines;
        }
    }
}

/// The rows of `src` when it is an open code fence of at most
/// [`MAX_LINES`] lines of code: the one code row the parser would build,
/// numbered from line `before` + 1, without running the parser.
fn open_fence_rows(src: &str, before: u32) -> Option<Parsed> {
    let (opener, lang) = open_fence(src)?;
    if lang == "mermaid" {
        return None;
    }
    let body = &src[opener.len()..];
    let lines = body.split('\n').count() - usize::from(body.ends_with('\n'));
    if lines > MAX_LINES {
        return None;
    }
    let indent = opener.len() - opener.trim_start_matches(' ').len();
    let mut text = if indent == 0 {
        Cow::Borrowed(body)
    } else {
        let mut text = String::with_capacity(body.len());
        for line in body.split_inclusive('\n') {
            let strip = line.len() - line.trim_start_matches(' ').len();
            text.push_str(&line[strip.min(indent)..]);
        }
        Cow::Owned(text)
    };
    if text.contains('\r') {
        text = Cow::Owned(text.replace("\r\n", "\n"));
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

/// Where to cut the last block (`rows` are its rows, `src` its source),
/// if it is a paragraph past [`CUT`] bytes or an open code fence past
/// [`MAX_LINES`] lines.
fn cut(rows: &[TextBlock], src: &str, resume: &Resume) -> Option<Cut> {
    match &rows.first()?.kind {
        // an unfinished line after the paragraph is not the paragraph's.
        BlockKind::Paragraph
            if rows[0].indent == 0
                && src.len() >= CUT + 2
                && rows.iter().all(|row| row.kind == BlockKind::Paragraph) =>
        {
            cut_paragraph(src)
        }
        BlockKind::Code { .. } => cut_fence(src, resume),
        _ => None,
    }
}

/// After the first sentence end at or past [`CUT`] bytes that is followed
/// by a space and a letter: there the remainder reads as a paragraph and
/// nothing Markdown reads at the start of a line can follow.
fn cut_paragraph(src: &str) -> Option<Cut> {
    let bytes = src.as_bytes();
    let from = CUT;
    let at = (from..bytes.len().saturating_sub(2)).find(|&i| {
        matches!(bytes[i], b'.' | b'?' | b'!')
            && bytes[i + 1] == b' '
            && src[i + 2..].chars().next().is_some_and(char::is_alphabetic)
    })? + 2;
    Some(Cut {
        at,
        rows: markdown::parse(&src[..at], Role::Answer).blocks,
        resume: Resume::Paragraph,
    })
}

/// After the [`MAX_LINES`]th line of an open fence's code, when a line
/// follows: the rows of the piece are the row the whole fence has there,
/// so what is recorded later keeps them.
fn cut_fence(src: &str, resume: &Resume) -> Option<Cut> {
    let (opener, lang) = open_fence(src)?;
    if lang == "mermaid" {
        return None;
    }
    let mut at = opener.len();
    for _ in 0..MAX_LINES {
        at += src[at..].find('\n')? + 1;
    }
    if at >= src.len() {
        return None;
    }
    let before = match resume {
        Resume::Fence { lines, .. } => *lines,
        _ => 0,
    };
    let mut parsed = markdown::parse(&src[..at], Role::Answer);
    number_from(&mut parsed, before);
    Some(Cut {
        at,
        rows: parsed.blocks,
        resume: Resume::Fence {
            opener: opener.to_owned(),
            lines: before + u32::try_from(MAX_LINES).unwrap_or(40),
        },
    })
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
