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
//! **Tables.** Rows are prepared one at a time, and the model carries a
//! row's cells but no column widths, so the columns of one table cannot
//! be measured together. Every column gets an equal share of the width,
//! which aligns the rows of one table with each other whatever they hold.
//! A model that carried widths computed off-thread (the longest cell of
//! each column, over the whole table) would let narrow columns shrink;
//! this is a gap, reported with the task.

use std::ops::Range;

use ev_draw::color::Paint;
use ev_draw::geom::{Point, Rect};
use ev_draw::text::{Align as TextAlign, StyleRun, TextStyle};
use ev_live::RowBody;
use ev_live::row::model::{Align, BlockKind, Role, Span, SpanStyle, TextBlock};
use ev_ui::slot;

use super::message::lines_end;
use super::{Canvas, LABEL, lined, lines_guess, tint};
use crate::feed::clip::ClipKind;
use crate::feed::hit::Hit;
use crate::feed::model::FeedRow;
use crate::feed::model::Next;
use crate::text::run;
use crate::theme::{MONO_LINE, Styles, slots};

/// Space inside a user's bubble, left and right.
const BUBBLE_PAD: f32 = 14.0;
/// Indentation of a nested list item or quote level.
const LIST_INDENT: f32 = 18.0;
/// The width of a list marker's column.
const MARKER: f32 = 20.0;
/// The most lines of a diagram's source that a row draws.
const DIAGRAM_LINES: usize = 60;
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
        s.size = (base.size - 1.5).max(8.0);
        s.background = Some(Paint::indexed(slots::CODE_BG));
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
fn inline(
    c: &mut Canvas,
    block: &TextBlock,
    base: TextStyle,
    range: Range<usize>,
    at: Point,
    wrap: f32,
    align: TextAlign,
) -> f32 {
    let text = &block.text[range.clone()];
    if text.is_empty() {
        return 0.0;
    }
    let mut runs = runs(&c.st, base, &block.text, &block.spans, range.clone());
    if let Some(found) = c.row.found() {
        runs = super::mark(runs, range.start, found);
    }
    let placed = c.put_runs((text, &runs), at, Some(wrap), Some(align));
    let mut rects = Vec::new();
    for (index, span) in block.spans.iter().enumerate() {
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
    placed.height
}

/// The text style a role reads in.
fn base_style(st: &Styles, role: Role) -> TextStyle {
    match role {
        Role::User | Role::Answer => st.body,
        Role::Thinking => st.muted,
        Role::Note => st.small,
    }
}

/// A block's height from its bytes, without shaping.
pub fn estimate(st: &Styles, row: &FeedRow, b: &TextBlock, width: f32) -> f32 {
    let user = b.role == Role::User;
    let w = (width - if user { 2.0 * BUBBLE_PAD } else { 0.0 }).max(60.0);
    let body = base_style(st, b.role);
    let per = body.size * 0.52;
    let line = body.line_height;
    let tail = if b.interrupted { LABEL } else { 0.0 };
    let control = if control(row).is_some() { CONTROL } else { 0.0 };
    let h = match &b.kind {
        BlockKind::Paragraph => {
            (if user { 0.0 } else { 8.0 })
                + lines_guess(
                    &b.text[..shown_end(row, b)],
                    w - f32::from(b.indent) * LIST_INDENT,
                    per,
                ) * line
        }
        BlockKind::Heading(_) => 34.0,
        BlockKind::Code { first_line, .. } => {
            let lines = lines_guess(&b.text, w - 24.0, 7.2);
            lines * MONO_LINE + if *first_line == 1 { 44.0 } else { 6.0 }
        }
        BlockKind::ListItem { level, .. } => {
            let room = w - f32::from(*level) * LIST_INDENT - MARKER;
            4.0 + lines_guess(&b.text, room, per) * line
        }
        BlockKind::Quote { level } => {
            4.0 + lines_guess(&b.text, w - f32::from(*level) * 14.0, per) * line
        }
        BlockKind::TableRow { cells, .. } => {
            let cols = cells.len().max(1) as f32;
            let widest = cells
                .iter()
                .map(|r| (r.end - r.start) as f32)
                .fold(0.0, f32::max);
            10.0 + ((widest * per) / (w / cols - 16.0).max(20.0))
                .ceil()
                .max(1.0)
                * line
        }
        BlockKind::Rule => 18.0,
        BlockKind::Image { .. } => 60.0,
        BlockKind::Diagram { .. } => {
            let lines = b.text.lines().count().min(DIAGRAM_LINES) as f32;
            36.0 + lines * MONO_LINE
        }
    };
    // a user's bubble: margins and padding at its two ends, a little
    // between its rows
    let ends = if user {
        let top = if row.prev_user() { 3.0 } else { 18.0 };
        let bottom = if row.next() == Next::User { 3.0 } else { 18.0 };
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
    let bubble = b.role == Role::User;
    let (first, last) = (!c.row.prev_user(), c.row.next() != Next::User);
    let (margin_top, margin_bottom) = if bubble {
        (if first { 8.0 } else { 0.0 }, if last { 8.0 } else { 0.0 })
    } else {
        (0.0, 0.0)
    };
    let inset = if bubble { BUBBLE_PAD } else { 0.0 };
    let (x, w) = (c.left + inset, c.w - 2.0 * inset);
    let base = base_style(&st, b.role);
    let top_edge = margin_top;
    let pad_in = |edge: bool| if edge { 10.0 } else { 3.0 };
    let (top_pad, bottom_pad) = if bubble {
        (pad_in(first), pad_in(last))
    } else {
        (0.0, 0.0)
    };
    let y = top_edge + top_pad;
    let mut body = Body {
        x,
        w,
        y,
        bubble,
        end: shown_end(c.row, b),
    };
    let used = match &b.kind {
        BlockKind::Paragraph => paragraph(c, b, base, &mut body),
        BlockKind::Heading(level) => heading(c, b, base, *level, &mut body),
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
        } => table_row(c, b, base, (*header, cells, aligns), &mut body),
        BlockKind::Rule => rule(c, &body),
        BlockKind::Image { url } => image(c, b, url, &body),
        BlockKind::Diagram { lang } => diagram(c, b, lang, &body),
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
        let rect = Rect::new(c.left, top_edge, c.w, bottom - top_edge);
        c.block_bg(rect, slots::BUBBLE, 10.0, first, last);
    }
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
}

fn paragraph(c: &mut Canvas, b: &TextBlock, base: TextStyle, body: &mut Body) -> f32 {
    let (top, bottom) = if body.bubble { (0.0, 0.0) } else { (4.0, 4.0) };
    let indent = f32::from(b.indent) * LIST_INDENT;
    let at = Point::new(body.x + indent, body.y + top);
    let h = inline(
        c,
        b,
        base,
        0..body.end,
        at,
        body.w - indent,
        TextAlign::Start,
    );
    top + h + bottom
}

fn heading(c: &mut Canvas, b: &TextBlock, base: TextStyle, level: u8, body: &mut Body) -> f32 {
    let (size, line) = match level {
        0 | 1 => (21.0, 28.0),
        2 => (18.0, 25.0),
        3 => (15.5, 22.0),
        _ => (base.size, base.line_height),
    };
    let style = TextStyle {
        font: c.st.fonts.bold,
        size,
        line_height: line,
        ..base
    };
    let top = if level <= 2 { 14.0 } else { 10.0 };
    let at = Point::new(body.x, body.y + top);
    let h = inline(c, b, style, 0..b.text.len(), at, body.w, TextAlign::Start);
    top + h + 4.0
}

fn code(c: &mut Canvas, b: &TextBlock, lang: &str, first_line: u32, body: &mut Body) -> f32 {
    let st = c.st;
    let first = first_line <= 1;
    let last = c.row.next() != Next::CodeMore;
    let tinted = !body.bubble;
    let top_margin = if first && tinted { 6.0 } else { 0.0 };
    let header = if first && !lang.is_empty() {
        22.0
    } else if first {
        10.0
    } else {
        0.0
    };
    let text = b.text.trim_end_matches('\n');
    let origin = Point::new(body.x + 12.0, body.y + top_margin + header);
    let style = lined(st.mono, MONO_LINE);
    let h = match c.row.found() {
        Some(found) => {
            let runs = super::mark(vec![run(text, style)], 0, found);
            c.put_runs((text, &runs), origin, Some(body.w - 24.0), None)
                .height
        }
        None => c.put(text, style, origin, Some(body.w - 24.0)),
    };
    let bottom_pad = if last { 10.0 } else { 0.0 };
    let box_h = header + h + bottom_pad;
    if tinted {
        let rect = Rect::new(body.x, body.y + top_margin, body.w, box_h);
        c.block_bg(rect, slots::CODE_BG, 8.0, first, last);
    }
    if first && !lang.is_empty() {
        c.label(
            lang,
            tint(st.small, slots::FAINT),
            body.x + 12.0,
            body.y + top_margin + 5.0,
        );
    }
    top_margin + box_h + if last && tinted { 6.0 } else { 0.0 }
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
    let top = 2.0;
    let marker_y = body.y + top;
    let marker_style = lined(tint(base, slot::TEXT_DIM), base.line_height);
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
        let label = format!("{n}.");
        let width = c.width(&label, marker_style);
        c.put(
            &label,
            marker_style,
            Point::new(item_x + MARKER - 6.0 - width, marker_y),
            None,
        );
    } else {
        let dot = if level == 0 { "\u{2022}" } else { "\u{25E6}" };
        c.put(dot, marker_style, Point::new(item_x + 4.0, marker_y), None);
    }
    let at = Point::new(item_x + MARKER, marker_y);
    let room = body.w - f32::from(level) * LIST_INDENT - MARKER;
    let h = inline(c, b, base, 0..b.text.len(), at, room, TextAlign::Start);
    top + h + 2.0
}

fn quote(c: &mut Canvas, b: &TextBlock, base: TextStyle, level: u8, body: &mut Body) -> f32 {
    let top = 2.0;
    let style = tint(base, slot::TEXT_DIM);
    let depth = f32::from(level.max(1));
    let at = Point::new(body.x + (depth - 1.0) * 14.0 + 12.0, body.y + top);
    let h = inline(
        c,
        b,
        style,
        0..b.text.len(),
        at,
        body.w - (depth - 1.0) * 14.0 - 12.0,
        TextAlign::Start,
    );
    let height = top + h + 2.0;
    // a bar for each level, over the whole row so the lines of a quote
    // join
    for n in 0..level.max(1) {
        let rect = Rect::new(body.x + f32::from(n) * 14.0, body.y, 3.0, height);
        c.quad(rect, slots::FAINT, 1.5);
    }
    height
}

fn table_row(
    c: &mut Canvas,
    b: &TextBlock,
    base: TextStyle,
    (header, cells, aligns): (bool, &[Range<u32>], &[Align]),
    body: &mut Body,
) -> f32 {
    let st = c.st;
    let cols = cells.len().max(1);
    let share = body.w / cols as f32;
    let style = if header {
        TextStyle {
            font: st.fonts.bold,
            ..base
        }
    } else {
        base
    };
    let inner = (share - 16.0).max(20.0);
    let top = 5.0;
    let mut tallest = base.line_height;
    for (n, cell) in cells.iter().enumerate() {
        let range = (cell.start as usize).min(b.text.len())..(cell.end as usize).min(b.text.len());
        let align = match aligns.get(n).copied().unwrap_or(Align::None) {
            Align::Right => TextAlign::End,
            Align::Center => TextAlign::Center,
            Align::None | Align::Left => TextAlign::Start,
        };
        let at = Point::new(body.x + share * n as f32 + 8.0, body.y + top);
        let h = inline(c, b, style, range, at, inner, align);
        tallest = tallest.max(h);
    }
    let height = top + tallest + 5.0;
    let slot = if header { slot::TEXT_DIM } else { slot::BORDER };
    c.quad(
        Rect::new(body.x, body.y + height - 1.0, body.w, 1.0),
        slot,
        0.0,
    );
    height
}

fn rule(c: &mut Canvas, body: &Body) -> f32 {
    c.rule(body.x, body.y + 9.0, body.w);
    18.0
}

/// An image is a box with its alt text and URL until images load.
fn image(c: &mut Canvas, b: &TextBlock, url: &str, body: &Body) -> f32 {
    let st = c.st;
    let rect = Rect::new(body.x, body.y + 4.0, body.w, 52.0);
    c.framed(rect, slots::CODE_BG, slot::BORDER, 8.0);
    let alt = if b.text.is_empty() { "Image" } else { &b.text };
    let room = body.w - 36.0;
    let alt = c.fit(alt, st.body, room);
    c.label(
        "\u{25A3}",
        tint(st.body, slots::FAINT),
        body.x + 12.0,
        rect.y + 8.0,
    );
    c.label(&alt, st.body, body.x + 32.0, rect.y + 8.0);
    let url = c.fit(url, st.mono_dim, room);
    c.label(&url, st.mono_dim, body.x + 32.0, rect.y + 28.0);
    60.0
}

/// A diagram is a tinted box with its source until diagrams render.
fn diagram(c: &mut Canvas, b: &TextBlock, lang: &str, body: &Body) -> f32 {
    let st = c.st;
    let mut source = String::with_capacity(b.text.len().min(4096));
    let mut shown = 0;
    for line in b.text.lines().take(DIAGRAM_LINES) {
        if shown > 0 {
            source.push('\n');
        }
        source.push_str(line);
        shown += 1;
    }
    if b.text.lines().count() > shown {
        source.push_str("\n\u{2026}");
        shown += 1;
    }
    let _ = shown;
    let top = body.y + 4.0;
    let style = lined(st.mono, MONO_LINE);
    let h = c.put(
        &source,
        style,
        Point::new(body.x + 12.0, top + 26.0),
        Some(body.w - 24.0),
    );
    c.framed(
        Rect::new(body.x, top, body.w, 36.0 + h),
        slots::CODE_BG,
        slot::BORDER,
        8.0,
    );
    let label = if lang.is_empty() { "diagram" } else { lang };
    c.label(
        label,
        tint(st.small, slots::FAINT),
        body.x + 12.0,
        top + 6.0,
    );
    44.0 + h
}
