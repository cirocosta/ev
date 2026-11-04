//! Keep only nearby display rows, not a second copy of the document.

use std::{collections::HashMap, ops::Range, rc::Rc};

use ev_gui::{Bounds, Pixels, TextStyle, Window, WrappedLine, point, px, size};

use super::{FileEditor, GUTTER, Line, Shaped, colors, display_segment, syntax::Span};

type DisplayMap = Rc<Vec<(usize, usize)>>;

struct Row {
    source: Box<str>,
    layout: WrappedLine,
    map: DisplayMap,
    spans: Vec<Span>,
}

#[derive(Default)]
pub(super) struct Rows {
    entries: HashMap<usize, Row>,
    style: Option<TextStyle>,
    font_size: Pixels,
    horizontal: usize,
}

impl Rows {
    pub(super) fn prepare(
        &mut self,
        style: &TextStyle,
        horizontal: usize,
        visible: Range<usize>,
        window: &Window,
    ) {
        let font_size = style.font_size.to_pixels(window.rem_size());
        if self.style.as_ref() != Some(style)
            || self.horizontal != horizontal
            || self.font_size != font_size
        {
            self.entries.clear();
            self.style = Some(style.clone());
            self.horizontal = horizontal;
            self.font_size = font_size;
        }
        let nearby = visible.start.saturating_sub(4)..visible.end.saturating_add(4);
        self.entries.retain(|row, _| nearby.contains(row));
    }

    pub(super) fn shape(
        &mut self,
        row: usize,
        source: &str,
        start: usize,
        spans: &[Span],
        window: &mut Window,
    ) -> Option<(WrappedLine, DisplayMap)> {
        if let Some(cached) = self.entries.get(&row)
            && cached.source.as_ref() == source
            && cached
                .spans
                .iter()
                .cloned()
                .eq(line_spans(spans, start, &cached.map))
        {
            return Some((cached.layout.clone(), cached.map.clone()));
        }
        let (display, map) = display_segment(source, self.horizontal);
        let style = self.style.as_ref()?;
        let spans: Vec<_> = line_spans(spans, start, &map).collect();
        let layout = colors::shape_row(window, style, display, &map, &spans)?;
        let map = Rc::new(map);
        // minified rows must not leave megabyte-sized copies in the cache.
        if source.len() <= super::LONG_LINE {
            self.entries.insert(
                row,
                Row {
                    source: source.into(),
                    layout: layout.clone(),
                    map: map.clone(),
                    spans,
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
        let partial = usize::from(self.offset > px(0.));
        let last = (self.first_line + self.visible_rows + partial).min(buffer.rows());
        let visible = self.first_line.min(last)..last;
        self.origin_rows.prepare(style, 0, visible.clone(), window);
        let mut limit = 0;
        for row in visible.clone() {
            let start = buffer.row_start(row);
            let source = &buffer.text()[start..buffer.row_end(row)];
            if let Some((layout, map)) = self.origin_rows.shape(
                row,
                source,
                start,
                self.highlighting.spans(buffer.revision()),
                window,
            ) {
                // a bounded segment cannot prove that a minified line fits.
                if map.last().is_some_and(|&(end, _)| end < source.len()) {
                    limit = usize::MAX;
                    break;
                }
                let mut excess = layout.unwrapped_layout.width - self.text_width;
                if row == buffer.row(self.cursor()) {
                    let local = self.cursor() - start;
                    if let Some(&(_, index)) = map.iter().find(|&&(offset, _)| offset == local) {
                        excess = excess.max(
                            layout.unwrapped_layout.x_for_index(index) + self.caret()
                                - self.text_width,
                        );
                    }
                }
                if excess > px(0.) {
                    limit = limit.max(
                        map.iter()
                            .position(|&(_, index)| {
                                layout.unwrapped_layout.x_for_index(index) >= excess
                            })
                            .unwrap_or(map.len().saturating_sub(1)),
                    );
                }
            }
        }
        self.horizontal_limit = limit;
        self.horizontal = self.horizontal.min(limit);
        if self.horizontal == limit {
            self.horizontal_rest = px(0.);
        }
        self.rows.prepare(style, self.horizontal, visible, window);
        let mut lines = Vec::with_capacity(last - self.first_line.min(last));
        let mut top = -self.offset;
        for row in self.first_line.min(last)..last {
            let start = buffer.row_start(row);
            let original = &buffer.text()[start..buffer.row_end(row)];
            let cache = if self.horizontal == 0 {
                &mut self.origin_rows
            } else {
                &mut self.rows
            };
            if let Some((layout, map)) = cache.shape(
                row,
                original,
                start,
                self.highlighting.spans(buffer.revision()),
                window,
            ) {
                lines.push(Line {
                    start,
                    next: if row + 1 < buffer.rows() {
                        buffer.row_start(row + 1)
                    } else {
                        buffer.text().len() + 1
                    },
                    top,
                    layout,
                    map,
                });
                top += self.line_height;
            }
        }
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
