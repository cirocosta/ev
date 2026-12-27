//! The detail rows under a tool line: output chunks, diff chunks, and
//! test results. A detail row is small: at most 40 lines. A result's
//! text is cut at 20,000 bytes, as the product's expanded result is, and
//! a last row says how many characters remain.

#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
// row counts, byte offsets and line numbers of one row or one turn fit in
// 32 bits: a transcript string is far smaller than 4 GiB.

use std::ops::Range;
use std::sync::Arc;

use ev_protocol::{DiffFacts, TEST_FAIL, TEST_SKIP, TestFacts};

use super::Piece;
use super::model::{
    AttachmentRef, AttachmentsRow, CaseStatus, DiffChunk, DiffKind, DiffLine, DiffMark, Fold,
    OutputChunk, OutputKind, RowBody, TestCaseRow, TestFileRow, TestsHead,
};
use super::process::{self, Surface};
use super::tools::{count_tests, plural};

/// The most bytes of a result's text that rows carry.
pub const CAP: usize = 20_000;
/// Lines of the preview chunk, and of every later one.
pub const PREVIEW_LINES: usize = 15;
pub const CHUNK_LINES: usize = 40;
/// Lines of a diff its preview shows before the control that shows the
/// rest (the old viewer's `SHOWN`).
pub(crate) const DIFF_SHOWN: usize = 10;
/// A case that ran this long shows how long it took.
const SLOW_CASE_MS: i64 = 100;

/// Key spaces of one item's detail rows, so their ids never meet.
const OUTPUT: u64 = 1 << 32;
const COMMAND: u64 = 2 << 32;
const TRUNCATED: u64 = 3 << 32;
const DIFF: u64 = 4 << 32;
const TESTS: u64 = 5 << 32;
const ATTACHMENTS: u64 = 8 << 40;
/// A process surface's kept output, and its note of omitted output.
const TERMINAL: u64 = 9 << 40;
const OMITTED: u64 = 1 << 30;
/// The originals of a process: one key space for each observation.
pub const ORIGINALS: u64 = 10 << 40;
/// Attachments to a row.
const PER_ROW: usize = 40;

fn text_piece(key: u64, depth: u8, body: RowBody) -> Piece {
    Piece {
        key,
        depth,
        fold: Fold::None,
        body,
    }
}

/// The newlines of a block of 64 bytes.
fn count_block(block: &[u8; 64]) -> usize {
    block.iter().map(|&b| usize::from(b == b'\n')).sum()
}

/// The end (excluding the closing newline) and line count of a chunk.
/// Count whole blocks until the one that holds the last newline. If the
/// text runs out first, keep the count instead of scanning the tail again.
fn chunk_end(bytes: &[u8], from: usize, limit: usize) -> (usize, usize) {
    let mut at = from;
    let mut left = limit;
    for block in bytes[from..].as_chunks::<64>().0 {
        let seen = count_block(block);
        if seen >= left {
            break;
        }
        left -= seen;
        at += 64;
    }
    // Often only the closing newline remains. The last line counts
    // whether the newline is present or the text ends first.
    if left == 1 {
        let end = memchr::memchr(b'\n', &bytes[at..]).map_or(bytes.len(), |i| at + i);
        return (end, limit);
    }
    for (i, &b) in bytes[at..].iter().enumerate() {
        if b == b'\n' {
            left -= 1;
            if left == 0 {
                return (at + i, limit);
            }
        }
    }
    (bytes.len(), limit - left + 1)
}

/// The rows of `text`: chunks of at most 15, then 40 lines, then the
/// count of characters left out past the cap. Returns the number of lines
/// the rows carry.
pub fn output(kind: OutputKind, text: &str, depth: u8, out: &mut Vec<Piece>) -> u64 {
    let base = if kind == OutputKind::Command {
        COMMAND
    } else {
        OUTPUT
    };
    output_at(kind, text, depth, (base, TRUNCATED), out)
}

/// [`output`] with the key spaces of its rows: where the chunks count
/// from, and the key of the row that says what remains. Two outputs of
/// one item (the originals of a process) need their own.
pub fn output_at(
    kind: OutputKind,
    text: &str,
    depth: u8,
    (base, truncated): (u64, u64),
    out: &mut Vec<Piece>,
) -> u64 {
    let text = text.strip_suffix('\n').unwrap_or(text);
    if text.is_empty() {
        return 0;
    }
    let cut = text.floor_char_boundary(CAP);
    let source: Arc<str> = text[..cut].into();
    let mut from = 0usize;
    let mut line = 1u32;
    let mut index = 0u64;
    loop {
        let limit = if index == 0 {
            PREVIEW_LINES
        } else {
            CHUNK_LINES
        };
        let (end, lines) = chunk_end(source.as_bytes(), from, limit);
        let lines = u32::try_from(lines).unwrap_or(u32::MAX);
        out.push(text_piece(
            base + index,
            depth,
            RowBody::Output(OutputChunk {
                kind,
                source: Arc::clone(&source),
                range: from as u32..end as u32,
                first_line: line,
                lines,
                preview: index == 0,
                more: index > 0,
                remaining: 0,
            }),
        ));
        line += lines;
        index += 1;
        if end == source.len() {
            break;
        }
        from = end + 1;
    }
    let lines = u64::from(line - 1);
    if cut < text.len() {
        let remaining = text[cut..].chars().count() as u64;
        out.push(text_piece(
            truncated,
            depth,
            RowBody::Output(OutputChunk {
                kind: OutputKind::Truncated,
                source: Arc::from(""),
                range: 0..0,
                first_line: line,
                lines: 0,
                preview: false,
                more: true,
                remaining,
            }),
        ));
    }
    lines
}

/// The rows of a process surface: a note when earlier output is left
/// out, then the kept output as a preview chunk (12 lines or 1,600 bytes)
/// and the rest in chunks of at most 40 lines. Returns the lines of the
/// kept output.
pub fn terminal(surface: &Surface<'_>, depth: u8, out: &mut Vec<Piece>) -> u64 {
    if surface.omitted {
        out.push(text_piece(
            TERMINAL + OMITTED,
            depth,
            RowBody::Output(OutputChunk {
                kind: OutputKind::Omitted,
                source: Arc::from(""),
                range: 0..0,
                first_line: 0,
                lines: 0,
                preview: false,
                more: false,
                remaining: 0,
            }),
        ));
    }
    let raw = surface.tail.as_ref();
    let body = raw.strip_suffix('\n').unwrap_or(raw);
    if body.is_empty() {
        return 0;
    }
    let source: Arc<str> = body.into();
    let bytes = source.as_bytes();
    let cap = body.floor_char_boundary(process::PREVIEW_BYTES);
    let (end, first) = chunk_end(&bytes[..cap], 0, process::PREVIEW_LINES);
    // the rest starts after the newline that ended the preview, or in
    // the middle of the line a long one was cut in.
    let mut from = end;
    let mut line = first;
    if bytes.get(from) == Some(&b'\n') {
        from += 1;
        line += 1;
    }
    let hidden = if from >= body.len() {
        0
    } else {
        raw.len() - end
    };
    out.push(text_piece(
        TERMINAL,
        depth,
        RowBody::Output(OutputChunk {
            kind: OutputKind::Terminal,
            source: Arc::clone(&source),
            range: 0..end as u32,
            first_line: 1,
            lines: first as u32,
            preview: true,
            more: false,
            remaining: hidden as u64,
        }),
    ));
    let mut index = 1u64;
    while from < body.len() {
        let (stop, lines) = chunk_end(bytes, from, CHUNK_LINES);
        out.push(text_piece(
            TERMINAL + index,
            depth,
            RowBody::Output(OutputChunk {
                kind: OutputKind::Terminal,
                source: Arc::clone(&source),
                range: from as u32..stop as u32,
                first_line: line as u32,
                lines: lines as u32,
                preview: false,
                more: true,
                remaining: 0,
            }),
        ));
        // A newline advances to the next line, even when it is empty.
        // Without a newline the chunk ends on its last counted line.
        if stop == bytes.len() {
            return (line + lines - 1) as u64;
        }
        line += lines;
        index += 1;
        from = stop + 1;
    }
    line as u64
}

/// The attachments of a message or a result as rows of at most 40 each.
pub fn attachments(list: &[ev_protocol::Attachment], depth: u8, out: &mut Vec<Piece>) {
    for (n, chunk) in list.chunks(PER_ROW).enumerate() {
        let items: Vec<AttachmentRef> = chunk
            .iter()
            .map(|a| AttachmentRef {
                name: a.name.as_str().into(),
                mime: a.mime.as_str().into(),
                size: a.size,
                width: a.width,
                height: a.height,
                blob: a.reference.as_str().into(),
            })
            .collect();
        out.push(text_piece(
            ATTACHMENTS + n as u64,
            depth,
            RowBody::Attachments(AttachmentsRow {
                opens: false,
                journal_seq: None,
                source: None,
                items: items.into(),
            }),
        ));
    }
}

/// The lines of a diff, as rows of at most 40: hunk headers, then each
/// line with its old and new numbers.
pub fn diff(path: &str, facts: &DiffFacts, depth: u8, out: &mut Vec<Piece>) {
    let path: Arc<str> = path.into();
    let mut chunk = ChunkBuilder::new(&path);
    for hunk in &facts.hunks {
        let header = if hunk.section.is_empty() {
            format!(
                "@@ -{},{} +{},{} @@",
                hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
            )
        } else {
            format!(
                "@@ -{},{} +{},{} @@ {}",
                hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines, hunk.section
            )
        };
        chunk.line(DiffKind::Hunk, 0, 0, &header);
        // a range starts at its first line; an empty side is not read.
        let (mut old, mut new) = (hunk.old_start, hunk.new_start);
        for line in &hunk.lines {
            let (marker, rest) = line.split_at(line.chars().next().map_or(0, char::len_utf8));
            match marker {
                "-" => {
                    chunk.line(DiffKind::Removed, old, 0, rest);
                    old += 1;
                }
                "+" => {
                    chunk.line(DiffKind::Added, 0, new, rest);
                    new += 1;
                }
                _ => {
                    chunk.line(DiffKind::Context, old, new, rest);
                    old += 1;
                    new += 1;
                }
            }
        }
    }
    chunk.finish(facts.more, out, depth);
}

/// A diff built from the call's own arguments, for a log that recorded
/// no hunks: the lines of the old and the new text in order, as kept,
/// removed or added, as the old viewer's `from_texts` finds them.
pub fn replacement_diff(path: &str, old: &str, new: &str, depth: u8, out: &mut Vec<Piece>) {
    let path: Arc<str> = path.into();
    let mut chunk = ChunkBuilder::new(&path);
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    for (kind, text) in script(&a, &b) {
        chunk.line(kind, 0, 0, text);
    }
    chunk.finish(0, out, depth);
}

/// The most cells of the table that compares an older edit's text.
const MAX_CELLS: usize = 250_000;

/// The lines of a and b in order, as kept, removed, or added: the longest
/// common subsequence, or all removed then all added when the table
/// would be too large.
fn script<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<(DiffKind, &'a str)> {
    if a.len() * b.len() > MAX_CELLS {
        let removed = a.iter().map(|l| (DiffKind::Removed, *l));
        return removed
            .chain(b.iter().map(|l| (DiffKind::Added, *l)))
            .collect();
    }
    // equal leading lines always match before the table chooses between edits.
    let prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let mut out = Vec::with_capacity(a.len() + b.len() - prefix);
    out.extend(a[..prefix].iter().map(|line| (DiffKind::Context, *line)));
    let (a, b) = (&a[prefix..], &b[prefix..]);
    // common[i][j] is the longest common subsequence of a[i..] and b[j..].
    let width = b.len() + 1;
    let mut common = vec![0u32; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            common[i * width + j] = if a[i] == b[j] {
                common[(i + 1) * width + j + 1] + 1
            } else {
                common[(i + 1) * width + j].max(common[i * width + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push((DiffKind::Context, a[i]));
            i += 1;
            j += 1;
        } else if j < b.len()
            && (i == a.len() || common[i * width + j + 1] >= common[(i + 1) * width + j])
        {
            out.push((DiffKind::Added, b[j]));
            j += 1;
        } else {
            out.push((DiffKind::Removed, a[i]));
            i += 1;
        }
    }
    // removals first in each change, as a review reads them.
    order_changes(&mut out);
    out
}

/// Moves the removed lines of each run of changes before its added ones.
fn order_changes(lines: &mut [(DiffKind, &str)]) {
    let mut start = 0;
    while start < lines.len() {
        if lines[start].0 == DiffKind::Context {
            start += 1;
            continue;
        }
        let end = lines[start..]
            .iter()
            .position(|l| l.0 == DiffKind::Context)
            .map_or(lines.len(), |p| start + p);
        lines[start..end].sort_by_key(|l| l.0 != DiffKind::Removed);
        start = end;
    }
}

/// `text` with each tab as four spaces, which is how the old viewer lays
/// code out, and so what it compares to find the changed words.
fn expand_tabs(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains('\t') {
        text.replace('\t', "    ").into()
    } else {
        text.into()
    }
}

/// A range on character boundaries in the expanded text, mapped back
/// to the original bytes. A partially covered tab belongs to the range.
fn raw_range(text: &str, mut range: Range<usize>) -> Range<usize> {
    for tab in memchr::memchr_iter(b'\t', text.as_bytes()) {
        // Earlier tabs have already been collapsed, so `tab` is now at
        // its original position. Later tabs are still four bytes wide.
        if range.end <= tab {
            break;
        }
        if range.start > tab {
            range.start = range.start.saturating_sub(3).max(tab);
        }
        range.end = range.end.saturating_sub(3).max(tab + 1);
    }
    range
}

/// The changed middle of two lines, as byte ranges of each, when they
/// share at least a quarter of their characters at the start and end.
fn changed(old: &str, new: &str) -> Option<(Range<usize>, Range<usize>)> {
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum();
    let shared = old[..prefix].chars().count() + old[old.len() - suffix..].chars().count();
    let longest = old.chars().count().max(new.chars().count());
    if shared == 0 || shared * 4 < longest {
        return None;
    }
    Some((prefix..old.len() - suffix, prefix..new.len() - suffix))
}

/// The changed middle of a removed line and the added line that replaced
/// it, in bytes of each as written. None when they have little in common.
pub fn changed_words(old: &str, new: &str) -> Option<(Range<usize>, Range<usize>)> {
    let (a, b) = changed(&expand_tabs(old), &expand_tabs(new))?;
    Some((raw_range(old, a), raw_range(new, b)))
}

/// The changed words of a diff's lines: the removed and added lines of
/// each change are paired in order, and a pair that shares a start or an
/// end has what lies between them marked, as the old viewer does.
fn mark_words(text: &str, lines: &[DiffLine]) -> Vec<DiffMark> {
    let kind = |at: usize| lines.get(at).map(|l| l.kind);
    let read = |l: &DiffLine| &text[l.range.start as usize..l.range.end as usize];
    let mut marks = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let removed = (i..lines.len())
            .take_while(|&at| kind(at) == Some(DiffKind::Removed))
            .count();
        let added = (i + removed..lines.len())
            .take_while(|&at| kind(at) == Some(DiffKind::Added))
            .count();
        for pair in 0..removed.min(added) {
            let (old_at, new_at) = (i + pair, i + removed + pair);
            let (old, new) = (read(&lines[old_at]), read(&lines[new_at]));
            if let Some((a, b)) = changed_words(old, new) {
                for (at, range) in [(old_at, a), (new_at, b)] {
                    marks.push(DiffMark {
                        line: at as u32,
                        range: range.start as u32..range.end as u32,
                    });
                }
            }
        }
        i += (removed + added).max(1);
    }
    marks.sort_by_key(|m| m.line);
    marks
}

/// Collects the lines of a diff, then cuts them into chunks of at most
/// 40 lines. The cut waits for the last line so that what reads across
/// lines (the count a preview hides) sees the whole diff.
struct ChunkBuilder<'a> {
    path: &'a Arc<str>,
    text: String,
    lines: Vec<DiffLine>,
}

impl<'a> ChunkBuilder<'a> {
    fn new(path: &'a Arc<str>) -> Self {
        Self {
            path,
            text: String::new(),
            lines: Vec::new(),
        }
    }

    fn line(&mut self, kind: DiffKind, old: u64, new: u64, text: &str) {
        let start = self.text.len() as u32;
        self.text.push_str(text);
        self.lines.push(DiffLine {
            kind,
            old: u32::try_from(old).unwrap_or(u32::MAX),
            new: u32::try_from(new).unwrap_or(u32::MAX),
            range: start..self.text.len() as u32,
        });
    }

    fn finish(&mut self, omitted: u64, out: &mut Vec<Piece>, depth: u8) {
        let hidden = hidden_lines(self.lines.len() + usize::from(omitted > 0));
        let total = self.lines.len();
        let marks = mark_words(&self.text, &self.lines);
        let mut index = 0u64;
        let mut from = 0usize;
        loop {
            let to = (from + CHUNK_LINES).min(total);
            let slice = &self.lines[from..to];
            let base = slice.first().map_or(0, |l| l.range.start);
            let end = slice.last().map_or(base, |l| l.range.end);
            let lines: Vec<DiffLine> = slice
                .iter()
                .map(|l| DiffLine {
                    range: l.range.start - base..l.range.end - base,
                    ..l.clone()
                })
                .collect();
            let last = to >= total;
            let first = marks.partition_point(|m| (m.line as usize) < from);
            let stop = marks.partition_point(|m| (m.line as usize) < to);
            let in_chunk: Vec<DiffMark> = marks[first..stop]
                .iter()
                .map(|m| DiffMark {
                    line: m.line - from as u32,
                    range: m.range.clone(),
                })
                .collect();
            out.push(text_piece(
                DIFF + index,
                depth,
                RowBody::Diff(DiffChunk {
                    path: Arc::clone(self.path),
                    text: self.text[base as usize..end as usize].into(),
                    lines: lines.into(),
                    more: index > 0,
                    omitted: if last { omitted } else { 0 },
                    hidden: if index == 0 { hidden } else { 0 },
                    marks: in_chunk.into(),
                }),
            ));
            if last {
                break;
            }
            index += 1;
            from = to;
        }
    }
}

/// How many of `total` lines of a diff its preview leaves out: none for
/// a diff of at most one line more than the preview, as the old viewer's
/// rule is.
fn hidden_lines(total: usize) -> u32 {
    if total <= DIFF_SHOWN + 1 {
        0
    } else {
        u32::try_from(total - DIFF_SHOWN).unwrap_or(u32::MAX)
    }
}

/// The rows of a test run: a head, a row per file, a row per case.
pub fn tests(facts: &TestFacts, depth: u8, out: &mut Vec<Piece>) {
    let totals = facts.totals;
    let label = if totals.failed == 0 {
        format!("Ran {}", plural(totals.tests, "test", "tests"))
    } else {
        format!("Ran {}", count_tests(totals.tests, totals.failed))
    };
    out.push(Piece {
        key: TESTS,
        depth,
        fold: if totals.failed > 0 {
            Fold::Open
        } else {
            Fold::Closed
        },
        body: RowBody::Tests(TestsHead {
            runner: facts.runner.as_str().into(),
            total: totals.tests,
            passed: totals.passed,
            failed: totals.failed,
            skipped: totals.skipped,
            label: label.into(),
        }),
    });
    for (f, file) in facts.files.iter().enumerate() {
        let failed = file.failed() as u64;
        let key = TESTS + 1 + ((f as u64) << 16);
        out.push(Piece {
            key,
            depth: depth + 1,
            fold: match (file.cases.is_empty(), failed > 0) {
                (true, _) => Fold::None,
                (false, true) => Fold::Open,
                (false, false) => Fold::Closed,
            },
            body: RowBody::TestFile(TestFileRow {
                name: file.file.as_str().into(),
                is_path: file.file.starts_with('/')
                    || matches!(facts.runner.as_str(), "pytest" | "jest" | "vitest"),
                failed: failed > 0,
                summary: count_tests(file.tests.max(file.cases.len() as u64), failed).into(),
                cases: u32::try_from(file.cases.len()).unwrap_or(u32::MAX),
            }),
        });
        for (c, case) in file.cases.iter().enumerate() {
            out.push(Piece {
                key: key + 1 + c as u64,
                depth: depth + 2,
                fold: Fold::None,
                body: RowBody::TestCase(TestCaseRow {
                    name: case.name.as_str().into(),
                    status: match case.status.as_str() {
                        TEST_FAIL => CaseStatus::Fail,
                        TEST_SKIP => CaseStatus::Skip,
                        _ => CaseStatus::Pass,
                    },
                    duration_ms: (case.duration_ms >= SLOW_CASE_MS)
                        .then(|| u64::try_from(case.duration_ms).unwrap_or(0)),
                    message: case_message(case).into(),
                    location: case.location.as_str().into(),
                }),
            });
        }
    }
}

/// Why a case failed, without the location it starts with when the
/// location shows on its own.
fn case_message(case: &ev_protocol::TestCase) -> &str {
    let text = case.message.trim_end();
    let text = match text.strip_prefix(case.location.as_str()) {
        Some(rest) if !case.location.is_empty() => rest.strip_prefix(':').unwrap_or(rest),
        _ => text,
    };
    text.trim_start()
}

#[cfg(test)]
mod tests {
    use ev_protocol::Hunk;

    use super::*;

    #[test]
    fn terminal_counts_a_split_line_once_and_keeps_empty_final_lines() {
        use std::borrow::Cow;

        use super::super::model::ProcessStatus;

        for (text, end, first, hidden, next) in [
            ("x".repeat(1599) + "文", 1599, 1, 3, Some(1)),
            ("x".repeat(1599) + "\ny", 1600, 2, 1, Some(2)),
            ("x".repeat(1600) + "\ny", 1600, 1, 2, Some(2)),
            ("x\n".repeat(12), 23, 12, 0, None),
            ("x\n".repeat(12) + "\n", 23, 12, 0, None),
            ("x\n".repeat(52), 23, 12, 81, Some(13)),
            ("x\n".repeat(52) + "\n", 23, 12, 82, Some(13)),
        ] {
            let surface = Surface {
                status: ProcessStatus::Completed,
                tail: Cow::Borrowed(&text),
                omitted: false,
                originals: false,
                warning: None,
                line: None,
            };
            let body = text.strip_suffix('\n').unwrap_or(&text);
            let mut pieces = Vec::new();
            let lines = terminal(&surface, 1, &mut pieces);
            assert_eq!(lines, body.split('\n').count() as u64);
            let mut chunks = pieces.iter().map(|piece| match &piece.body {
                RowBody::Output(chunk) => chunk,
                _ => panic!("expected terminal output"),
            });
            let preview = chunks.next().unwrap();
            assert_eq!(preview.range, 0..end);
            assert_eq!((preview.lines, preview.remaining), (first, hidden));
            assert_eq!(chunks.next().map(|chunk| chunk.first_line), next);
        }
    }

    #[test]
    fn output_chunk_boundaries_match_a_line_scan() {
        for limit in [PREVIEW_LINES, CHUNK_LINES] {
            let mut text = "x\n".repeat(limit - 1) + &"y".repeat(100);
            let end = text.len();
            assert_eq!(chunk_end(text.as_bytes(), 0, limit), (end, limit));
            text.push('\n');
            assert_eq!(chunk_end(text.as_bytes(), 0, limit), (end, limit));
        }
        for text in [
            String::new(),
            "\n".repeat(200),
            "x".repeat(CAP),
            "é文\r\n".repeat(200),
            format!(
                "{}\n{}\n{}\n",
                "a".repeat(63),
                "b".repeat(64),
                "c".repeat(65)
            )
            .repeat(20),
        ] {
            for from in [0, 1, 63, 64, 65, text.len()] {
                let Some(tail) = text.get(from..) else {
                    continue;
                };
                for limit in [PREVIEW_LINES, CHUNK_LINES] {
                    let mut ends = tail.match_indices('\n').map(|(at, _)| from + at);
                    let expected = match ends.nth(limit - 1) {
                        Some(end) => (end, limit),
                        None => (text.len(), tail.split('\n').count()),
                    };
                    assert_eq!(chunk_end(text.as_bytes(), from, limit), expected);
                }
            }
        }
    }

    fn facts(lines: usize, more: u64) -> DiffFacts {
        DiffFacts {
            hunks: vec![Hunk {
                old_start: 1,
                old_lines: lines as u64,
                new_start: 1,
                new_lines: lines as u64,
                section: String::new(),
                lines: (0..lines).map(|n| format!("+line {n}")).collect(),
            }],
            more,
            ..DiffFacts::default()
        }
    }

    fn chunks(facts: &DiffFacts) -> Vec<DiffChunk> {
        let mut out = Vec::new();
        diff("a.rs", facts, 1, &mut out);
        out.into_iter()
            .map(|p| match p.body {
                RowBody::Diff(d) => d,
                _ => panic!("a diff row"),
            })
            .collect()
    }

    #[test]
    fn a_diff_of_eleven_lines_or_fewer_does_not_fold() {
        // the hunk header counts as a line, as in the old viewer
        assert_eq!(chunks(&facts(10, 0))[0].hidden, 0);
        assert_eq!(chunks(&facts(9, 0))[0].hidden, 0);
    }

    #[test]
    fn a_longer_diff_says_how_many_lines_the_preview_leaves_out() {
        // 11 lines and a header: 12 in all, 10 shown, "Show 2 more lines"
        assert_eq!(chunks(&facts(11, 0))[0].hidden, 2);
        // the note of omitted lines is one more line
        assert_eq!(chunks(&facts(10, 5))[0].hidden, 2);
        assert_eq!(chunks(&facts(9, 5))[0].hidden, 0);
    }

    #[test]
    fn a_diff_cut_in_chunks_counts_all_of_them_in_the_first() {
        let all = chunks(&facts(100, 3));
        let sizes: Vec<usize> = all.iter().map(|c| c.lines.len()).collect();
        assert_eq!(sizes, [40, 40, 21]);
        // 101 lines and the note: 102, less the 10 shown
        let hidden: Vec<u32> = all.iter().map(|c| c.hidden).collect();
        assert_eq!(hidden, [92, 0, 0]);
        let omitted: Vec<u64> = all.iter().map(|c| c.omitted).collect();
        assert_eq!(omitted, [0, 0, 3]);
        // a line's text is read from its own chunk
        let last = &all[2];
        assert_eq!(last.line_text(&last.lines[20]), "line 99");
    }

    #[test]
    fn unrelated_lines_mark_no_words() {
        assert_eq!(changed("let a = 1;", "let a = 22;"), Some((8..9, 8..10)));
        assert_eq!(changed("alpha", "omega"), None);
        assert_eq!(changed("\u{e9}1", "\u{e9}2"), Some((2..3, 2..3)));
    }

    #[test]
    fn word_similarity_counts_characters() {
        // two shared characters of five are enough, though only two bytes of eleven.
        assert_eq!(
            changed("a\u{65e5}\u{65e5}\u{65e5}c", "a\u{6708}\u{6708}\u{6708}c"),
            Some((1..10, 1..10))
        );
        // two shared characters of nine are not, though six bytes of thirteen.
        assert_eq!(
            changed("\u{65e5}\u{65e5}x", "\u{65e5}\u{65e5}yyyyyyy"),
            None
        );
    }

    #[test]
    fn a_pair_of_changed_lines_marks_its_words() {
        let facts = DiffFacts {
            hunks: vec![Hunk {
                old_start: 3,
                old_lines: 3,
                new_start: 3,
                new_lines: 3,
                section: String::new(),
                lines: vec![" x".into(), "-let a = 1;".into(), "+let a = 2;".into()],
            }],
            ..DiffFacts::default()
        };
        let chunk = &chunks(&facts)[0];
        // header, context, removed, added
        assert_eq!(chunk.mark_of(0), None);
        assert_eq!(chunk.mark_of(1), None);
        assert_eq!(chunk.mark_of(2), Some(&(8..9)));
        assert_eq!(chunk.mark_of(3), Some(&(8..9)));
    }

    #[test]
    fn lines_pair_in_order_and_the_extra_ones_stay_unmarked() {
        let facts = DiffFacts {
            hunks: vec![Hunk {
                old_start: 1,
                old_lines: 3,
                new_start: 1,
                new_lines: 1,
                section: String::new(),
                lines: vec![
                    "-a = 1;".into(),
                    "-b = 1;".into(),
                    "-c = 1;".into(),
                    "+a = 2;".into(),
                ],
            }],
            ..DiffFacts::default()
        };
        let chunk = &chunks(&facts)[0];
        let marked: Vec<usize> = (0..chunk.lines.len())
            .filter(|&i| chunk.mark_of(i).is_some())
            .collect();
        assert_eq!(marked, [1, 4]);
    }

    #[test]
    fn a_change_that_crosses_a_chunk_boundary_still_pairs() {
        // header + 39 context lines fill a chunk; the pair starts in it
        // and ends in the next
        let mut lines: Vec<String> = (0..38).map(|n| format!(" c{n}")).collect();
        lines.push("-let a = 1;".into());
        lines.push("+let a = 2;".into());
        let facts = DiffFacts {
            hunks: vec![Hunk {
                old_start: 1,
                old_lines: 39,
                new_start: 1,
                new_lines: 39,
                section: String::new(),
                lines,
            }],
            ..DiffFacts::default()
        };
        let all = chunks(&facts);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].mark_of(39), Some(&(8..9)));
        assert_eq!(all[1].mark_of(0), Some(&(8..9)));
    }

    #[test]
    fn marks_are_bytes_of_the_text_whatever_a_tab_counts() {
        // compared as four spaces, shown as the byte of the tab
        let (old, new) = ("\tx = 1;", "\tx = 22;");
        let facts = DiffFacts {
            hunks: vec![Hunk {
                old_start: 1,
                old_lines: 1,
                new_start: 1,
                new_lines: 1,
                section: String::new(),
                lines: vec![format!("-{old}"), format!("+{new}")],
            }],
            ..DiffFacts::default()
        };
        let chunk = &chunks(&facts)[0];
        assert_eq!(chunk.mark_of(1), Some(&(5..6)));
        assert_eq!(chunk.mark_of(2), Some(&(5..7)));
    }

    #[test]
    fn expanded_diff_ranges_map_back_to_original_bytes() {
        let text = "\té\t\tab";
        // Tab padding belongs to its tab; multibyte text keeps its bytes.
        let (starts, ends) = (
            [0, 0, 0, 0, 1, 3, 3, 3, 3, 4, 4, 4, 4, 5, 6, 7],
            [0, 1, 1, 1, 1, 3, 4, 4, 4, 4, 5, 5, 5, 5, 6, 7],
        );
        let expanded = expand_tabs(text);
        let boundaries = || (0..=expanded.len()).filter(|&at| expanded.is_char_boundary(at));
        for (a, from) in boundaries().enumerate() {
            for (b, to) in boundaries().enumerate().skip(a) {
                assert_eq!(raw_range(text, from..to), starts[a]..ends[b]);
            }
        }
        assert_eq!(raw_range("é界", 2..5), 2..5);
    }

    #[test]
    fn a_replacement_keeps_the_lines_both_texts_share() {
        let mut out = Vec::new();
        replacement_diff("a", "a\nb\nc\nd", "a\nB\nc\nd\ne", 1, &mut out);
        let RowBody::Diff(d) = &out[0].body else {
            panic!("a diff");
        };
        let shown: Vec<(DiffKind, &str)> =
            d.lines.iter().map(|l| (l.kind, d.line_text(l))).collect();
        assert_eq!(
            shown,
            [
                (DiffKind::Context, "a"),
                (DiffKind::Removed, "b"),
                (DiffKind::Added, "B"),
                (DiffKind::Context, "c"),
                (DiffKind::Context, "d"),
                (DiffKind::Added, "e"),
            ]
        );
    }
}
