//! Commit bodies have a bounded preview and source spans for virtual reading.

use std::{ops::Range, sync::Arc, time::Duration};

use ev_draw::{
    color::Paint,
    geom::{Point, Size},
    text::{Lines, ShapeCache, Shaper, TextStyle},
};
use ev_protocol::git_review::Commit;
use ev_ui::{
    Context, Id, Sizing, Style, SurfaceView, Ui,
    surface::{Change, Prepare, PrepareCx, Prepared, Row, RowList, Surface},
};

use unicode_segmentation::UnicodeSegmentation;

use crate::{
    chrome::{
        controls::{Button, Kind, button},
        page_shell::typed,
    },
    feed::copy::{FeedClipboard, FeedCopy},
    text::{put, run},
    theme::{Styles, Type, role, space},
};

const PREVIEW_LINES: usize = 6;
const SPAN_BYTES: usize = 2048;
const INDEX_BATCH: usize = 128;
pub(super) const VIEW: Id = Id::new("commit-body");

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedCommit {
    pub(super) meta: Commit,
    /// Who wrote it, and when.
    pub(super) by: String,
    body: Source,
}

impl PreparedCommit {
    /// Called on the Git reply task, before the review receives the page.
    pub(super) fn new(mut meta: Commit) -> Self {
        let body = Source::new(std::mem::take(&mut meta.message));
        let date = chrono::DateTime::parse_from_rfc3339(&meta.date);
        let by = match date {
            Ok(date) => format!(
                "{} · {}",
                meta.author,
                crate::zone::local(date, "%b %-d, %Y %H:%M")
            ),
            Err(_) => format!("{} · {}", meta.author, meta.date),
        };
        Self { meta, by, body }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Source {
    text: Arc<String>,
    spans: Arc<[Span]>,
    preview_end: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Span {
    bytes: Range<usize>,
    lines: u16,
}

impl Source {
    fn new(text: String) -> Self {
        if text.trim().is_empty() {
            return Self::default();
        }
        let bound = text.floor_char_boundary(SPAN_BYTES.min(text.len()));
        let preview_end = text[..bound]
            .match_indices('\n')
            .nth(PREVIEW_LINES)
            .map_or_else(
                || grapheme_cut(&text, bound),
                |(at, _)| text[..at].strip_suffix('\r').map_or(at, str::len),
            );
        let mut spans = Vec::new();
        let mut start = 0;
        while start < text.len() {
            let limit = text.floor_char_boundary((start + SPAN_BYTES).min(text.len()));
            let end = if limit == text.len() {
                limit
            } else {
                text[start..limit].rfind('\n').map_or_else(
                    || start + grapheme_cut(&text[start..], limit - start),
                    |at| start + at + 1,
                )
            };
            // The next span begins on its own display line.
            let ends_line = end < text.len() && text.as_bytes()[end - 1] == b'\n';
            let bytes = start..end - usize::from(ends_line);
            let lines = text[bytes.clone()].bytes().filter(|&b| b == b'\n').count() + 1;
            spans.push(Span {
                bytes,
                lines: u16::try_from(lines).expect("body span is bounded"),
            });
            start = end;
        }
        Self {
            text: Arc::new(text),
            spans: spans.into(),
            preview_end,
        }
    }

    fn cut(&self, shaper: &dyn Shaper, cache: &ShapeCache, style: TextStyle, width: f32) -> Cut {
        let prefix = &self.text[..self.preview_end];
        let paragraph = cache.shape(shaper, prefix, &[run(prefix, style)]);
        let mut wrapped = Lines::default();
        paragraph.wrap(Some(width), &mut wrapped);
        Cut {
            width,
            more: self.preview_end != self.text.len() || wrapped.lines.len() > PREVIEW_LINES,
            lines: wrapped
                .lines
                .into_iter()
                .take(PREVIEW_LINES)
                .map(|line| line.bytes.start as usize..line.bytes.end as usize)
                .collect(),
        }
    }
}

// one scalar of lookahead reveals a cluster that crosses the byte bound
// without segmenting the rest of the body
fn grapheme_cut(text: &str, end: usize) -> usize {
    if end == text.len() {
        return end;
    }
    let window = &text[..text.ceil_char_boundary(end + 1)];
    let mut last = 0;
    for (at, cluster) in window.grapheme_indices(true) {
        let next = at + cluster.len();
        if next > end {
            break;
        }
        last = next;
    }
    // a cluster larger than the whole span still has to make progress
    if last == 0 { end } else { last }
}

struct Cut {
    width: f32,
    more: bool,
    lines: Vec<Range<usize>>,
}

#[derive(Clone)]
pub(super) struct BodyRow {
    id: u64,
    source: Arc<String>,
    span: Span,
}

impl Row for BodyRow {
    fn id(&self) -> u64 {
        self.id
    }

    fn rev(&self) -> u32 {
        1
    }

    fn depth(&self) -> u8 {
        0
    }
}

#[derive(Clone, Default)]
pub(super) struct BodyRows {
    source: Source,
    len: usize,
}

impl RowList for BodyRows {
    type Row = BodyRow;

    fn len(&self) -> usize {
        self.len
    }

    fn get(&self, at: usize) -> Option<BodyRow> {
        if at >= self.len {
            return None;
        }
        Some(BodyRow {
            id: at as u64 + 1,
            source: Arc::clone(&self.source.text),
            span: self.source.spans.get(at)?.clone(),
        })
    }
}

pub(super) struct Draw(Arc<ShapeCache>);

impl Prepare for Draw {
    type Row = BodyRow;

    fn estimate(&self, row: &BodyRow, _: f32) -> f32 {
        Type::UI.line * f32::from(row.span.lines)
    }

    fn prepare(&self, row: &BodyRow, cx: &mut PrepareCx<'_>) -> Prepared {
        let width = cx.width;
        let text = &row.source[row.span.bytes.clone()];
        let style = Type::UI.style(cx.shaper, role::TEXT_2);
        let height = put(
            cx,
            &self.0,
            (text, &[run(text, style)]),
            Point::new(space::S16, 0.0),
            Some((width - 2.0 * space::S16).max(1.0)),
        );
        cx.builder.select_last_text(0);
        Prepared {
            height,
            chunk: cx.builder.finish(Size::new(width, height), cx.arena),
        }
    }
}

fn copy(
    row: &BodyRow,
    previous: Option<&BodyRow>,
    bytes: Range<u32>,
    _: u8,
    _: bool,
    out: &mut String,
) -> bool {
    let text = &row.source[row.span.bytes.clone()];
    let start = (bytes.start as usize).min(text.len());
    let end = (bytes.end as usize).min(text.len());
    let Some(selected) = text.get(start..end) else {
        return false;
    };
    if let Some(previous) = previous {
        // a hard line break is omitted from the preceding display span
        // while a byte-bounded wrap has no separator
        out.push_str(&row.source[previous.span.bytes.end..row.span.bytes.start]);
    }
    out.push_str(selected);
    true
}

pub(super) struct Body {
    context: Context,
    commit: Option<String>,
    cut: Option<Cut>,
    expanded: bool,
    indexed: usize,
    pub(super) view: SurfaceView<BodyRows, Draw>,
}

impl Body {
    pub(super) fn new(cx: &Context) -> Self {
        Self {
            context: cx.clone(),
            commit: None,
            cut: None,
            expanded: false,
            indexed: 0,
            view: Self::surface(cx),
        }
    }

    fn surface(cx: &Context) -> SurfaceView<BodyRows, Draw> {
        let mut surface = Surface::new(Arc::new(Draw(Arc::clone(&cx.shapes))), &cx.pool);
        surface.set_rows(BodyRows::default(), &[]);
        let mut view = SurfaceView::new(VIEW, surface);
        view.set_line_height(Type::UI.line);
        view.enable_selection(Paint::indexed(role::FIND), copy);
        view.set_describe(|row| row.source[row.span.bytes.clone()].to_owned());
        // The expanded body can always wait for worker preparation.
        view.set_budget(Duration::ZERO, Duration::ZERO);
        view
    }

    pub(super) fn retarget(&mut self, commit: Option<&PreparedCommit>) -> bool {
        let id = commit.map(|commit| commit.meta.id.as_str());
        if self.commit.as_deref() == id {
            return false;
        }
        if self.commit.is_some() {
            // row IDs start at one for each body. Retire prepared text and
            // its selection together before another body uses those IDs.
            self.view = Self::surface(&self.context);
        }
        self.commit = id.map(str::to_owned);
        self.cut = None;
        self.expanded = false;
        self.indexed = 0;
        true
    }

    /// Native preview and toggle inside the measured introduction.
    pub(super) fn preview(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        commit: &PreparedCommit,
        width: f32,
    ) -> bool {
        if commit.body.text.is_empty() {
            return false;
        }
        let style = typed(styles, Type::UI, role::TEXT_2);
        let width = (width - 2.0 * space::S16).max(1.0);
        if self
            .cut
            .as_ref()
            .is_none_or(|cut| cut.width.to_bits() != width.to_bits())
        {
            self.cut = Some(commit.body.cut(
                &*self.context.shaper,
                &self.context.shapes,
                style,
                width,
            ));
        }
        let cut = self.cut.as_ref().expect("preview prepared");
        self.expanded &= cut.more;
        let expanded = self.expanded;
        if !expanded {
            ui.container(
                Id::new("preview"),
                &Style::column().size(Sizing::GROW, Sizing::FIT),
                |ui| {
                    for (at, line) in cut.lines.iter().enumerate() {
                        let id = Id::new("line").with(at as u64);
                        let value = &commit.body.text[line.clone()];
                        if value.is_empty() {
                            ui.spacer(Sizing::GROW, Sizing::Fixed(Type::UI.line));
                        } else {
                            ui.label(id, value, &style, false);
                        }
                    }
                },
            );
        }
        if cut.more
            && button(
                ui,
                styles,
                None,
                Id::new("expand-body"),
                Button::new(Kind::Link, if expanded { "View less" } else { "View more" })
                    .flush(true),
            )
        {
            self.expanded = !expanded;
            ui.request_frame();
        }
        expanded
    }

    pub(super) fn declare(
        &mut self,
        ui: &mut Ui,
        commit: &PreparedCommit,
        clipboard: &mut FeedClipboard,
    ) {
        let source = &commit.body;
        if self.indexed < source.spans.len() {
            let start = self.indexed;
            let end = (start + INDEX_BATCH).min(source.spans.len());
            self.view.surface_mut().set_rows(
                BodyRows {
                    source: source.clone(),
                    len: end,
                },
                &[Change {
                    old: start..start,
                    new: start..end,
                }],
            );
            self.indexed = end;
            if end < source.spans.len() {
                ui.request_frame();
            }
        }
        let response = self.view.declare_in_flow(ui);
        if let Some((order, text)) = response.selection_copy {
            clipboard.offer(order, FeedCopy::Text(text));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_draw::text::FixedShaper;

    #[test]
    fn preview_counts_rendered_lines_and_preserves_indentation_and_blanks() {
        let source = Source::new("  intro\n\n  detail\nfour\nfive\nsix\nseven".to_owned());
        let shaper = FixedShaper;
        let style = Type::UI.style(&shaper, role::TEXT_2);
        let cache = ShapeCache::default();
        let cut = source.cut(&shaper, &cache, style, 800.0);
        assert_eq!(cut.lines.len(), 6);
        assert!(cut.more);
        let text: Vec<_> = cut
            .lines
            .iter()
            .map(|line| &source.text[line.clone()])
            .collect();
        assert_eq!(text, ["  intro", "", "  detail", "four", "five", "six"]);

        let source = Source::new("word ".repeat(50));
        let wide = source.cut(&shaper, &cache, style, 800.0);
        assert!(!wide.more);
        let narrow = source.cut(&shaper, &cache, style, 100.0);
        assert_eq!(narrow.lines.len(), 6);
        assert!(narrow.more);
    }

    #[test]
    fn preview_and_spans_cut_at_graphemes_with_a_bounded_fallback() {
        for cluster in ["e\u{301}", "👩\u{200d}💻", "\r\n"] {
            let text = format!(
                "{}{cluster}z",
                "a".repeat(SPAN_BYTES - cluster.chars().next().unwrap().len_utf8())
            );
            let source = Source::new(text);
            let cut = SPAN_BYTES - cluster.chars().next().unwrap().len_utf8();
            assert_eq!(source.preview_end, cut, "{cluster:?}");
            assert_eq!(source.spans[0].bytes, 0..cut, "{cluster:?}");
            assert!(source.text[source.spans[1].bytes.clone()].starts_with(cluster));
        }

        let text = format!("e{}z", "\u{301}".repeat(SPAN_BYTES));
        let source = Source::new(text);
        assert_eq!(source.preview_end, SPAN_BYTES - 1);
        assert_eq!(source.spans[0].bytes, 0..SPAN_BYTES - 1);
        assert!(
            source
                .spans
                .iter()
                .all(|span| span.bytes.len() <= SPAN_BYTES)
        );
    }

    #[test]
    fn copy_preserves_the_separator_between_spans() {
        let prefix = "a".repeat(SPAN_BYTES - 1);
        let text = format!("{prefix}e\u{301}z\r\n\n{}", "b".repeat(SPAN_BYTES));
        let source = Source::new(text);
        let rows = BodyRows {
            len: source.spans.len(),
            source,
        };
        let first = rows.get(0).unwrap();
        let second = rows.get(1).unwrap();
        let third = rows.get(2).unwrap();
        let mut copied = String::new();
        assert!(copy(&first, None, 2045..u32::MAX, 0, true, &mut copied));
        assert!(copy(
            &second,
            Some(&first),
            0..u32::MAX,
            0,
            true,
            &mut copied
        ));
        assert!(copy(&third, Some(&second), 0..2, 0, true, &mut copied));
        assert_eq!(copied, "aae\u{301}z\r\n\nbb");
    }

    #[test]
    fn spans_preserve_the_source_across_natural_and_utf8_boundaries() {
        let text = format!(
            "  first\n\n{}\n\nSigned-off-by: Person",
            "日本語".repeat(500)
        );
        let source = Source::new(text.clone());
        assert!(
            source
                .spans
                .iter()
                .all(|span| span.bytes.len() <= SPAN_BYTES)
        );
        let mut rebuilt = String::new();
        for (i, span) in source.spans.iter().enumerate() {
            rebuilt.push_str(&source.text[span.bytes.clone()]);
            if let Some(next) = source.spans.get(i + 1) {
                rebuilt.push_str(&source.text[span.bytes.end..next.bytes.start]);
            }
        }
        assert_eq!(rebuilt, text);
    }
}
