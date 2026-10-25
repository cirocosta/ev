//! A file change as a code review shows it: hunk headers, old and new
//! line numbers, markers, and the words that changed inside a changed
//! line. A diff is built once per tool result, and each of its lines is
//! a row of the transcript list, so a frame draws only the lines in view.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use ev_protocol::DiffFacts;
use gpui::{
    AnyElement, Div, ElementId, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

use crate::border;
use crate::cards;
use crate::theme;

mod code_line;

use code_line::CodeLine;

/// How a line of a diff changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Context,
    Added,
    Removed,
}

/// One line of a diff, as one row.
#[derive(Debug, Clone, PartialEq)]
pub enum Line {
    /// The start of a hunk, such as `@@ -18,7 +22,7 @@ impl Limiter {`,
    /// and the unchanged lines folded above it.
    Hunk {
        header: String,
        section: String,
        folded: u64,
    },
    Code(Code),
    /// The lines the server left out past its limit.
    More(u64),
}

/// A line of code, with its numbers in the file before and after when
/// they are known, and the byte ranges of the words that changed.
#[derive(Debug, Clone, PartialEq)]
pub struct Code {
    pub kind: Kind,
    pub old: Option<u64>,
    pub new: Option<u64>,
    pub text: SharedString,
    pub marks: Vec<Range<usize>>,
}

/// A file change, laid out once.
#[derive(Debug)]
pub struct Diff {
    pub lines: Vec<Line>,
    /// The digits of the largest line number; zero when lines have none.
    pub digits: usize,
    /// The characters of the longest line, for scrolling sideways.
    pub widest: usize,
    /// How far the code is scrolled sideways, shared by all its rows.
    pub scroll: Cell<f32>,
}

impl PartialEq for Diff {
    fn eq(&self, other: &Self) -> bool {
        self.lines == other.lines
    }
}

impl Diff {
    fn new(lines: Vec<Line>) -> Self {
        let mut largest = 0;
        let mut widest = 0;
        for line in &lines {
            if let Line::Code(code) = line {
                largest = largest
                    .max(code.old.unwrap_or(0))
                    .max(code.new.unwrap_or(0));
                widest = widest.max(code.text.chars().count());
            }
        }
        Self {
            lines,
            digits: if largest == 0 {
                0
            } else {
                largest.to_string().len()
            },
            widest,
            scroll: Cell::new(0.),
        }
    }
}

/// The diff the server recorded, numbered as the file's lines.
pub fn from_facts(facts: &DiffFacts) -> Diff {
    let mut lines = Vec::with_capacity(facts_len(facts));
    // the line after the last hunk, in the old file.
    let mut next = 1;
    for hunk in &facts.hunks {
        let first = if hunk.old_lines == 0 {
            hunk.old_start + 1
        } else {
            hunk.old_start
        };
        lines.push(Line::Hunk {
            header: format!(
                "@@ -{},{} +{},{} @@",
                hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
            ),
            section: hunk.section.clone(),
            folded: first.saturating_sub(next),
        });
        next = first + hunk.old_lines;
        let mut old = first;
        let mut new = if hunk.new_lines == 0 {
            hunk.new_start + 1
        } else {
            hunk.new_start
        };
        let start = lines.len();
        for line in &hunk.lines {
            let (kind, text) = split(line);
            let (o, n) = match kind {
                Kind::Context => (Some(old), Some(new)),
                Kind::Removed => (Some(old), None),
                Kind::Added => (None, Some(new)),
            };
            old += u64::from(o.is_some());
            new += u64::from(n.is_some());
            lines.push(code(kind, o, n, text));
        }
        mark_words(&mut lines[start..]);
    }
    if facts.more > 0 {
        lines.push(Line::More(facts.more));
    }
    Diff::new(lines)
}

/// How many lines `from_facts` makes, without making them.
pub fn facts_len(facts: &DiffFacts) -> usize {
    let hunks: usize = facts.hunks.iter().map(|h| 1 + h.lines.len()).sum();
    hunks + usize::from(facts.more > 0)
}

fn split(line: &str) -> (Kind, &str) {
    match line.as_bytes().first() {
        Some(b'+') => (Kind::Added, &line[1..]),
        Some(b'-') => (Kind::Removed, &line[1..]),
        Some(b' ') => (Kind::Context, &line[1..]),
        _ => (Kind::Context, line),
    }
}

fn code(kind: Kind, old: Option<u64>, new: Option<u64>, text: &str) -> Line {
    Line::Code(Code {
        kind,
        old,
        new,
        // tabs as four spaces, so columns line up in the mono font.
        text: text.replace('\t', "    ").into(),
        marks: Vec::new(),
    })
}

/// The most cells of the table that compares an older edit's text.
const MAX_CELLS: usize = 250_000;

/// A diff of the text an edit replaced and its replacement, for logs
/// older than the server's diffs: right lines, but no numbers.
pub fn from_texts(old: &str, new: &str) -> Diff {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let mut lines: Vec<Line> = script(&a, &b)
        .into_iter()
        .map(|(kind, text)| code(kind, None, None, text))
        .collect();
    mark_words(&mut lines);
    Diff::new(lines)
}

/// How many lines `from_texts` makes, without making them: each line of
/// both texts, less those they share.
pub fn texts_len(old: &str, new: &str) -> usize {
    // lines both texts start or end with are always shared; the table
    // covers only the middle that changed.
    let (mut a, mut b) = (old.lines(), new.lines());
    let mut shared = 0;
    loop {
        let (rest_a, rest_b) = (a.clone(), b.clone());
        match (a.next(), b.next()) {
            (Some(x), Some(y)) if x == y => shared += 1,
            _ => {
                (a, b) = (rest_a, rest_b);
                break;
            }
        }
    }
    loop {
        let (rest_a, rest_b) = (a.clone(), b.clone());
        match (a.next_back(), b.next_back()) {
            (Some(x), Some(y)) if x == y => shared += 1,
            _ => {
                (a, b) = (rest_a, rest_b);
                break;
            }
        }
    }
    let a_len = a.clone().count();
    COUNTING.with_borrow_mut(|(lines, table)| {
        // the middle of b as byte ranges of `new`, which a count can keep
        // for the next one.
        lines.clear();
        lines.extend(b.map(|line| {
            let at = line.as_ptr() as usize - new.as_ptr() as usize;
            at..at + line.len()
        }));
        let (whole_a, whole_b) = (shared + a_len, shared + lines.len());
        if whole_a * whole_b > MAX_CELLS {
            return whole_a + whole_b;
        }
        // the longest common subsequence, a row of the table at a time,
        // from the last line of a up; both rows share one buffer.
        let width = lines.len() + 1;
        table.clear();
        table.resize(2 * width, 0);
        let (mut below, mut row) = table.split_at_mut(width);
        for x in a.rev() {
            for j in (0..lines.len()).rev() {
                row[j] = if x == &new[lines[j].clone()] {
                    below[j + 1] + 1
                } else {
                    below[j].max(row[j + 1])
                };
            }
            std::mem::swap(&mut below, &mut row);
        }
        whole_a + whole_b - shared - below[0] as usize
    })
}

thread_local! {
    /// The line ranges and table rows of [`texts_len`], which counting
    /// every diff of a session reuses.
    static COUNTING: RefCell<(Vec<Range<usize>>, Vec<u32>)> =
        const { RefCell::new((Vec::new(), Vec::new())) };
}

/// The lines of a and b in order, as kept, removed, or added: the longest
/// common subsequence, or all removed then all added when the table
/// would be too large.
fn script<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<(Kind, &'a str)> {
    if a.len() * b.len() > MAX_CELLS {
        let removed = a.iter().map(|l| (Kind::Removed, *l));
        return removed.chain(b.iter().map(|l| (Kind::Added, *l))).collect();
    }
    // equal leading lines always match before the table chooses between edits.
    let prefix = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let mut out = Vec::with_capacity(a.len() + b.len() - prefix);
    out.extend(a[..prefix].iter().map(|line| (Kind::Context, *line)));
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
            out.push((Kind::Context, a[i]));
            i += 1;
            j += 1;
        } else if j < b.len()
            && (i == a.len() || common[i * width + j + 1] >= common[(i + 1) * width + j])
        {
            out.push((Kind::Added, b[j]));
            j += 1;
        } else {
            out.push((Kind::Removed, a[i]));
            i += 1;
        }
    }
    // removals first in each change, as a review reads them.
    order_changes(&mut out);
    out
}

/// Moves the removed lines of each run of changes before its added ones.
fn order_changes(lines: &mut [(Kind, &str)]) {
    let mut start = 0;
    while start < lines.len() {
        if lines[start].0 == Kind::Context {
            start += 1;
            continue;
        }
        let end = lines[start..]
            .iter()
            .position(|l| l.0 == Kind::Context)
            .map_or(lines.len(), |p| start + p);
        lines[start..end].sort_by_key(|l| l.0 != Kind::Removed);
        start = end;
    }
}

/// Marks the words that changed between the removed and added lines of
/// each change, pairing them in order, when the pair shares a start or an
/// end: what is left between the common start and end changed.
fn mark_words(lines: &mut [Line]) {
    let kind = |line: &Line| match line {
        Line::Code(c) => Some(c.kind),
        _ => None,
    };
    let mut i = 0;
    while i < lines.len() {
        let removed = lines[i..]
            .iter()
            .take_while(|l| kind(l) == Some(Kind::Removed))
            .count();
        let added = lines[i + removed..]
            .iter()
            .take_while(|l| kind(l) == Some(Kind::Added))
            .count();
        for pair in 0..removed.min(added) {
            let (head, tail) = lines.split_at_mut(i + removed);
            if let (Line::Code(old), Line::Code(new)) = (&mut head[i + pair], &mut tail[pair])
                && let Some((a, b)) = changed(&old.text, &new.text)
            {
                old.marks = vec![a];
                new.marks = vec![b];
            }
        }
        i += (removed + added).max(1);
    }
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

/// The height of a line of code.
const LINE: f32 = 20.;
/// The size of code, and the width of one of its characters in the mono
/// font, for scrolling sideways.
const CODE_SIZE: f32 = 12.;
const CHAR_WIDTH: f32 = CODE_SIZE * 0.6;
/// The width of the marker column.
const MARKER: f32 = 16.;
/// How many lines a diff preview shows before its expansion control.
pub const SHOWN: usize = 10;

/// Where a row sits in its diff's box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct Edge {
    pub first: bool,
    pub last: bool,
}

/// How many rows a diff shows, and how many lines it hides behind its
/// expansion control unless `full`.
pub fn shown(diff: &Diff, full: bool) -> (usize, usize) {
    split_shown(diff.lines.len(), full)
}

/// `shown` for a diff of `total` lines. One extra line shows in place of
/// the control, which would take its row to hide it.
pub fn split_shown(total: usize, full: bool) -> (usize, usize) {
    if full || total <= SHOWN + 1 {
        (total, 0)
    } else {
        (SHOWN, total - SHOWN)
    }
}

/// A row of the diff rail, aligned with other expanded tool output.
fn frame(edge: Edge, body: impl IntoElement) -> impl IntoElement {
    border::single(
        div()
            .debug_selector(|| "diff-frame".into())
            .ml(px(cards::DISCLOSURE_WIDTH + cards::MARK_WIDTH))
            .border_l_1()
            .border_color(theme::border())
            .overflow_hidden()
            .when(edge.first, gpui::Styled::mt_1)
            .when(edge.last, gpui::Styled::mb_2)
            .child(body),
    )
}

/// The file header starts the rail, and ends it when folded or empty.
pub fn header(body: impl IntoElement, expanded: bool) -> AnyElement {
    frame(
        Edge {
            first: true,
            last: !expanded,
        },
        div().child(body),
    )
    .into_any_element()
}

/// What a line's row adds to the line: the button that opens a comment
/// on it, whether it is in a commented range, and the cards under it.
#[derive(Default)]
pub struct Extra {
    pub button: Option<gpui::Stateful<Div>>,
    pub selected: bool,
    pub below: Vec<AnyElement>,
    /// Says when the pointer comes and goes, for a `button` built only
    /// while it is over the line; without it, `button` shows on hover.
    pub on_hover: Option<crate::comments::OnHover>,
}

/// Line `ix` of `diff` as a row of the transcript.
pub fn row(diff: &Rc<Diff>, id: ElementId, ix: usize, edge: Edge, extra: Extra) -> AnyElement {
    let body = line_body(diff, ix, extra.selected);
    // the line takes the wheel itself, under the row's own id: its body
    // needs none, and a child id would box (and clone) a copy of it in
    // every phase of every frame.
    let line = div().id(id).on_scroll_wheel(sideways(diff));
    let line = match extra.on_hover {
        Some(on_hover) => line.on_hover(on_hover),
        None => line.group(crate::comments::GROUP),
    };
    let line = line.relative().child(body).children(
        extra
            .button
            // its own layer: drawn over the gutter even where a list
            // paints its rows in one.
            .map(|b| {
                div()
                    .absolute()
                    .top(px(1.))
                    .left(px(4.))
                    .child(cards::layer(b))
            }),
    );
    if extra.below.is_empty() {
        return frame(edge, line).into_any_element();
    }
    let below = div().px_2().children(extra.below);
    frame(edge, div().child(line).child(below)).into_any_element()
}

/// Line `ix` of a diff as it reads, without its row's frame; a line of
/// code takes the selection's fill when `selected`.
fn line_body(diff: &Rc<Diff>, ix: usize, selected: bool) -> AnyElement {
    match diff.lines.get(ix) {
        Some(Line::Code(_)) => CodeLine {
            diff: Rc::clone(diff),
            ix,
            selected,
        }
        .into_any_element(),
        Some(Line::Hunk {
            header,
            section,
            folded,
        }) => hunk_line(diff, header, section, *folded).into_any_element(),
        Some(Line::More(more)) => {
            note_line(diff, format!("{more} more lines not recorded")).into_any_element()
        }
        None => div().into_any_element(),
    }
}

/// The row that shows the lines a long diff hides.
pub fn show_all(
    diff: &Diff,
    id: ElementId,
    hidden: usize,
    edge: Edge,
    on_click: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
    frame(edge, expand(diff, id, hidden, on_click)).into_any_element()
}

fn expand(
    diff: &Diff,
    id: ElementId,
    hidden: usize,
    on_click: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    let keyboard = Rc::new(on_click);
    let click = keyboard.clone();
    cards::clickable(id)
        .debug_selector(|| "diff-expand".into())
        .h(px(24.))
        .pl(px(code_indent(diff) - MARKER))
        .pr_3()
        .flex()
        .items_center()
        .text_size(px(theme::SMALL))
        .text_color(theme::muted())
        .hover(|link| link.bg(theme::hover()))
        .focusable()
        .tab_index(0)
        .focus(|link| link.bg(theme::selected()))
        .on_key_down(move |event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                keyboard(window, cx);
            }
        })
        .on_click(move |_, window, cx| click(window, cx))
        .child(
            crate::icons::icon(crate::icons::Icon::ChevronDown, 12., theme::muted())
                .mr(px(MARKER - 12.)),
        )
        .child(
            div()
                .debug_selector(|| "diff-expand-label".into())
                .child(format!("Show {hidden} more lines")),
        )
}

/// The lines a diff shows in one box, for a call whose rows are not the
/// list's, such as a child's.
pub fn block(
    diff: &Rc<Diff>,
    id: &str,
    full: bool,
    attached: bool,
    on_expand: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let (count, hidden) = shown(diff, full);
    let lines = (0..count).map(|ix| {
        div()
            .id(ElementId::NamedInteger(id.to_string().into(), ix as u64))
            .on_scroll_wheel(sideways(diff))
            .child(line_body(diff, ix, false))
    });
    let body = div()
        .flex()
        .flex_col()
        .children(lines)
        .when(hidden > 0, |body| {
            body.child(expand(
                diff,
                ElementId::Name(format!("{id}-expand").into()),
                hidden,
                on_expand,
            ))
        });
    frame(
        Edge {
            first: !attached,
            last: true,
        },
        body,
    )
    .into_any_element()
}

/// What a wheel does over a line of `diff`: a sideways swipe, or Shift
/// with the wheel, scrolls the code of every row.
fn sideways(
    diff: &Rc<Diff>,
) -> impl Fn(&gpui::ScrollWheelEvent, &mut gpui::Window, &mut gpui::App) + 'static {
    let diff = Rc::clone(diff);
    move |e, window, cx| {
        let delta = e.delta.pixel_delta(px(LINE));
        let (x, y) = (f32::from(delta.x), f32::from(delta.y));
        let x = if e.modifiers.shift && x == 0. { y } else { x };
        if x.abs() <= y.abs() && !e.modifiers.shift {
            return;
        }
        #[allow(clippy::cast_precision_loss)] // a line is far shorter than 2^24
        let wide = diff.widest as f32 * CHAR_WIDTH;
        let room = theme::MEASURE - 160. - gutter(&diff) * 2.;
        let next = (diff.scroll.get() - x).clamp(0., (wide - room).max(0.));
        if (next - diff.scroll.get()).abs() > f32::EPSILON {
            diff.scroll.set(next);
            window.refresh();
        }
        cx.stop_propagation();
    }
}

/// The width of a line number column.
fn gutter(diff: &Diff) -> f32 {
    #[allow(clippy::cast_precision_loss)] // a few digits
    let digits = diff.digits as f32;
    digits * CHAR_WIDTH + 14.
}

fn line_base() -> Div {
    div()
        .flex()
        .items_center()
        .h(px(LINE))
        .font_family(theme::MONO)
        .text_size(px(CODE_SIZE))
}

/// The left edge of code, past the bar, the numbers, and the marker.
fn code_indent(diff: &Diff) -> f32 {
    let numbers = if diff.digits > 0 {
        gutter(diff) * 2.
    } else {
        0.
    };
    3. + numbers + MARKER
}

fn hunk_line(diff: &Diff, header: &str, section: &str, folded: u64) -> Div {
    line_base()
        .bg(theme::fade(theme::muted(), 0.04))
        .pl(px(code_indent(diff)))
        .pr_3()
        .gap_2()
        .child(
            div()
                .flex_none()
                .text_color(theme::faint())
                .child(header.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::muted())
                .child(section.to_string()),
        )
        .when(folded > 0, |line| {
            let lines = if folded == 1 { "line" } else { "lines" };
            line.child(
                div()
                    .flex_none()
                    .font_family(theme::SANS)
                    .text_xs()
                    .text_color(theme::faint())
                    .child(format!("{folded} unchanged {lines}")),
            )
        })
}

fn note_line(diff: &Diff, text: String) -> Div {
    line_base()
        .pl(px(code_indent(diff)))
        .font_family(theme::SANS)
        .text_xs()
        .text_color(theme::faint())
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::Hunk;

    fn codes(diff: &Diff) -> Vec<(Kind, Option<u64>, Option<u64>, &str)> {
        diff.lines
            .iter()
            .filter_map(|l| match l {
                Line::Code(c) => Some((c.kind, c.old, c.new, c.text.as_str())),
                _ => None,
            })
            .collect()
    }

    struct FooterPreview(Rc<Diff>);

    impl gpui::Render for FooterPreview {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            div().child(show_all(
                &self.0,
                "footer-test".into(),
                24,
                Edge {
                    first: false,
                    last: true,
                },
                |_, _| {},
            ))
        }
    }

    #[gpui::test]
    fn expansion_text_aligns_with_code(cx: &mut gpui::TestAppContext) {
        for digits in [0, 1, 3, 5] {
            let mut diff = from_texts("old", "new");
            diff.digits = digits;
            let expected = cards::DISCLOSURE_WIDTH + cards::MARK_WIDTH + 1. + code_indent(&diff);
            let (_, cx) = cx.add_window_view(|_, _| FooterPreview(Rc::new(diff)));
            cx.update(|window, cx| window.draw(cx).clear());
            let label = cx
                .debug_bounds("diff-expand-label")
                .expect("expansion label");
            assert!(
                (f32::from(label.left()) - expected).abs() <= 0.5,
                "the footer text must start at the code column with {digits} digits: {label:?}"
            );
            let control = cx.debug_bounds("diff-expand").unwrap();
            assert_eq!(control.size.height, px(24.));
            assert!((label.center().y - control.center().y).abs() <= px(1.));
        }
    }

    struct FooterAction(Rc<Diff>, bool, Rc<Cell<usize>>);

    impl gpui::Render for FooterAction {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let activated = self.2.clone();
            let on_expand =
                move |_: &mut gpui::Window, _: &mut gpui::App| activated.set(activated.get() + 1);
            if self.1 {
                block(&self.0, "child-footer", false, true, on_expand)
            } else {
                show_all(
                    &self.0,
                    "row-footer".into(),
                    24,
                    Edge {
                        first: false,
                        last: true,
                    },
                    on_expand,
                )
            }
        }
    }

    #[gpui::test]
    fn row_and_child_footers_activate_from_the_keyboard(cx: &mut gpui::TestAppContext) {
        for child in [false, true] {
            let diff = Rc::new(from_texts("", &"added\n".repeat(34)));
            let activated = Rc::new(Cell::new(0));
            let (_, cx) = cx.add_window_view(|_, _| FooterAction(diff, child, activated.clone()));
            cx.update(|window, cx| {
                window.draw(cx).clear();
                window.focus_next();
            });
            cx.simulate_keystrokes("enter");
            assert_eq!(activated.get(), 1);
            cx.simulate_keystrokes("space");
            assert_eq!(activated.get(), 2);
        }
    }

    #[test]
    fn previews_stop_at_ten_lines_unless_expanded() {
        for total in [0, 1, 9, 10, 11, 12, 20, 81, 90, 192] {
            let preview = if total <= 11 {
                (total, 0)
            } else {
                (10, total - 10)
            };
            assert_eq!(split_shown(total, false), preview, "preview of {total}");
            assert_eq!(split_shown(total, true), (total, 0));
        }
    }

    #[test]
    fn lengths_match_the_lines_made() {
        let long_a = (0..600)
            .map(|i| format!("a{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let long_b = (0..600)
            .map(|i| format!("b{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        for (old, new) in [
            ("", ""),
            ("", "x\ny"),
            ("x\ny", ""),
            ("a\nb\nc\nd", "a\nx\nc\ny\nd\nz"),
            ("same\nsame\nother", "same\nother\nsame"),
            ("\tindented\n\n", "\tindented\nnew\n\n"),
            ("head\nx\nmid\ny\ntail", "head\ny\nmid\nx\ntail"),
            ("a\na\na", "a\na"),
            ("a\nb", "a\nb"),
            (long_a.as_str(), long_b.as_str()),
        ] {
            assert_eq!(
                texts_len(old, new),
                from_texts(old, new).lines.len(),
                "{old:?} {new:?}"
            );
        }
        // every pair of texts of up to four lines of "a" and "b".
        let texts: Vec<String> = (0..31u32)
            .map(|n| {
                let len = 32 - (n + 1).leading_zeros() - 1;
                (0..len)
                    .map(|i| if (n + 1) >> i & 1 == 1 { "a" } else { "b" })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect();
        for old in &texts {
            for new in &texts {
                assert_eq!(texts_len(old, new), from_texts(old, new).lines.len());
            }
        }
        let hunk = |lines: &[&str]| Hunk {
            old_start: 1,
            old_lines: 1,
            new_start: 1,
            new_lines: 1,
            section: String::new(),
            lines: lines.iter().map(|l| (*l).to_string()).collect(),
        };
        for more in [0, 3] {
            let facts = DiffFacts {
                path: "a".into(),
                hunks: vec![hunk(&[" x", "-y", "+z"]), hunk(&["+w"])],
                more,
            };
            assert_eq!(facts_len(&facts), from_facts(&facts).lines.len());
        }
    }

    #[test]
    fn facts_number_each_line_and_fold_the_gaps() {
        let facts = DiffFacts {
            path: "a.rs".into(),
            hunks: vec![
                Hunk {
                    old_start: 3,
                    old_lines: 3,
                    new_start: 3,
                    new_lines: 3,
                    section: "fn a() {".into(),
                    lines: vec![" x".into(), "-let a = 1;".into(), "+let a = 2;".into()],
                },
                Hunk {
                    old_start: 20,
                    old_lines: 1,
                    new_start: 20,
                    new_lines: 2,
                    section: String::new(),
                    lines: vec![" y".into(), "+z".into()],
                },
            ],
            more: 7,
        };
        let diff = from_facts(&facts);
        assert!(
            matches!(&diff.lines[0], Line::Hunk { folded: 2, header, .. }
            if header == "@@ -3,3 +3,3 @@")
        );
        assert!(matches!(&diff.lines[4], Line::Hunk { folded: 14, .. }));
        assert_eq!(diff.lines.last(), Some(&Line::More(7)));
        assert_eq!(
            codes(&diff),
            vec![
                (Kind::Context, Some(3), Some(3), "x"),
                (Kind::Removed, Some(4), None, "let a = 1;"),
                (Kind::Added, None, Some(4), "let a = 2;"),
                (Kind::Context, Some(20), Some(20), "y"),
                (Kind::Added, None, Some(21), "z"),
            ]
        );
        let Line::Code(removed) = &diff.lines[2] else {
            panic!()
        };
        assert_eq!(removed.marks, vec![8..9]);
        assert_eq!(diff.digits, 2);
    }

    #[test]
    fn a_created_file_counts_from_one() {
        let facts = DiffFacts {
            hunks: vec![Hunk {
                old_start: 0,
                old_lines: 0,
                new_start: 1,
                new_lines: 2,
                lines: vec!["+a".into(), "+b".into()],
                ..Hunk::default()
            }],
            ..DiffFacts::default()
        };
        let diff = from_facts(&facts);
        assert!(matches!(&diff.lines[0], Line::Hunk { folded: 0, .. }));
        assert_eq!(codes(&diff)[1], (Kind::Added, None, Some(2), "b"));
    }

    #[test]
    fn older_edits_diff_their_texts() {
        let diff = from_texts("a\nb\nc\nd", "a\nB\nc\nd\ne");
        assert_eq!(
            codes(&diff),
            vec![
                (Kind::Context, None, None, "a"),
                (Kind::Removed, None, None, "b"),
                (Kind::Added, None, None, "B"),
                (Kind::Context, None, None, "c"),
                (Kind::Context, None, None, "d"),
                (Kind::Added, None, None, "e"),
            ]
        );
        assert_eq!(diff.digits, 0);
    }

    #[test]
    fn unrelated_lines_mark_no_words() {
        assert_eq!(changed("let a = 1;", "let a = 22;"), Some((8..9, 8..10)));
        assert_eq!(changed("alpha", "omega"), None);
        assert_eq!(changed("é1", "é2"), Some((2..3, 2..3)));
    }

    #[test]
    fn word_similarity_counts_characters() {
        // two shared characters of five are enough, though only two bytes of eleven.
        assert_eq!(changed("a日日日c", "a月月月c"), Some((1..10, 1..10)));
        // two shared characters of nine are not, though six bytes of thirteen.
        assert_eq!(changed("日日x", "日日yyyyyyy"), None);
    }
}

#[cfg(all(test, feature = "perf"))]
mod workload_perf;

#[cfg(test)]
mod regression_tests;
