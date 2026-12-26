//! Markdown blocks: the messages, answers and thinking of a session.
//!
//! One row is one block (see `ev_live::row::model::TextBlock`): a
//! paragraph, a heading, up to 40 lines of code, a list item, a quote
//! line, a table row, a rule, an image or a diagram. Inline spans become
//! style runs over the block's text (bold and italic pick another font,
//! inline code uses the monospace font on a tinted run background,
//! strikethrough and links decorate; a link is underlined in the link
//! color and its glyphs carry a hit region with the span's index, which
//! the feed view turns back into the URL).
//!
//! Blocks that continue each other draw seamlessly because each painter
//! knows its neighbors: the chunks of a code block join (the first has
//! the language label and rounded top corners, the last the rounded
//! bottom), and the blocks of a user's message share one bubble.
//!
//! **Tables.** A table row is painted by `table.rs`.

use std::ops::Range;

use ev_draw::color::Paint;
use ev_draw::geom::{Point, Rect};
use ev_draw::text::{Align as TextAlign, StyleRun, TextStyle};
use ev_edit::{highlight::Span as SyntaxSpan, palette::role_slot};
use ev_live::RowBody;
use ev_live::row::model::{BlockKind, Role, Span, SpanStyle, TextBlock};
use ev_ui::slot;

use super::message::lines_end;
use super::{Canvas, LABEL, Placed, lined, lines_guess, tint};
use super::{table, visual};
use crate::feed::clip::ClipKind;
use crate::feed::copy::{CODE_ACTION_INSET, CODE_ACTION_SIZE, CODE_HEADER, code_head};
use crate::feed::hit::Hit;
use crate::feed::model::{Before, FeedRow, Next};
use crate::feed::search::Found;
use crate::icons::Icon;
use crate::text::run;
use crate::theme::{CODE_LINE, Styles, role, slots, space};

/// A prompt's bubble sits at the column's right edge, as the iOS app's
/// `MessageBubble` does: 14 inside it left and right, 10 above its first
/// line and below its last, corners of 20, and at least 48 of the column
/// left free beside it.
const BUBBLE_PAD: f32 = 14.0;
pub(super) const BUBBLE_PAD_Y: f32 = 10.0;
const BUBBLE_SPACER: f32 = 48.0;
const BUBBLE_RADIUS: f32 = 20.0;
/// The waveform of a bubble whose words were spoken, and the space after
/// it: the words of every line stand beside it.
const SPOKEN_MARK: f32 = 13.0;
const SPOKEN_INSET: f32 = SPOKEN_MARK + space::S8;
/// Between two blocks of one message: the 12 between paragraphs, as 8
/// below the first block and 4 above the second.
const JOIN_BELOW: f32 = space::S8;
const JOIN_ABOVE: f32 = space::S4;

/// The widest a prompt's bubble gets in a column `width` wide.
fn bubble_reach(width: f32) -> f32 {
    (width - BUBBLE_SPACER).max(width * 0.6)
}
/// Indentation of a nested list item: one level.
const LIST_INDENT: f32 = super::LEVEL;
/// The width of a list marker's column: the marker hangs in the gutter.
const MARKER: f32 = super::LEVEL;
/// The width of a quote's bar, and of the space after it.
const QUOTE_BAR: f32 = 2.0;
const QUOTE_PAD: f32 = 12.0;
/// Space inside a code block, above and below its text, and beside it.
const CODE_PAD_Y: f32 = 8.0;
const CODE_PAD_X: f32 = crate::theme::bleed::READING;
const CODE_ACTION_RAIL: f32 = CODE_ACTION_SIZE + CODE_ACTION_INSET;

fn block_top(row: &FeedRow, user: bool) -> f32 {
    if !user {
        0.0
    } else if row.prev_user() {
        JOIN_ABOVE
    } else {
        BUBBLE_PAD_Y
    }
}

/// Recover a standalone prompt bubble's top from its first text.
pub(super) fn prompt_bubble_top(text_y: f32) -> f32 {
    text_y - BUBBLE_PAD_Y
}

/// The height of the control that opens or closes a cut message.
const CONTROL: f32 = 24.0;

/// How far the chip of inline code reaches past its glyphs. The space
/// beside it is under 4 points, so more closes it to the next word.
const CHIP_REACH: f32 = 1.0;

/// The style of a span over `base`.
pub fn span_style(st: &Styles, base: TextStyle, style: SpanStyle) -> TextStyle {
    let mut s = base;
    if style.has(SpanStyle::CODE) {
        s.font = if base.font == st.fonts.bold {
            st.fonts.mono_bold
        } else {
            st.fonts.mono
        };
        // the old viewer sets code at its surroundings' size; the fill is
        // drawn by `inline`, which can give it its own height and corners
    } else {
        let bold = style.has(SpanStyle::BOLD)
            || base.font == st.fonts.bold
            || base.font == st.fonts.bold_italic;
        let italic = style.has(SpanStyle::ITALIC) || base.font == st.fonts.italic;
        s.font = match (bold, italic) {
            (true, true) => st.fonts.bold_italic,
            (true, false) => st.fonts.bold,
            (false, true) => st.fonts.italic,
            (false, false) => base.font,
        };
    }
    if style.has(SpanStyle::STRIKE) {
        s.strike = true;
    }
    if style.has(SpanStyle::LINK) {
        s.underline = true;
        s.paint = Paint::indexed(slots::LINK);
    }
    s
}

/// Style runs over the bytes `range` of `text`, which the spans style.
pub fn runs(
    st: &Styles,
    base: TextStyle,
    text: &str,
    spans: &[Span],
    range: Range<usize>,
) -> Vec<StyleRun> {
    let mut out = Vec::with_capacity(spans.len() * 2 + 1);
    let mut at = range.start;
    let piece = |from: usize, to: usize| u32::try_from(to - from).unwrap_or(u32::MAX);
    for span in spans {
        let start = (span.range.start as usize).max(at);
        let end = (span.range.end as usize).min(range.end);
        if start >= end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            continue;
        }
        if start > at {
            out.push(StyleRun {
                len: piece(at, start),
                style: base,
            });
        }
        out.push(StyleRun {
            len: piece(start, end),
            style: span_style(st, base, span.style),
        });
        at = end;
    }
    if at < range.end {
        out.push(StyleRun {
            len: piece(at, range.end),
            style: base,
        });
    }
    out
}

/// Puts the bytes `range` of `block`'s text at `at`, wrapped to `wrap`,
/// with a hit region over each link; returns the height.
pub(super) fn inline(
    c: &mut Canvas,
    block: &TextBlock,
    base: TextStyle,
    range: Range<usize>,
    at: Point,
    wrap: f32,
    align: TextAlign,
) -> f32 {
    inline_in(c, block, base, range, (at, wrap, align), None, false).0
}

/// [`inline`] for a block whose text lost its code delimiters: `ticks`
/// maps search matches from the source's offsets to the shown ones.
fn inline_in(
    c: &mut Canvas,
    block: &TextBlock,
    base: TextStyle,
    range: Range<usize>,
    (at, wrap, align): (Point, f32, TextAlign),
    ticks: Option<&Ticks>,
    hug: bool,
) -> (f32, f32, usize) {
    let text = &block.text[range.clone()];
    if text.is_empty() {
        return (0.0, 0.0, 0);
    }
    let mut runs = runs(&c.st, base, &block.text, &block.spans, range.clone());
    if let Some(found) = c.row.found() {
        runs = match ticks {
            Some(ticks) => super::mark_ranges(runs, range.start, &ticks.matches(found)),
            None => super::mark(runs, range.start, found),
        };
    }
    let shaped = c.shape(text, &runs);
    let mut at = at;
    if hug {
        // a text that fits on one line ends at the wrap's right edge
        let natural = shaped.width();
        if natural <= wrap {
            at.x += wrap - natural;
        }
    }
    let placed = c.put_shaped(shaped, at, Some(wrap), Some(align));
    c.cx.builder
        .select_last_text(u32::try_from(range.start).unwrap_or(u32::MAX));
    let mut rects = Vec::new();
    for (index, span) in block.spans.iter().enumerate() {
        if span.style.has(SpanStyle::CODE) {
            code_fill(c, &placed, span, &range, (at, base.size));
        }
        if span.link.is_none() {
            continue;
        }
        let start = (span.range.start as usize).max(range.start);
        let end = (span.range.end as usize).min(range.end);
        if start >= end {
            continue;
        }
        rects.clear();
        let local = u32::try_from(start - range.start).unwrap_or(0)
            ..u32::try_from(end - range.start).unwrap_or(0);
        placed.lines.selection(&placed.shaped, local, &mut rects);
        let id = u32::try_from(index).unwrap_or(u32::MAX);
        for rect in &rects {
            c.hit(
                Rect::new(at.x + rect.x, at.y + rect.y, rect.w, rect.h),
                Hit::Link(id),
            );
        }
    }
    (placed.height, placed.lines.size.w, placed.lines.lines.len())
}

/// The fill behind an inline code span, as the old viewer draws it: the
/// text color at 7 percent, 1.3 times the font size tall, centered on the
/// line, reaching [`CHIP_REACH`] past the glyphs on each side (the glyphs
/// do not move), with 3 point corners.
fn code_fill(
    c: &mut Canvas,
    placed: &Placed,
    span: &Span,
    range: &Range<usize>,
    (at, size): (Point, f32),
) {
    let start = (span.range.start as usize).max(range.start);
    let end = (span.range.end as usize).min(range.end);
    if start >= end {
        return;
    }
    let local = u32::try_from(start - range.start).unwrap_or(0)
        ..u32::try_from(end - range.start).unwrap_or(0);
    let tall = size * 1.3;
    for line in &placed.lines.lines {
        let Some(mut rect) = line.selection(&placed.shaped, local.clone()) else {
            continue;
        };
        // not under the space a wrapped line ends with
        rect.w = rect.w.min(line.left + line.width - rect.x);
        if rect.w <= 0.0 {
            continue;
        }
        let middle = at.y + rect.y + rect.h / 2.0;
        let fill = Rect::new(
            at.x + rect.x - CHIP_REACH,
            middle - tall / 2.0,
            rect.w + 2.0 * CHIP_REACH,
            tall,
        );
        c.quad_over(fill, slots::CODE_TINT, 3.0);
    }
}

/// A prompt's text without the backticks around its code spans: the old
/// viewer sets a prompt's code spans as code and leaves the rest of the
/// text as typed.
struct Ticks {
    text: String,
    spans: Vec<Span>,
    /// `(offset in the source, bytes of delimiters before it)`, by offset.
    cuts: Vec<(u32, u32)>,
}

impl Ticks {
    /// The spans of `src`, or `None` when it has no matched backticks.
    fn new(src: &str) -> Option<Self> {
        if !src.contains('`') {
            return None;
        }
        let bytes = src.as_bytes();
        let run = |from: usize| bytes[from..].iter().take_while(|b| **b == b'`').count();
        let mut out = Self {
            text: String::with_capacity(src.len()),
            spans: Vec::new(),
            cuts: Vec::new(),
        };
        let (mut at, mut copied, mut removed) = (0, 0, 0u32);
        while at < bytes.len() {
            if bytes[at] != b'`' {
                at += 1;
                continue;
            }
            let n = run(at);
            // the next run of exactly as many backticks closes the span
            let mut close = at + n;
            let found = loop {
                match bytes[close..].iter().position(|b| *b == b'`') {
                    None => break None,
                    Some(skip) => {
                        let start = close + skip;
                        let len = run(start);
                        if len == n {
                            break Some(start);
                        }
                        close = start + len;
                    }
                }
            };
            let Some(close) = found else {
                at += n;
                continue;
            };
            let mut inner = at + n..close;
            let body = &src[inner.clone()];
            // one space on each side goes, unless the span is only spaces
            if body.len() >= 2
                && body.starts_with([' ', '\n'])
                && body.ends_with([' ', '\n'])
                && !body.trim_matches([' ', '\n']).is_empty()
            {
                inner = inner.start + 1..inner.end - 1;
            }
            out.text.push_str(&src[copied..at]);
            let skipped = u32::try_from(inner.start - at).unwrap_or(0);
            removed += skipped;
            out.cuts
                .push((u32::try_from(inner.start).unwrap_or(0), removed));
            let from = out.text.len();
            out.text.extend(
                src[inner.clone()]
                    .chars()
                    .map(|c| if c == '\n' { ' ' } else { c }),
            );
            out.spans.push(Span {
                range: u32::try_from(from).unwrap_or(0)..u32::try_from(out.text.len()).unwrap_or(0),
                style: SpanStyle(SpanStyle::CODE),
                link: None,
                target: None,
            });
            removed += u32::try_from(close + n - inner.end).unwrap_or(0);
            out.cuts
                .push((u32::try_from(close + n).unwrap_or(0), removed));
            copied = close + n;
            at = close + n;
        }
        if out.spans.is_empty() {
            return None;
        }
        out.text.push_str(&src[copied..]);
        Some(out)
    }

    /// The shown offset of the source's `at`.
    fn shown(&self, at: u32) -> u32 {
        let before = self.cuts.partition_point(|(from, _)| *from <= at);
        at - before.checked_sub(1).map_or(0, |n| self.cuts[n].1)
    }

    /// The matches of `found`, at the shown offsets.
    fn matches(&self, found: &Found) -> Vec<(Range<u32>, bool)> {
        found
            .ranges()
            .map(|(r, current)| (self.shown(r.start)..self.shown(r.end), current))
            .collect()
    }
}

/// The text style a role reads in.
fn activity_inset(role: Role) -> f32 {
    if matches!(role, Role::Note | Role::Voice) {
        super::LEVEL
    } else {
        0.0
    }
}

fn base_style(st: &Styles, role: Role) -> TextStyle {
    match role {
        Role::User | Role::Said => st.bubble,
        Role::Answer => st.prose,
        Role::Thinking | Role::Voice => st.thought,
        Role::Note => super::activity_text(st, slot::TEXT),
    }
}

/// Whether a block sits in a bubble at the right, as the person's words do.
fn in_bubble(b: &TextBlock) -> bool {
    matches!(b.role, Role::User | Role::Said)
}

/// The room a bubble's waveform takes, when its words were spoken.
fn spoken_inset(b: &TextBlock) -> f32 {
    if b.role == Role::Said || b.from_voice {
        SPOKEN_INSET
    } else {
        0.0
    }
}

/// A block's height from its bytes, without shaping.
pub fn estimate(
    (st, pictures): (&Styles, &crate::pictures::Pictures),
    row: &FeedRow,
    b: &TextBlock,
    width: f32,
    preview_width: Option<f32>,
) -> f32 {
    let user = in_bubble(b);
    let w = (if user {
        bubble_reach(width) - 2.0 * BUBBLE_PAD
    } else {
        width
    })
    .max(60.0);
    let w = w - activity_inset(b.role) - spoken_inset(b);
    let body = base_style(st, b.role);
    let per = body.size * 0.52;
    let line = body.line_height;
    let tail = if b.interrupted { LABEL } else { 0.0 };
    let control = if control(row).is_some() { CONTROL } else { 0.0 };
    let h = match &b.kind {
        BlockKind::Paragraph => {
            lines_guess(
                &b.text[..shown_end(row, b)],
                w - f32::from(b.indent) * LIST_INDENT,
                per,
            ) * line
        }
        BlockKind::Heading(level) => heading_metrics(body.size, body.line_height, *level).1,
        BlockKind::Code { lang, first_line }
            if visual::is_svg(lang) && *first_line == 1 && row.next() != Next::CodeMore =>
        {
            if row.source() {
                36.0 + lines_guess(&b.text, w - CODE_PAD_X, 7.2) * CODE_LINE
            } else {
                visual::estimate_svg(b, w, preview_width)
            }
        }
        BlockKind::Code { first_line, .. } => {
            let rail = if code_head(row.body()) {
                CODE_ACTION_RAIL
            } else {
                0.0
            };
            let lines = lines_guess(&b.text, w - CODE_PAD_X - rail, 7.2);
            lines * CODE_LINE
                + if *first_line == 1 {
                    2.0 * CODE_PAD_Y
                } else {
                    0.0
                }
        }
        BlockKind::ListItem { level, .. } => {
            let room = w - f32::from(*level) * LIST_INDENT - MARKER;
            lines_guess(&b.text, room, per) * line
        }
        BlockKind::Quote { .. } => lines_guess(&b.text, w - QUOTE_BAR - QUOTE_PAD, per) * line,
        BlockKind::TableRow { cells, shape, .. } => table::estimate(cells, shape, w),
        BlockKind::Rule => 1.0,
        BlockKind::Image { .. } => lines_guess(&b.text, w, per) * line,
        BlockKind::Diagram { .. } if row.source() => {
            let lines = b.text.lines().count().min(visual::SOURCE_LINES) as f32;
            36.0 + lines * CODE_LINE
        }
        BlockKind::Diagram { .. } => visual::estimate_mermaid(pictures, b, w, preview_width),
    };
    // a user's bubble: padding at its two ends, half of the gap between
    // its rows
    let ends = if user {
        let top = if row.prev_user() {
            JOIN_ABOVE
        } else {
            BUBBLE_PAD_Y
        };
        let bottom = if row.next() == Next::User {
            JOIN_BELOW
        } else {
            BUBBLE_PAD_Y
        };
        top + bottom
    } else {
        0.0
    };
    h + tail + ends + control
}

/// The bytes of the block that a closed cut row shows: a prompt's first
/// lines. Every other row shows all of its text.
fn shown_end(row: &FeedRow, b: &TextBlock) -> usize {
    match row.clip() {
        Some(clip) if !row.open() => match clip.kind {
            ClipKind::Cut { lines, .. } if lines != u32::MAX => lines_end(&b.text, lines),
            _ => b.text.len(),
        },
        _ => b.text.len(),
    }
}

/// The same logical text and byte coordinates used by the selectable painter.
pub(crate) fn append_selected(
    row: &FeedRow,
    previous: Option<&FeedRow>,
    bytes: Range<u32>,
    displayed: bool,
    document: bool,
    out: &mut String,
) -> bool {
    if let Some(previous) = previous {
        // a process preview can end in the middle of a line
        let joined_output = matches!((previous.body(), row.body()),
            (RowBody::Output(a), RowBody::Output(b))
                if a.range.end == b.range.start
                    && (std::sync::Arc::ptr_eq(&a.source, &b.source)
                        || b.more && b.source.get(a.range.start as usize..a.range.end as usize)
                            == Some(a.text())));
        if !joined_output {
            out.push('\n');
        }
    }
    let text = match row.body() {
        RowBody::Output(chunk)
            if !matches!(
                chunk.kind,
                ev_live::row::OutputKind::Omitted | ev_live::row::OutputKind::Truncated
            ) =>
        {
            chunk.text()
        }
        RowBody::Text(block) => match &block.kind {
            BlockKind::Paragraph => {
                let text = &block.text[..shown_end(row, block)];
                if in_bubble(block)
                    && let Some(ticks) = Ticks::new(text)
                {
                    return append_slice(&ticks.text, bytes, out);
                }
                text
            }
            BlockKind::Heading(_) | BlockKind::ListItem { .. } | BlockKind::Quote { .. } => {
                &block.text
            }
            BlockKind::Code { lang, first_line }
                if visual::is_svg(lang) && *first_line == 1 && row.next() != Next::CodeMore =>
            {
                if !row.source() && !displayed {
                    return false;
                }
                visual::source_excerpt(&block.text, document)
            }
            BlockKind::Code { .. } => &block.text,
            BlockKind::Diagram { .. } if row.source() || displayed => {
                visual::source_excerpt(&block.text, document)
            }
            BlockKind::TableRow { cells, .. } => {
                // an empty cell has no bytes to select: a whole row has
                // all its columns, a part those between its words
                let whole = bytes.start == 0 && bytes.end as usize >= block.text.len();
                let part = |cell: &Range<u32>| bytes.start.max(cell.start)..bytes.end.min(cell.end);
                let taken = |cell: &Range<u32>| whole || !part(cell).is_empty();
                if let Some(first) = cells.iter().position(taken)
                    && let Some(last) = cells.iter().rposition(taken)
                {
                    for (n, cell) in cells[first..=last].iter().enumerate() {
                        if n > 0 {
                            out.push('\t');
                        }
                        append_slice(&block.text, part(cell), out);
                    }
                }
                return true;
            }
            _ => return false,
        },
        _ => return false,
    };
    append_slice(text, bytes, out)
}

fn append_slice(text: &str, bytes: Range<u32>, out: &mut String) -> bool {
    let range = bytes.start as usize..(bytes.end as usize).min(text.len());
    let Some(selected) = text.get(range) else {
        return false;
    };
    out.push_str(selected);
    true
}

/// The words of the control a row of a cut message carries, if it does:
/// "Show more (N lines)" or "View more" under the cut row while it is
/// closed, "Show less" or "View less" under the last row while it is
/// open.
pub fn control(row: &FeedRow) -> Option<String> {
    let clip = row.clip()?;
    let prompt = matches!(row.body(), RowBody::Text(b) if b.role == Role::User);
    match clip.kind {
        ClipKind::Cut { hidden, .. } if !row.open() => Some(if prompt {
            format!("Show more ({hidden} lines)")
        } else {
            "View more".to_owned()
        }),
        _ if row.open() && clip.last => {
            Some(if prompt { "Show less" } else { "View less" }.to_owned())
        }
        _ => None,
    }
}

/// Paints one block; returns the row's height.
pub(super) fn block(c: &mut Canvas, b: &TextBlock, syntax: &[SyntaxSpan]) -> f32 {
    let st = c.st;
    let mark = c.mark();
    let bubble = in_bubble(b);
    let (first, last) = (!c.row.prev_user(), c.row.next() != Next::User);
    let inset = if bubble { BUBBLE_PAD } else { 0.0 };
    let reach = if bubble { bubble_reach(c.w) } else { c.w };
    // a bubble ends at the column's right edge; its text starts one pad
    // inside it
    let left = if bubble { c.right() - reach } else { c.left };
    let gutter = activity_inset(b.role) + spoken_inset(b);
    let (x, w) = (left + inset + gutter, reach - 2.0 * inset - gutter);
    let mut base = base_style(&st, b.role);
    if b.live && matches!(b.role, Role::Said | Role::Voice) {
        // words still being heard settle into their ink
        base = tint(base, slots::FAINT);
    }
    let top_edge = 0.0;
    // the old viewer keeps a prompt's blank line as a line of its own,
    // which the two rows share between them
    let top_pad = block_top(c.row, bubble);
    let bottom_pad = if bubble {
        if last { BUBBLE_PAD_Y } else { JOIN_BELOW }
    } else {
        0.0
    };
    let y = top_edge + top_pad;
    let control = control(c.row);
    let mut body = Body {
        x,
        w,
        y,
        bubble,
        hug: bubble && first && last && control.is_none(),
        end: shown_end(c.row, b),
        fit: None,
    };
    let used = match &b.kind {
        BlockKind::Paragraph => paragraph(c, b, base, &mut body),
        BlockKind::Heading(level) => heading(c, b, base, *level, &mut body),
        BlockKind::Code { lang, first_line }
            if visual::is_svg(lang) && *first_line == 1 && c.row.next() != Next::CodeMore =>
        {
            visual::svg_picture(c, b, (body.x, body.y, body.w))
        }
        BlockKind::Code { first_line, .. } => code(c, b, *first_line, &mut body, syntax),
        BlockKind::ListItem {
            ordered,
            task,
            level,
        } => list_item(c, b, base, (*ordered, *task, *level), &mut body),
        BlockKind::Quote { level } => quote(c, b, base, *level, &mut body),
        BlockKind::TableRow {
            header,
            cells,
            aligns,
            shape,
        } => table::row(
            c,
            b,
            base,
            (*header, cells, aligns, shape),
            (body.x, body.w, body.y),
        ),
        BlockKind::Rule => rule(c, &body),
        BlockKind::Image { .. } => image(c, b, &body),
        BlockKind::Diagram { .. } => visual::mermaid(c, b, (body.x, body.y, body.w)),
    };
    // the block's padding is not trailing if the row paints across or below it
    if bubble || b.interrupted || control.is_some() {
        c.painted_end = None;
    }
    let mut used = used;
    if let Some(words) = control {
        // the control sits under the text, inside the bubble
        let at = y + used + 2.0;
        let width = c.width(&words, tint(st.small, slots::LINK)) + 8.0;
        c.label(&words, tint(st.small, slots::LINK), x, at + 2.0);
        c.hit(
            Rect::new(x - 4.0, at, width + 4.0, CONTROL - 2.0),
            Hit::Clip,
        );
        used += CONTROL;
    }
    let mut bottom = y + used + bottom_pad;
    if bubble {
        // the bubble ends where the row does, on a device pixel
        bottom = c.snap(bottom);
    }
    if b.interrupted {
        let runs = [
            run("\u{25A0} ", lined(st.faint, LABEL)),
            run("Interrupted", lined(st.small, LABEL)),
        ];
        c.put_runs(
            ("\u{25A0} Interrupted", &runs),
            Point::new(x, bottom + 2.0),
            None,
            None,
        );
        bottom += LABEL + 4.0;
    }
    if bubble {
        // a bubble of one line hugs it; a wrapped or stacked one takes
        // the whole reach, as the old flex box does
        let width = match body.fit {
            Some((natural, 1)) if body.hug => (natural + 2.0 * inset + gutter).min(reach),
            _ => reach,
        };
        let rect = Rect::new(c.right() - width, top_edge, width, bottom - top_edge);
        if b.role == Role::Said {
            c.outline_under(mark, rect, slots::LINE_STRONG, BUBBLE_RADIUS);
        } else {
            c.block_bg_under(mark, rect, slots::BUBBLE, BUBBLE_RADIUS, (first, last));
        }
        if first && spoken_inset(b) > 0.0 {
            spoken_mark(c, slot::TEXT_DIM, (rect.x + inset, y), base.line_height);
        }
        // a standalone prompt paragraph starts its first text one pad
        // below the bubble top and paints the background to the row end
        c.plain_prompt_bubble = b.role == Role::User
            && body.hug
            && !b.interrupted
            && body.fit.is_some_and(|(_, lines)| lines > 0);
    } else if b.role == Role::Voice {
        spoken_mark(c, slot::ACCENT, (c.left, y), base.line_height);
        if let Some(end) = &mut c.painted_end {
            *end = end.max(y + f32::midpoint(base.line_height, SPOKEN_MARK));
        }
    } else if b.role == Role::Note && b.opens && c.row.before() != Before::CommentaryHead {
        c.gutter_kind(
            Icon::MessageSquareText,
            slots::FAINT,
            c.left,
            (y, base.line_height),
        );
        if let Some(end) = &mut c.painted_end {
            *end = end.max(y + f32::midpoint(base.line_height, super::GUTTER_KIND));
        }
    }
    c.flush();
    bottom
}

/// The waveform before spoken words, centered on their first line.
fn spoken_mark(c: &mut Canvas, ink: u8, (x, y): (f32, f32), line: f32) {
    let at = Point::new(x, y + (line - SPOKEN_MARK) / 2.0);
    c.icon(Icon::Waveform, at, SPOKEN_MARK, ink);
}

/// Where a block goes: its left edge and width, its top, and whether it
/// sits in a bubble (which tints, so blocks do not).
struct Body {
    x: f32,
    w: f32,
    y: f32,
    bubble: bool,
    /// Whether a paragraph that fits on one line moves to the right edge
    /// of its room: the only block of a prompt, whose bubble hugs it.
    hug: bool,
    /// The bytes of a paragraph that show: a cut prompt shows its first
    /// lines.
    end: usize,
    /// The widest line a paragraph laid out and how many lines it took.
    fit: Option<(f32, usize)>,
}

fn paragraph(c: &mut Canvas, b: &TextBlock, base: TextStyle, body: &mut Body) -> f32 {
    let indent = f32::from(b.indent) * LIST_INDENT;
    let at = Point::new(body.x + indent, body.y);
    let place = (at, body.w - indent, TextAlign::Start);
    let ticks = if body.bubble {
        Ticks::new(&b.text[..body.end])
    } else {
        None
    };
    let (h, natural, lines) = if let Some(ticks) = ticks {
        let shown = TextBlock {
            text: ticks.text.as_str().into(),
            spans: ticks.spans.as_slice().into(),
            ..b.clone()
        };
        inline_in(
            c,
            &shown,
            base,
            0..shown.text.len(),
            place,
            Some(&ticks),
            body.hug,
        )
    } else {
        inline_in(c, b, base, 0..body.end, place, None, body.hug)
    };
    body.fit = Some((natural, lines));
    h
}

/// A heading's size and line: the title role (15/20) for h1 and h2, the
/// prose line at its weight for the rest.
fn heading_metrics(base_size: f32, base_line: f32, level: u8) -> (f32, f32) {
    match level {
        0..=2 => (15.0, 20.0),
        _ => (base_size, base_line),
    }
}

fn heading(c: &mut Canvas, b: &TextBlock, base: TextStyle, level: u8, body: &mut Body) -> f32 {
    let (size, line) = heading_metrics(base.size, base.line_height, level);
    let style = TextStyle {
        font: c.st.fonts.bold,
        size,
        line_height: line,
        ..base
    };
    let at = Point::new(body.x, body.y);
    inline(c, b, style, 0..b.text.len(), at, body.w, TextAlign::Start)
}

fn code_runs(text: &str, style: TextStyle, syntax: &[SyntaxSpan]) -> Vec<StyleRun> {
    let mut runs = Vec::with_capacity(2 * syntax.len() + 1);
    let mut at = 0;
    for span in syntax {
        if at < span.range.start {
            runs.push(run(&text[at..span.range.start], style));
        }
        runs.push(run(
            &text[span.range.clone()],
            tint(style, role_slot(span.role)),
        ));
        at = span.range.end;
    }
    if at < text.len() || runs.is_empty() {
        runs.push(run(&text[at..], style));
    }
    runs
}

fn code(
    c: &mut Canvas,
    b: &TextBlock,
    first_line: u32,
    body: &mut Body,
    syntax: &[SyntaxSpan],
) -> f32 {
    let st = c.st;
    let mark = c.mark();
    let first = first_line <= 1;
    let last = c.row.next() != Next::CodeMore;
    let tinted = !body.bubble;
    let copy = code_head(c.row.body());
    let rail = if copy { CODE_ACTION_RAIL } else { 0.0 };
    let header = if first { CODE_PAD_Y } else { 0.0 };
    let text = &b.text;
    let origin = Point::new(body.x, body.y + header);
    let style = lined(tint(st.mono, slots::CODE_TEXT), CODE_LINE);
    let mut runs = code_runs(text, style, syntax);
    if let Some(found) = c.row.found() {
        runs = super::mark(runs, 0, found);
        if c.document {
            for run in &mut runs {
                let ink = match run.style.background {
                    Some(paint) if paint == Paint::indexed(role::FIND_CURRENT) => {
                        role::FIND_CURRENT_TEXT
                    }
                    Some(paint) if paint == Paint::indexed(role::FIND) => slots::CODE_TEXT,
                    _ => continue,
                };
                run.style.paint = Paint::indexed(ink);
            }
        }
    }
    let room = (body.w - CODE_PAD_X - rail).max(CODE_ACTION_SIZE);
    let placed = c.put_runs((text, &runs), origin, Some(room), None);
    c.cx.builder.select_last_text(0);
    let h = placed.height;
    let bottom_pad = if last { CODE_PAD_Y } else { 0.0 };
    let box_h = header + h + bottom_pad;
    let box_h = if copy {
        box_h.max(CODE_ACTION_SIZE + 2.0 * CODE_ACTION_INSET)
    } else {
        box_h
    };
    let max_width = body.w + CODE_PAD_X;
    let (w, fill) = if c.document && (!first || !last) {
        // each chunk of a preview fence shares an edge and fill.
        (max_width, slots::PREVIEW_CODE_BG)
    } else {
        (
            (placed.lines.size.w + 2.0 * CODE_PAD_X + rail).min(max_width),
            slots::CODE_BG,
        )
    };
    let rect = Rect::new(body.x - CODE_PAD_X, body.y, w, box_h);
    if copy {
        c.cx.builder.hit(rect, CODE_HEADER);
    }
    if tinted {
        c.block_bg_under(mark, rect, fill, 8.0, (first, last));
    }
    box_h
}

fn list_item(
    c: &mut Canvas,
    b: &TextBlock,
    base: TextStyle,
    (ordered, task, level): (Option<u32>, Option<bool>, u8),
    body: &mut Body,
) -> f32 {
    let st = c.st;
    let item_x = body.x + f32::from(level) * LIST_INDENT;
    let marker_y = body.y;
    let marker_style = tint(base, slots::FAINT);
    if let Some(done) = task {
        let rect = Rect::new(item_x + 1.0, marker_y + 4.0, 13.0, 13.0);
        if done {
            c.quad(rect, role::TEXT, 3.0);
            let tick = lined(tint(st.small, role::BG), base.line_height);
            c.put(
                "\u{2713}",
                tick,
                Point::new(rect.x + 2.0, marker_y + 0.5),
                None,
            );
        } else {
            c.framed(rect, slot::BACKGROUND, slots::FAINT, 3.0);
        }
    } else if let Some(n) = ordered {
        // the old viewer sets "N." flush left in the column
        c.put(
            &format!("{n}."),
            marker_style,
            Point::new(item_x, marker_y),
            None,
        );
    } else {
        c.put("\u{2022}", marker_style, Point::new(item_x, marker_y), None);
    }
    let at = Point::new(item_x + MARKER, marker_y);
    let room = body.w - f32::from(level) * LIST_INDENT - MARKER;
    inline(c, b, base, 0..b.text.len(), at, room, TextAlign::Start)
}

fn quote(c: &mut Canvas, b: &TextBlock, base: TextStyle, level: u8, body: &mut Body) -> f32 {
    let style = tint(base, slot::TEXT_DIM);
    // the old viewer nests a quote's bar 14 points in, and sets the text
    // 12 after the 2 point bar
    let depth = f32::from(level.max(1));
    let step = QUOTE_BAR + QUOTE_PAD;
    let at = Point::new(body.x + (depth - 1.0) * step + step, body.y);
    let h = inline(
        c,
        b,
        style,
        0..b.text.len(),
        at,
        body.w - depth * step,
        TextAlign::Start,
    );
    // a bar for each level, beside the text only: the old bar spans a
    // quote's blocks, but a row does not know whether another follows
    for n in 0..level.max(1) {
        let rect = Rect::new(body.x + f32::from(n) * step, body.y, QUOTE_BAR, h);
        c.quad(rect, slot::BORDER, 0.0);
    }
    h
}

fn rule(c: &mut Canvas, body: &Body) -> f32 {
    c.rule(body.x, body.y, body.w);
    1.0
}

/// Remote, unavailable and as-yet undecoded pictures keep their alt text.
fn image(c: &mut Canvas, b: &TextBlock, body: &Body) -> f32 {
    use ev_draw::image::{ImageStyle, Placed, place_image_with};
    if let BlockKind::Image { url } = &b.kind
        && let Some(key) = c.rasters.and_then(|r| r.ready(c.row.row_id(), url))
        && let Some(size) = c.pictures.store().peek(key).size()
    {
        let room = body.w.min(c.cx.width - body.x);
        let (w, h) = crate::md_preview::images::fitted(room.max(0.0), size);
        if w > 0.0 {
            let rect = Rect::new(body.x, body.y + 4.0, w, h);
            let style = ImageStyle {
                radius: 4.0,
                lazy: true,
                ..ImageStyle::default()
            };
            if !matches!(
                place_image_with(c.cx.builder, rect, key, c.pictures.store(), &style),
                Placed::Failed(_)
            ) {
                c.hit(rect, Hit::WorkspaceRaster);
                c.painted_end = Some(rect.max().y);
                return h + 8.0;
            }
        }
    }
    let st = c.st;
    let alt = if b.text.is_empty() { "Image" } else { &b.text };
    4.0 + c.put(
        alt,
        tint(st.muted, slot::TEXT_DIM),
        Point::new(body.x, body.y + 4.0),
        Some(body.w),
    ) + 4.0
}
