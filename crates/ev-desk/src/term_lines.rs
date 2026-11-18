//! Joins a terminal snapshot to the grid: the only place that knows both
//! `ev_live::terminal` and `ev_ui::grid`. The terminal tab, the example
//! `term_demo` and the tests all run this adapter.

use ev_live::terminal::{Colors, CursorShape as Shape, TerminalSnap, flag};
use ev_ui::grid::{CursorShape, GridColors, GridCursor, GridLines, LineBuf, attr};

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

/// A snapshot as the lines of a grid.
pub struct TermLines<'a>(pub &'a TerminalSnap);

impl GridLines for TermLines<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn id(&self, i: usize) -> u64 {
        self.0.line(i).map_or(0, |l| l.id)
    }

    fn revision(&self, i: usize) -> u64 {
        self.0.line(i).map_or(0, |l| l.revision)
    }

    fn style_revision(&self) -> u64 {
        self.0.style_revision
    }

    fn epoch(&self) -> u64 {
        self.0.epoch
    }

    fn paragraph_break(&self, i: usize) -> bool {
        self.0
            .line(i)
            .is_some_and(|line| line.copy_width == 0 && !line.continues)
            && (i == 0 || self.0.line(i - 1).is_some_and(|line| !line.continues))
    }

    fn fill(&self, i: usize, out: &mut LineBuf) {
        let Some(line) = self.0.line(i) else {
            return;
        };
        let colors = self.0.colors.as_deref().unwrap_or(&FALLBACK);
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
pub fn grid_colors(snap: &TerminalSnap) -> GridColors {
    let colors = snap.colors.as_deref().unwrap_or(&FALLBACK);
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
