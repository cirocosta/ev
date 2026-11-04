//! Tables: small type a step under the prose, a quiet head, columns as
//! wide as their text up to a measure of their own, and hairline rules
//! between rows with no box around them. Widths are measured once per
//! table, from the bundled fonts, and kept with its blocks.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use ev_gui::prelude::FluentBuilder as _;
use ev_gui::{
    AnyElement, Bounds, ElementId, FontId, FontStyle, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement, Pixels, Rgba, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, StrikethroughStyle, Styled, StyledText, TextAlign, TextRun,
    TextSystem, div, point, px,
};
use pulldown_cmark::Alignment;

use super::{Block, Inline, Span};
use crate::selection::Join;
use crate::theme;

/// How a table column sets its cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// The space between two columns, half on each side.
const GAP: f32 = 16.;
/// The height of a row is its line and this above and below it: about
/// 29 px for a line of the body.
const ROW_PAD: f32 = 5.;
/// The type of the body, a step under the prose, and of the head.
const CELL_TEXT: f32 = 12.5;
const HEAD_TEXT: f32 = 12.;
/// The widest a column grows, about 32 characters; a longer cell wraps
/// at its spaces.
const MAX_COLUMN: f32 = 240.;
/// The narrowest a column of longer text shrinks to so that others fit.
/// No column is narrower than its longest word: a table that does not
/// fit even so scrolls instead of breaking words.
const MIN_COLUMN: f32 = 160.;

/// A table being filled, row by row.
#[derive(Default)]
pub(super) struct TableBuild {
    pub(super) aligns: Vec<Alignment>,
    pub(super) head: Vec<Inline>,
    pub(super) rows: Vec<Vec<Inline>>,
    pub(super) row: Vec<Inline>,
}

impl TableBuild {
    /// The table, with a cell for every column in every row, and the
    /// columns without an alignment of their own set left, or right when
    /// they hold numbers.
    pub(super) fn finish(mut self) -> Block {
        if !self.row.is_empty() {
            let row = std::mem::take(&mut self.row);
            if self.head.is_empty() {
                self.head = row;
            } else {
                self.rows.push(row);
            }
        }
        let columns = self.head.len();
        for row in &mut self.rows {
            row.resize(columns, Inline::default());
        }
        let aligns = (0..columns)
            .map(|c| match self.aligns.get(c) {
                Some(Alignment::Center) => Align::Center,
                Some(Alignment::Right) => Align::Right,
                Some(Alignment::None) | None if numeric_column(&self.rows, c) => Align::Right,
                Some(Alignment::Left | Alignment::None) | None => Align::Left,
            })
            .collect();
        Block::Table {
            aligns,
            head: self.head,
            rows: self.rows,
            widths: Widths::default(),
        }
    }
}

/// Whether every cell of column `c` holds a number, an amount, or a
/// percentage, or nothing, and one does.
fn numeric_column(rows: &[Vec<Inline>], c: usize) -> bool {
    let mut any = false;
    for row in rows {
        let text = row.get(c).map_or("", |cell| cell.text.trim());
        if matches!(text, "" | "-" | "\u{2013}" | "\u{2014}" | "n/a" | "N/A") {
            continue;
        }
        if !numeric(text) {
            return false;
        }
        any = true;
    }
    any
}

/// `12`, `-3.5`, `1,024`, `$40`, `12%`, `2.5x`, `340 ms`, `1.2GB`.
fn numeric(text: &str) -> bool {
    let text = text.trim_start_matches(['+', '-', '\u{2212}', '~', '\u{2248}']);
    let text = text.trim_start_matches(['$', '\u{20ac}', '\u{a3}', '\u{a5}']);
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, ',' | '.' | '_')))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(end);
    let unit = unit.trim_start();
    number.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && number.contains(|c: char| c.is_ascii_digit())
        && (unit == "%"
            || unit == "\u{d7}"
            || (unit.len() <= 3 && unit.chars().all(|c| c.is_ascii_alphabetic())))
}

/// The widths of a table's columns, measured once and kept with its
/// blocks; a table that grows as it streams measures only its new rows.
/// Every `Widths` equals every other, so blocks compare by their text.
#[derive(Clone, Default)]
pub struct Widths(Rc<RefCell<Measured>>);

#[derive(Default)]
struct Measured {
    document: bool,
    head: Vec<Size>,
    /// The size of each cell of each row, with the length of the row's
    /// text when it was measured.
    rows: Vec<(usize, Vec<Size>)>,
    /// The column widths, for the number of rows and the length of the
    /// last row they fit.
    columns: Option<(usize, usize, Option<f32>, Vec<f32>)>,
    /// The hash of the table's text when first drawn.
    key: Option<u64>,
}

impl PartialEq for Widths {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl std::fmt::Debug for Widths {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Widths")
    }
}

impl Widths {
    /// What names the table across frames and parses: the hash of its
    /// text when first drawn, so that a table that streams keeps it.
    fn key(&self, head: &[Inline], rows: &[Vec<Inline>]) -> u64 {
        *self.0.borrow_mut().key.get_or_insert_with(|| {
            let mut hasher = DefaultHasher::new();
            for cell in head.iter().chain(rows.iter().flatten()) {
                cell.text.hash(&mut hasher);
            }
            hasher.finish()
        })
    }

    /// Preview columns use their actual pane width without the prose column cap.
    pub fn columns_at(&self, head: &[Inline], rows: &[Vec<Inline>], room: f32) -> Vec<f32> {
        self.measured_columns(head, rows, Some(room.max(0.)))
    }

    /// The width of each column, with the gaps between them: each as wide
    /// as its widest cell, up to `MAX_COLUMN`, and narrower when the
    /// columns do not fit in the column of text. Only rows that are new
    /// or grew since the last call are measured.
    pub fn columns(&self, head: &[Inline], rows: &[Vec<Inline>]) -> Vec<f32> {
        self.measured_columns(head, rows, None)
    }

    fn measured_columns(
        &self,
        head: &[Inline],
        rows: &[Vec<Inline>],
        room: Option<f32>,
    ) -> Vec<f32> {
        let mut m = self.0.borrow_mut();
        let document = room.is_some();
        if m.document != document {
            *m = Measured {
                document,
                ..Measured::default()
            };
        }
        let (head_text, cell_text, _) = typography(document);
        let row_len = |row: &[Inline]| row.iter().map(|cell| cell.text.len()).sum::<usize>();
        let last = rows.last().map_or(0, |row| row_len(row));
        if let Some((count, len, fitted_room, columns)) = &m.columns
            && *count == rows.len()
            && *len == last
            && *fitted_room == room
            && columns.len() == head.len()
        {
            return columns.clone();
        }
        if m.head.len() != head.len() {
            m.head = head
                .iter()
                .map(|cell| measure(cell, Face::Medium, head_text))
                .collect();
            m.rows.clear();
        }
        m.rows.truncate(rows.len());
        for (i, row) in rows.iter().enumerate() {
            let len = row_len(row);
            if m.rows.get(i).is_some_and(|(measured, _)| *measured == len) {
                continue;
            }
            let widths = (
                len,
                row.iter()
                    .map(|c| measure(c, Face::Regular, cell_text))
                    .collect(),
            );
            if i < m.rows.len() {
                m.rows[i] = widths;
            } else {
                m.rows.push(widths);
            }
        }
        let count = head.len();
        let natural: Vec<Size> = (0..count)
            .map(|c| {
                let widest = m
                    .rows
                    .iter()
                    .filter_map(|(_, sizes)| sizes.get(c).copied())
                    .fold(m.head[c], Size::max);
                // the sum of advances leaves out how shaping places glyphs
                // on pixels, which adds a little over a long line.
                let pad = padding(c, count);
                let slack = |w: f32| (w * 1.02 + 2.).ceil() + pad;
                Size {
                    line: slack(widest.line),
                    word: slack(widest.word),
                }
            })
            .collect();
        let columns = match room {
            Some(room) => fit_preview(&natural, room),
            None => fit(&natural, theme::MEASURE),
        };
        m.columns = Some((rows.len(), last, room, columns.clone()));
        columns
    }
}

/// The gap a column holds on each side that has a neighbor.
fn padding(c: usize, count: usize) -> f32 {
    let mut pad = 0.;
    if c > 0 {
        pad += GAP / 2.;
    }
    if c + 1 < count {
        pad += GAP / 2.;
    }
    pad
}

/// The width of a cell's text on one line, and of its longest word.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Size {
    line: f32,
    word: f32,
}

impl Size {
    fn max(self, other: Size) -> Size {
        Size {
            line: self.line.max(other.line),
            word: self.word.max(other.word),
        }
    }
}

/// Fits columns of `natural` sizes in `room`: each as wide as its text up
/// to `MAX_COLUMN`; when they do not fit, the narrow ones keep their width
/// and the wide ones share the rest evenly, down to `MIN_COLUMN`. No
/// column is narrower than its longest word; columns that do not fit
/// even so overflow, and the table scrolls.
fn fit(natural: &[Size], room: f32) -> Vec<f32> {
    fit_with_cap(natural, room, MAX_COLUMN)
}

/// Preview tables fill their pane, but retain overflow for unbreakable cells.
fn fit_preview(natural: &[Size], room: f32) -> Vec<f32> {
    let mut widths = fit_with_cap(natural, room, f32::INFINITY);
    if !widths.is_empty() {
        #[allow(clippy::cast_precision_loss)] // a handful of columns
        let extra = ((room - widths.iter().sum::<f32>()) / widths.len() as f32).max(0.);
        for width in &mut widths {
            *width += extra;
        }
    }
    widths
}

fn fit_with_cap(natural: &[Size], room: f32, cap: f32) -> Vec<f32> {
    let mut widths: Vec<f32> = natural
        .iter()
        .map(|s| s.line.min(cap.max(s.word)))
        .collect();
    if widths.iter().sum::<f32>() <= room {
        return widths;
    }
    let mut order: Vec<usize> = (0..widths.len()).collect();
    order.sort_by(|&a, &b| widths[a].total_cmp(&widths[b]));
    let mut left = room;
    for (done, &c) in order.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)] // a handful of columns
        let share = left / (order.len() - done) as f32;
        let floor = natural[c].word.max(MIN_COLUMN.min(widths[c]));
        widths[c] = widths[c].min(share.max(floor).floor());
        left -= widths[c];
    }
    widths
}

/// The faces of the bundled fonts that tables set text in: bold is
/// medium, and code is mono.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Face {
    Regular,
    Italic,
    Medium,
    Mono,
    MonoMedium,
    MonoItalic,
    MonoMediumItalic,
    MediumItalic,
}

impl Face {
    fn font(self) -> ev_gui::Font {
        let (family, weight, style) = match self {
            Face::Regular => (theme::SANS, FontWeight::NORMAL, FontStyle::Normal),
            Face::Italic => (theme::SANS, FontWeight::NORMAL, FontStyle::Italic),
            Face::Medium => (theme::SANS, FontWeight::MEDIUM, FontStyle::Normal),
            Face::Mono => (theme::MONO, FontWeight::NORMAL, FontStyle::Normal),
            Face::MonoMedium => (theme::MONO, FontWeight::MEDIUM, FontStyle::Normal),
            Face::MonoItalic => (theme::MONO, FontWeight::NORMAL, FontStyle::Italic),
            Face::MonoMediumItalic => (theme::MONO, FontWeight::MEDIUM, FontStyle::Italic),
            Face::MediumItalic => (theme::SANS, FontWeight::MEDIUM, FontStyle::Italic),
        };
        ev_gui::Font {
            weight,
            style,
            ..ev_gui::font(family)
        }
    }

    /// The advance of an average character in ems, for when no text
    /// system measures, as in tests.
    fn average(self) -> f32 {
        match self {
            Face::Regular | Face::Italic => 0.56,
            _ => 0.6,
        }
    }
}

/// The window's text system and the advances it measured, in ems.
#[derive(Default)]
struct Text {
    system: Option<Arc<TextSystem>>,
    fonts: HashMap<Face, FontId>,
    advances: HashMap<(Face, char), f32>,
}

thread_local! {
    static TEXT: RefCell<Text> = RefCell::new(Text::default());
}

/// Measures tables with `system`, which holds the bundled fonts; views
/// draw on the main thread, where this is called once at start.
pub fn use_text_system(system: Arc<TextSystem>) {
    TEXT.with(|t| {
        *t.borrow_mut() = Text {
            system: Some(system),
            ..Text::default()
        }
    });
}

/// The size of `cell` set in `base` at `size` pixels.
fn measure(cell: &Inline, base: Face, size: f32) -> Size {
    TEXT.with(|t| {
        let Text {
            system,
            fonts,
            advances,
        } = &mut *t.borrow_mut();
        let (mut line, mut word, mut longest, mut widest) = (0f32, 0f32, 0f32, 0f32);
        for (at, ch) in cell.text.char_indices() {
            if ch == '\n' {
                widest = widest.max(line);
                line = 0.;
                word = 0.;
                continue;
            }
            let face = face_at(cell, at, base);
            let advance = *advances.entry((face, ch)).or_insert_with(|| {
                let Some(system) = system else {
                    return face.average();
                };
                let id = *fonts
                    .entry(face)
                    .or_insert_with(|| system.resolve_font(&face.font()));
                system
                    .advance(id, px(1.), ch)
                    .map_or(face.average(), |size| f32::from(size.width))
            });
            line += advance;
            if ch.is_whitespace() {
                word = 0.;
            } else {
                word += advance;
                longest = longest.max(word);
            }
        }
        Size {
            line: widest.max(line) * size,
            word: longest * size,
        }
    })
}

/// The face of the character of `cell` at byte `at`.
fn face_at(cell: &Inline, at: usize, base: Face) -> Face {
    let styled = |span| {
        cell.spans
            .iter()
            .any(|(range, s)| *s == span && range.contains(&at))
    };
    let strong = styled(Span::Strong) || base == Face::Medium;
    match (styled(Span::Code), strong, styled(Span::Emphasis)) {
        (true, true, true) => Face::MonoMediumItalic,
        (true, true, false) => Face::MonoMedium,
        (true, false, true) => Face::MonoItalic,
        (true, false, false) => Face::Mono,
        (false, true, true) => Face::MediumItalic,
        (false, true, false) => Face::Medium,
        (false, false, true) => Face::Italic,
        (false, false, false) => base,
    }
}

/// A cell's text in runs of its faces: code in mono, links in the link
/// color without an underline, and the rest in `color`.
fn cell_text(cell: &Inline, text: SharedString, base: Face, color: Rgba) -> StyledText {
    let mut cuts: Vec<usize> = cell
        .spans
        .iter()
        .flat_map(|(range, _)| [range.start, range.end])
        .chain([0, cell.text.len()])
        .filter(|&at| at <= cell.text.len() && cell.text.is_char_boundary(at))
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    let runs = cuts
        .windows(2)
        .map(|w| {
            let at = w[0];
            let has = |span| {
                cell.spans
                    .iter()
                    .any(|(range, s)| *s == span && range.contains(&at))
            };
            let face = face_at(cell, at, base);
            let color = if has(Span::Link) {
                theme::link()
            } else {
                color
            };
            TextRun {
                len: w[1] - at,
                font: face.font(),
                color: color.into(),
                background_color: None,
                underline: None,
                strikethrough: has(Span::Strike).then_some(StrikethroughStyle {
                    thickness: px(1.),
                    ..Default::default()
                }),
            }
        })
        .collect();
    StyledText::new(text).with_runs(runs)
}

/// How far a table's scroller reaches past its columns on each side:
/// at least as far as a code fill reaches past its text.
const BLEED: f32 = super::code_text::PAD_X;
const _: () = assert!(BLEED >= super::code_text::PAD_X);

/// A cell's text with its code on the fill prose gives it.
fn filled(
    cell: &Inline,
    base: Face,
    color: Rgba,
    selection: Option<&crate::selection::Selection>,
    join: crate::selection::Join,
) -> super::code_text::CodeText {
    let code = cell
        .spans
        .iter()
        .filter(|(_, span)| *span == Span::Code)
        .map(|(range, _)| range.clone())
        .collect();
    let content = cell.text.clone();
    let text = cell_text(cell, content.clone(), base, color);
    let clicks = super::clicks(cell, None, selection);
    // hold the cell's place in reading order: its element is built at layout.
    let selection =
        selection.map(|selection| (selection.reserve(content, join), selection.clone()));
    super::code_text::CodeText::new(code, move |_| {
        let layout = text.layout().clone();
        let child = match clicks {
            Some(clicks) => clicks.attach(text),
            None => text.into_any_element(),
        };
        let child = match selection {
            Some((slot, selection)) => selection.place(slot, child, layout.clone()),
            None => child,
        };
        (child, layout)
    })
}

/// A rule's color: the border, lighter between rows of the body.
fn rule(strong: bool) -> Rgba {
    let mut color = theme::border();
    if !strong {
        color.a = 0.6;
    }
    color
}

fn typography(document: bool) -> (f32, f32, f32) {
    if document {
        (12., 13.5, 6.)
    } else {
        (HEAD_TEXT, CELL_TEXT, ROW_PAD)
    }
}

/// Draws a table: a quiet head over a slightly stronger rule, rows of the
/// body under hairline rules, and columns of measured widths that scroll
/// sideways when they do not fit.
pub(super) fn render(
    aligns: &[Align],
    head: &[Inline],
    rows: &[Vec<Inline>],
    widths: &Widths,
    selection: Option<&crate::selection::Selection>,
    preview_width: Option<f32>,
    preview_namespace: Option<u64>,
) -> AnyElement {
    let key = preview_namespace
        .zip(selection.and_then(crate::selection::Selection::next_refill_index))
        .map_or_else(
            || widths.key(head, rows),
            |(namespace, leaf)| preview_key(namespace, leaf),
        );
    let (head_text, cell_text, row_pad) = typography(preview_width.is_some());
    let columns = match preview_width {
        Some(room) => widths.columns_at(head, rows, room),
        None => widths.columns(head, rows),
    };
    let count = columns.len();
    // a copy keeps the table's shape: cells split by tabs, rows by lines.
    // the head's first cell takes a join a list item left for it.
    let first = selection
        .map(crate::selection::Selection::join)
        .unwrap_or_default();
    let join = |header: bool, c: usize| match (header, c) {
        (true, 0) => first,
        (false, 0) => Join::LINE,
        _ => Join::CELL,
    };
    let row = |cells: &[Inline], header: bool, rule_below: bool| {
        let (base, color, size) = if header {
            (Face::Medium, theme::muted(), head_text)
        } else {
            (Face::Regular, theme::text(), cell_text)
        };
        crate::border::single(
            div()
                .flex()
                .text_size(px(size))
                .when(rule_below, |d| d.border_b_1().border_color(rule(header)))
                .children(
                    cells
                        .iter()
                        .zip(&columns)
                        .enumerate()
                        .map(|(c, (cell, w))| {
                            let cell_div = div()
                                .flex_none()
                                .w(px(*w))
                                .py(px(row_pad))
                                .when(c > 0, |d| d.pl(px(GAP / 2.)))
                                .when(c + 1 < count, |d| d.pr(px(GAP / 2.)));
                            let (cell_div, align) = match aligns.get(c) {
                                Some(Align::Center) => (cell_div.text_center(), TextAlign::Center),
                                Some(Align::Right) => (cell_div.text_right(), TextAlign::Right),
                                _ => (cell_div, TextAlign::Left),
                            };
                            let join = join(header, c).aligned(align);
                            cell_div.child(filled(cell, base, color, selection, join))
                        }),
                ),
        )
    };
    let mut scroller = div()
        .id(ElementId::NamedInteger("table".into(), key))
        .debug_selector(|| "table-viewport".into())
        .max_w_full()
        // the scroller clips: it reaches into the margin by as much as a
        // code fill reaches past its text, so the first column's shows.
        .ml(px(-BLEED))
        .px(px(BLEED))
        .overflow_x_scroll()
        .track_scroll(&scrolled(key))
        .line_height(ev_gui::relative(1.5));
    // a vertical scroll over the table moves the transcript, not the table.
    scroller.style().restrict_scroll_to_axis = Some(true);
    scroller
        .child(
            div()
                .debug_selector(|| "table".into())
                .flex_none()
                .w(px(columns.iter().sum()))
                .flex()
                .flex_col()
                .child(row(head, true, true))
                .children(
                    rows.iter()
                        .enumerate()
                        .map(|(i, cells)| row(cells, false, i + 1 < rows.len())),
                ),
        )
        .into_any_element()
}

/// A preview's table instance is identified by its first display leaf.
pub(crate) fn preview_key(namespace: u64, leaf: usize) -> u64 {
    let mut hash = DefaultHasher::new();
    ("preview-table", namespace, leaf).hash(&mut hash);
    hash.finish()
}

/// Scrolls the table drawn under `key` sideways just enough to show
/// `target`; whether it moved. A table not drawn yet has nothing to move.
pub(crate) fn reveal(key: u64, target: Bounds<Pixels>) -> bool {
    let Some(handle) = SCROLLS.with(|s| s.borrow().handles.get(&key).map(|(h, _)| h.clone()))
    else {
        return false;
    };
    let view = handle.bounds();
    let offset = handle.offset();
    let pad = px(BLEED);
    let shift = if target.right() > view.right() - pad {
        target.right() - (view.right() - pad)
    } else if target.left() < view.left() + pad {
        target.left() - (view.left() + pad)
    } else {
        return false;
    };
    // a hit wider than the viewport shows its start.
    let shift = if target.size.width > view.size.width - pad * 2. {
        target.left() - (view.left() + pad)
    } else {
        shift
    };
    let x = (offset.x - shift).clamp(-handle.max_offset().width, px(0.));
    if x == offset.x {
        return false;
    }
    handle.set_offset(point(x, offset.y));
    true
}

/// Tables that keep how far they are scrolled sideways; past this many,
/// the table drawn longest ago forgets.
const SCROLLS_KEPT: usize = 256;

#[derive(Default)]
struct Scrolls {
    /// Tables drawn so far, which orders them by when last drawn.
    draws: u64,
    /// Each table's scroll, by its key, with when it was last drawn.
    handles: HashMap<u64, (ScrollHandle, u64)>,
}

thread_local! {
    /// How far tables are scrolled sideways, kept apart from their
    /// blocks: a table drawn anew, after its answer stood in for it out
    /// of view or as a comment parsed again, keeps its place.
    static SCROLLS: RefCell<Scrolls> = RefCell::new(Scrolls::default());
}

/// The sideways scroll of the table `key`.
fn scrolled(key: u64) -> ScrollHandle {
    SCROLLS.with(|s| {
        let s = &mut *s.borrow_mut();
        s.draws += 1;
        if s.handles.len() >= SCROLLS_KEPT
            && !s.handles.contains_key(&key)
            && let Some(oldest) = s
                .handles
                .iter()
                .min_by_key(|(_, (_, drawn))| *drawn)
                .map(|(&k, _)| k)
        {
            s.handles.remove(&oldest);
        }
        let (handle, drawn) = s.handles.entry(key).or_default();
        *drawn = s.draws;
        handle.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::parse;

    fn table(source: &str) -> (Vec<Align>, Vec<Inline>, Vec<Vec<Inline>>, Widths) {
        match parse(source).remove(0) {
            Block::Table {
                aligns,
                head,
                rows,
                widths,
            } => (aligns, head, rows, widths),
            other => panic!("not a table: {other:?}"),
        }
    }

    #[test]
    fn parses_cells_and_alignment() {
        let (aligns, head, rows, _) = table(
            "| Name | Cost | Note | Mid |\n|---|---|:--|:-:|\n| **ev** | $1,200 | uses `go` | a |\n| [x](http://x) | 12% | | b |\n| short |\n",
        );
        assert_eq!(
            aligns,
            [Align::Left, Align::Right, Align::Left, Align::Center]
        );
        assert_eq!(head[1].text, "Cost");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0][0].spans, [(0..2, Span::Strong)]);
        assert_eq!(rows[0][2].text, "uses go");
        assert_eq!(rows[0][2].spans, [(5..7, Span::Code)]);
        assert_eq!(rows[1][0].spans, [(0..1, Span::Link)]);
        assert_eq!(rows[2].len(), 4, "short rows are filled");
    }

    #[test]
    fn right_aligns_only_numbers() {
        for yes in [
            "12", "-3.5", "1,024", "$40", "12%", "2.5x", "340 ms", "1.2GB",
        ] {
            assert!(numeric(yes), "{yes}");
        }
        for no in ["v1", "abc", "12 apples", "-", "", "1.2.3a b"] {
            assert!(!numeric(no), "{no}");
        }
    }

    #[test]
    fn fits_columns_in_the_room() {
        let lines = |widths: &[f32]| -> Vec<Size> {
            widths
                .iter()
                .map(|&line| Size { line, word: 40. })
                .collect()
        };
        assert_eq!(fit(&lines(&[50., 100.]), 860.), [50., 100.]);
        assert_eq!(fit(&lines(&[50., 900.]), 860.), [50., MAX_COLUMN]);
        // the narrow column keeps its width; the wide ones share the rest.
        assert_eq!(
            fit(&lines(&[100., 400., 400., 400.]), 760.),
            [100., 220., 220., 220.]
        );
        assert_eq!(
            fit(&lines(&[100., 400., 400., 400.]), 400.),
            [100., MIN_COLUMN, MIN_COLUMN, MIN_COLUMN]
        );
        let many = fit(&lines(&[200.; 20]), 860.);
        assert!(many.iter().all(|&w| w == MIN_COLUMN), "{many:?}");
    }

    #[test]
    fn keeps_words_whole() {
        let size = |line, word| Size { line, word };
        assert_eq!(fit(&[size(500., 300.)], 860.), [300.]);
        assert_eq!(
            fit(&[size(400., 150.), size(900., 60.)], 300.),
            [MIN_COLUMN, MIN_COLUMN]
        );
        assert_eq!(
            fit(&[size(400., 200.), size(900., 60.)], 300.),
            [200., MIN_COLUMN]
        );
    }

    #[test]
    fn preview_columns_use_available_width_and_refit_after_resize() {
        let description = "description with several words that should use the available preview width rather than wrapping at thirty characters ".repeat(4);
        let (_, head, rows, widths) = table(&format!(
            "| Work | State and role |\n|---|---|\n| SHOP-4662 | {description} |\n"
        ));
        let conversation = widths.columns(&head, &rows);
        let wide = widths.columns_at(&head, &rows, 1000.);
        assert!(
            wide[1] > 800.,
            "preview description should use the pane: {wide:?}"
        );
        assert!(wide.iter().sum::<f32>() <= 1000.);
        let measured = widths.0.borrow().rows.clone();
        let narrow = widths.columns_at(&head, &rows, 500.);
        assert!(narrow[1] < wide[1]);
        assert!(narrow.iter().sum::<f32>() <= 500.);
        assert_eq!(
            widths.0.borrow().rows,
            measured,
            "resize retains measurements"
        );
        assert_eq!(widths.columns(&head, &rows), conversation);
        assert_eq!(widths.columns_at(&head, &rows, 1000.), wide);
    }

    #[test]
    fn short_preview_tables_fill_the_pane_without_broadening_conversation_tables() {
        let (_, head, rows, widths) = table("| Name | State |\n|---|---|\n| Example | Ready |\n");
        let conversation = widths.columns(&head, &rows);
        assert!(conversation.iter().sum::<f32>() < 300.);
        for room in [1000., 400., 1200.] {
            let columns = widths.columns_at(&head, &rows, room);
            assert!(
                (columns.iter().sum::<f32>() - room).abs() < 0.1,
                "{columns:?}"
            );
            assert_eq!(widths.columns(&head, &rows), conversation);
        }
    }

    #[test]
    fn document_typography_invalidates_measurements_without_changing_conversation() {
        let (_, head, rows, widths) = table(
            "| **Heading** |\n|---|\n| **strong** *emphasis* `code` [link](https://example.com) |\n",
        );
        let conversation = widths.columns(&head, &rows);
        let before = widths.0.borrow().rows.clone();
        widths.columns_at(&head, &rows, 680.);
        let document = widths.0.borrow().rows.clone();
        assert!(document[0].1[0].line > before[0].1[0].line);
        assert_eq!(widths.columns(&head, &rows), conversation);
        assert_eq!(widths.0.borrow().rows, before);
        widths.columns_at(&head, &rows, 400.);
        assert_eq!(widths.0.borrow().rows, document);
    }

    #[test]
    fn preview_columns_keep_unbreakable_cells_scrollable() {
        let word = "x".repeat(150);
        let (_, head, rows, widths) = table(&format!(
            "| Name | Value |\n|---|---|\n| label | {word} |\n"
        ));
        let columns = widths.columns_at(&head, &rows, 300.);
        assert!(columns[1] > 300.);
        assert!(columns.iter().sum::<f32>() > 300.);
    }

    #[test]
    fn measures_only_new_rows() {
        let source = "| a | b |\n|---|---|\n| one | two |\n| three | four |\n";
        let (_, head, rows, widths) = table(source);
        let first = widths.columns(&head, &rows);
        assert_eq!(widths.0.borrow().rows.len(), 2);
        let mut grown = rows;
        grown.push(vec![
            Inline {
                text: "a much longer cell".into(),
                ..Inline::default()
            },
            Inline::default(),
        ]);
        let wider = widths.columns(&head, &grown);
        assert!(wider[0] > first[0]);
        assert_eq!(wider[1], first[1]);
    }

    /// A table that streams keeps the widths measured in earlier frames.
    #[test]
    fn a_streaming_table_keeps_its_widths() {
        let doc = "Intro.\n\n| a | b |\n|---|---|\n| one | two |\n| three | four |\n";
        let mut growing = crate::markdown::Growing::default();
        let mut seen: Option<Widths> = None;
        for end in doc.find("| one").unwrap()..=doc.len() {
            growing.update(&doc[..end]);
            for block in growing.parts().into_iter().flatten() {
                if let Block::Table {
                    head, rows, widths, ..
                } = block
                {
                    widths.columns(head, rows);
                    if let Some(seen) = &seen {
                        assert!(Rc::ptr_eq(&seen.0, &widths.0), "prefix {end}");
                    }
                    seen = Some(widths.clone());
                }
            }
        }
        assert_eq!(seen.unwrap().0.borrow().rows.len(), 2);
    }

    /// A table parsed again each frame, as a comment's is.
    struct Reparsed(String);

    impl ev_gui::Render for Reparsed {
        fn render(
            &mut self,
            _: &mut ev_gui::Window,
            _: &mut ev_gui::Context<Self>,
        ) -> impl IntoElement {
            div().w(px(600.)).child(crate::markdown::render(
                &parse(&self.0),
                &crate::markdown::Diagrams::default(),
            ))
        }
    }

    #[ev_gui::test]
    fn a_table_parsed_again_keeps_its_sideways_scroll(cx: &mut ev_gui::TestAppContext) {
        let source = format!(
            "| {} |\n|{}\n| {} |\n",
            ["head"; 8].join(" | "),
            "---|".repeat(8),
            ["a fairly long cell of words"; 8].join(" | "),
        );
        let (_, cx) = cx.add_window_view(|_, _| Reparsed(source));
        let draw = |cx: &mut ev_gui::VisualTestContext| {
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
        };
        draw(cx);
        let before = cx.debug_bounds("table").expect("a table");
        let at = before.origin + ev_gui::point(px(40.), px(10.));
        cx.simulate_mouse_move(at, None, ev_gui::Modifiers::default());
        cx.simulate_event(ev_gui::ScrollWheelEvent {
            position: at,
            delta: ev_gui::ScrollDelta::Pixels(ev_gui::point(px(-120.), px(0.))),
            ..Default::default()
        });
        draw(cx);
        draw(cx);
        let after = cx.debug_bounds("table").expect("a table");
        assert_eq!(after.origin.x, before.origin.x - px(120.));
    }

    #[test]
    fn scrolls_keep_the_tables_drawn_last() {
        scrolled(u64::MAX);
        for key in 0..SCROLLS_KEPT as u64 * 2 {
            scrolled(key);
            assert!(SCROLLS.with(|s| s.borrow().handles.len()) <= SCROLLS_KEPT);
        }
        let last = SCROLLS_KEPT as u64 * 2 - 1;
        SCROLLS.with(|s| {
            let s = s.borrow();
            assert!(!s.handles.contains_key(&u64::MAX), "the oldest forgets");
            assert!(s.handles.contains_key(&last), "the newest stays");
        });
    }
}

#[cfg(test)]
mod html_style_tests {
    use super::*;
    #[test]
    fn overlapping_code_strong_and_emphasis_compose_the_measured_face() {
        let cell = Inline {
            text: "é bold".into(),
            spans: vec![
                (0..7, Span::Code),
                (3..7, Span::Strong),
                (3..7, Span::Emphasis),
            ],
            links: Vec::new(),
        };
        assert_eq!(face_at(&cell, 0, Face::Regular), Face::Mono);
        let face = face_at(&cell, 3, Face::Regular);
        assert_eq!(face, Face::MonoMediumItalic);
        assert_eq!(face.font().family.as_ref(), theme::MONO);
        assert_eq!(face.font().weight, FontWeight::MEDIUM);
        assert_eq!(face.font().style, FontStyle::Italic);
    }
    #[test]
    fn multiline_natural_width_is_the_longest_line_not_the_sum() {
        let one = Inline {
            text: "same".into(),
            ..Inline::default()
        };
        let many = Inline {
            text: "same\nsame\nsame".into(),
            ..Inline::default()
        };
        assert_eq!(
            measure(&one, Face::Regular, 13.5),
            measure(&many, Face::Regular, 13.5)
        );
    }
}
