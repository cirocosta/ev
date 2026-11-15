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

use super::{Canvas, LABEL, chevron, fmt, lines_guess, tint};
use crate::chrome::thousands;
use crate::feed::hit::Hit;
use crate::feed::model::Next;
use crate::icons::Icon;
use crate::theme::{CODE_LINE, slots};

/// Lines of a preview chunk that has more after it.
const FULL_PREVIEW: u32 = 15;
/// What the old viewer indents a result and a diff by, past the call's
/// own text: its `ml` of 34 less the 20 of the activity's own indent.
const BLOCK_X: f32 = 14.0;
/// Space inside an output block, right of its rule (`pl_3`).
const PAD: f32 = 12.0;
/// The height of a block's footer line ("Show full output").
const FOOTER: f32 = 24.0;
/// The height of a test row.
const TEST_LINE: f32 = 26.0;
/// A diff's line, and the old viewer's lines before its cut.
const DIFF_LINE: f32 = 20.0;
const DIFF_SHOWN: usize = 10;
/// A diff's width of a character of code, for its number columns.
const CHAR_WIDTH: f32 = 7.2;
/// Space above a block's first row and below its last (`my_1`, and a
/// diff's `mt_1` and `mb_2`).
const OUTPUT_MARGIN: f32 = 4.0;
const DIFF_TOP: f32 = 4.0;
const DIFF_BOTTOM: f32 = 8.0;

/// The footer of a terminal surface's preview: how much the preview
/// leaves out. A surface that is no longer than its preview has none.
fn terminal_hidden(chunk: &OutputChunk) -> bool {
    chunk.kind == OutputKind::Terminal && chunk.preview && chunk.remaining > 0
}

/// An output chunk's height from its line count and length, without
/// reading its text: a tab that catches up estimates every new row on the
/// UI thread, and scanning each chunk's bytes there cost 0.3 us a row.
/// Long lines that wrap count by bytes; a few of them among short lines
/// estimate low until the row is prepared.
pub fn estimate_output(chunk: &OutputChunk, width: f32) -> f32 {
    let lines = if matches!(chunk.kind, OutputKind::Truncated | OutputKind::Omitted) {
        1.0
    } else {
        let per_line = ((width - BLOCK_X - PAD - 1.0) / 7.2).max(8.0);
        let bytes = chunk.range.end.saturating_sub(chunk.range.start) as f32;
        (chunk.lines.max(1) as f32).max((bytes / per_line).ceil())
    };
    let footer =
        if chunk.preview && chunk.lines >= FULL_PREVIEW || terminal_hidden(chunk) || chunk.more {
            FOOTER
        } else {
            0.0
        };
    lines * CODE_LINE + 2.0 * (OUTPUT_MARGIN + 4.0) + footer
}

/// A diff chunk's height, `shown` when its fold is open (or it has none).
pub fn estimate_diff(chunk: &DiffChunk, shown: bool) -> f32 {
    if chunk.hidden > 0 && !shown {
        return DIFF_TOP + DIFF_SHOWN as f32 * DIFF_LINE + FOOTER + DIFF_BOTTOM;
    }
    DIFF_TOP + chunk.lines.len() as f32 * DIFF_LINE + DIFF_BOTTOM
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

/// A chunk of a tool result, or the line that says how much was cut: as
/// the old viewer sets it, with no fill, a 1 pt rule at its left and the
/// text 12 points in, muted.
pub fn output(c: &mut Canvas, chunk: &OutputChunk) -> f32 {
    let st = c.st;
    let (rule_x, w) = (c.left + BLOCK_X, c.w - BLOCK_X);
    let x = rule_x + 1.0 + PAD;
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
    let top_margin = if first { OUTPUT_MARGIN } else { 0.0 };
    let top_pad = if first { 4.0 } else { 0.0 };
    let style = super::lined(tint(st.mono, slot::TEXT_DIM), CODE_LINE);
    let origin = Point::new(x, top_margin + top_pad);
    let room = (w - 1.0 - PAD).max(40.0);
    let text_h = if chunk.kind == OutputKind::Omitted {
        c.put(
            "Earlier output omitted",
            lined_faint(&st),
            origin,
            Some(room),
        )
    } else if chunk.kind == OutputKind::Truncated {
        let mut count = String::new();
        thousands(chunk.remaining, &mut count);
        let line = format!("\u{2026} {count} more characters not shown");
        c.put(&line, lined_faint(&st), origin, Some(room))
    } else {
        let text = chunk.text();
        match c.row.found() {
            Some(found) => {
                let runs = super::mark(vec![crate::text::run(text, style)], 0, found);
                c.put_runs((text, &runs), origin, Some(room), None).height
            }
            None => c.put(text, style, origin, Some(room)),
        }
    };
    let bottom_pad = if joined { 0.0 } else { 4.0 };
    let footer_h = if footer.is_some() { FOOTER } else { 0.0 };
    let block_h = top_pad + text_h + footer_h + bottom_pad;
    // the rule runs down the whole block
    c.quad(
        Rect::new(rule_x, top_margin, 1.0, block_h),
        slot::BORDER,
        0.0,
    );
    if let Some(text) = footer {
        let y = top_margin + top_pad + text_h;
        let (width, _) = footer_line(c, &text, (x, y), slot::TEXT_DIM);
        c.hit(Rect::new(rule_x, y, width + PAD, FOOTER), Hit::ShowMore);
    }
    top_margin + block_h + if joined { 0.0 } else { OUTPUT_MARGIN }
}

/// Faint monospace for the notes of a result.
fn lined_faint(st: &crate::theme::Styles) -> TextStyle {
    super::lined(tint(st.mono, slots::FAINT), CODE_LINE)
}

/// A footer line of a block: the chevron icon, 4 points, the words in 12
/// point sans. Returns the width it took and its height.
fn footer_line(c: &mut Canvas, text: &str, (x, y): (f32, f32), ink: u8) -> (f32, f32) {
    c.icon(
        Icon::ChevronDown,
        Point::new(x, y + (FOOTER - 12.0) / 2.0),
        12.0,
        ink,
    );
    let style = tint(c.st.faint, ink);
    let width = c.label(text, style, x + 16.0, y + (FOOTER - LABEL) / 2.0);
    (16.0 + width, FOOTER)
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

/// The digits of the largest line number of the chunk; none when its
/// lines have none (a diff the server recorded without numbers).
fn digits(chunk: &DiffChunk) -> usize {
    let largest = chunk
        .lines
        .iter()
        .map(|l| l.old.max(l.new))
        .max()
        .unwrap_or(0);
    if largest == 0 {
        0
    } else {
        largest.ilog10() as usize + 1
    }
}

/// A chunk of a file change, as the old viewer sets it: no box, a 1 pt
/// rule at the left, 20 point lines tinted by the color of the change
/// (9 percent) with a bar at their left edge (solid for an added line,
/// dashed for a removed one), the number columns when the lines have
/// numbers, the marker, then the code. A diff that has more chunks shows
/// 10 lines of the first until it is opened.
pub fn diff(c: &mut Canvas, chunk: &DiffChunk) -> f32 {
    let st = c.st;
    let (x, w) = (c.left + BLOCK_X, c.w - BLOCK_X);
    let open = c.row.open();
    let first = !chunk.more;
    let more_after = c.row.next() == Next::DiffMore;
    let joined = more_after && (open || chunk.more);
    // a long diff's first chunk shows 10 lines and the control while
    // closed; once opened a single chunk has no control, as in the old
    // viewer, and a longer diff ends in "Show less"
    let cut = first && chunk.hidden > 0 && !open;
    let shown = if cut { DIFF_SHOWN } else { chunk.lines.len() };
    let footer = if cut {
        Some("")
    } else if chunk.more && !joined {
        Some("Show less")
    } else {
        None
    };
    let top = if first { DIFF_TOP } else { 0.0 };
    let digits = digits(chunk);
    let gutter_w = digits as f32 * CHAR_WIDTH + 14.0;
    let numbers = if digits > 0 { 2.0 * gutter_w } else { 0.0 };
    // a 3 point bar, the numbers, then 16 for the marker
    // measured against the old viewer's captures: its code sits 1 point
    // right of the marker's column, which itself sits 1 right (the
    // frame's rule)
    let marker_x = x + 1.0 + 3.0 + numbers + 4.0;
    let text_x = x + 1.0 + 3.0 + numbers + 16.0 + 1.0;
    let advance = CHAR_WIDTH;
    let max = columns(x + w - 12.0 - text_x, advance);

    // the texts of the lines, one shaping each, on 20 point lines
    let mono = super::lined(tint(st.mono, slots::CODE_TEXT), DIFF_LINE);
    let dim = super::lined(tint(st.mono, slots::FAINT), DIFF_LINE);
    let add = super::lined(tint(st.mono, slots::RUNNING), DIFF_LINE);
    let del = super::lined(tint(st.mono, slots::FAILED), DIFF_LINE);
    let faint = super::lined(tint(st.mono, slots::FAINT), DIFF_LINE);
    let lines = &chunk.lines[..shown];
    let count = lines.len();
    let mut code = String::with_capacity(chunk.text.len() + count);
    let mut code_runs: Vec<StyleRun> = Vec::with_capacity(count);
    // where each line starts in `code`, and how many of its bytes are
    // text rather than the ellipsis that ends a cut line
    let mut at: Vec<(usize, usize)> = Vec::with_capacity(count);
    let mut marks = String::with_capacity(count * 2);
    let mut mark_runs: Vec<StyleRun> = Vec::with_capacity(count);
    // the old and the new numbers, a text each
    let mut gutter: [(String, Vec<StyleRun>); 2] = Default::default();
    for (index, line) in lines.iter().enumerate() {
        let before = code.len();
        clip(chunk.line_text(line), max, &mut code);
        let cut_line = chunk.line_text(line).chars().nth(max).is_some();
        at.push((
            before,
            code.len() - before - if cut_line { '\u{2026}'.len_utf8() } else { 0 },
        ));
        if index + 1 < count {
            code.push('\n');
        }
        code_runs.push(StyleRun {
            len: u32::try_from(code.len() - before).unwrap_or(u32::MAX),
            style: if line.kind == DiffKind::Hunk {
                dim
            } else {
                mono
            },
        });
        let (sign, sign_style) = match line.kind {
            DiffKind::Added => ("+", add),
            DiffKind::Removed => ("-", del),
            _ => (" ", dim),
        };
        let before = marks.len();
        marks.push_str(sign);
        if index + 1 < count {
            marks.push('\n');
        }
        mark_runs.push(StyleRun {
            len: u32::try_from(marks.len() - before).unwrap_or(u32::MAX),
            style: sign_style,
        });
        if digits > 0 {
            for (column, n) in [line.old, line.new].into_iter().enumerate() {
                let cell = if n == 0 {
                    String::new()
                } else {
                    format!("{n:>digits$}")
                };
                let (text, runs) = &mut gutter[column];
                let before = text.len();
                text.push_str(&cell);
                if index + 1 < count {
                    text.push('\n');
                }
                runs.push(StyleRun {
                    len: u32::try_from(text.len() - before).unwrap_or(u32::MAX),
                    style: faint,
                });
            }
        }
    }
    for (index, line) in lines.iter().enumerate() {
        let y = top + index as f32 * DIFF_LINE;
        let (tint_slot, bar) = match line.kind {
            DiffKind::Added => (slots::ADDED, Some(slots::RUNNING)),
            DiffKind::Removed => (slots::REMOVED, Some(slots::FAILED)),
            DiffKind::Hunk => (slots::HUNK, None),
            DiffKind::Context => continue,
        };
        c.quad(Rect::new(x, y, w, DIFF_LINE), tint_slot, 0.0);
        // the words that changed, on a stronger tint of the same color
        if let (Some(range), Some(&(start, len))) = (chunk.mark_of(index), at.get(index)) {
            let (from, to) = (range.start as usize, (range.end as usize).min(len));
            if from < to {
                let line_text = &code[start..start + len];
                let before = c.width(&line_text[..from], mono);
                let words = c.width(&line_text[from..to], mono);
                let ink = if line.kind == DiffKind::Added {
                    slots::ADDED_WORD
                } else {
                    slots::REMOVED_WORD
                };
                c.quad(Rect::new(text_x + before, y, words, DIFF_LINE), ink, 0.0);
            }
        }
        match (line.kind, bar) {
            (DiffKind::Added, Some(ink)) => c.quad(Rect::new(x, y, 3.0, DIFF_LINE), ink, 0.0),
            (DiffKind::Removed, Some(ink)) => {
                // dashed: 2 points wide, 2 on and 2 off
                let mut at = 0.0;
                while at < DIFF_LINE {
                    let len = (DIFF_LINE - at).min(2.0);
                    c.quad(Rect::new(x, y + at, 2.0, len), ink, 0.0);
                    at += 4.0;
                }
            }
            _ => {}
        }
    }
    if count > 0 {
        let text_top = top;
        c.put_runs(
            (&marks, &mark_runs),
            Point::new(marker_x, text_top),
            None,
            None,
        );
        // each number ends 8 points before the right edge of its column
        for (column, (text, runs)) in gutter.iter().enumerate() {
            if digits > 0 {
                let at = x + 3.0 + column as f32 * gutter_w + 6.0;
                c.put_runs((text, runs), Point::new(at, text_top), None, None);
            }
        }
        c.put_runs(
            (&code, &code_runs),
            Point::new(text_x, text_top),
            None,
            None,
        );
    }
    let mut y = top + count as f32 * DIFF_LINE;
    if chunk.omitted > 0 && !cut {
        let text = format!(
            "\u{2026} {} left out",
            fmt::count(chunk.omitted, "line", "lines")
        );
        c.label(&text, tint(st.faint, slots::FAINT), text_x, y + 3.0);
        y += FOOTER;
    }
    if let Some(words) = footer {
        // the old control: 24 high, its chevron under the bar and the
        // numbers, its words in 13 point muted
        let words = if cut {
            format!("Show {} more lines", chunk.hidden)
        } else {
            words.to_owned()
        };
        let at = x + 3.0 + numbers;
        c.icon(
            Icon::ChevronDown,
            Point::new(at, y + (FOOTER - 12.0) / 2.0),
            12.0,
            slot::TEXT_DIM,
        );
        let width = c.label(
            &words,
            tint(st.thought, slot::TEXT_DIM),
            at + 16.0,
            y + (FOOTER - LABEL) / 2.0,
        );
        c.hit(Rect::new(x, y, 16.0 + width + 24.0, FOOTER), Hit::ShowMore);
        y += FOOTER;
    }
    // the rule hangs from the box's top to its bottom
    c.quad(Rect::new(x, top, 1.0, y - top), slot::BORDER, 0.0);
    y + if joined { 0.0 } else { DIFF_BOTTOM }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(source: &str, range: std::ops::Range<u32>, lines: u32) -> OutputChunk {
        OutputChunk {
            kind: OutputKind::Command,
            source: source.into(),
            range,
            first_line: 1,
            lines,
            preview: false,
            more: false,
            remaining: 0,
        }
    }

    #[test]
    fn short_lines_estimate_as_the_text_does() {
        let text = "cargo test\n   Compiling ev\nok\n\ndone";
        let c = chunk(text, 0..u32::try_from(text.len()).unwrap(), 5);
        let w = 600.0;
        let read = lines_guess(text, w - BLOCK_X - PAD - 1.0, 7.2);
        assert_eq!(read, 5.0);
        let from_text = read * CODE_LINE + 2.0 * (OUTPUT_MARGIN + 4.0);
        assert_eq!(estimate_output(&c, w), from_text);
    }

    #[test]
    fn a_long_line_wraps_by_its_bytes() {
        let text = "x".repeat(2_000);
        let c = chunk(&text, 0..2_000, 1);
        let w = 600.0;
        let per_line = ((w - BLOCK_X - PAD - 1.0) / 7.2).max(8.0);
        let rows = (2_000.0 / per_line).ceil();
        assert!(rows > 1.0);
        assert_eq!(
            estimate_output(&c, w),
            rows * CODE_LINE + 2.0 * (OUTPUT_MARGIN + 4.0)
        );
    }
}
