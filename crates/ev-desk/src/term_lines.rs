//! Joins a terminal snapshot to the grid: the only place that knows both
//! `ev_live::terminal` and `ev_ui::grid`. The terminal tab, the example
//! `term_demo` and the tests all run this adapter.

use ev_live::terminal::{Colors, CursorShape as Shape, TerminalSnap, flag};
use ev_ui::grid::{CursorShape, GridColors, GridCursor, GridLines, LineBuf, LineOrigin, attr};

/// The terminal's dark defaults when a snapshot has lines but no palette.
static FALLBACK: Colors = {
    let mut palette = [0; 256];
    let (mut i, mut gray) = (0, 0);
    while i < palette.len() {
        palette[i] = gray;
        gray += 0x01_0101;
        i += 1;
    }
    Colors {
        foreground: 0x00e8_e6e1,
        background: 0x001b_1a19,
        cursor: 0x00e0_ac69,
        palette,
    }
};

/// A snapshot as the lines of a grid, in its own colors or in `.1`,
/// the ones the window themed it with (see [`themed`]).
pub struct TermLines<'a>(pub &'a TerminalSnap, pub Option<&'a Colors>);

/// The window's ground: its background, text and accent, as `0xRRGGBB`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ground {
    pub background: u32,
    pub foreground: u32,
    pub cursor: u32,
}

/// The server's defaults for a ground, light and dark, while a program
/// has not set its own (`ev-server` `terminal::projection::default_color`).
const SERVER_DEFAULTS: [(u32, u32, u32); 2] = [
    (0x00f7_f6f2, 0x002a_2926, 0x00b0_7426),
    (0x001b_1a19, 0x00e8_e6e1, 0x00e0_ac69),
];

/// `colors` with the server's default ground, text and cursor replaced by
/// the window's, so a terminal reads as part of it. A color a program set
/// itself is kept.
pub fn themed(colors: &Colors, ground: Ground) -> Colors {
    let mut out = colors.clone();
    if SERVER_DEFAULTS.iter().any(|d| d.0 == colors.background) {
        out.background = ground.background;
    }
    if SERVER_DEFAULTS.iter().any(|d| d.1 == colors.foreground) {
        out.foreground = ground.foreground;
    }
    if SERVER_DEFAULTS.iter().any(|d| d.2 == colors.cursor) {
        out.cursor = ground.cursor;
    }
    out
}

impl GridLines for TermLines<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn id(&self, i: usize) -> u64 {
        self.0.line(i).map_or(0, |l| l.id)
    }

    fn origin(&self) -> Option<LineOrigin> {
        let (generation, dropped) = self.0.history_origin();
        Some(LineOrigin {
            generation,
            dropped,
        })
    }

    fn revision(&self, i: usize) -> u64 {
        self.0.line(i).map_or(0, |l| l.revision)
    }

    fn style_revision(&self) -> u64 {
        // the window's theme colors the lines too: another ground is
        // another style
        let ground = self.1.map_or(0, |c| {
            (u64::from(c.background) << 24 ^ u64::from(c.foreground)).rotate_left(17)
        });
        self.0.style_revision ^ ground
    }

    fn epoch(&self) -> u64 {
        self.0.epoch
    }

    fn fill(&self, i: usize, out: &mut LineBuf) {
        let Some(line) = self.0.line(i) else {
            return;
        };
        let colors = self.1.or(self.0.colors.as_deref()).unwrap_or(&FALLBACK);
        out.cells = line.width;
        out.copy_cells = line.copy_width;
        out.wraps = line.continues;
        let mut at = 0usize;
        for run in &line.runs {
            let text = &line.text[at..at + run.len as usize];
            at += run.len as usize;
            let mut attrs = 0;
            for (from, to) in [
                (flag::BOLD, attr::BOLD),
                (flag::ITALIC, attr::ITALIC),
                (flag::UNDERLINE, attr::UNDERLINE),
                (flag::STRIKE, attr::STRIKE),
            ] {
                if run.flags & from != 0 {
                    attrs |= to;
                }
            }
            // reverse video of the whole screen flips every cell
            if (run.flags & flag::INVERSE != 0) != self.0.reverse {
                attrs |= attr::INVERSE;
            }
            let (fg, bg) = (colors.resolve(run.fg), colors.resolve(run.bg));
            if run.glyphs.is_empty() {
                out.push_ascii(run.col, text, fg, bg, attrs);
            } else {
                out.push_clusters(
                    run.col,
                    text,
                    fg,
                    bg,
                    attrs,
                    run.glyphs
                        .iter()
                        .map(|g| (g.end, u8::try_from(g.width).unwrap_or(1))),
                );
            }
        }
    }

    fn cursor(&self) -> Option<GridCursor> {
        let cursor = self.0.cursor?;
        Some(GridCursor {
            line: self.0.history_len() + usize::from(cursor.row),
            col: cursor.col,
            shape: match cursor.shape {
                Shape::Block => CursorShape::Block,
                Shape::Underline => CursorShape::Underline,
                Shape::Beam => CursorShape::Bar,
            },
        })
    }
}

/// The colors the grid paints with for `snap`: the pane is the server's
/// background, or its foreground when the whole screen is in reverse.
pub fn grid_colors(snap: &TerminalSnap, themed: Option<&Colors>) -> GridColors {
    let colors = themed.or(snap.colors.as_deref()).unwrap_or(&FALLBACK);
    let (foreground, background) = if snap.reverse {
        (colors.background, colors.foreground)
    } else {
        (colors.foreground, colors.background)
    };
    GridColors {
        foreground,
        background,
        cursor: colors.cursor,
        selection: 0x005a_82c8,
    }
}
