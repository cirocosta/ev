//! A table row: the cells of one row of a table, in the columns the
//! whole table shares.
//!
//! The old viewer fits a table to its content, and so does this: a
//! column is as wide as its widest cell or its header, whichever is
//! wider, times 1.02 plus 2, plus the half gap (8) it holds on each side
//! that has a neighbor, initially capped at 240. Spare body width first
//! keeps a longer unbreakable word (a path) whole when it fits, shortest
//! first, then goes to prose columns that still wrap. No column is narrower than its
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

/// The initial column cap, about 32 characters.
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
pub fn estimate(cells: &[Range<u32>], shape: &TableShape, w: f32) -> f32 {
    let w = w.min(MEASURE);
    let per = CELL_TEXT * 0.52;
    let widths = shape.columns.iter().map(|column| {
        let base = (column.width as f32 * per + GAP).min(MAX_COLUMN);
        let growth = if column.numeric {
            0.0
        } else {
            (column.prose_width as f32 * per + GAP - base).max(0.0)
        };
        (base, growth)
    });
    let (used, demand) = widths
        .clone()
        .fold((0.0, 0.0), |(used, demand), (base, growth)| {
            (used + base, demand + growth)
        });
    let fraction = ((w - used).max(0.0) / demand.max(1.0)).min(1.0);
    let shrink = (w / used.max(1.0)).min(1.0);
    let lines = cells
        .iter()
        .zip(widths)
        .map(|(cell, (base, growth))| {
            let room = ((base + fraction * growth) * shrink - GAP).max(20.0);
            ((cell.end - cell.start) as f32 * per / room).ceil()
        })
        .fold(1.0, f32::max);
    2.0 * ROW_PAD + lines * (CELL_TEXT * 1.5).round()
}

/// What a column needs: its widest text on one line and its longest word,
/// before the slack and the gaps.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Natural {
    pub line: f32,
    pub word: f32,
    // widest breakable cell, independent of any long token in another cell
    growth: f32,
}

impl Natural {
    fn max(self, other: Natural) -> Natural {
        Natural {
            line: self.line.max(other.line),
            word: self.word.max(other.word),
            growth: self.growth.max(other.growth),
        }
    }

    fn breakable(mut self) -> Self {
        if self.line > self.word && self.word < MAX_COLUMN {
            self.growth = self.line;
        }
        self
    }
}

/// Measures a cell and its longest word. `width` must return the same
/// measurement for an identical range, even if its cache state changes.
/// If the whole cell is the word, both requests cover the same bytes and
/// style runs.
fn measure_text(text: &str, mut width: impl FnMut(Range<usize>) -> f32) -> Natural {
    let line = width(0..text.len());
    let word = text
        .split_whitespace()
        .map(|w| {
            if w.len() == text.len() {
                return line;
            }
            let start = w.as_ptr().addr() - text.as_ptr().addr();
            width(start..start + w.len())
        })
        .fold(0.0, f32::max);
    Natural {
        line,
        word,
        growth: 0.0,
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
                    .map(|cell| measure(&cell.text, &cell.spans, false).breakable())
                    .fold(Natural::default(), Natural::max),
                None => shape
                    .widest
                    .get(n)
                    .map_or_else(Natural::default, |t| measure(t, &[], false).breakable()),
            };
            let head = shape.heads.get(n).map_or_else(Natural::default, |h| {
                measure(&h.text, &h.spans, true).breakable()
            });
            let widest = body.max(head);
            let neighbors = f32::from(u8::from(n > 0)) + f32::from(u8::from(n + 1 < count));
            let slack = |w: f32| (w * 1.02 + 2.0).ceil() + neighbors * GAP / 2.0;
            Natural {
                line: slack(widest.line),
                word: slack(widest.word),
                growth: if shape.columns[n].numeric {
                    0.0
                } else {
                    slack(widest.growth)
                },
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
fn fit(natural: &[Natural], room: f32, growth_room: f32) -> Vec<f32> {
    // the old table keeps an unbreakable word whole and scrolls; this
    // one breaks it at the cap, so the longest word counts up to there
    let word = |s: &Natural| s.word.min(MAX_COLUMN);
    let mut widths: Vec<f32> = natural.iter().map(|s| s.line.min(MAX_COLUMN)).collect();
    let total = widths.iter().sum::<f32>();
    if total <= room {
        // a word past the cap (a path, an identifier) is kept whole when
        // the table's room can hold it: broken mid-token it reads worse
        // than prose that wraps one more line beside it. Like the table,
        // it may run past the reading column. A column whose widest cell
        // is the word alone (a column of paths) goes before one where the
        // word sits in longer text, then the shortest first
        // A table has a handful of columns: picking the next fitting
        // word by a scan allocates nothing, on every row it prepares
        let mut room_left = room - total;
        for in_prose in [false, true] {
            while room_left > 0.0 {
                let next = (0..widths.len())
                    .filter(|&n| (natural[n].line > natural[n].word) == in_prose)
                    .map(|n| (n, natural[n].word - widths[n]))
                    .filter(|&(_, need)| need > 0.0 && need <= room_left)
                    .min_by(|a, b| a.1.total_cmp(&b.1));
                let Some((n, need)) = next else { break };
                widths[n] = natural[n].word;
                room_left -= need;
            }
        }
        // prose grows only within the reading column
        let spare = growth_room.min(room) - (room - room_left);
        if spare > 0.0 {
            let demand = |size: &Natural, width: f32| (size.growth - width).max(0.0);
            let needed = natural
                .iter()
                .zip(&widths)
                .map(|(s, &w)| demand(s, w))
                .sum::<f32>();
            if needed > 0.0 {
                let fraction = (spare / needed).min(1.0);
                for (size, width) in natural.iter().zip(&mut widths) {
                    *width += (demand(size, *width) * fraction).floor();
                }
            }
        }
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
    (left, width, top_of_row): (f32, f32, f32),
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
            // candidate spans are ordered and disjoint. only visit those
            // that intersect this word, not the rest of the cell.
            let first = spans.partition_point(|s| (s.range.end as usize) <= range.start);
            let spans = &spans[first..];
            let last = spans.partition_point(|s| (s.range.start as usize) < range.end);
            c.shape(piece, &runs(&c.st, style, text, &spans[..last], range))
                .width()
        };
        measure_text(text, width)
    });
    let widths = fit(&sizes, room, width);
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
                    prose_width: 0,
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
            growth: 0.0,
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
        let widths = fit(&sizes, 860.0, 640.0);
        assert!(widths[0] >= 59.0, "{widths:?}");
        assert_eq!(widths, [59.0, 25.0]);
    }

    #[test]
    fn spare_room_goes_to_prose_not_the_short_column() {
        let prose = "Review the changed paths before landing. ".repeat(4);
        let s = shape(&["PR", "Next step"], &["1", &prose], &[true, false]);
        let sizes = natural(&s, |t, _, h| measure(t, h));
        let wide = fit(&sizes, 860.0, 640.0);
        let narrow = fit(&sizes, 220.0, 220.0);
        assert_eq!(wide[0], sizes[0].line);
        assert_eq!(narrow[0], wide[0]);
        assert!(narrow.iter().sum::<f32>() <= 220.0);
        assert_eq!(wide.iter().sum::<f32>(), 640.0, "{wide:?}");
    }

    #[test]
    fn a_long_token_neither_vetoes_nor_drives_prose_growth() {
        let token = "x".repeat(120);
        let prose = "Check the logs and rerun the slow test before merging.";
        let table = format!("| Review | Next step |\n|---|---|\n| 1 | `{token}` |\n");
        let widths = |text: &str| {
            fit(
                &natural(&parsed(text), |t, _, h| measure(t, h)),
                860.0,
                640.0,
            )
        };
        let token_only = widths(&table);
        let prose_only = widths(&format!(
            "| Review | Next step |\n|---|---|\n| 1 | {prose} |\n"
        ));
        let mixed = widths(&format!("{table}| 1 | {prose} |\n"));
        assert_eq!(token_only[1], MAX_COLUMN);
        assert!(prose_only[1] > MAX_COLUMN);
        assert_eq!(mixed, prose_only);
    }

    #[test]
    fn a_path_that_fits_the_spare_room_stays_whole_beside_prose() {
        // issue 1918: full paths broke mid-token at the cap while the
        // prose column beside them took the rest of the room
        let path = "/Users/someone/dev/ev/crates/ev-desk/tests/desk/main.rs";
        let prose = "Check the logs and rerun the slow test before merging it. ".repeat(3);
        let s = parsed(&format!(
            "| Full path | Role |\n|---|---|\n| `{path}` | {prose} |\n"
        ));
        let sizes = natural(&s, |t, _, h| measure(t, h));
        assert!(sizes[0].word > MAX_COLUMN, "{sizes:?}");
        let widths = fit(&sizes, 860.0, 735.0);
        assert_eq!(widths[0], sizes[0].word, "the path is whole: {widths:?}");
        assert!(widths[1] >= MIN_COLUMN, "the prose wraps beside it");
        assert!(widths.iter().sum::<f32>() <= 735.0);
        // a path longer than the reading column's spare room stays whole
        // too, running past the column within the table's measure
        let path = "/Users/someone/dev/cirocosta/ev/crates/ev-desk/tests/desk/real_server.rs";
        let s = parsed(&format!(
            "| Full path | Role |\n|---|---|\n| `{path}` | {prose} |\n"
        ));
        let sizes = natural(&s, |t, _, h| measure(t, h));
        let widths = fit(&sizes, 860.0, 640.0);
        assert_eq!(widths[0], sizes[0].word, "{widths:?}");
        assert!(widths.iter().sum::<f32>() <= 860.0, "{widths:?}");
        // with room for one: the column of paths, not an identifier in
        // the prose column, though the identifier is shorter
        let ident = "a_settled_session_is_followed_without_loading_it_and_across_loads";
        let s = parsed(&format!(
            "| Full path | Role |\n|---|---|\n| `{path}` | `{ident}`, line 542. {prose} |\n| `{path}` | {prose} |\n"
        ));
        let sizes = natural(&s, |t, _, h| measure(t, h));
        assert!(sizes[1].word - MAX_COLUMN < sizes[0].word - MAX_COLUMN);
        let widths = fit(&sizes, 860.0, 640.0);
        assert_eq!(widths[0], sizes[0].word, "{widths:?}");
    }

    #[test]
    fn a_column_is_never_narrower_than_its_longest_word() {
        let long = Natural {
            line: 400.0,
            word: 210.0,
            growth: 0.0,
        };
        let other = Natural {
            line: 400.0,
            word: 20.0,
            growth: 0.0,
        };
        // 190 would be the even share; the word keeps its 210
        assert_eq!(fit(&[long, other], 400.0, 400.0), [210.0, 190.0]);
        // a word past the cap is broken at the cap
        let huge = Natural {
            line: 900.0,
            word: 900.0,
            growth: 0.0,
        };
        assert_eq!(fit(&[huge], 860.0, 640.0), [240.0]);
    }

    #[test]
    fn wide_columns_share_the_room_down_to_the_floor() {
        let long = "x ".repeat(60);
        let s = shape(&["a", "b", "c"], &[&long, &long, "z"], &[false; 3]);
        let widths = fit(&natural(&s, |t, _, h| measure(t, h)), 500.0, 500.0);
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
        Natural {
            line,
            word: line,
            growth: 0.0,
        }
    }

    #[test]
    fn an_inline_code_header_is_measured_in_the_face_it_is_drawn() {
        let s = parsed("| `iiiiiiiiiiii` |\n|--|\n| x |\n");
        let sizes = natural(&s, styled);
        // twelve characters of code: 72 points, not the 36 of plain text
        assert_eq!(sizes[0].line, (72.0f32 * 1.02 + 2.0).ceil());
        assert!(fit(&sizes, 860.0, 640.0)[0] < MAX_COLUMN);
    }

    #[test]
    fn a_bold_header_is_measured_in_the_face_it_is_drawn() {
        let s = parsed("| **iiiiiiiiiiii** |\n|--|\n| x |\n");
        let sizes = natural(&s, styled);
        assert_eq!(sizes[0].line, (72.0f32 * 1.02 + 2.0).ceil());
    }

    // The original separate full-cell and word measurements are the oracle.
    fn separate_measure(text: &str, mut width: impl FnMut(Range<usize>) -> f32) -> Natural {
        Natural {
            line: width(0..text.len()),
            word: text
                .split_whitespace()
                .map(|w| {
                    let start = w.as_ptr().addr() - text.as_ptr().addr();
                    width(start..start + w.len())
                })
                .fold(0.0, f32::max),
            growth: 0.0,
        }
    }

    #[test]
    fn measuring_a_whole_word_reuses_only_the_identical_range() {
        for (text, expected_saved) in [
            ("", 0),
            (" ", 0),
            ("\u{2003}\u{a0}", 0),
            ("alpha", 1),
            ("東京", 1),
            ("e\u{301}👩‍👩‍👧", 1),
            ("العربية", 1),
            ("word\u{200b}", 1),
            (" alpha", 0),
            ("alpha\u{2003}", 0),
            ("a\u{a0}b", 0),
            ("one two", 0),
            ("a\tb", 0),
        ] {
            let widths = |range: Range<usize>| {
                // Different byte ranges may have equal glyph counts but
                // different widths. Weight by position and UTF-8 length.
                (range.start * 7 + text[range].len() * 3) as f32
            };
            let mut old = Vec::new();
            let a = separate_measure(text, |r| {
                old.push(r.clone());
                widths(r)
            });
            let mut new = Vec::new();
            let b = measure_text(text, |r| {
                new.push(r.clone());
                widths(r)
            });
            assert_eq!(a, b, "{text:?}");
            assert_eq!(old.len() - new.len(), expected_saved, "{text:?}");
            if expected_saved == 1 {
                assert_eq!(old, [0..text.len(), 0..text.len()]);
                assert_eq!(new, old[..1]);
            } else {
                assert_eq!(old, new);
            }
        }
    }

    #[test]
    fn measured_table_sizes_and_fitted_columns_match_the_separate_measurements() {
        let s = parsed(
            "| **Market** | `State` | Count | Note |\n|---|---|---:|---|\n| 東京 | `row_1` | 12 | a b |\n| e\u{301}👩‍👩‍👧 | `x y` | 4 |  |\n",
        );
        let width = |text: &str, spans: &[Span], head: bool, range: Range<usize>| {
            let marked: usize = spans
                .iter()
                .filter(|s| s.style.has(SpanStyle::CODE) || s.style.has(SpanStyle::BOLD))
                .map(|s| {
                    (s.range.end as usize)
                        .min(range.end)
                        .saturating_sub((s.range.start as usize).max(range.start))
                })
                .sum();
            text[range].chars().count() as f32 * if head { 7.0 } else { 6.0 } + marked as f32 * 2.0
        };
        let a = natural(&s, |t, spans, h| {
            separate_measure(t, |r| width(t, spans, h, r))
        });
        let b = natural(&s, |t, spans, h| measure_text(t, |r| width(t, spans, h, r)));
        assert_eq!(a, b);
        for room in [160.0, 320.0, 640.0, 860.0] {
            assert_eq!(fit(&a, room, room), fit(&b, room, room));
        }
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
