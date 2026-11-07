// a cell and a grid line are small whole numbers, and a screen is a few
// thousand of them, so these casts are exact in practice.
#![allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
//! the screen: alacritty's terminal state, read as rows of styled runs.
//!
//! alacritty's event loop owns the parser and mutates the [`Term`] under its
//! lock, so this module only ever reads: a snapshot copies the visible cells
//! while the lock is held, and everything that draws works from that copy.

use std::{cell::RefCell, sync::Arc};

use alacritty_terminal::{
    event::EventListener,
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point, Side},
    selection::{Selection, SelectionRange, SelectionType},
    sync::FairMutex,
    term::{
        Config, Term, TermMode,
        cell::{Cell, Flags},
    },
    vte::ansi::{Color, CursorShape, Processor},
};
use ev_gui::Keystroke;

use crate::{
    keys::{self, Keys},
    pty::Signal,
};

/// rows kept above the screen for scrolling back.
const HISTORY: usize = 5_000;

/// the terminal's size in cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: usize,
    pub rows: usize,
}

impl Size {
    pub fn new(cols: usize, rows: usize) -> Self {
        // the parser asserts on a zero column and draws nothing with no rows.
        Self {
            cols: cols.max(2),
            rows: rows.max(1),
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

/// what the event loop reports; the terminal only needs to hand bytes back.
#[derive(Clone)]
pub struct Proxy {
    pub signals: async_channel::Sender<Signal>,
}

impl EventListener for Proxy {
    fn send_event(&self, event: alacritty_terminal::event::Event) {
        // a dropped signal only costs a frame, or a title; the grid is read
        // under the lock and is never stale.
        let _ = self.signals.try_send(Signal::from(event));
    }
}

/// adjacent cells that share a style, which is the unit that gets shaped.
#[derive(Clone, Debug)]
pub struct Run {
    /// first column of the run, in cells.
    pub x: usize,
    /// width in cells, so a wide glyph still claims two.
    pub width: usize,
    pub text: String,
    pub fg: Color,
    pub bg: Color,
    pub flags: Flags,
    pub selected: bool,
}

impl Run {
    pub fn bold(&self) -> bool {
        self.flags.intersects(Flags::BOLD | Flags::DIM_BOLD)
    }

    pub fn italic(&self) -> bool {
        self.flags.intersects(Flags::ITALIC | Flags::BOLD_ITALIC)
    }

    pub fn underline(&self) -> bool {
        self.flags.intersects(Flags::ALL_UNDERLINES)
    }

    pub fn strikethrough(&self) -> bool {
        self.flags.contains(Flags::STRIKEOUT)
    }

    pub fn hidden(&self) -> bool {
        self.flags.contains(Flags::HIDDEN)
    }

    pub fn dim(&self) -> bool {
        self.flags.intersects(Flags::DIM | Flags::DIM_BOLD)
    }

    /// the style a run is drawn in, which is also its shaping cache key.
    pub fn style(&self) -> StyleKey {
        StyleKey {
            fg: self.fg,
            bg: self.bg,
            bold: self.bold(),
            italic: self.italic(),
            underline: self.underline(),
            strikethrough: self.strikethrough(),
            selected: self.selected,
        }
    }
}

/// everything that changes how a run looks.
#[allow(clippy::struct_excessive_bools)] // one bool per attribute bit the parser sets
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StyleKey {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub selected: bool,
}

// alacritty's colors are not hashable, so the cache key packs them itself.
impl std::hash::Hash for StyleKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        packed(self.fg).hash(state);
        packed(self.bg).hash(state);
        self.bold.hash(state);
        self.italic.hash(state);
        self.underline.hash(state);
        self.strikethrough.hash(state);
        self.selected.hash(state);
    }
}

fn packed(color: Color) -> u32 {
    match color {
        Color::Named(name) => name as u32,
        Color::Spec(rgb) => {
            0x0100_0000 | u32::from(rgb.r) << 16 | u32::from(rgb.g) << 8 | u32::from(rgb.b)
        }
        Color::Indexed(index) => 0x0200_0000 | u32::from(index),
    }
}

/// one visible row.
#[derive(Clone, Debug, Default)]
pub struct Row {
    pub runs: Vec<Run>,
    /// the row continues on the next one, so a copy joins them.
    pub wrapped: bool,
}

/// a copy of what the screen shows, taken under the lock and then free.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub rows: Vec<Row>,
    pub cursor: Option<Cursor>,
    /// rows scrolled back from the live screen; zero while following output.
    pub display_offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub line: usize,
    pub column: usize,
    pub shape: CursorShape,
}

pub struct Screen {
    term: Arc<FairMutex<Term<Proxy>>>,
    size: Size,
    /// used only when nothing else parses, as in tests.
    parser: RefCell<Processor>,
    /// kept so the event loop can carry a second copy of the same sink.
    proxy: Proxy,
}

impl Screen {
    pub fn new(size: Size, proxy: Proxy) -> Self {
        let term = Term::new(
            Config {
                scrolling_history: HISTORY,
                ..Config::default()
            },
            &size,
            proxy.clone(),
        );
        Self {
            term: Arc::new(FairMutex::new(term)),
            size,
            parser: RefCell::new(Processor::new()),
            proxy,
        }
    }

    /// the sink the event loop reports through; one copy per loop.
    pub fn proxy(&self) -> Proxy {
        self.proxy.clone()
    }

    pub fn handle(&self) -> Arc<FairMutex<Term<Proxy>>> {
        self.term.clone()
    }

    pub fn size(&self) -> Size {
        self.size
    }

    /// parse bytes straight into the state, for a screen with no pty behind it.
    pub fn feed(&self, bytes: &[u8]) {
        let mut term = self.term.lock();
        self.parser.borrow_mut().advance(&mut *term, bytes);
    }

    pub fn resize(&mut self, size: Size) {
        if size == self.size {
            return;
        }
        self.size = size;
        self.term.lock().resize(size);
    }

    pub fn mode(&self) -> TermMode {
        *self.term.lock().mode()
    }

    /// bytes for a keystroke, following the modes the program has set.
    pub fn encode(&self, keystroke: &Keystroke) -> Option<Vec<u8>> {
        keys::encode(keystroke, Keys::from_mode(self.mode()))
    }

    /// bytes for pasted text, bracketed when the program asked for it.
    pub fn paste(&self, text: &str) -> Vec<u8> {
        // an escape in pasted text could otherwise end the bracket and send
        // keys of its own, so it never survives the paste.
        let text = text.replace('\x1b', "");
        if self.mode().contains(TermMode::BRACKETED_PASTE) {
            format!("\x1b[200~{text}\x1b[201~").into_bytes()
        } else {
            text.into_bytes()
        }
    }

    pub fn scroll(&self, lines: i32) {
        self.term.lock().scroll_display(Scroll::Delta(lines));
    }

    pub fn scroll_to_bottom(&self) {
        let mut term = self.term.lock();
        let offset = term.grid().display_offset();
        if offset > 0 {
            #[allow(clippy::cast_possible_wrap)]
            term.scroll_display(Scroll::Delta(-(offset as i32)));
        }
    }

    pub fn display_offset(&self) -> usize {
        self.term.lock().grid().display_offset()
    }

    /// select from an anchor cell, then extend it to the pointer.
    pub fn begin_selection(&self, line: usize, column: usize) {
        let mut term = self.term.lock();
        let point = viewport_point(&term, line, column);
        term.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
    }

    pub fn extend_selection(&self, line: usize, column: usize) {
        let mut term = self.term.lock();
        let point = viewport_point(&term, line, column);
        let side = match term.selection.as_ref().and_then(|s| s.to_range(&term)) {
            Some(range) if point < range.start => Side::Left,
            _ => Side::Right,
        };
        if let Some(selection) = term.selection.as_mut() {
            selection.update(point, side);
        }
    }

    pub fn clear_selection(&self) {
        self.term.lock().selection = None;
    }

    pub fn has_selection(&self) -> bool {
        self.term.lock().selection.is_some()
    }

    pub fn selection_text(&self) -> Option<String> {
        let term = self.term.lock();
        term.selection_to_string()
            // a wrapped row carries a cell whose text is the line break.
            .map(|text| text.replace('\0', ""))
            .filter(|text| !text.is_empty())
    }

    /// copy what the screen shows, or none while the loop holds the lock.
    pub fn snapshot(&self) -> Option<Snapshot> {
        let term = self.term.try_lock_unfair()?;
        let content = term.renderable_content();
        #[allow(clippy::cast_possible_wrap)]
        let offset = content.display_offset as i32;
        let mut rows: Vec<Row> = Vec::with_capacity(self.size.rows);
        let mut current = Row::default();
        let mut line: Option<i32> = None;

        for indexed in content.display_iter {
            let cell = indexed.cell;
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                // the wide glyph itself already claimed both columns.
                continue;
            }
            let at = indexed.point.line.0 + offset;
            match line {
                Some(previous) if previous == at => {}
                Some(_) => rows.push(std::mem::take(&mut current)),
                None => {}
            }
            line = Some(at);
            if cell.flags.contains(Flags::WRAPLINE) {
                current.wrapped = true;
            }
            let selected = content.selection.is_some_and(|range| {
                contains(range, Point::new(indexed.point.line, indexed.point.column))
            });
            // the cursor is drawn on top; a selection inverts like the terminal does.
            let style = StyleKey {
                fg: cell.fg,
                bg: cell.bg,
                bold: cell.flags.intersects(Flags::BOLD | Flags::DIM_BOLD),
                italic: cell.flags.intersects(Flags::ITALIC | Flags::BOLD_ITALIC),
                underline: cell.flags.intersects(Flags::ALL_UNDERLINES),
                strikethrough: cell.flags.contains(Flags::STRIKEOUT),
                selected,
            };
            let width = if cell.flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            let text = text_of(cell);
            match current.runs.last_mut() {
                Some(run)
                    if run.style() == style && run.x + run.width == indexed.point.column.0 =>
                {
                    run.text.push_str(&text);
                    run.width += width;
                }
                _ => current.runs.push(Run {
                    x: indexed.point.column.0,
                    width,
                    text,
                    fg: cell.fg,
                    bg: cell.bg,
                    flags: cell.flags,
                    selected,
                }),
            }
        }
        if line.is_some() {
            rows.push(current);
        }
        rows.truncate(self.size.rows);
        while rows.len() < self.size.rows {
            rows.push(Row::default());
        }

        let cursor = match content.cursor.shape {
            CursorShape::Hidden => None,
            shape => Some(Cursor {
                line: usize::try_from(content.cursor.point.line.0 + offset).unwrap_or(0),
                column: content.cursor.point.column.0,
                shape,
            }),
        };
        Some(Snapshot {
            rows,
            cursor,
            display_offset: content.display_offset,
        })
    }
}

fn text_of(cell: &Cell) -> String {
    let mut text = String::with_capacity(4);
    text.push(cell.c);
    if let Some(zerowidth) = cell.zerowidth() {
        text.extend(zerowidth);
    }
    text
}

// a viewport point as a grid point, which scrollback moves.
fn viewport_point(term: &Term<Proxy>, line: usize, column: usize) -> Point {
    #[allow(clippy::cast_possible_wrap)]
    let offset = term.grid().display_offset() as i32;
    #[allow(clippy::cast_possible_wrap)]
    let line = line as i32 - offset;
    Point::new(Line(line), Column(column))
}

fn contains(range: SelectionRange, point: Point) -> bool {
    if range.is_block {
        return point.line >= range.start.line
            && point.line <= range.end.line
            && point.column >= range.start.column
            && point.column <= range.end.column;
    }
    point >= range.start && point <= range.end
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::vte::ansi::NamedColor;

    // a screen with no pty: bytes go straight into the parser.
    fn screen(cols: usize, rows: usize) -> Screen {
        let (signals, _) = async_channel::unbounded();
        Screen::new(Size::new(cols, rows), Proxy { signals })
    }

    // the row as text, without the blank tail every terminal row has.
    fn row(screen: &Screen, at: usize) -> String {
        let snapshot = screen.snapshot().expect("a snapshot");
        let text: String = snapshot.rows[at]
            .runs
            .iter()
            .map(|run| run.text.as_str())
            .collect();
        text.trim_end().to_owned()
    }

    #[test]
    fn text_lands_on_the_grid_in_order() {
        let screen = screen(20, 4);
        screen.feed(b"hello\r\nworld");
        assert_eq!(row(&screen, 0), "hello");
        assert_eq!(row(&screen, 1), "world");
    }

    #[test]
    fn colors_and_attributes_split_runs() {
        let screen = screen(20, 4);
        screen.feed(b"\x1b[31mred\x1b[0m plain\x1b[1mbold");
        let snapshot = screen.snapshot().unwrap();
        let runs: Vec<_> = snapshot.rows[0]
            .runs
            .iter()
            .filter(|run| !run.text.trim().is_empty() || run.selected)
            .collect();
        assert_eq!(runs.len(), 3, "{runs:#?}");
        assert_eq!(runs[0].text, "red", "{runs:#?}");
        assert_eq!(runs[0].fg, Color::Named(NamedColor::Red));
        assert_eq!(runs[1].text, " plain", "{runs:#?}");
        assert_eq!(runs[1].fg, Color::Named(NamedColor::Foreground));
        assert!(runs[2].bold());
    }

    #[test]
    fn a_wide_glyph_claims_two_columns() {
        let screen = screen(10, 2);
        screen.feed("日x".as_bytes());
        let snapshot = screen.snapshot().unwrap();
        // the spacer column carries no character of its own, and the run it
        // shares a style with keeps counting it.
        let runs = &snapshot.rows[0].runs;
        assert_eq!(runs[0].text.trim_end(), "日x");
        // two cells for the wide glyph, one for x, and the blank tail after it.
        assert_eq!(&runs[0].text[.."日x".len()], "日x");
        assert!(runs[0].width >= 3, "{runs:#?}");
    }

    #[test]
    fn the_cursor_follows_output_and_hides_on_request() {
        let screen = screen(10, 3);
        screen.feed(b"ab");
        let cursor = screen.snapshot().unwrap().cursor.unwrap();
        assert_eq!((cursor.line, cursor.column), (0, 2));
        screen.feed(b"\x1b[?25l");
        assert!(screen.snapshot().unwrap().cursor.is_none());
    }

    #[test]
    fn an_alternate_screen_replaces_the_primary_one() {
        let screen = screen(10, 3);
        screen.feed(b"primary");
        screen.feed(b"\x1b[?1049h\x1b[Hfull");
        assert_eq!(row(&screen, 0), "full");
        screen.feed(b"\x1b[?1049l");
        assert_eq!(row(&screen, 0), "primary");
    }

    #[test]
    fn scrolling_back_keeps_the_screen_and_reports_an_offset() {
        let screen = screen(10, 2);
        for line in 0..6 {
            screen.feed(format!("line{line}\r\n").as_bytes());
        }
        screen.scroll(3);
        let snapshot = screen.snapshot().unwrap();
        assert!(snapshot.display_offset > 0);
        assert_eq!(row(&screen, 0), "line2");
        screen.scroll_to_bottom();
        assert_eq!(screen.display_offset(), 0);
    }

    #[test]
    fn a_selection_copies_the_text_it_covers() {
        let screen = screen(20, 3);
        screen.feed(b"one\r\ntwo");
        screen.begin_selection(0, 1);
        screen.extend_selection(1, 2);
        let text = screen.selection_text().expect("a selection");
        assert_eq!(text.replace("\r\n", "\n"), "ne\ntwo");
    }

    #[test]
    fn paste_is_bracketed_only_when_asked() {
        let screen = screen(10, 2);
        assert_eq!(screen.paste("a\ne"), b"a\ne".to_vec());
        screen.feed(b"\x1b[?2004h");
        assert_eq!(screen.paste("a\ne"), b"\x1b[200~a\ne\x1b[201~".to_vec());
        // an escape in the middle cannot end the bracket early.
        assert_eq!(
            screen.paste("a\x1b[201~b"),
            b"\x1b[200~a[201~b\x1b[201~".to_vec()
        );
    }

    #[test]
    fn resizing_keeps_the_visible_text() {
        let mut screen = screen(10, 3);
        screen.feed(b"keep me");
        screen.resize(Size::new(20, 5));
        assert_eq!(screen.size(), Size::new(20, 5));
        assert_eq!(row(&screen, 0), "keep me");
        let rows = screen.snapshot().unwrap().rows.len();
        assert_eq!(rows, 5);
    }
}
