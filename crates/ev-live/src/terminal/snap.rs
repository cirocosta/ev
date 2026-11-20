//! What the UI reads of a terminal: one immutable snapshot per publish.
//!
//! A snapshot holds the replica's lines as `Arc<Line>`s. A line is built
//! once, when the server sends its row; every later snapshot shares it, so
//! a view that keeps one chunk per line can compare `(id, revision)` and
//! rebuild only the lines that changed. The scrollback lives in blocks of
//! [`BLOCK`] lines behind `Arc`s, so a snapshot of 5,000 lines of
//! scrollback is a slice of about twenty pointers, not 5,000 clones.

use std::sync::Arc;

use ev_protocol::terminal as wire;

/// Rows of scrollback the server keeps and sends.
pub const SCROLLBACK: usize = wire::MAX_ROWS;
/// Lines per block of the scrollback.
pub(crate) const BLOCK: usize = 256;

/// A grid size in cells, with the cell's size in device pixels as the
/// server wants to hear it (zero when unknown).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}

/// The size before the tab measures itself: 80 x 24.
pub const START: Size = Size::new(80, 24);

impl Size {
    /// A size in cells with no cell size.
    pub const fn new(cols: u16, rows: u16) -> Self {
        Self {
            cols,
            rows,
            cell_width: 0,
            cell_height: 0,
        }
    }

    /// The nearest size the server accepts: 2 to 500 columns, 1 to 200
    /// rows, at most 50,000 cells, cells at most 512 pixels.
    #[must_use]
    pub fn clamped(self) -> Self {
        let cols = self.cols.clamp(2, wire::MAX_COLS);
        let rows = self
            .rows
            .clamp(1, wire::MAX_LINES)
            .min(u16::try_from(wire::MAX_CELLS / usize::from(cols)).unwrap_or(u16::MAX));
        Self {
            cols,
            rows,
            cell_width: self.cell_width.min(512),
            cell_height: self.cell_height.min(512),
        }
    }

    pub(crate) fn wire(self) -> wire::Size {
        let s = self.clamped();
        wire::Size {
            cols: s.cols,
            rows: s.rows,
            cell_width: s.cell_width,
            cell_height: s.cell_height,
        }
    }

    pub(crate) fn from_wire(size: wire::Size) -> Self {
        Self {
            cols: size.cols,
            rows: size.rows,
            cell_width: size.cell_width,
            cell_height: size.cell_height,
        }
    }
}

/// Where a terminal is in its life.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Asking the server to start, or looking for the terminal, or
    /// attaching. The status line reads `connecting`.
    Connecting,
    /// Attached; the first state arrived.
    Live,
    /// The connection or the start failed, with the reason. The view
    /// shows it and a Reconnect control.
    Lost(Arc<str>),
    /// The shell died on a signal: the last screen stays, and the tab
    /// shows `exited on a signal`.
    Exited,
    /// The tab is gone: the shell exited with a status, or the viewer
    /// closed it and the server is ending the shell in the background.
    Closed,
    /// Closing failed twice. The tab is restored in the background and
    /// keeps its terminal id; closing again retries.
    CloseUncertain(Arc<str>),
}

impl Status {
    /// Whether input can reach the shell.
    pub fn is_live(&self) -> bool {
        matches!(self, Status::Live)
    }
}

/// The shape of the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Underline,
    Beam,
}

/// The cursor on the live screen. A hidden cursor is `None`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    /// Row of the live screen, from the top.
    pub row: u16,
    pub col: u16,
    pub shape: CursorShape,
}

/// The terminal's colors as the server keeps them, `0xRRGGBB`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Colors {
    pub foreground: u32,
    pub background: u32,
    pub cursor: u32,
    pub palette: [u32; 256],
}

impl Colors {
    pub(crate) fn from_wire(colors: &[u32]) -> Option<Self> {
        if colors.len() != 259 {
            return None;
        }
        let mut palette = [0; 256];
        palette.copy_from_slice(&colors[3..]);
        Some(Self {
            foreground: colors[0],
            background: colors[1],
            cursor: colors[2],
            palette,
        })
    }

    /// The color a run's `fg` or `bg` code stands for: 0 is the default
    /// foreground, 1 the default background, an index is a palette
    /// entry, and an RGB code is its own color.
    pub fn resolve(&self, code: u32) -> u32 {
        match code {
            0 => self.foreground,
            1 => self.background,
            c if (wire::INDEX..wire::INDEX + 256).contains(&c) => {
                self.palette[(c - wire::INDEX) as usize]
            }
            c => c & 0xff_ffff,
        }
    }
}

/// An attribute bit of a run, as the server sends it.
pub mod flag {
    pub const BOLD: u8 = 1;
    pub const ITALIC: u8 = 2;
    pub const UNDERLINE: u8 = 4;
    pub const STRIKE: u8 = 8;
    pub const INVERSE: u8 = 16;
}

/// The byte end and cell width of one grapheme cluster of a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph {
    pub end: u32,
    pub width: u16,
}

/// A run of cells with one style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    /// First cell of the run.
    pub col: u16,
    /// Cells the run covers.
    pub cells: u16,
    /// Bytes of the line's text the run owns (runs own consecutive bytes
    /// in order).
    pub len: u32,
    /// Color codes: 0 default foreground, 1 default background,
    /// `INDEX + n` a palette entry, `RGB | rrggbb` true color. Resolve
    /// them with [`Colors::resolve`].
    pub fg: u32,
    pub bg: u32,
    /// See [`flag`].
    pub flags: u8,
    /// Cluster ends and widths; empty means one ASCII cell per byte.
    pub glyphs: Vec<Glyph>,
}

/// One line of the screen or the scrollback. Built once and shared.
#[derive(Debug, PartialEq, Eq)]
pub struct Line {
    /// The server's row id: the line keeps it while it scrolls from the
    /// screen into the scrollback.
    pub id: u64,
    /// Unique to this content: a line the server changes gets a new
    /// revision, an unchanged one keeps its `Arc`.
    pub revision: u64,
    /// Cells in the row.
    pub width: u16,
    /// The last cell with content, for copying without padding.
    pub copy_width: u16,
    /// The row continues on the next (a soft wrap): copying joins them.
    pub continues: bool,
    /// The row ends in a spacer cell of a wide character.
    pub spacer: bool,
    /// The text of every run, in order.
    pub text: String,
    pub runs: Vec<Run>,
}

type Block = Vec<Arc<Line>>;

/// The scrollback: lines, oldest first, in shared blocks.
#[derive(Clone, Default)]
pub(crate) struct History {
    pub(crate) blocks: Arc<[Arc<Block>]>,
    /// Lines of the first block that were dropped.
    pub(crate) head: usize,
    pub(crate) len: usize,
    pub(crate) start: u64,
    pub(crate) generation: u64,
}

impl History {
    fn get(&self, i: usize) -> Option<&Arc<Line>> {
        if i >= self.len {
            return None;
        }
        let at = self.head + i;
        self.blocks.get(at / BLOCK)?.get(at % BLOCK)
    }
}

/// Everything the UI shows of one terminal.
#[derive(Clone)]
pub struct TerminalSnap {
    /// The terminal's id on its server; it stays known through a failed
    /// close, for restore.
    pub id: Arc<str>,
    pub status: Status,
    /// The program's title, or the start directory's name.
    pub title: Arc<str>,
    /// The status line: `machine · /directory`, or `machine · connecting`.
    pub detail: Arc<str>,
    /// Why the last input was refused, for the status line.
    pub input_error: Option<Arc<str>>,
    /// An error of an automatic resize or color update.
    pub internal_error: Option<Arc<str>>,
    /// A close is in flight: the server has not answered yet. The
    /// handle must live until this is false, or the close is cancelled
    /// with it, and the id stays in the saved workbench meanwhile.
    pub closing: bool,
    /// How many `close` calls of the handle the task has taken. A call
    /// that the snapshot does not count yet is not answered yet, so a
    /// stale `closing: false` is told from a settled close by comparing
    /// this with [`TerminalHandle::closes_asked`](super::TerminalHandle).
    pub close_acks: u64,
    pub size: Size,
    /// Rises when the server restarts the line identities (a resize that
    /// reflows, a switch of screens): a selection by line id is void.
    pub epoch: u64,
    pub cursor: Option<Cursor>,
    pub colors: Option<Arc<Colors>>,
    /// Rises whenever `colors` or `reverse` changes: every line's
    /// resolved look changes with it.
    pub style_revision: u64,
    /// The whole screen is in reverse video.
    pub reverse: bool,
    /// When the task made this snapshot, for measuring how long a state
    /// waits before a frame shows it.
    pub published: std::time::Instant,
    pub(crate) history: History,
    pub(crate) live: Arc<[Arc<Line>]>,
}

impl TerminalSnap {
    pub(crate) fn connecting(id: Arc<str>, detail: Arc<str>, title: Arc<str>, size: Size) -> Self {
        Self {
            id,
            status: Status::Connecting,
            title,
            detail,
            input_error: None,
            internal_error: None,
            closing: false,
            close_acks: 0,
            size,
            epoch: 0,
            cursor: None,
            colors: None,
            style_revision: 0,
            reverse: false,
            published: std::time::Instant::now(),
            history: History::default(),
            live: Arc::from([]),
        }
    }

    /// Lines of scrollback.
    pub fn history_len(&self) -> usize {
        self.history.len
    }

    /// The local history generation and the number dropped since its baseline.
    /// A resync starts a new baseline even when the wire epoch is unchanged.
    pub fn history_origin(&self) -> (u64, u64) {
        (self.history.generation, self.history.start)
    }

    /// Lines in all: the scrollback, then the screen.
    pub fn len(&self) -> usize {
        self.history.len + self.live.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The line `i`, counting from the oldest scrollback line.
    pub fn line(&self, i: usize) -> Option<&Arc<Line>> {
        if i < self.history.len {
            self.history.get(i)
        } else {
            self.live.get(i - self.history.len)
        }
    }

    /// The lines of the screen.
    pub fn live(&self) -> &[Arc<Line>] {
        &self.live
    }

    /// Every line, oldest first.
    pub fn lines(&self) -> impl Iterator<Item = &Arc<Line>> + '_ {
        (0..self.len()).filter_map(|i| self.line(i))
    }

    /// The index in [`TerminalSnap::line`] of the cursor's row.
    pub fn cursor_line(&self) -> Option<usize> {
        self.cursor.map(|c| self.history.len + usize::from(c.row))
    }
}
