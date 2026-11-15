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
use ev_live::RowBody;
use ev_live::row::model::{BlockKind, Role, Span, SpanStyle, TextBlock};
use ev_ui::slot;

use super::message::lines_end;
use super::{ACTIVITY_BOTTOM, Canvas, LABEL, Placed, lined, lines_guess, tint};
use super::{table, visual};
use crate::feed::clip::ClipKind;
use crate::feed::hit::Hit;
use crate::feed::model::Next;
use crate::feed::model::{Before, FeedRow};
use crate::feed::search::Found;
use crate::text::run;
use crate::theme::{BUBBLE_LINE, CODE_LINE, Styles, slots};

/// Space inside a user's bubble, left and right: the reading bleed, so
/// the text lands on the column's edge and the box reaches past it.
const BUBBLE_PAD: f32 = crate::theme::bleed::READING;
/// How much of the column a prompt's bubble may take: the old viewer's
/// `max_w(relative(0.9))`.
const BUBBLE_REACH: f32 = 0.9;
/// The space above a bubble (the old row gap) and below it: the gap that
/// follows a prompt is usually a tool call's 18, which the row after
/// completes.
const BUBBLE_TOP: f32 = 16.0;
const BUBBLE_BOTTOM: f32 = 5.0;
/// A bubble's corner radius, as the old viewer's `rounded_lg`.
const BUBBLE_RADIUS: f32 = 8.0;
/// Indentation of a nested list item: one level.
const LIST_INDENT: f32 = super::LEVEL;
/// The width of a list marker's column: the marker hangs in the gutter.
const MARKER: f32 = super::LEVEL;
/// Half the old viewer's 10 points between two blocks of an answer: a
/// block is a row here, and each row keeps half of the gap on each side.
const GAP: f32 = 5.0;
/// Half the 6 points between two items of a list (see [`list_item`]).
const ITEM_GAP: f32 = 3.5;
/// The width of a quote's bar, and of the space after it.
const QUOTE_BAR: f32 = 2.0;
const QUOTE_PAD: f32 = 12.0;
/// Space inside a code block, above and below its text, and beside it.
const CODE_PAD_Y: f32 = 8.0;
const CODE_PAD_X: f32 = crate::theme::bleed::READING;
/// The height of the control that opens or closes a cut message.
const CONTROL: f32 = 24.0;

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
    inline_in(c, block, base, range, (at, wrap, align), None).0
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
    let placed = c.put_runs((text, &runs), at, Some(wrap), Some(align));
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
/// line, reaching 2 points past the glyphs on each side (the glyphs do
/// not move), with 3 point corners.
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
    let mut rects = Vec::new();
    placed.lines.selection(&placed.shaped, local, &mut rects);
    let tall = size * 1.3;
    for rect in &rects {
        let middle = at.y + rect.y + rect.h / 2.0;
        let fill = Rect::new(at.x + rect.x - 2.0, middle - tall / 2.0, rect.w + 4.0, tall);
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
fn base_style(st: &Styles, role: Role) -> TextStyle {
    match role {
        Role::User => st.bubble,
        Role::Answer => st.prose,
        Role::Thinking => st.thought,
        Role::Note => st.small,
    }
}

/// A block's height from its bytes, without shaping.
pub fn estimate(
    (st, pictures): (&Styles, &crate::pictures::Pictures),
    row: &FeedRow,
    b: &TextBlock,
    width: f32,
) -> f32 {
    let user = b.role == Role::User;
    let w = (if user {
        width * BUBBLE_REACH - BUBBLE_PAD
    } else {
        width
    })
    .max(60.0);
    let body = base_style(st, b.role);
    let per = body.size * 0.52;
    let line = body.line_height;
    let tail = if b.interrupted { LABEL } else { 0.0 };
    let control = if control(row).is_some() { CONTROL } else { 0.0 };
    let h = match &b.kind {
        BlockKind::Paragraph => {
            (if user { 0.0 } else { 2.0 * GAP })
                + lines_guess(
                    &b.text[..shown_end(row, b)],
                    w - f32::from(b.indent) * LIST_INDENT,
                    per,
                ) * line
        }
        BlockKind::Heading(level) => {
            let (_, line, extra) = heading_metrics(body.line_height, *level);
            2.0 * GAP + extra + line
        }
        BlockKind::Code { lang, first_line }
            if visual::is_svg(lang) && *first_line == 1 && row.next() != Next::CodeMore =>
        {
            if row.source() {
                36.0 + lines_guess(&b.text, w - CODE_PAD_X, 7.2) * CODE_LINE
            } else {
                visual::estimate_svg(b, w)
            }
        }
        BlockKind::Code { first_line, .. } => {
            let lines = lines_guess(&b.text, w - CODE_PAD_X, 7.2);
            lines * CODE_LINE
                + if *first_line == 1 {
                    2.0 * (GAP + CODE_PAD_Y)
                } else {
                    0.0
                }
        }
        BlockKind::ListItem { level, .. } => {
            let room = w - f32::from(*level) * LIST_INDENT - MARKER;
            2.0 * ITEM_GAP + lines_guess(&b.text, room, per) * line
        }
        BlockKind::Quote { .. } => {
            2.0 * GAP + lines_guess(&b.text, w - QUOTE_BAR - QUOTE_PAD, per) * line
        }
        BlockKind::TableRow { cells, .. } => table::estimate(cells, w, per, line),
        BlockKind::Rule => 2.0 * GAP + 1.0,
        BlockKind::Image { .. } => lines_guess(&b.text, w, per) * line + 8.0,
        BlockKind::Diagram { .. } if row.source() => {
            let lines = b.text.lines().count().min(visual::SOURCE_LINES) as f32;
            36.0 + lines * CODE_LINE
        }
        BlockKind::Diagram { .. } => visual::estimate_mermaid(pictures, b, w),
    };
    // a user's bubble: margins and padding at its two ends, a little
    // between its rows
    let ends = if user {
        let top = if row.prev_user() {
            3.0
        } else {
            BUBBLE_TOP + 10.0
        };
        let bottom = if row.next() == Next::User {
            BUBBLE_LINE / 2.0
        } else {
            BUBBLE_BOTTOM + 10.0
        };
        top + bottom
    } else {
        0.0
    };
    h + tail + ends + control + lead(row, b)
}

/// What the row adds to its top so the gap above it is the old viewer's:
/// `row_spacing` makes 16 after a prompt, 24 after an activity, and the
/// Markdown column 10 between blocks and 6 between list items. The rows
/// above keep their own margins (a bubble 5, a block 5, an item 3.5, a
/// closed call 19), and this row keeps 5 or 3.5, so the rest is here.
fn lead(row: &FeedRow, b: &TextBlock) -> f32 {
    // the rest keep what they had: 16 after a prompt, as for a block
    let after_prompt = if row.before() == Before::User {
        6.0
    } else {
        0.0
    };
    if b.role != Role::Answer {
        return after_prompt;
    }
    let (own, item) = match b.kind {
        BlockKind::ListItem { .. } => (ITEM_GAP, true),
        BlockKind::Paragraph
        | BlockKind::Heading(_)
        | BlockKind::Quote { .. }
        | BlockKind::Rule => (GAP, false),
        // a later chunk of a code block continues its box
        BlockKind::Code { first_line, .. } if first_line <= 1 => (GAP, false),
        _ => return after_prompt,
    };
    let (gap, kept) = match row.before() {
        Before::Other => return 0.0,
        Before::User => (16.0, BUBBLE_BOTTOM),
        Before::Block => (10.0, GAP),
        Before::Item => (if item { 6.0 } else { 10.0 }, ITEM_GAP),
        Before::Activity => (24.0, 0.0),
        Before::Closed => (24.0, ACTIVITY_BOTTOM),
    };
    gap - kept - own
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
pub fn block(c: &mut Canvas, b: &TextBlock) -> f32 {
    let st = c.st;
    let mark = c.mark();
    let bubble = b.role == Role::User;
    let (first, last) = (!c.row.prev_user(), c.row.next() != Next::User);
    let (margin_top, margin_bottom) = if bubble {
        (
            if first { BUBBLE_TOP } else { 0.0 },
            if last { BUBBLE_BOTTOM } else { 0.0 },
        )
    } else {
        (0.0, 0.0)
    };
    let inset = if bubble { BUBBLE_PAD } else { 0.0 };
    let reach = if bubble { c.w * BUBBLE_REACH } else { c.w };
    // the text is on the column's edge and the bubble reaches one bleed
    // beyond it; the box ends where its reach does
    let (x, w) = (c.left, reach - inset);
    let base = base_style(&st, b.role);
    let top_edge = margin_top;
    // the old viewer keeps a prompt's blank line as a line of its own,
    // which the two rows share between them
    let pad_in = |edge: bool| if edge { 10.0 } else { BUBBLE_LINE / 2.0 };
    let (top_pad, bottom_pad) = if bubble {
        (pad_in(first), pad_in(last))
    } else {
        (0.0, 0.0)
    };
    let y = top_edge + top_pad + if bubble { 0.0 } else { lead(c.row, b) };
    let mut body = Body {
        x,
        w,
        y,
        bubble,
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
        BlockKind::Code { lang, first_line } => code(c, b, lang, *first_line, &mut body),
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
    let mut used = used;
    if let Some(words) = control(c.row) {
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
        bottom = c.snap(bottom + margin_bottom) - margin_bottom;
    }
    if b.interrupted {
        c.label(
            "\u{25A0} Interrupted",
            tint(st.small, slots::FAINT),
            x,
            bottom + 2.0,
        );
        bottom += LABEL + 4.0;
    }
    if bubble {
        // a bubble of one line hugs it; a wrapped or stacked one takes
        // the whole reach, as the old flex box does
        let width = match body.fit {
            Some((natural, 1)) if first && last => (natural + 2.0 * inset).min(reach),
            _ => reach,
        };
        let rect = Rect::new(c.left - inset, top_edge, width, bottom - top_edge);
        c.block_bg_under(mark, rect, slots::BUBBLE, BUBBLE_RADIUS, (first, last));
    }
    c.flush();
    bottom + margin_bottom
}

/// Where a block goes: its left edge and width, its top, and whether it
/// sits in a bubble (which tints, so blocks do not).
struct Body {
    x: f32,
    w: f32,
    y: f32,
    bubble: bool,
    /// The bytes of a paragraph that show: a cut prompt shows its first
    /// lines.
    end: usize,
    /// The widest line a paragraph laid out and how many lines it took.
    fit: Option<(f32, usize)>,
}

fn paragraph(c: &mut Canvas, b: &TextBlock, base: TextStyle, body: &mut Body) -> f32 {
    let (top, bottom) = if body.bubble { (0.0, 0.0) } else { (GAP, GAP) };
    let indent = f32::from(b.indent) * LIST_INDENT;
    let at = Point::new(body.x + indent, body.y + top);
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
        inline_in(c, &shown, base, 0..shown.text.len(), place, Some(&ticks))
    } else {
        inline_in(c, b, base, 0..body.end, place, None)
    };
    body.fit = Some((natural, lines));
    top + h + bottom
}

/// A heading's size, its line, and the margin the old viewer adds above
/// it to the gap between blocks: h1 15 pt with 8, h2 14 pt with 4, the
/// rest the size of the text; a line is 1.5 of the size.
fn heading_metrics(base_line: f32, level: u8) -> (f32, f32, f32) {
    match level {
        0 | 1 => (15.0, 22.5, 8.0),
        2 => (14.0, 21.0, 4.0),
        _ => (base_line / 1.5, base_line, 0.0),
    }
}

fn heading(c: &mut Canvas, b: &TextBlock, base: TextStyle, level: u8, body: &mut Body) -> f32 {
    let (size, line, extra) = heading_metrics(base.line_height, level);
    let style = TextStyle {
        font: c.st.fonts.bold,
        size,
        line_height: line,
        ..base
    };
    let top = GAP + extra;
    let at = Point::new(body.x, body.y + top);
    let h = inline(c, b, style, 0..b.text.len(), at, body.w, TextAlign::Start);
    top + h + GAP
}

fn code(c: &mut Canvas, b: &TextBlock, _lang: &str, first_line: u32, body: &mut Body) -> f32 {
    let st = c.st;
    let mark = c.mark();
    let first = first_line <= 1;
    let last = c.row.next() != Next::CodeMore;
    let tinted = !body.bubble;
    // the old viewer's box has 8 points above and below the text and none
    // for a language: it does not show one in a feed
    let top_margin = if first && tinted { GAP } else { 0.0 };
    let header = if first { CODE_PAD_Y } else { 0.0 };
    let text = b.text.trim_end_matches('\n');
    let origin = Point::new(body.x, body.y + top_margin + header);
    let style = lined(tint(st.mono, slots::CODE_TEXT), CODE_LINE);
    let runs = match c.row.found() {
        Some(found) => super::mark(vec![run(text, style)], 0, found),
        None => vec![run(text, style)],
    };
    let placed = c.put_runs((text, &runs), origin, Some(body.w - CODE_PAD_X), None);
    let h = placed.height;
    let bottom_pad = if last { CODE_PAD_Y } else { 0.0 };
    let box_h = header + h + bottom_pad;
    if tinted {
        // the box fits its longest line, up to the column
        let w = (placed.lines.size.w + 2.0 * CODE_PAD_X).min(body.w + CODE_PAD_X);
        let rect = Rect::new(body.x - CODE_PAD_X, body.y + top_margin, w, box_h);
        c.block_bg_under(mark, rect, slots::CODE_BG, 8.0, (first, last));
    }
    top_margin + box_h + if last && tinted { GAP } else { 0.0 }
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
    let top = ITEM_GAP;
    let marker_y = body.y + top;
    let marker_style = tint(base, slots::FAINT);
    if let Some(done) = task {
        let rect = Rect::new(item_x + 1.0, marker_y + 4.0, 13.0, 13.0);
        if done {
            c.quad(rect, slot::ACCENT, 3.0);
            let tick = lined(tint(st.small, slots::ON_ACCENT), base.line_height);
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
    let h = inline(c, b, base, 0..b.text.len(), at, room, TextAlign::Start);
    top + h + ITEM_GAP
}

fn quote(c: &mut Canvas, b: &TextBlock, base: TextStyle, level: u8, body: &mut Body) -> f32 {
    let style = tint(base, slot::TEXT_DIM);
    // the old viewer nests a quote's bar 14 points in, and sets the text
    // 12 after the 2 point bar
    let depth = f32::from(level.max(1));
    let step = QUOTE_BAR + QUOTE_PAD;
    let at = Point::new(body.x + (depth - 1.0) * step + step, body.y + GAP);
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
        let rect = Rect::new(body.x + f32::from(n) * step, body.y + GAP, QUOTE_BAR, h);
        c.quad(rect, slot::BORDER, 0.0);
    }
    GAP + h + GAP
}

fn rule(c: &mut Canvas, body: &Body) -> f32 {
    c.rule(body.x, body.y + GAP, body.w);
    2.0 * GAP + 1.0
}

/// An image in an answer shows its alt text: the product draws the
/// picture in the file preview and only its alt text in a feed message,
/// so no source is fetched here, a remote one least of all.
fn image(c: &mut Canvas, b: &TextBlock, body: &Body) -> f32 {
    let st = c.st;
    let alt = if b.text.is_empty() { "Image" } else { &b.text };
    4.0 + c.put(
        alt,
        tint(st.muted, slot::TEXT_DIM),
        Point::new(body.x, body.y + 4.0),
        Some(body.w),
    ) + 4.0
}
