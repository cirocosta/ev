//! A table row: the cells of one row of a table, in the columns the
//! whole table shares.
//!
//! The old viewer fits a table to its content, and so does this: a
//! column is as wide as its widest cell or its header, whichever is
//! wider, times 1.02 plus 2, plus the half gap (8) it holds on each side
//! that has a neighbor, and at most 240; no column is narrower than its
//! longest word. The widest body cells and the header come from the
//! table's shared shape (`TableShape::candidates`, `heads`), so every
//! row of the table agrees on the edges; they are measured here, shaped
//! in the styles they are drawn in (the header is medium, inline code is
//! monospaced). A cell of fewer characters that is wider in points sets
//! the width, as in the old viewer, which measures every cell. When the columns
//! together are wider than 860 points, or than the room the row has, the
//! widest shrink evenly down to 160. A column whose cells are all
//! numbers and that has no alignment of its own is set right. Header
//! text is 12 points, medium and muted; cells are 12.5; the header's
//! rule is the full border and the rows' are fainter.
//!
//! The rule after a table's last row is dropped, as the old table does
//! (the last row's shape says so: `TableShape::last`). Not as the old
//! table: one that still does not fit its room shrinks past the floors
//! instead of scrolling sideways.

use std::ops::Range;

use ev_draw::color::{Paint, PaletteIndex};
use ev_draw::geom::{Point, Rect};
use ev_draw::instance::Instance;
use ev_draw::text::{Align as TextAlign, TextStyle};
use ev_live::row::model::{Align, Span, TableShape, TextBlock};
use ev_ui::slot;

use super::text::{inline, runs};
use super::{Canvas, tint};

/// The widest a column grows, about 32 characters.
const MAX_COLUMN: f32 = 240.0;
/// The narrowest a wide column shrinks to so that others fit.
const MIN_COLUMN: f32 = 160.0;
/// The widest a table is: the old `theme::MEASURE`.
pub const MEASURE: f32 = 860.0;
/// The space between two columns, half on each side.
const GAP: f32 = 16.0;
/// The padding above and below a cell's line.
const ROW_PAD: f32 = crate::theme::space::S4;
/// The size of a cell's text and of the header's.
const CELL_TEXT: f32 = 12.5;
const HEAD_TEXT: f32 = 12.0;

/// The height a table row takes before it is painted.
pub fn estimate(cells: &[Range<u32>], w: f32, per: f32, line: f32) -> f32 {
    let cols = cells.len().max(1) as f32;
    let widest = cells
        .iter()
        .map(|r| (r.end - r.start) as f32)
        .fold(0.0, f32::max);
    2.0 * ROW_PAD
        + ((widest * per) / (w / cols - 16.0).max(20.0))
            .ceil()
            .max(1.0)
            * line
}

/// What a column needs: its widest text on one line and its longest word,
/// before the slack and the gaps.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Natural {
    pub line: f32,
    pub word: f32,
}

impl Natural {
    fn max(self, other: Natural) -> Natural {
        Natural {
            line: self.line.max(other.line),
            word: self.word.max(other.word),
        }
    }
}

/// The natural sizes of the columns of `shape`: each the larger of its
/// widest body candidate and its header, which `measure` sizes (given the
/// text, its spans, and `true` for a header, which is set in a heavier
/// face), with the old viewer's
/// slack (1.02 and 2) and the gaps the column holds on each side that
/// has a neighbor.
pub fn natural(
    shape: &TableShape,
    mut measure: impl FnMut(&str, &[Span], bool) -> Natural,
) -> Vec<Natural> {
    let count = shape.columns.len();
    (0..count)
        .map(|n| {
            // a shape with no candidates names its widest cell, plain
            let body = match shape.candidates.get(n).filter(|c| !c.is_empty()) {
                Some(cells) => cells
                    .iter()
                    .map(|cell| measure(&cell.text, &cell.spans, false))
                    .fold(Natural::default(), Natural::max),
                None => shape
                    .widest
                    .get(n)
                    .map_or_else(Natural::default, |t| measure(t, &[], false)),
            };
            let head = shape
                .heads
                .get(n)
                .map_or_else(Natural::default, |h| measure(&h.text, &h.spans, true));
            let widest = body.max(head);
            let neighbors = f32::from(u8::from(n > 0)) + f32::from(u8::from(n + 1 < count));
            let slack = |w: f32| (w * 1.02 + 2.0).ceil() + neighbors * GAP / 2.0;
            Natural {
                line: slack(widest.line),
                word: slack(widest.word),
            }
        })
        .collect()
}

/// Fits columns of `natural` sizes in `room`: each as wide as its text up
/// to [`MAX_COLUMN`]; when they do not fit, the narrow ones keep their
/// width and the wide ones share the rest evenly, down to [`MIN_COLUMN`].
/// No column is narrower than its longest word (up to the cap). What still does not fit
/// shares the room (the old table scrolls sideways; this one has no
/// scroller).
pub fn fit(natural: &[Natural], room: f32) -> Vec<f32> {
    // the old table keeps an unbreakable word whole and scrolls; this
    // one breaks it at the cap, so the longest word counts up to there
    let word = |s: &Natural| s.word.min(MAX_COLUMN);
    let mut widths: Vec<f32> = natural.iter().map(|s| s.line.min(MAX_COLUMN)).collect();
    if widths.iter().sum::<f32>() <= room {
        return widths;
    }
    let mut order: Vec<usize> = (0..widths.len()).collect();
    order.sort_by(|&a, &b| widths[a].total_cmp(&widths[b]));
    let mut left = room;
    for (done, &n) in order.iter().enumerate() {
        let share = left / (order.len() - done) as f32;
        let floor = word(&natural[n]).max(MIN_COLUMN.min(widths[n]));
        widths[n] = widths[n].min(share.max(floor).floor());
        left -= widths[n];
    }
    let total: f32 = widths.iter().sum();
    if total > room {
        for width in &mut widths {
            *width = (*width * room / total).floor();
        }
    }
    widths
}

/// The alignment of column `n`: as written, else right for a column of
/// numbers, else left.
pub fn alignment(aligns: &[Align], shape: &TableShape, n: usize) -> Align {
    match aligns.get(n).copied().unwrap_or(Align::None) {
        Align::None if shape.columns.get(n).is_some_and(|c| c.numeric) => Align::Right,
        other => other,
    }
}

/// Paints one row of a table at `(x, w, y)`, the body's left edge, width
/// and top; returns its height.
pub fn row(
    c: &mut Canvas,
    b: &TextBlock,
    base: TextStyle,
    (header, cells, aligns, shape): (bool, &[Range<u32>], &[Align], &TableShape),
    (left, _width, top_of_row): (f32, f32, f32),
) -> f32 {
    let st = c.st;
    let cell = TextStyle {
        size: CELL_TEXT,
        line_height: (CELL_TEXT * 1.5).round(),
        ..base
    };
    let style = if header {
        TextStyle {
            size: HEAD_TEXT,
            line_height: (HEAD_TEXT * 1.5).round(),
            ..tint(st.row_title_new, slot::TEXT_DIM)
        }
    } else {
        cell
    };
    // the table may run past the reading column, up to its own measure
    let room = MEASURE.min((c.cx.width - left - 12.0).max(80.0));
    let head_style = TextStyle {
        size: HEAD_TEXT,
        line_height: (HEAD_TEXT * 1.5).round(),
        ..tint(st.row_title_new, slot::TEXT_DIM)
    };
    let sizes = natural(shape, |text, spans, head| {
        let style = if head { head_style } else { cell };
        // each piece in the face its spans give it: code is mono
        let width = |range: Range<usize>| {
            let piece = &text[range.clone()];
            if piece.is_empty() {
                return 0.0;
            }
            c.shape(piece, &runs(&c.st, style, text, spans, range))
                .width()
        };
        Natural {
            line: width(0..text.len()),
            word: text
                .split_whitespace()
                .map(|w| {
                    let start = w.as_ptr().addr() - text.as_ptr().addr();
                    width(start..start + w.len())
                })
                .fold(0.0, f32::max),
        }
    });
    let widths = fit(&sizes, room);
    let count = widths.len();
    let mut at = left;
    let mut tallest = style.line_height;
    for (n, text) in cells.iter().enumerate() {
        let width = widths.get(n).copied().unwrap_or(MIN_COLUMN);
        let before = if n > 0 { GAP / 2.0 } else { 0.0 };
        let after = if n + 1 < count { GAP / 2.0 } else { 0.0 };
        let inner = (width - before - after).max(20.0);
        let range = (text.start as usize).min(b.text.len())..(text.end as usize).min(b.text.len());
        let align = match alignment(aligns, shape, n) {
            Align::Right => TextAlign::End,
            Align::Center => TextAlign::Center,
            Align::None | Align::Left => TextAlign::Start,
        };
        let origin = Point::new(at + before, top_of_row + ROW_PAD);
        let h = inline(c, b, style, range, origin, inner, align);
        tallest = tallest.max(h);
        at += width;
    }
    let height = ROW_PAD + tallest + ROW_PAD;
    // the header's rule is the full border; the rows' are fainter
    let alpha = if header { 255 } else { 153 };
    let rule = Paint::Indexed {
        index: PaletteIndex(slot::BORDER),
        alpha,
    };
    // the old table has no rule after its last row
    if header || !shape.last {
        c.cx.builder.back(Instance::quad(
            Rect::new(left, top_of_row + height - 1.0, (at - left).max(1.0), 1.0),
            rule,
        ));
    }
    height
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ev_live::row::model::TableColumn;
    use ev_live::row::{Candidate, SpanStyle};

    use super::*;

    fn shape(heads: &[&str], widest: &[&str], numeric: &[bool]) -> TableShape {
        TableShape {
            columns: numeric
                .iter()
                .map(|&numeric| TableColumn {
                    align: Align::None,
                    numeric,
                    width: 0,
                    chars: 0,
                })
                .collect(),
            widest: widest.iter().map(|t| Arc::from(*t)).collect(),
            heads: heads
                .iter()
                .map(|t| Candidate {
                    text: Arc::from(*t),
                    spans: Arc::from([]),
                })
                .collect(),
            candidates: Vec::new(),
            rows: 3,
            last: false,
        }
    }

    /// Seven points a character, a heavier header at eight.
    fn measure(text: &str, head: bool) -> Natural {
        let per = if head { 8.0 } else { 7.0 };
        Natural {
            line: text.chars().count() as f32 * per,
            word: text
                .split_whitespace()
                .map(|w| w.chars().count() as f32 * per)
                .fold(0.0, f32::max),
        }
    }

    #[test]
    fn a_header_wider_than_its_cells_sets_the_column() {
        // "Worker" is 48 points in the header's face; its cells are one
        // character, 7 points: the column is the header's, not the cell's
        let s = shape(&["Worker", "n"], &["s", "12"], &[false, true]);
        let sizes = natural(&s, |t, _, h| measure(t, h));
        // 48 * 1.02 + 2 = 50.96 -> 51, plus the 8 the first column holds
        // next to its neighbor
        assert_eq!(sizes[0].line, 59.0);
        // the last column: 14 and 8 points, the larger is the cell's
        assert_eq!(sizes[1].line, (14.0f32 * 1.02 + 2.0).ceil() + 8.0);
        let widths = fit(&sizes, 860.0);
        assert!(widths[0] >= 59.0, "{widths:?}");
        assert_eq!(widths, [59.0, 25.0]);
    }

    #[test]
    fn a_cell_wider_than_its_header_sets_the_column_up_to_240() {
        let long = "x ".repeat(30);
        let s = shape(&["a"], &[&long], &[false]);
        let widths = fit(&natural(&s, |t, _, h| measure(t, h)), 860.0);
        assert_eq!(widths, [240.0]);
    }

    #[test]
    fn a_column_is_never_narrower_than_its_longest_word() {
        let long = Natural {
            line: 400.0,
            word: 210.0,
        };
        let other = Natural {
            line: 400.0,
            word: 20.0,
        };
        // 190 would be the even share; the word keeps its 210
        assert_eq!(fit(&[long, other], 400.0), [210.0, 190.0]);
        // a word past the cap is broken at the cap
        let huge = Natural {
            line: 900.0,
            word: 900.0,
        };
        assert_eq!(fit(&[huge], 860.0), [240.0]);
    }

    #[test]
    fn wide_columns_share_the_room_down_to_the_floor() {
        let long = "x ".repeat(60);
        let s = shape(&["a", "b", "c"], &[&long, &long, "z"], &[false; 3]);
        let widths = fit(&natural(&s, |t, _, h| measure(t, h)), 500.0);
        assert!(widths.iter().sum::<f32>() <= 500.0, "{widths:?}");
        assert!(
            widths[0] >= MIN_COLUMN && widths[1] >= MIN_COLUMN,
            "{widths:?}"
        );
        // the narrow one keeps what it needs
        assert!(widths[2] < 40.0);
    }

    #[test]
    fn a_shorter_cell_of_code_that_is_wider_in_points_sets_the_column() {
        let plain = "local, production dump";
        let code = "make dump-prod now";
        let mut s = shape(&["a"], &[plain], &[false]);
        let span = Span {
            range: 0..u32::try_from(code.len()).unwrap(),
            style: SpanStyle(SpanStyle::CODE),
            link: None,
            target: None,
        };
        s.candidates = vec![Arc::from([
            Candidate {
                text: plain.into(),
                spans: Arc::from([]),
            },
            Candidate {
                text: code.into(),
                spans: Arc::from([span]),
            },
        ])];
        // prose takes 7 points a character, code 9: 154 against 162
        let face = |text: &str, spans: &[Span], head: bool| {
            let mut n = measure(text, head);
            let code: u32 = spans.iter().map(|s| s.range.end - s.range.start).sum();
            n.line += f32::from(u16::try_from(code).unwrap()) * 2.0;
            n
        };
        assert!(plain.chars().count() > code.chars().count());
        let sizes = natural(&s, face);
        assert_eq!(sizes[0].line, (18.0f32 * 9.0 * 1.02 + 2.0).ceil());
        // and measuring the widest cell alone, as before, misses it
        s.candidates.clear();
        let alone = natural(&s, face);
        assert!(alone[0].line < sizes[0].line);
    }

    /// The table of `src` as the parser shapes it.
    fn parsed(src: &str) -> Arc<TableShape> {
        use ev_live::row::internals::parse;
        use ev_live::row::{BlockKind, Role};
        parse(src, Role::Answer)
            .blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockKind::TableRow { shape, .. } => Some(Arc::clone(shape)),
                _ => None,
            })
            .unwrap()
    }

    /// Three points a character; code and bold take three more.
    fn styled(text: &str, spans: &[Span], head: bool) -> Natural {
        let marked: u32 = spans
            .iter()
            .filter(|s| s.style.has(SpanStyle::CODE) || s.style.has(SpanStyle::BOLD))
            .map(|s| s.range.end - s.range.start)
            .sum();
        let line = text.chars().count() as f32 * 3.0 + marked as f32 * 3.0;
        let _ = head;
        Natural { line, word: line }
    }

    #[test]
    fn an_inline_code_header_is_measured_in_the_face_it_is_drawn() {
        let s = parsed("| `iiiiiiiiiiii` |\n|--|\n| x |\n");
        let sizes = natural(&s, styled);
        // twelve characters of code: 72 points, not the 36 of plain text
        assert_eq!(sizes[0].line, (72.0f32 * 1.02 + 2.0).ceil());
        assert!(fit(&sizes, 860.0)[0] < MAX_COLUMN);
    }

    #[test]
    fn a_bold_header_is_measured_in_the_face_it_is_drawn() {
        let s = parsed("| **iiiiiiiiiiii** |\n|--|\n| x |\n");
        let sizes = natural(&s, styled);
        assert_eq!(sizes[0].line, (72.0f32 * 1.02 + 2.0).ceil());
    }

    #[test]
    fn a_numeric_column_is_set_right_unless_it_says_otherwise() {
        let s = shape(&["a", "b"], &["x", "1"], &[false, true]);
        assert_eq!(alignment(&[Align::None, Align::None], &s, 0), Align::None);
        assert_eq!(alignment(&[Align::None, Align::None], &s, 1), Align::Right);
        assert_eq!(alignment(&[Align::None, Align::Left], &s, 1), Align::Left);
        assert_eq!(alignment(&[], &s, 1), Align::Right);
    }
}
