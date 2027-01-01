//! Stable row identities and boundary-only history reconciliation.
use ev_protocol::terminal as wire;
use fux_vt::{Color, Mode, Row, RowId, Screen};
use std::collections::{HashMap, HashSet, VecDeque};

/// the most history rows one state carries. Scrollback beyond this reaches
/// the viewer over several states, so no state is much larger than a screen
/// and the visible rows never queue behind a whole scrollback on a slow link.
pub(super) const HISTORY_CHUNK: usize = 256;

#[derive(Default)]
pub(super) struct Projection {
    ids: HashMap<RowId, u64>,
    versions: HashMap<RowId, (u64, bool)>,
    history: VecDeque<RowId>,
    history_set: HashSet<RowId>,
    live: Vec<RowId>,
    inactive: HashSet<RowId>,
    next: u64,
    pub epoch: u64,
    revision: u64,
    alternate: bool,
    reset: bool,
    colors: Vec<u32>,
    /// the default colors the controlling viewer asked for.
    pub appearance: wire::Appearance,
    /// whether the viewer still lacks history rows the screen retains.
    pub behind: bool,
}
impl Projection {
    pub fn reset(&mut self) {
        self.reset = true;
    }
    fn id(&mut self, id: RowId) -> u64 {
        *self.ids.entry(id).or_insert_with(|| {
            self.next += 1;
            self.next
        })
    }
    fn row(&mut self, row: Row<'_>, changed: &mut Vec<wire::Row>) {
        // wide-wrap spacer depends on the next row, not only this row's version.
        let signature = (row.version(), row.ends_in_spacer());
        if self.versions.get(&row.id()) == Some(&signature) {
            return;
        }
        let id = self.id(row.id());
        self.versions.insert(row.id(), signature);
        changed.push(project(row, id));
    }
    fn forget(&mut self, id: RowId, live: &HashSet<RowId>) {
        if !live.contains(&id) && !self.history_set.contains(&id) && !self.inactive.contains(&id) {
            self.ids.remove(&id);
            self.versions.remove(&id);
        }
    }
    fn reconcile_history(
        &mut self,
        screen: &Screen,
        full: bool,
        live_set: &HashSet<RowId>,
        changed: &mut Vec<wire::Row>,
        limit: usize,
    ) -> (usize, Vec<u64>) {
        let history_len = screen.history_len();
        let first = history_len.saturating_sub(wire::MAX_ROWS);
        let mut drop = 0;
        let mut additions = Vec::new();
        // history is immutable except its newest row's continuation. The retained
        // newest anchor locates prefix eviction and suffix addition without a scan.
        let anchor = self.anchor(screen);
        let mut forgotten = Vec::new();
        let begin = if full || (anchor.is_none() && !self.history.is_empty()) {
            drop = self.history.len();
            let old = std::mem::take(&mut self.history);
            self.history_set.clear();
            forgotten.extend(old);
            first
        } else if let Some(index) = anchor {
            drop = self.history.len().saturating_sub(index - first + 1);
            for _ in 0..drop {
                if let Some(id) = self.history.pop_front() {
                    self.history_set.remove(&id);
                    self.forget(id, live_set);
                }
            }
            if let Some(row) = screen.rows().nth(index) {
                self.row(row, changed);
            }
            index + 1
        } else {
            first
        };
        // one pass: indexing each addition would walk the rows once per row.
        for row in screen
            .rows()
            .skip(begin)
            .take(history_len.saturating_sub(begin).min(limit))
        {
            self.history.push_back(row.id());
            self.history_set.insert(row.id());
            additions.push(self.id(row.id()));
            self.row(row, changed);
        }
        for id in forgotten {
            self.forget(id, live_set);
        }
        (drop, additions)
    }
    /// Where the newest history row the viewer holds is in the screen's
    /// history, while the screen still retains it within the replicated rows.
    fn anchor(&self, screen: &Screen) -> Option<usize> {
        let history_len = screen.history_len();
        let first = history_len.saturating_sub(wire::MAX_ROWS);
        self.history
            .back()
            .and_then(|id| screen.row_index(*id))
            .filter(|index| *index >= first && *index < history_len)
    }
    /// Whether more history would extend what the viewer holds, not replace it.
    pub fn anchored(&self, screen: &Screen) -> bool {
        self.history.is_empty() || self.anchor(screen).is_some()
    }
    /// The history rows the viewer lacks: those behind the newest row it
    /// holds, or all of them once that row is evicted.
    fn pending_history(&self, screen: &Screen) -> usize {
        let history_len = screen.history_len();
        self.anchor(screen)
            .map_or(history_len.min(wire::MAX_ROWS), |index| {
                history_len - index - 1
            })
    }
    /// The next state. It carries the visible rows as they are now and at
    /// most [`HISTORY_CHUNK`] rows of history: all of an ordinary scroll, or
    /// the next rows of a larger backlog when `history` allows, oldest first.
    /// A baseline with a larger backlog carries none, so it is small enough
    /// to paint at once. [`Self::behind`] says whether history is still owed.
    pub fn state(
        &mut self,
        screen: &Screen,
        size: wire::Size,
        attachment: u64,
        title: &str,
        baseline: bool,
        history: bool,
    ) -> wire::State {
        let alternate = screen.mode(Mode::AlternateScreen);
        let reset = self.reset || self.epoch == 0 || alternate != self.alternate;
        let full = baseline || reset;
        if reset {
            self.epoch += 1;
            self.ids.clear();
            self.versions.clear();
            self.history.clear();
            self.history_set.clear();
            self.live.clear();
            self.inactive = if alternate {
                screen.main_rows()
            } else {
                screen.alternate_rows()
            }
            .map(|r| r.id())
            .collect();
            for id in self.inactive.clone() {
                self.id(id);
            }
        }
        if full {
            self.versions.clear();
        }
        let history_len = screen.history_len();
        let mut changed = Vec::new();
        let live: Vec<_> = screen.rows().skip(history_len).map(|r| r.id()).collect();
        let live_set: HashSet<_> = live.iter().copied().collect();
        let pending = if full {
            history_len.min(wire::MAX_ROWS)
        } else {
            self.pending_history(screen)
        };
        let limit = if pending <= HISTORY_CHUNK {
            pending
        } else if full || !history {
            0
        } else {
            HISTORY_CHUNK
        };
        // a deferred patch leaves the viewer's history as it is; a deferred
        // baseline empties it, as the viewer does.
        let (drop, additions) = if limit == 0 && pending > 0 && !full {
            (0, Vec::new())
        } else {
            self.reconcile_history(screen, full, &live_set, &mut changed, limit)
        };
        self.behind = additions.len() < pending;
        for row in screen.rows().skip(history_len) {
            self.row(row, &mut changed);
        }
        let old = std::mem::replace(&mut self.live, live);
        for id in old {
            self.forget(id, &live_set);
        }
        let live = self
            .live
            .clone()
            .into_iter()
            .map(|id| self.id(id))
            .collect();
        let colors = colors(screen, self.appearance);
        let update_colors = if full || colors != self.colors {
            self.colors.clone_from(&colors);
            colors
        } else {
            Vec::new()
        };
        let base = if full { 0 } else { self.revision };
        self.revision += 1;
        let cursor = cursor(screen);
        self.alternate = alternate;
        self.reset = false;
        wire::State {
            attachment,
            epoch: self.epoch,
            revision: self.revision,
            base,
            size,
            history_drop: if full {
                0
            } else {
                u32::try_from(drop).unwrap_or(u32::MAX)
            },
            history_add: additions,
            live,
            rows: changed,
            cursor,
            title: title.to_owned(),
            reverse: screen.mode(Mode::ReverseVideo),
            colors: update_colors,
        }
    }
}
fn cursor(screen: &Screen) -> wire::Cursor {
    let (row, col) = screen.cursor_position();
    wire::Cursor {
        row,
        col,
        shape: if screen.mode(Mode::ShowCursor) {
            match screen.cursor_shape() {
                fux_vt::CursorShape::SteadyUnderline | fux_vt::CursorShape::BlinkingUnderline => 2,
                fux_vt::CursorShape::SteadyBar | fux_vt::CursorShape::BlinkingBar => 3,
                _ => 1,
            }
        } else {
            0
        },
    }
}
fn color(c: Color, default: u32) -> u32 {
    match c {
        Color::Default => default,
        Color::Idx(n) => wire::INDEX + u32::from(n),
        Color::Rgb(c) => wire::RGB | packed(c),
    }
}
/// The text and background colors of a cell, before any reverse video. Dim
/// and hidden have no wire flag, which older viewers would refuse, so the
/// colors show them.
fn inks(attr: fux_vt::Attributes) -> (u32, u32) {
    // palette gray 244, about halfway from text to background in either
    // appearance. It stays symbolic, as rows are not resent for a palette.
    const DIM: u32 = wire::INDEX + 244;
    let fg = match attr.foreground() {
        // the plain text colors: default, white and bright white.
        Color::Default | Color::Idx(7 | 15) if attr.dim() => DIM,
        chosen => color(chosen, 0),
    };
    let bg = color(attr.background(), 1);
    match (attr.hidden(), attr.inverse()) {
        (false, _) => (fg, bg),
        (true, false) => (bg, bg),
        (true, true) => (fg, fg),
    }
}
/// Add a cell to a run, which a new run gets its first cell from too. A run
/// lists no glyphs while each of its cells is one ASCII byte, one column
/// wide. The first other cell lists all those before it, then itself.
fn append_cell(run: &mut wire::Run, text: &str, width: u16) {
    let end = |bytes: usize| u32::try_from(bytes).unwrap_or(u32::MAX);
    let plain = width == 1 && text.len() == 1 && text.is_ascii();
    if !plain && run.glyphs.is_empty() {
        let before = (1..=run.text.len()).map(|bytes| wire::Glyph {
            end: end(bytes),
            width: 1,
        });
        run.glyphs.extend(before);
    }
    run.text.push_str(text);
    run.width += width;
    if !plain || !run.glyphs.is_empty() {
        run.glyphs.push(wire::Glyph {
            end: end(run.text.len()),
            width,
        });
    }
}
fn project(row: Row<'_>, id: u64) -> wire::Row {
    let mut runs: Vec<wire::Run> = Vec::new();
    let mut copy_width = 0;
    for (x, c) in row.cells().take(row.stored_len()).enumerate() {
        if !c.contents().is_empty() {
            copy_width = x + if c.is_wide() { 2 } else { 1 };
        }
        if c.is_wide_continuation() {
            continue;
        }
        let attr = c.attributes();
        let flags = (u8::from(attr.bold()) * wire::BOLD)
            | (u8::from(attr.italic()) * wire::ITALIC)
            | (u8::from(attr.underline()) * wire::UNDERLINE)
            | (u8::from(attr.strikeout()) * wire::STRIKE)
            | (u8::from(attr.inverse()) * wire::INVERSE);
        let (fg, bg) = inks(attr);
        let width = if c.is_wide() { 2 } else { 1 };
        match runs.last_mut() {
            Some(run)
                if run.fg == fg
                    && run.bg == bg
                    && run.flags == flags
                    && usize::from(run.x + run.width) == x =>
            {
                append_cell(run, c.shown(), width);
            }
            _ => {
                let mut run = wire::Run {
                    x: u16::try_from(x).unwrap_or(u16::MAX),
                    width: 0,
                    text: String::new(),
                    fg,
                    bg,
                    flags,
                    glyphs: Vec::new(),
                };
                append_cell(&mut run, c.shown(), width);
                runs.push(run);
            }
        }
    }
    wire::Row {
        id,
        version: row.version(),
        width: u16::try_from(row.len()).unwrap_or(u16::MAX),
        copy_width: u16::try_from(copy_width).unwrap_or(u16::MAX),
        continues: row.continues(),
        spacer: row.ends_in_spacer(),
        runs,
    }
}
fn packed(c: fux_vt::Rgb) -> u32 {
    u32::from(c.r) << 16 | u32::from(c.g) << 8 | u32::from(c.b)
}
/// The dynamic color `number` (10 foreground, 11 background, 12 cursor) of
/// `appearance` while the program has not set it: the desk theme's
/// background, text and accent (`ev-desk` `theme::palette`), so a
/// terminal reads as part of the window. A color the program sets is
/// sent as it is.
pub(super) fn default_color(appearance: wire::Appearance, number: u8) -> u32 {
    match (appearance, number) {
        (wire::Appearance::Dark, 11 | 14 | 17 | 19) => 0x0018_191c,
        (wire::Appearance::Dark, 12) => 0x00dc_a55c,
        (wire::Appearance::Dark, _) => 0x00ee_eef1,
        (wire::Appearance::Light, 11 | 14 | 17 | 19) => 0x00fa_fbfc,
        (wire::Appearance::Light, 12) => 0x0097_5f17,
        (wire::Appearance::Light, _) => 0x0024_262d,
    }
}
const DARK: [u32; 16] = [
    0x0042_3f3a,
    0x00c0_4a3e,
    0x004f_8a5a,
    0x00a8_7a2e,
    0x003f_6689,
    0x0090_5a94,
    0x003f_7f86,
    0x00bf_bab0,
    0x0068_645d,
    0x00dc_5f52,
    0x006d_ab78,
    0x00dc_a55c,
    0x006f_9ac2,
    0x00c0_8ac4,
    0x006f_a8b0,
    0x00e8_e6e1,
];
/// colors that read on the light ground: the viewer theme's light text,
/// removed, added, accent, link, planning and goal roles, with darker
/// bright variants. White is gray, since white text on it would vanish.
const LIGHT: [u32; 16] = [
    0x002a_2926,
    0x00b0_3e33,
    0x002d_7a46,
    0x0087_5a17,
    0x0035_67ad,
    0x0070_50a0,
    0x000f_6f68,
    0x0072_6f68,
    0x0052_4f49,
    0x0093_3127,
    0x0023_6439,
    0x0070_4a12,
    0x0023_5e96,
    0x005b_3d88,
    0x000b_5a54,
    0x00a3_a099,
];
/// Palette entry `index` of `appearance` while the program has not set it.
/// Only the 16 ANSI colors follow the appearance; the cube and the gray
/// ramp are the same in both.
pub(super) fn palette(appearance: wire::Appearance, index: u8) -> u32 {
    if index < 16 {
        let ansi = match appearance {
            wire::Appearance::Dark => &DARK,
            wire::Appearance::Light => &LIGHT,
        };
        return ansi[usize::from(index)];
    }
    let i = u32::from(index);
    if i >= 232 {
        let n = 8 + (i - 232) * 10;
        return n << 16 | n << 8 | n;
    }
    let n = i - 16;
    let step = |v| if v == 0 { 0 } else { 55 + v * 40 };
    step(n / 36) << 16 | step(n / 6 % 6) << 8 | step(n % 6)
}
fn colors(screen: &Screen, appearance: wire::Appearance) -> Vec<u32> {
    let mut colors: Vec<_> = (10..13)
        .map(|n| {
            screen
                .dynamic_color(n)
                .map_or_else(|| default_color(appearance, n), packed)
        })
        .collect();
    colors.extend((0..=255).map(|i| {
        screen
            .palette_color(i)
            .map_or_else(|| palette(appearance, i), packed)
    }));
    colors
}

#[cfg(all(test, feature = "perf"))]
mod perf;
