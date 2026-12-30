//! The pieces of a Markdown or plain-text message that do not need the
//! parser: the block rows' shape, cutting a long text into rows of at most
//! 40 lines, and the plain text of a user message.

#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
// row counts, byte offsets and line numbers of one row or one turn fit in
// 32 bits: a transcript string is far smaller than 4 GiB.

use std::sync::{Arc, OnceLock};

use super::model::{BlockKind, Role, Span, TextBlock};

/// The line limit for rows of splittable text.
pub const MAX_LINES: usize = 40;

/// A top-level block: where it starts in the source, and the index of its
/// first row.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Top {
    pub start: usize,
    pub first: usize,
}

/// The rows of one text.
#[derive(Debug, Default)]
pub struct Parsed {
    pub blocks: Vec<TextBlock>,
    pub tops: Vec<Top>,
}

/// An empty list of spans, shared.
pub fn no_spans() -> Arc<[Span]> {
    static EMPTY: OnceLock<Arc<[Span]>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::from(Vec::new())))
}

fn spans(list: Vec<Span>) -> Arc<[Span]> {
    if list.is_empty() {
        no_spans()
    } else {
        list.into()
    }
}

pub(super) fn block(
    role: Role,
    kind: BlockKind,
    indent: u8,
    text: &str,
    list: Vec<Span>,
) -> TextBlock {
    TextBlock {
        role,
        kind,
        indent,
        blank_lines_before: 0,
        spans: spans(list),
        text: text.into(),
        live: false,
        interrupted: false,
        from_voice: false,
        opens: false,
        message_offset: 0,
        journal_seq: None,
    }
}

/// The one row of a message of one line (no line break), or `None` when
/// it is blank: what [`plain`] makes of it, without its two lists.
pub fn plain_line(src: &str, role: Role) -> Option<TextBlock> {
    debug_assert!(!src.contains('\n'));
    let line = src.strip_suffix('\r').unwrap_or(src);
    if line.trim_ascii().is_empty() && line.trim().is_empty() {
        return None;
    }
    Some(block(role, BlockKind::Paragraph, 0, line, Vec::new()))
}

/// The rows of a user message: plain text, paragraphs split at blank
/// lines, single newlines kept.
pub fn plain(src: &str, role: Role) -> Parsed {
    let mut out = Parsed::default();
    let mut para = String::new();
    let mut start = 0usize;
    let mut offset = 0usize;
    let mut blank_lines = 0u32;
    let flush = |para: &mut String, start: usize, blank_lines: &mut u32, out: &mut Parsed| {
        if !para.is_empty() {
            let first = out.blocks.len();
            out.tops.push(Top { start, first });
            split_into(
                &mut out.blocks,
                role,
                BlockKind::Paragraph,
                0,
                para,
                Vec::new(),
            );
            if role == Role::User && first > 0 {
                out.blocks[first].blank_lines_before = *blank_lines;
            }
            *blank_lines = 0;
            para.clear();
        }
    };
    for line in src.split('\n') {
        let at = offset;
        offset += line.len() + 1;
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.trim_ascii().is_empty() && line.trim().is_empty() {
            flush(&mut para, start, &mut blank_lines, &mut out);
            blank_lines = blank_lines.saturating_add(1);
            continue;
        }
        if para.is_empty() {
            start = at;
        } else {
            para.push('\n');
        }
        para.push_str(line);
    }
    flush(&mut para, start, &mut blank_lines, &mut out);
    out
}

/// Pushes a text block, cut into pieces of at most 40 lines.
pub(super) fn split_into(
    out: &mut Vec<TextBlock>,
    role: Role,
    kind: BlockKind,
    indent: u8,
    text: &str,
    list: Vec<Span>,
) {
    let lines = text.bytes().filter(|&b| b == b'\n').count() + 1;
    let splittable = matches!(
        kind,
        BlockKind::Paragraph | BlockKind::ListItem { .. } | BlockKind::Quote { .. }
    );
    if lines <= MAX_LINES || !splittable {
        out.push(block(role, kind, indent, text, list));
        return;
    }
    let mut kind = kind;
    let mut indent = indent;
    let mut from = 0usize;
    while from < text.len() {
        // the end of the 40th line from here, or of the text.
        let mut end = from;
        let mut seen = 0;
        while seen < MAX_LINES {
            if let Some(at) = text[end..].find('\n') {
                seen += 1;
                end += if seen == MAX_LINES { at } else { at + 1 };
            } else {
                end = text.len();
                break;
            }
        }
        let piece: Vec<Span> = list
            .iter()
            .filter(|s| (s.range.start as usize) < end && (s.range.end as usize) > from)
            .map(|s| Span {
                range: (s.range.start as usize).max(from) as u32 - from as u32
                    ..(s.range.end as usize).min(end) as u32 - from as u32,
                style: s.style,
                link: s.link.clone(),
                target: s.target.clone(),
            })
            .collect();
        out.push(block(role, kind.clone(), indent, &text[from..end], piece));
        if let BlockKind::ListItem { level, .. } = kind {
            kind = BlockKind::Paragraph;
            indent = level + 1;
        }
        from = end + 1;
    }
}
