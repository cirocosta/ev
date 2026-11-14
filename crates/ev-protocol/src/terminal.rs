//! Versioned, bounded binary terminal replication. No PTY bytes cross this boundary.
mod keys;
use serde::{Deserialize, Serialize};

pub const VERSION: u8 = 1;
pub const MAX_FRAME: usize = 8 << 20;
pub const MAX_INPUT: usize = 64 << 10;
/// The attachment header by which a viewer asks, and the server agrees, to
/// send every frame through one raw deflate stream, flushed at each frame.
/// A frame repeats most of the one before it, so the shared stream is what
/// makes the frames of a slow link small.
pub const DEFLATE_HEADER: &str = "x-ev-terminal-deflate";
/// The query parameter by which a viewer names its [`Appearance`] when it
/// creates or attaches to a terminal. An older server ignores it.
pub const APPEARANCE_QUERY: &str = "appearance";
/// The attachment response header by which a server says it takes
/// [`Input::Appearance`]. A viewer sends that input only when it is present,
/// since an older server refuses a command it cannot decode.
pub const APPEARANCE_HEADER: &str = "x-ev-terminal-appearance";
pub const MAX_ROWS: usize = 5000;
pub const MAX_COLS: u16 = 500;
pub const MAX_LINES: u16 = 200;
pub const MAX_CELLS: usize = 50_000;
pub const RGB: u32 = 0x0100_0000;
pub const INDEX: u32 = 0x100;
pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;
pub const UNDERLINE: u8 = 4;
pub const STRIKE: u8 = 8;
pub const INVERSE: u8 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
    #[serde(default)]
    pub cell_width: u16,
    #[serde(default)]
    pub cell_height: u16,
}
impl Size {
    pub fn valid(self) -> bool {
        (2..=MAX_COLS).contains(&self.cols)
            && (1..=MAX_LINES).contains(&self.rows)
            && usize::from(self.cols) * usize::from(self.rows) <= MAX_CELLS
            && self.cell_width <= 512
            && self.cell_height <= 512
    }
}
/// The default colors a terminal shows: the controlling viewer's light or
/// dark appearance. A viewer that names none gets dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    Dark,
    Light,
}
impl Appearance {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
    /// The appearance `value` names; dark for any other value, so a newer
    /// viewer's appearance never costs it the terminal.
    pub fn parse(value: &str) -> Self {
        if value == "light" {
            Self::Light
        } else {
            Self::Dark
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Create {
    pub id: String,
    pub session: String,
    pub size: Size,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub id: String,
    pub session: String,
    pub cwd: String,
    pub exited: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub name: String,
    pub text: String,
    /// xterm modifier bits: shift=1, alt=2, control=4.
    pub modifiers: u8,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Key(Key),
    Text(String),
    Paste(String),
    Resize(Size),
    Resync,
    /// The viewer has taken the state of this revision. The owner paces
    /// what it sends by these reports, not by what a socket buffer accepts.
    Seen(u64),
    /// The controller's appearance changed. Sent only to a server that
    /// answered the attachment with [`APPEARANCE_HEADER`].
    Appearance(Appearance),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub attachment: u64,
    pub sequence: u64,
    pub input: Input,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph {
    pub end: u32,
    pub width: u16,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Run {
    pub x: u16,
    pub width: u16,
    pub text: String,
    /// Engine-authored byte ends and cell widths; empty means ASCII unit cells.
    pub glyphs: Vec<Glyph>,
    /// 0/1 default foreground/background, INDEX+n, or RGB|rrggbb.
    pub fg: u32,
    pub bg: u32,
    pub flags: u8,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub id: u64,
    pub version: u64,
    pub width: u16,
    /// Last cell with engine content, including explicit spaces, excluding padding.
    pub copy_width: u16,
    pub continues: bool,
    pub spacer: bool,
    pub runs: Vec<Run>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
    /// 0 hidden, 1 block, 2 underline, 3 beam.
    pub shape: u8,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub attachment: u64,
    /// Identity resets on resize/reflow or alternate-screen transitions.
    pub epoch: u64,
    /// A monotonic wire revision, independent of engine byte counts.
    pub revision: u64,
    /// Zero means a complete baseline, otherwise the required previous revision.
    pub base: u64,
    pub size: Size,
    pub history_drop: u32,
    pub history_add: Vec<u64>,
    pub live: Vec<u64>,
    pub rows: Vec<Row>,
    pub cursor: Cursor,
    pub title: String,
    pub reverse: bool,
    /// Empty means unchanged; otherwise default fg/bg/cursor followed by 256 colors.
    pub colors: Vec<u32>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    State(State),
    Exit { code: Option<i32> },
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid;
impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid or oversized terminal frame")
    }
}
impl std::error::Error for Invalid {}
type Result<T> = std::result::Result<T, Invalid>;

// every length is checked against both a domain bound and remaining bytes before allocation.
struct Read<'a>(&'a [u8]);
impl<'a> Read<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(n).ok_or(Invalid)?;
        self.0 = tail;
        Ok(head)
    }
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn bool(&mut self) -> Result<bool> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Invalid),
        }
    }
    fn word(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(
            self.take(2)?.try_into().map_err(|_| Invalid)?,
        ))
    }
    fn int(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(
            self.take(4)?.try_into().map_err(|_| Invalid)?,
        ))
    }
    fn long(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(
            self.take(8)?.try_into().map_err(|_| Invalid)?,
        ))
    }
    fn count(&mut self, max: usize, minimum: usize) -> Result<usize> {
        let n = self.int()? as usize;
        if n > max || n > self.0.len() / minimum {
            return Err(Invalid);
        }
        Ok(n)
    }
    fn text(&mut self, max: usize) -> Result<String> {
        let n = self.count(max, 1)?;
        Ok(std::str::from_utf8(self.take(n)?)
            .map_err(|_| Invalid)?
            .to_owned())
    }
    fn size(&mut self) -> Result<Size> {
        let size = Size {
            cols: self.word()?,
            rows: self.word()?,
            cell_width: self.word()?,
            cell_height: self.word()?,
        };
        if !size.valid() {
            return Err(Invalid);
        }
        Ok(size)
    }
    fn ids(&mut self, max: usize) -> Result<Vec<u64>> {
        let n = self.count(max, 8)?;
        (0..n).map(|_| self.long()).collect()
    }
    fn end(self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Invalid)
        }
    }
}
struct Write(Vec<u8>);
impl Write {
    fn byte(&mut self, n: u8) {
        self.0.push(n);
    }
    fn word(&mut self, n: u16) {
        self.0.extend(n.to_le_bytes());
    }
    fn int(&mut self, n: u32) {
        self.0.extend(n.to_le_bytes());
    }
    fn long(&mut self, n: u64) {
        self.0.extend(n.to_le_bytes());
    }
    fn len(&mut self, n: usize) -> Result<()> {
        self.int(n.try_into().map_err(|_| Invalid)?);
        Ok(())
    }
    fn text(&mut self, s: &str) -> Result<()> {
        self.len(s.len())?;
        self.0.extend(s.as_bytes());
        Ok(())
    }
    fn size(&mut self, s: Size) {
        self.word(s.cols);
        self.word(s.rows);
        self.word(s.cell_width);
        self.word(s.cell_height);
    }
    fn ids(&mut self, ids: &[u64]) -> Result<()> {
        self.len(ids.len())?;
        for id in ids {
            self.long(*id);
        }
        Ok(())
    }
    fn finish(self) -> Result<Vec<u8>> {
        if self.0.len() <= MAX_FRAME {
            Ok(self.0)
        } else {
            Err(Invalid)
        }
    }
}
fn reader(bytes: &[u8]) -> Result<Read<'_>> {
    if bytes.len() > MAX_FRAME {
        return Err(Invalid);
    }
    let mut r = Read(bytes);
    if r.byte()? != VERSION {
        return Err(Invalid);
    }
    Ok(r)
}
impl Command {
    pub fn encode(&self) -> Result<Vec<u8>> {
        match &self.input {
            Input::Key(k) if k.name.len() > 64 || k.text.len() > 64 || k.modifiers > 7 => {
                return Err(Invalid);
            }
            Input::Text(t) | Input::Paste(t) if t.len() > MAX_INPUT => return Err(Invalid),
            Input::Resize(s) if !s.valid() => return Err(Invalid),
            _ => {}
        }
        let mut w = Write(vec![VERSION]);
        w.long(self.attachment);
        w.long(self.sequence);
        match &self.input {
            Input::Key(k) => {
                w.byte(0);
                w.text(&k.name)?;
                w.text(&k.text)?;
                w.byte(k.modifiers);
            }
            Input::Text(t) => {
                w.byte(1);
                w.text(t)?;
            }
            Input::Paste(t) => {
                w.byte(2);
                w.text(t)?;
            }
            Input::Resize(s) => {
                w.byte(3);
                w.size(*s);
            }
            Input::Resync => w.byte(4),
            Input::Seen(revision) => {
                w.byte(5);
                w.long(*revision);
            }
            Input::Appearance(appearance) => {
                w.byte(6);
                w.byte(match appearance {
                    Appearance::Dark => 0,
                    Appearance::Light => 1,
                });
            }
        }
        let bytes = w.finish()?;
        // enforce the same domain limits on locally produced messages.
        Self::decode(&bytes)?;
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_INPUT + 64 {
            return Err(Invalid);
        }
        let mut r = reader(bytes)?;
        let attachment = r.long()?;
        let sequence = r.long()?;
        let input = match r.byte()? {
            0 => {
                let name = r.text(64)?;
                let text = r.text(64)?;
                let modifiers = r.byte()?;
                if modifiers > 7 {
                    return Err(Invalid);
                }
                Input::Key(Key {
                    name,
                    text,
                    modifiers,
                })
            }
            1 => Input::Text(r.text(MAX_INPUT)?),
            2 => Input::Paste(r.text(MAX_INPUT)?),
            3 => Input::Resize(r.size()?),
            4 => Input::Resync,
            5 => Input::Seen(r.long()?),
            6 => Input::Appearance(match r.byte()? {
                0 => Appearance::Dark,
                1 => Appearance::Light,
                _ => return Err(Invalid),
            }),
            _ => return Err(Invalid),
        };
        r.end()?;
        Ok(Self {
            attachment,
            sequence,
            input,
        })
    }
}
impl Frame {
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut w = Write(vec![VERSION]);
        match self {
            Self::Exit { code } => {
                w.byte(1);
                w.byte(u8::from(code.is_some()));
                w.int(code.unwrap_or_default().cast_unsigned());
            }
            Self::Error(t) => {
                w.byte(2);
                w.text(t)?;
            }
            Self::State(s) => {
                w.byte(0);
                w.long(s.attachment);
                w.long(s.epoch);
                w.long(s.revision);
                w.long(s.base);
                w.size(s.size);
                w.int(s.history_drop);
                w.ids(&s.history_add)?;
                w.ids(&s.live)?;
                w.len(s.rows.len())?;
                for row in &s.rows {
                    w.long(row.id);
                    w.long(row.version);
                    w.word(row.width);
                    w.word(row.copy_width);
                    w.byte(u8::from(row.continues));
                    w.byte(u8::from(row.spacer));
                    w.len(row.runs.len())?;
                    for run in &row.runs {
                        if run.text.len() > 64 << 10 || w.0.len() > MAX_FRAME {
                            return Err(Invalid);
                        }
                        w.word(run.x);
                        w.word(run.width);
                        w.int(run.fg);
                        w.int(run.bg);
                        w.byte(run.flags);
                        w.text(&run.text)?;
                        w.len(run.glyphs.len())?;
                        for glyph in &run.glyphs {
                            w.int(glyph.end);
                            w.word(glyph.width);
                        }
                    }
                    if w.0.len() > MAX_FRAME {
                        return Err(Invalid);
                    }
                }
                w.word(s.cursor.row);
                w.word(s.cursor.col);
                w.byte(s.cursor.shape);
                w.text(&s.title)?;
                w.byte(u8::from(s.reverse));
                w.len(s.colors.len())?;
                for c in &s.colors {
                    w.int(*c);
                }
            }
        }
        w.finish()
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = reader(bytes)?;
        let frame = match r.byte()? {
            1 => {
                let some = r.bool()?;
                let code = r.int()?.cast_signed();
                Self::Exit {
                    code: some.then_some(code),
                }
            }
            2 => Self::Error(r.text(4096)?),
            0 => {
                let attachment = r.long()?;
                let epoch = r.long()?;
                let revision = r.long()?;
                let base = r.long()?;
                if revision == 0 || revision <= base {
                    return Err(Invalid);
                }
                let size = r.size()?;
                let history_drop = r.int()?;
                if history_drop as usize > MAX_ROWS {
                    return Err(Invalid);
                }
                let history_add = r.ids(MAX_ROWS)?;
                let live = r.ids(usize::from(size.rows))?;
                if live.len() != usize::from(size.rows) {
                    return Err(Invalid);
                }
                let n = r.count(MAX_ROWS + usize::from(MAX_LINES), 25)?;
                let mut rows = Vec::with_capacity(n);
                for _ in 0..n {
                    rows.push(r.row()?);
                }
                let cursor = Cursor {
                    row: r.word()?,
                    col: r.word()?,
                    shape: r.byte()?,
                };
                if cursor.row >= size.rows || cursor.col >= size.cols || cursor.shape > 3 {
                    return Err(Invalid);
                }
                let title = r.text(4096)?;
                let reverse = r.bool()?;
                let n = r.count(259, 4)?;
                if n != 0 && n != 259 {
                    return Err(Invalid);
                }
                let colors = (0..n).map(|_| r.int()).collect::<Result<Vec<_>>>()?;
                if colors.iter().any(|c| *c > 0xff_ffff) {
                    return Err(Invalid);
                }
                Self::State(State {
                    attachment,
                    epoch,
                    revision,
                    base,
                    size,
                    history_drop,
                    history_add,
                    live,
                    rows,
                    cursor,
                    title,
                    reverse,
                    colors,
                })
            }
            _ => return Err(Invalid),
        };
        r.end()?;
        Ok(frame)
    }
}
impl Read<'_> {
    fn row(&mut self) -> Result<Row> {
        let id = self.long()?;
        let version = self.long()?;
        let width = self.word()?;
        let copy_width = self.word()?;
        let continues = self.bool()?;
        let spacer = self.bool()?;
        if id == 0 || width > MAX_COLS || copy_width > width {
            return Err(Invalid);
        }
        let n = self.count(usize::from(width), 17)?;
        let mut runs = Vec::with_capacity(n);
        let mut end = 0;
        for _ in 0..n {
            let x = self.word()?;
            let width = self.word()?;
            let fg = self.int()?;
            let bg = self.int()?;
            let flags = self.byte()?;
            if width == 0
                || x < end
                || usize::from(x) + usize::from(width) > usize::from(MAX_COLS)
                || flags > 31
                || !valid_color(fg)
                || !valid_color(bg)
            {
                return Err(Invalid);
            }
            end = x.checked_add(width).ok_or(Invalid)?;
            let text = self.text(64 << 10)?;
            let n = self.count(usize::from(width), 6)?;
            let mut glyphs = Vec::with_capacity(n);
            let mut previous = 0usize;
            let mut sum = 0u16;
            for _ in 0..n {
                let end = self.int()?;
                let w = self.word()?;
                let at = end as usize;
                if !(1..=2).contains(&w)
                    || at <= previous
                    || at > text.len()
                    || !text.is_char_boundary(at)
                {
                    return Err(Invalid);
                }
                previous = at;
                sum = sum.checked_add(w).ok_or(Invalid)?;
                glyphs.push(Glyph { end, width: w });
            }
            if n == 0 {
                if !text.is_ascii() || text.len() != usize::from(width) {
                    return Err(Invalid);
                }
            } else if previous != text.len() || sum != width {
                return Err(Invalid);
            }
            runs.push(Run {
                x,
                width,
                text,
                glyphs,
                fg,
                bg,
                flags,
            });
        }
        if end > width {
            return Err(Invalid);
        }
        Ok(Row {
            id,
            version,
            width,
            copy_width,
            continues,
            spacer,
            runs,
        })
    }
}
fn valid_color(c: u32) -> bool {
    c <= 1 || (INDEX..INDEX + 256).contains(&c) || (RGB..=RGB | 0xff_ffff).contains(&c)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn semantic_input_roundtrips_and_rejects_trailing_or_oversized_data() {
        for input in [
            Input::Key(Key {
                name: "up".into(),
                text: String::new(),
                modifiers: 5,
            }),
            Input::Paste("a\n日\x1b".into()),
            Input::Resync,
            Input::Seen(u64::MAX),
            Input::Appearance(Appearance::Dark),
            Input::Appearance(Appearance::Light),
        ] {
            let c = Command {
                attachment: 3,
                sequence: 17,
                input,
            };
            let mut bytes = c.encode().unwrap();
            assert_eq!(Command::decode(&bytes), Ok(c));
            bytes.push(0);
            assert!(Command::decode(&bytes).is_err());
        }
        let c = Command {
            attachment: 1,
            sequence: 1,
            input: Input::Text("x".repeat(MAX_INPUT + 1)),
        };
        assert!(c.encode().is_err());
    }
    #[test]
    fn appearance_names_round_trip_and_anything_else_is_dark() {
        for appearance in [Appearance::Dark, Appearance::Light] {
            assert_eq!(Appearance::parse(appearance.as_str()), appearance);
        }
        for other in ["", "Light", "high-contrast"] {
            assert_eq!(Appearance::parse(other), Appearance::Dark);
        }
        let mut bytes = Command {
            attachment: 1,
            sequence: 1,
            input: Input::Appearance(Appearance::Light),
        }
        .encode()
        .unwrap();
        *bytes.last_mut().unwrap() = 2;
        assert!(Command::decode(&bytes).is_err());
    }
    #[test]
    fn hostile_lengths_never_allocate_from_claimed_length() {
        for len in 0..40 {
            let bytes = vec![255; len];
            assert!(Frame::decode(&bytes).is_err());
        }
        let mut bytes = vec![VERSION, 2];
        bytes.extend(u32::MAX.to_le_bytes());
        assert!(Frame::decode(&bytes).is_err());
        assert!(Frame::decode(&vec![0; MAX_FRAME + 1]).is_err());
    }
    #[test]
    fn dimension_bounds_include_total_cells() {
        let mut s = Size {
            cols: 500,
            rows: 200,
            cell_width: 8,
            cell_height: 16,
        };
        assert!(!s.valid());
        s.rows = 100;
        assert!(s.valid());
        s.cols = 1;
        assert!(!s.valid());
    }
    #[test]
    fn render_state_roundtrip_and_every_truncation_rejects_invalid_boundaries() {
        let state = State {
            attachment: 1,
            epoch: 1,
            revision: 1,
            base: 0,
            size: Size {
                cols: 8,
                rows: 1,
                cell_width: 8,
                cell_height: 16,
            },
            history_drop: 0,
            history_add: Vec::new(),
            live: vec![1],
            rows: vec![Row {
                id: 1,
                version: 1,
                width: 8,
                copy_width: 3,
                continues: false,
                spacer: false,
                runs: vec![Run {
                    x: 0,
                    width: 3,
                    text: "界x".into(),
                    glyphs: vec![Glyph { end: 3, width: 2 }, Glyph { end: 4, width: 1 }],
                    fg: 0,
                    bg: 1,
                    flags: 0,
                }],
            }],
            cursor: Cursor {
                row: 0,
                col: 3,
                shape: 1,
            },
            title: "test".into(),
            reverse: false,
            colors: vec![0; 259],
        };
        let frame = Frame::State(state.clone());
        let bytes = frame.encode().unwrap();
        assert_eq!(Frame::decode(&bytes), Ok(frame));
        for end in 0..bytes.len() {
            assert!(Frame::decode(&bytes[..end]).is_err(), "{end}");
        }
        let mut bad = state;
        bad.rows[0].runs[0].glyphs[0].end = 1;
        assert!(Frame::decode(&Frame::State(bad).encode().unwrap()).is_err());
    }
}
