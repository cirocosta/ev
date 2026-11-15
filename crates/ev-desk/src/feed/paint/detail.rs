//! What sits under a tool call: its output, a file's diff, a test run.
//!
//! A result is a few rows. The first (the preview, at most 15 lines) is
//! always shown with "Show full output" when more follows; the others
//! (`more`) are hidden by the surface until the preview's fold opens
//! (see `feed::model`), and the last of them says "Show less". Chunks
//! that follow each other draw as one block: they share the background,
//! and only the ends have rounded corners and padding.

use ev_draw::geom::{Point, Rect};
use ev_draw::text::{StyleRun, TextStyle};
use ev_live::row::{
    CaseStatus, DiffChunk, DiffKind, OutputChunk, OutputKind, TestCaseRow, TestFileRow, TestsHead,
};
use ev_ui::slot;

use super::{Canvas, chevron, fmt, lines_guess, tint};
use crate::chrome::thousands;
use crate::feed::hit::Hit;
use crate::feed::model::Next;
use crate::theme::{MONO_LINE, slots};

/// Lines of a preview chunk that has more after it.
const FULL_PREVIEW: u32 = 15;
/// Space inside a block, left and right.
const PAD: f32 = 10.0;
/// The height of a block's footer line ("Show full output").
const FOOTER: f32 = 24.0;
/// The height of a diff's header line (the file's path).
const DIFF_HEADER: f32 = 26.0;
/// The height of a test row.
const TEST_LINE: f32 = 26.0;

/// The footer of a terminal surface's preview: how much the preview
/// leaves out. A surface that is no longer than its preview has none.
fn terminal_hidden(chunk: &OutputChunk) -> bool {
    chunk.kind == OutputKind::Terminal && chunk.preview && chunk.remaining > 0
}

/// An output chunk's height from its bytes.
pub fn estimate_output(chunk: &OutputChunk, width: f32) -> f32 {
    let lines = if matches!(chunk.kind, OutputKind::Truncated | OutputKind::Omitted) {
        1.0
    } else {
        lines_guess(chunk.text(), width - 2.0 * PAD, 7.2)
    };
    let footer =
        if chunk.preview && chunk.lines >= FULL_PREVIEW || terminal_hidden(chunk) || chunk.more {
            FOOTER
        } else {
            0.0
        };
    lines * MONO_LINE + 18.0 + footer
}

/// A diff chunk's height.
pub fn estimate_diff(chunk: &DiffChunk) -> f32 {
    let header = if chunk.more { 0.0 } else { DIFF_HEADER };
    header + chunk.lines.len() as f32 * MONO_LINE + 12.0
}

/// A test case's height from its message.
pub fn estimate_case(case: &TestCaseRow, width: f32) -> f32 {
    let message = if case.message.is_empty() {
        0.0
    } else {
        lines_guess(&case.message, width - 24.0, 6.4) * 16.0 + 2.0
    };
    TEST_LINE + message
}

/// A chunk of a tool result, or the line that says how much was cut.
pub fn output(c: &mut Canvas, chunk: &OutputChunk) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let open = c.row.open();
    let first = !chunk.more;
    let has_more = chunk.preview && chunk.lines >= FULL_PREVIEW || terminal_hidden(chunk);
    // chunks join below while the next one is shown
    let joined = c.row.next() == Next::OutputMore && (open || !chunk.preview);
    let footer = if chunk.preview && has_more && !open {
        Some(if chunk.kind == OutputKind::Terminal {
            // the product's words for a process surface
            format!("Show more \u{b7} {} bytes hidden", chunk.remaining)
        } else {
            "Show full output".to_owned()
        })
    } else if chunk.more && !joined {
        Some("Show less".to_owned())
    } else {
        None
    };
    let top_margin = if first { 2.0 } else { 0.0 };
    let top_pad = if first { 8.0 } else { 0.0 };
    let style = super::lined(st.mono, MONO_LINE);
    let origin = Point::new(x + PAD, top_margin + top_pad);
    let text_h = if chunk.kind == OutputKind::Omitted {
        c.put(
            "Earlier output omitted",
            tint(st.mono_dim, slots::FAINT),
            origin,
            Some(w - 2.0 * PAD),
        )
    } else if chunk.kind == OutputKind::Truncated {
        let mut count = String::new();
        thousands(chunk.remaining, &mut count);
        let line = format!("\u{2026} {count} more characters not shown");
        c.put(
            &line,
            tint(st.mono_dim, slots::FAINT),
            origin,
            Some(w - 2.0 * PAD),
        )
    } else {
        let text = chunk.text();
        match c.row.found() {
            Some(found) => {
                let runs = super::mark(vec![crate::text::run(text, style)], 0, found);
                c.put_runs((text, &runs), origin, Some(w - 2.0 * PAD), None)
                    .height
            }
            None => c.put(text, style, origin, Some(w - 2.0 * PAD)),
        }
    };
    let bottom_pad = if joined { 0.0 } else { 8.0 };
    let footer_h = if footer.is_some() { FOOTER } else { 0.0 };
    let block_h = top_pad + text_h + footer_h + bottom_pad;
    let rect = Rect::new(x, top_margin, w, block_h);
    c.block_bg(rect, slots::CODE_BG, 6.0, first, !joined);
    if let Some(text) = footer {
        let y = top_margin + top_pad + text_h + 3.0;
        let width = c.label(&text, tint(st.small, slots::LINK), x + PAD, y);
        c.hit(
            Rect::new(x, y - 3.0, width + 2.0 * PAD, FOOTER),
            Hit::ShowMore,
        );
    }
    top_margin + block_h + if joined { 0.0 } else { 4.0 }
}

/// How many characters of the monospace font fit in `room`.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a count of columns
fn columns(room: f32, advance: f32) -> usize {
    (room / advance).floor().max(1.0) as usize
}

/// `text` cut to `max` characters, with an ellipsis when it was cut.
fn clip(text: &str, max: usize, out: &mut String) {
    let mut chars = text.chars();
    let kept: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        out.extend(kept.chars().take(max.saturating_sub(1)));
        out.push('\u{2026}');
    } else {
        out.push_str(&kept);
    }
}

/// A chunk of a file change: a gutter of old and new line numbers, the
/// added and removed lines tinted, hunk headers muted, and on the first
/// chunk the file's path.
pub fn diff(c: &mut Canvas, chunk: &DiffChunk) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let open = c.row.open();
    let first = !chunk.more;
    let joined = c.row.next() == Next::DiffMore && (open || chunk.more);
    let footer = if first && c.row.next() == Next::DiffMore && !open {
        Some("Show more lines")
    } else if chunk.more && !joined {
        Some("Show less")
    } else {
        None
    };
    let top_margin = if first { 2.0 } else { 0.0 };
    let header = if first { DIFF_HEADER } else { 0.0 };
    let advance = c.mono_advance();
    let digits = 4.0;
    let numbers = 2.0 * digits + 1.0 + 2.0;
    let gutter = numbers * advance;
    let text_x = x + PAD + gutter + 6.0;
    let max = columns(x + w - PAD - text_x, advance);
    let lines_top = top_margin + header;

    // the three texts of the lines, one shaping each
    let mono = super::lined(st.mono, MONO_LINE);
    let dim = super::lined(tint(st.mono, slots::FAINT), MONO_LINE);
    let add = super::lined(tint(st.mono, slots::RUNNING), MONO_LINE);
    let del = super::lined(tint(st.mono, slots::FAILED), MONO_LINE);
    let count = chunk.lines.len();
    let mut code = String::with_capacity(chunk.text.len() + count);
    let mut code_runs: Vec<StyleRun> = Vec::with_capacity(count);
    let mut gutter_text = String::with_capacity(count * 12);
    let mut gutter_runs: Vec<StyleRun> = Vec::with_capacity(count * 2);
    let number = |n: u32| {
        if n == 0 {
            "    ".to_owned()
        } else {
            format!("{n:>4}")
        }
    };
    for (index, line) in chunk.lines.iter().enumerate() {
        let before = code.len();
        clip(chunk.line_text(line), max, &mut code);
        if index + 1 < count {
            code.push('\n');
        }
        let style = if line.kind == DiffKind::Hunk {
            dim
        } else {
            mono
        };
        code_runs.push(StyleRun {
            len: u32::try_from(code.len() - before).unwrap_or(u32::MAX),
            style,
        });
        let before = gutter_text.len();
        gutter_text.push_str(&number(line.old));
        gutter_text.push(' ');
        gutter_text.push_str(&number(line.new));
        gutter_text.push(' ');
        gutter_runs.push(StyleRun {
            len: u32::try_from(gutter_text.len() - before).unwrap_or(u32::MAX),
            style: dim,
        });
        let (sign, sign_style) = match line.kind {
            DiffKind::Added => ("+", add),
            DiffKind::Removed => ("\u{2212}", del),
            _ => (" ", dim),
        };
        let before = gutter_text.len();
        gutter_text.push_str(sign);
        if index + 1 < count {
            gutter_text.push('\n');
        }
        gutter_runs.push(StyleRun {
            len: u32::try_from(gutter_text.len() - before).unwrap_or(u32::MAX),
            style: sign_style,
        });
    }
    for (index, line) in chunk.lines.iter().enumerate() {
        let slot = match line.kind {
            DiffKind::Added => slots::ADDED,
            DiffKind::Removed => slots::REMOVED,
            _ => continue,
        };
        let y = lines_top + index as f32 * MONO_LINE;
        c.quad(Rect::new(x, y, w, MONO_LINE), slot, 0.0);
    }
    if count > 0 {
        c.put_runs(
            (&gutter_text, &gutter_runs),
            Point::new(x + PAD, lines_top),
            None,
            None,
        );
        c.put_runs(
            (&code, &code_runs),
            Point::new(text_x, lines_top),
            None,
            None,
        );
    }
    let mut y = lines_top + count as f32 * MONO_LINE;
    if chunk.omitted > 0 {
        let text = format!(
            "\u{2026} {} left out",
            fmt::count(chunk.omitted, "line", "lines")
        );
        c.label(&text, tint(st.small, slots::FAINT), x + PAD, y + 4.0);
        y += FOOTER;
    }
    if let Some(text) = footer {
        let width = c.label(text, tint(st.small, slots::LINK), x + PAD, y + 4.0);
        c.hit(Rect::new(x, y, width + 2.0 * PAD, FOOTER), Hit::ShowMore);
        y += FOOTER;
    }
    let bottom_pad = if joined { 0.0 } else { 6.0 };
    let block = Rect::new(x, top_margin, w, y + bottom_pad - top_margin);
    c.block_bg(block, slots::CODE_BG, 6.0, first, !joined);
    if first {
        // the file's path, link styled, above the lines
        let room = w - 2.0 * PAD;
        let path = c.fit(&chunk.path, st.mono, room);
        let style = TextStyle {
            underline: true,
            ..tint(st.mono, slots::LINK)
        };
        let width = c.label(&path, style, x + PAD, top_margin + 5.0);
        c.hit(
            Rect::new(x, top_margin, width + 2.0 * PAD, DIFF_HEADER),
            Hit::OpenFile,
        );
        c.rule(x, top_margin + DIFF_HEADER - 1.0, w);
    }
    y + bottom_pad + if joined { 0.0 } else { 4.0 }
}

/// "Ran 12 tests, 1 failed": the head of a test run.
pub fn tests(c: &mut Canvas, head: &TestsHead) -> f32 {
    let st = c.st;
    let x = c.left;
    let foldable = c.row.foldable();
    if foldable {
        c.label(
            chevron(c.row.open()),
            tint(st.mono_dim, slots::FAINT),
            x,
            4.0,
        );
    }
    let color = if head.failed > 0 {
        slots::FAILED
    } else {
        slot::TEXT_DIM
    };
    let at = x + 16.0;
    let used = c.label(&head.label, tint(st.small, color), at, 4.0);
    if !head.runner.is_empty() {
        let runner = format!("({})", head.runner);
        c.label(&runner, st.faint, at + used + 8.0, 4.0);
    }
    if foldable {
        c.hit(Rect::new(x - 4.0, 0.0, c.w + 8.0, TEST_LINE), Hit::Fold);
    }
    TEST_LINE
}

/// A test file with its summary.
pub fn test_file(c: &mut Canvas, file: &TestFileRow) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let foldable = c.row.foldable();
    if foldable {
        c.label(
            chevron(c.row.open()),
            tint(st.mono_dim, slots::FAINT),
            x,
            4.0,
        );
    }
    let color = if file.failed {
        slots::FAILED
    } else {
        slots::FAINT
    };
    let summary_w = c.label_right(&file.summary, tint(st.small, color), right, 4.0);
    let name_style = if file.is_path { st.mono_dim } else { st.faint };
    let room = right - x - 16.0 - summary_w - 16.0;
    let name = c.fit(&file.name, name_style, room);
    c.label(&name, name_style, x + 16.0, 4.0);
    if foldable {
        c.hit(Rect::new(x - 4.0, 0.0, c.w + 8.0, TEST_LINE), Hit::Fold);
    }
    TEST_LINE
}

/// One test case: its outcome, its name, how long it took, and why it
/// failed.
pub fn test_case(c: &mut Canvas, case: &TestCaseRow) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let (glyph, color) = match case.status {
        CaseStatus::Pass => ("\u{2713}", slots::FAINT),
        CaseStatus::Fail => ("\u{2715}", slots::FAILED),
        CaseStatus::Skip => ("\u{2013}", slots::FAINT),
    };
    c.label(glyph, tint(st.small, color), x, 4.0);
    let mut edge = right;
    if let Some(ms) = case.duration_ms {
        edge -= c.label_right(&fmt::duration(ms), st.faint, edge, 4.0) + 12.0;
    }
    let name_style = if case.status == CaseStatus::Fail {
        tint(st.mono, slot::TEXT)
    } else {
        st.mono_dim
    };
    let name = c.fit(&case.name, name_style, edge - x - 18.0);
    c.label(&name, name_style, x + 18.0, 4.0);
    let mut height = TEST_LINE;
    if !case.message.is_empty() {
        let at = Point::new(x + 18.0, TEST_LINE - 4.0);
        let used = c.put(&case.message, st.error, at, Some(c.w - 18.0));
        height += used + 2.0;
    }
    if !case.location.is_empty() && case.status == CaseStatus::Fail {
        let width = c.width(&case.location, st.mono_dim);
        c.label(&case.location, st.mono_dim, right - width, 4.0);
    }
    height
}
