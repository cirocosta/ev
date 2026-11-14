//! Lazily measure nearby screen rows without shaping a whole minified line.

use std::{collections::HashMap, ops::Range};

use ev_gui::{Pixels, TextStyle, Window};

use super::{buffer::Buffer, display_fragment, graphemes::graphemes, shape};

#[derive(Clone, Copy, Default)]
struct Boundary {
    byte: usize,
    column: usize,
}

#[derive(Default)]
struct Breaks {
    starts: Vec<Boundary>,
    complete: bool,
}

pub(super) struct Fragment {
    pub range: Range<usize>,
    pub column: usize,
    pub last: bool,
}

#[derive(Default)]
pub(super) struct Wrapping {
    entries: HashMap<usize, Breaks>,
    revision: u64,
    style: Option<TextStyle>,
    font_size: Pixels,
    width: Pixels,
}

impl Wrapping {
    pub fn is_current(&self, buffer: &Buffer) -> bool {
        self.style.is_some() && self.revision == buffer.revision()
    }

    pub fn style(&self) -> Option<TextStyle> {
        self.style.clone()
    }

    pub fn prepare(
        &mut self,
        buffer: &mut Buffer,
        style: &TextStyle,
        width: Pixels,
        window: &Window,
    ) {
        let font_size = style.font_size.to_pixels(window.rem_size());
        let edited = buffer.take_edited_rows();
        if self.style.as_ref() != Some(style) || self.font_size != font_size || self.width != width
        {
            self.entries.clear();
            self.style = Some(style.clone());
            self.font_size = font_size;
            self.width = width;
        } else if self.revision != buffer.revision() {
            // a row's breaks follow only its own text: measuring every row
            // in view again on each key cost editor.type some 300
            // allocations.
            match edited {
                Some(rows) => self.entries.retain(|row, _| !rows.contains(row)),
                None => self.entries.clear(),
            }
        }
        self.revision = buffer.revision();
    }

    pub fn retain(&mut self, visible: Range<usize>, cursor_row: usize) {
        self.entries
            .retain(|row, _| visible.contains(row) || *row == cursor_row);
    }

    pub fn fragment(
        &mut self,
        buffer: &Buffer,
        row: usize,
        screen: usize,
        window: &mut Window,
    ) -> Option<Fragment> {
        self.extend(buffer, row, |b| b.starts.len() > screen + 1, window);
        let breaks = self.entries.get(&row)?;
        let start = *breaks.starts.get(screen)?;
        let end = breaks
            .starts
            .get(screen + 1)
            .map_or(buffer.row_end(row) - buffer.row_start(row), |b| b.byte);
        Some(Fragment {
            range: start.byte..end,
            column: start.column,
            last: screen + 1 == breaks.starts.len() && breaks.complete,
        })
    }

    pub fn screen_for_byte(
        &mut self,
        buffer: &Buffer,
        row: usize,
        byte: usize,
        window: &mut Window,
    ) -> usize {
        self.extend(
            buffer,
            row,
            |b| b.starts.last().is_some_and(|s| s.byte > byte),
            window,
        );
        self.entries.get(&row).map_or(0, |b| {
            b.starts
                .partition_point(|s| s.byte <= byte)
                .saturating_sub(1)
        })
    }

    fn extend(
        &mut self,
        buffer: &Buffer,
        row: usize,
        enough: impl Fn(&Breaks) -> bool,
        window: &mut Window,
    ) {
        let Some(style) = self.style.as_ref() else {
            return;
        };
        let source = &buffer.text()[buffer.row_start(row)..buffer.row_end(row)];
        let breaks = self.entries.entry(row).or_insert_with(|| Breaks {
            starts: vec![Boundary::default()],
            ..Breaks::default()
        });
        while !breaks.complete && !enough(breaks) {
            let at = *breaks.starts.last().unwrap();
            let rest = &source[at.byte..];
            let Some((len, fits)) = fit(rest, at.column, self.width, style, window) else {
                break;
            };
            let column = graphemes(&rest[..len])
                .fold(at.column, |col, (_, g)| col + Buffer::column_width(g, col));
            let next = Boundary {
                byte: at.byte + len,
                column,
            };
            breaks.complete = next.byte == source.len();
            // an oversized final grapheme needs a separate on-screen insertion caret.
            if !breaks.complete || !fits {
                breaks.starts.push(next);
            }
        }
    }
}

/// grow the measured prefix only while it fits, so wide windows have no arbitrary
/// 256-grapheme break and narrow windows never shape an entire minified line.
fn fit(
    source: &str,
    column: usize,
    width: Pixels,
    style: &TextStyle,
    window: &mut Window,
) -> Option<(usize, bool)> {
    let mut limit = 256;
    loop {
        let (display, map) = display_fragment(source, column, limit);
        let layout = shape(window, style, display, style.color)?;
        let end = map.last()?.0;
        if layout.unwrapped_layout.width <= width && end < source.len() {
            limit += 256;
            continue;
        }
        if map.len() == 1 {
            return Some((0, true));
        }
        let mut count = map
            .iter()
            .skip(1)
            .take_while(|(_, index)| layout.unwrapped_layout.x_for_index(*index) <= width)
            .count()
            .max(1);
        loop {
            let len = map[count].0;
            let (display, _) = display_fragment(&source[..len], column, usize::MAX);
            let measured = shape(window, style, display, style.color)?;
            let fits = measured.unwrapped_layout.width <= width;
            // fragment shaping can differ from the larger candidate's context.
            if fits || count == 1 {
                return Some((len, fits));
            }
            count -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Buffer, Wrapping};
    use ev_gui::{Window, px};

    /// an edit of the buffer, or of the width it wraps at.
    type Step = fn(&mut Buffer, &mut f32);

    /// every row's breaks, measured to its end.
    fn wraps(
        wrapping: &mut Wrapping,
        buffer: &Buffer,
        window: &mut Window,
    ) -> Vec<(Vec<(usize, usize)>, bool)> {
        (0..buffer.rows())
            .map(|row| {
                wrapping.screen_for_byte(buffer, row, usize::MAX, window);
                let breaks = &wrapping.entries[&row];
                let starts = breaks.starts.iter().map(|s| (s.byte, s.column));
                (starts.collect(), breaks.complete)
            })
            .collect()
    }

    #[ev_gui::test]
    fn edits_keep_exactly_the_breaks_a_fresh_measure_gives(cx: &mut ev_gui::TestAppContext) {
        let (_, cx) =
            cx.add_window_view(|_, cx| super::super::FileEditor::new(String::new(), 1, cx));
        cx.update(|window, _| {
            let style = window.text_style();
            let rows = [7, 30, 2, 45, 12, 60].map(|n| "abc\tdéf ".repeat(n));
            let mut buffer = Buffer::new(rows.join("\n"));
            let mut cached = Wrapping::default();
            let steps: [(&str, Step); 9] = [
                ("insert", |b, _| {
                    let at = b.row_start(1) + 9;
                    b.splice(at..at, &"xyz ".repeat(20));
                }),
                ("delete", |b, _| {
                    let at = b.row_start(3);
                    b.splice(at..at + 120, "");
                }),
                ("newline", |b, _| {
                    let at = b.row_start(1) + 40;
                    b.splice(at..at, "\n");
                }),
                ("join", |b, _| {
                    let at = b.row_start(3) - 1;
                    b.splice(at..at + 1, "");
                }),
                ("two edits, the later above", |b, _| {
                    let at = b.row_start(4) + 3;
                    b.splice(at..at, "longer ");
                    let at = b.row_start(0) + 5;
                    b.splice(at..at, "\nsplit ");
                }),
                ("two edits, the later below", |b, _| {
                    let at = b.row_start(1) + 3;
                    b.splice(at..at, "longer ");
                    let at = b.row_start(4) + 5;
                    b.splice(at..at, "\nsplit ");
                }),
                ("width", |_, width| *width = 160.),
                ("undo", |b, _| b.undo(false)),
                ("redo", |b, _| b.undo(true)),
            ];
            let mut width = 90.;
            cached.prepare(&mut buffer, &style, px(width), window);
            wraps(&mut cached, &buffer, window);
            for (name, step) in steps {
                step(&mut buffer, &mut width);
                cached.prepare(&mut buffer, &style, px(width), window);
                let mut fresh = Wrapping::default();
                fresh.prepare(&mut buffer, &style, px(width), window);
                let expected = wraps(&mut fresh, &buffer, window);
                assert!(expected.iter().any(|(starts, _)| starts.len() > 1));
                assert_eq!(
                    wraps(&mut cached, &buffer, window),
                    expected,
                    "after {name}"
                );
            }
        });
    }

    #[ev_gui::test]
    fn opening_a_minified_line_only_measures_the_nearby_prefix(cx: &mut ev_gui::TestAppContext) {
        let (editor, cx) =
            cx.add_window_view(|_, cx| super::super::FileEditor::new("x".repeat(1 << 20), 1, cx));
        cx.run_until_parked();
        editor.read_with(cx, |e, _| {
            let breaks = &e.wrapping.entries[&0];
            assert!(!breaks.complete);
            assert!(breaks.starts.len() <= e.visible_rows + 2);
            assert!(breaks.starts.last().unwrap().byte < 16 * 1024);
        });
    }
}
