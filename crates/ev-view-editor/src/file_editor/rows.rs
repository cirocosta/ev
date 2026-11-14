//! Keep only nearby display rows, not a second copy of the document.

use std::{collections::HashMap, ops::Range, rc::Rc};

use ev_gui::{Bounds, Pixels, TextStyle, Window, WrappedLine, point, px, size};

use super::{FileEditor, GUTTER, Line, Shaped, colors, display_fragment, syntax::Span};

type DisplayMap = Rc<Vec<(usize, usize)>>;

struct Row {
    source: Box<str>,
    layout: WrappedLine,
    map: DisplayMap,
    spans: Vec<Span>,
    column: usize,
}

#[derive(Default)]
pub(super) struct Rows {
    /// by row and byte within it: an edit moves the offsets of every
    /// later row, not their text, and shaping each again cost
    /// editor.type some 200 allocations a key.
    entries: HashMap<(usize, usize), Row>,
    style: Option<TextStyle>,
    font_size: Pixels,
}

impl Rows {
    pub(super) fn prepare(&mut self, style: &TextStyle, visible: Range<usize>, window: &Window) {
        let font_size = style.font_size.to_pixels(window.rem_size());
        if self.style.as_ref() != Some(style) || self.font_size != font_size {
            self.entries.clear();
            self.style = Some(style.clone());
            self.font_size = font_size;
        }
        let nearby = visible.start.saturating_sub(4)..visible.end.saturating_add(4);
        self.entries.retain(|(row, _), _| nearby.contains(row));
    }

    pub(super) fn shape_fragment(
        &mut self,
        source: &str,
        key: (usize, usize),
        start: usize,
        column: usize,
        spans: &[Span],
        window: &mut Window,
    ) -> Option<(WrappedLine, DisplayMap)> {
        if let Some(cached) = self.entries.get(&key)
            && cached.source.as_ref() == source
            && cached.column == column
            && cached
                .spans
                .iter()
                .cloned()
                .eq(line_spans(spans, start, &cached.map))
        {
            return Some((cached.layout.clone(), cached.map.clone()));
        }
        let (display, map) = display_fragment(source, column, usize::MAX);
        let style = self.style.as_ref()?;
        let spans: Vec<_> = line_spans(spans, start, &map).collect();
        let layout = colors::shape_row(window, style, display, &map, &spans)?;
        let map = Rc::new(map);
        if source.len() <= super::LONG_LINE {
            self.entries.insert(
                key,
                Row {
                    source: source.into(),
                    layout: layout.clone(),
                    map: map.clone(),
                    spans,
                    column,
                },
            );
        }
        Some((layout, map))
    }
}

impl FileEditor {
    pub(super) fn shape_viewport(
        &mut self,
        bounds: Bounds<Pixels>,
        style: &TextStyle,
        window: &mut Window,
    ) -> Shaped {
        let buffer = &self.buffer;
        self.first_line = self.first_line.min(buffer.rows() - 1);
        self.normalize_scroll(window);
        let buffer = &self.buffer;
        let last = (self.first_line + self.visible_rows + 2).min(buffer.rows());
        self.rows.prepare(style, self.first_line..last, window);
        let mut lines = Vec::with_capacity(self.visible_rows + 1);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let mut screen = (self.offset / self.line_height).floor() as usize;
        let mut top = self.line_height * screen - self.offset;
        let mut row = self.first_line;
        while row < buffer.rows() && top < bounds.size.height && lines.len() < 257 {
            let Some(fragment) = self.wrapping.fragment(buffer, row, screen, window) else {
                row += 1;
                screen = 0;
                continue;
            };
            let start = buffer.row_start(row) + fragment.range.start;
            let end = buffer.row_start(row) + fragment.range.end;
            let original = &buffer.text()[start..end];
            if let Some((layout, map)) = self.rows.shape_fragment(
                original,
                (row, fragment.range.start),
                start,
                fragment.column,
                self.highlighting.spans(buffer.revision()),
                window,
            ) {
                let next = if !fragment.last {
                    end
                } else if row + 1 < buffer.rows() {
                    buffer.row_start(row + 1)
                } else {
                    buffer.text().len() + 1
                };
                lines.push(Line {
                    start,
                    next,
                    top,
                    layout,
                    map,
                    row,
                    continuation: screen > 0,
                });
            }
            top += self.line_height;
            screen += 1;
        }
        if let (Some(first), Some(last)) = (lines.first(), lines.last()) {
            let key = |line: &Line| (line.row, line.start - buffer.row_start(line.row));
            let shown = key(first)..=key(last);
            self.rows.entries.retain(|key, _| shown.contains(key));
        }
        self.wrapping.retain(
            self.first_line.saturating_sub(4)..row.saturating_add(5),
            buffer.row(self.cursor()),
        );
        Shaped {
            revision: buffer.revision(),
            bounds: Bounds::new(
                bounds.origin + point(GUTTER, px(0.)),
                size(self.text_width, bounds.size.height),
            ),
            line_height: self.line_height,
            lines,
        }
    }
}

// clip to source bytes, not display bytes: tabs and graphemes have different widths.
fn line_spans<'a>(
    spans: &'a [Span],
    start: usize,
    map: &[(usize, usize)],
) -> impl Iterator<Item = Span> + 'a {
    let visible_start = map.first().map_or(0, |entry| entry.0);
    let visible_end = map.last().map_or(0, |entry| entry.0);
    let first = spans.partition_point(|span| span.range.end <= start + visible_start);
    spans[first..]
        .iter()
        .take_while(move |span| span.range.start < start + visible_end)
        .filter(move |_| visible_start < visible_end)
        .map(move |span| Span {
            range: span.range.start.saturating_sub(start).max(visible_start)
                ..(span.range.end - start).min(visible_end),
            kind: span.kind,
        })
}

#[cfg(test)]
#[path = "rows_tests.rs"]
mod tests;
