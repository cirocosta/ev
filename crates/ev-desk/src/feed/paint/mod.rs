//! How a row of the feed looks: one small module per family of rows.
//!
//! | Module | Rows |
//! | --- | --- |
//! | [`turn`] | `Turn`, `TurnEnd` |
//! | [`text`] | `Text`: Markdown blocks of messages, answers and thinking |
//! | [`tool`] | `Tool`, `Child` |
//! | [`detail`] | `Output`, `Diff`, `Tests`, `TestFile`, `TestCase` |
//! | [`group`] | `Group` |
//! | [`message`] | The rows of one prompt or answer together |
//! | [`ask`] | `Approval`, `Question`, `Plan` |
//! | [`note`] | `Note`, `Setup`, `Thinking` |
//! | [`shell`] | `Originals` |
//! | [`attach`] | `Attachments` |
//!
//! This is the one place that reads `ev_live::RowBody`. Every painter is
//! a pure function of the row (with what [`FeedRow`] says of its
//! neighbors), the width and the styles: it runs on the prepare pool's
//! threads and on the UI thread within a budget, shapes text only through
//! the shared [`ShapeCache`], and draws colors as palette indices. A
//! painter returns its row's whole height, spacing included, so rows
//! stack with no help from the surface. Rows indent by their nesting.
//!
//! `estimate` guesses a height without shaping: it counts lines from the
//! bytes of a text and the width, and stays within a factor of two of the
//! real height for the rows of the data plane's fixtures.

// counts of lines and characters, far below f32 precision
#![allow(clippy::cast_precision_loss)]
// painters are geometry: x, y, w and h are the names the work has
#![allow(clippy::many_single_char_names, clippy::too_many_lines)]

pub mod ask;
pub mod attach;
pub mod detail;
pub mod edited;
pub mod find;
pub mod fmt;
pub mod group;
pub mod message;
pub mod note;
pub mod shell;
pub mod table;
pub mod text;
pub mod tool;
mod turn;
pub mod visual;

use std::borrow::Cow;
use std::sync::Arc;

use ev_draw::chunk::Chunk;
use ev_draw::color::Paint;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::instance::Instance;
use ev_draw::text::{Align, Lines, ShapeCache, Shaped, StyleRun, TextStyle};
use ev_edit::highlight::Span;
use ev_live::row::model::{BlockKind, Role};
use ev_live::{RowBody, SessionKey};
use ev_ui::slot;
use ev_ui::surface::{Prepare, PrepareCx, Prepared};

use super::hit::Hit;
use super::model::{Before, FeedRow};
use super::search::Found;
use crate::pictures::Pictures;
use crate::text::{ellipsize, run};
use crate::theme::{Styles, size};

/// One nesting level, and the gutter its icons hang in: a row's text
/// starts one level after its origin, and what is nested under it starts
/// there. Every line of the feed starts at 0, 24 or 48 from the column.
pub const LEVEL: f32 = 24.0;
/// The glyphs that hang in a level's 24 point gutter, one to a gutter,
/// centered in it: a fold chevron of 12 points (6 on each side) or a
/// kind icon of 16 (4 on each side).
pub const GUTTER_CHEVRON: f32 = 12.0;
pub const GUTTER_KIND: f32 = 16.0;
/// One line of activity text, including wrapped commentary and steps.
pub const LINE: f32 = LABEL;
/// The line height of single-line labels, so mixed sizes share a baseline.
pub const LABEL: f32 = 18.0;

/// Activity has one size and line height. Section titles alone use medium
/// weight; secondary text changes ink, not size. Metadata stays smaller.
fn activity_text(st: &Styles, ink: u8) -> TextStyle {
    lined(tint(st.row_title, ink), LINE)
}

fn activity_title(st: &Styles) -> TextStyle {
    lined(st.row_title_new, LINE)
}

fn activity_path(st: &Styles) -> TextStyle {
    TextStyle {
        font: st.mono_dim.font,
        ..activity_text(st, slot::TEXT_DIM)
    }
}

/// The gap above a row, from the scale and the kinds of the row and of the
/// row above it: 4 between the rows of a group and between the items of a
/// list, 8 between a row and what is nested under it and before the meta
/// line of a message, 16 between the paragraphs of one message, 24
/// between different blocks of a turn, 32 above a turn's header. A boxed
/// block (an activity, the reader's bubble) needs more air around it than
/// a paragraph does to read as separate. A row
/// paints below this gap, which is part of its height.
pub fn gap_above(row: &FeedRow) -> f32 {
    use crate::theme::space::{S4, S8, S12, S16, S24, S32, S48};
    let before = row.before();
    let one_message = matches!(before, Before::Block | Before::Item | Before::Table);
    match row.body() {
        // an open turn has no header: only the space between two turns. The
        // end above keeps a line's room, mostly blank, which adds to it
        RowBody::Turn(_) if row.open() => match before {
            Before::Other => S24,
            _ => S8,
        },
        RowBody::Turn(_) => {
            if before == Before::Other {
                S24
            } else {
                S32
            }
        }
        RowBody::TurnEnd(_) => match before {
            Before::Other => 0.0,
            Before::User | Before::Block | Before::Item | Before::Table => S8,
            _ => S16,
        },
        RowBody::Text(b) if b.role == ev_live::row::model::Role::User => {
            match before {
                Before::User if row.prev_user() => 0.0,
                Before::User | Before::Spoken => S12,
                // the message of a session with no turn yet: as low as its
                // turn's header will put it
                Before::Other if row.nesting() > 0 => S48,
                _ => S24,
            }
        }
        RowBody::Setup(line) if line.sources.is_some() => match before {
            Before::Other => S48,
            _ => S12,
        },
        RowBody::Text(b) if b.role == ev_live::row::model::Role::Answer => match b.kind {
            BlockKind::ListItem { .. } if before == Before::Item => S4,
            // later chunks of a code block and later rows of a table
            // continue their box
            BlockKind::Code { first_line, .. } if first_line > 1 => 0.0,
            BlockKind::TableRow { .. } if before == Before::Table => 0.0,
            _ if one_message => S16,
            _ => S24,
        },
        RowBody::Text(b) if b.role == Role::Note => match before {
            Before::Call | Before::CommentaryHead | Before::Commentary | Before::Detail
                if !b.opens =>
            {
                S4
            }
            Before::Call | Before::CommentaryHead | Before::Commentary | Before::Detail => S12,
            Before::Plan => S16,
            _ => S24,
        },
        // a call reads as a conversation, closer than the blocks around it
        RowBody::Text(b) if matches!(b.role, Role::Said | Role::Voice) => match before {
            Before::Spoken => S12,
            // the line under a delegated message floats in this gap
            _ => S24,
        },
        // the text of a thought: under its head, then between paragraphs
        RowBody::Text(_) => match before {
            Before::Call => S8,
            Before::Commentary | Before::Detail => S12,
            _ => S16,
        },
        RowBody::Group(g) if g.compact_off == g.compact_on => match before {
            Before::Call | Before::Detail | Before::Commentary | Before::CommentaryHead => S12,
            Before::Plan => S16,
            _ => S24,
        },
        // keep a pause after commentary, not between successive calls
        RowBody::Note(n) if n.kind == ev_live::row::NoteKind::Mail && row.nesting() > 1 => {
            match before {
                Before::Commentary => S12,
                Before::Plan => S8,
                Before::Call | Before::CommentaryHead | Before::Detail => S4,
                _ => S24,
            }
        }
        RowBody::Plan(_) if row.nesting() > 1 => match before {
            Before::Commentary => S12,
            _ => S8,
        },
        RowBody::Tool(_) | RowBody::Child(_) | RowBody::Group(_) | RowBody::Thinking(_) => {
            match before {
                Before::Commentary if row.nesting() > 1 => S12,
                Before::CommentaryHead | Before::Plan if row.nesting() > 1 => S8,
                Before::Call | Before::Detail if row.nesting() > 1 => S4,
                _ => S24,
            }
        }
        RowBody::Output(o) if o.more => 0.0,
        RowBody::Diff(d) if d.more => 0.0,
        RowBody::Output(_) | RowBody::Diff(_) | RowBody::Tests(_) => S8,
        RowBody::TestFile(_) | RowBody::TestCase(_) => S4,
        _ => S24,
    }
}

/// Where a row's text goes: the column's left edge and width.
pub fn column(width: f32) -> (f32, f32) {
    let inner = (width - 2.0 * size::INSET).max(120.0);
    let w = inner.min(size::MEASURE);
    (size::INSET + (inner - w) / 2.0, w)
}

/// `style` in the palette color `slot`.
pub fn tint(style: TextStyle, slot: u8) -> TextStyle {
    style.with_paint(Paint::indexed(slot))
}

/// `style` with a line `height` tall.
pub fn lined(style: TextStyle, height: f32) -> TextStyle {
    TextStyle {
        line_height: height,
        ..style
    }
}

/// `runs`, which cover the bytes of a text from `start`, with a
/// background under each search match of `found`: a run is cut where a
/// match begins or ends, and the match the reader is on is stronger.
pub fn mark(runs: Vec<StyleRun>, start: usize, found: &Found) -> Vec<StyleRun> {
    mark_ranges(runs, start, &found.ranges().collect::<Vec<_>>())
}

/// [`mark`] for matches given as byte ranges and whether each is the
/// current one.
pub fn mark_ranges(
    runs: Vec<StyleRun>,
    start: usize,
    ranges: &[(std::ops::Range<u32>, bool)],
) -> Vec<StyleRun> {
    let slot = |current| {
        if current {
            crate::theme::slots::MATCH_CURRENT
        } else {
            crate::theme::slots::MATCH
        }
    };
    let ranges: Vec<_> = ranges
        .iter()
        .map(|(range, current)| (range.clone(), slot(*current)))
        .collect();
    shade(runs, start, &ranges)
}

/// `runs` with a background of the named palette slot under each range.
pub(crate) fn shade(
    runs: Vec<StyleRun>,
    start: usize,
    ranges: &[(std::ops::Range<u32>, u8)],
) -> Vec<StyleRun> {
    let mut out = Vec::with_capacity(runs.len() + 2);
    // Removing the tick delimiters in a user message can reorder matches.
    let ordered = ranges.is_sorted_by_key(|(range, _)| range.start);
    let mut first = 0;
    let mut at = start;
    for run in runs {
        let end = at + run.len as usize;
        let mut from = at;
        while ranges
            .get(first)
            .is_some_and(|(range, _)| range.end as usize <= at)
        {
            first += 1;
        }
        for (range, slot) in ranges[first..].iter().cloned() {
            let (a, b) = (range.start as usize, range.end as usize);
            if a >= end && ordered {
                break;
            }
            if b <= from || a >= end {
                continue;
            }
            let (a, b) = (a.max(from), b.min(end));
            if a > from {
                out.push(StyleRun {
                    len: u32::try_from(a - from).unwrap_or(u32::MAX),
                    style: run.style,
                });
            }
            out.push(StyleRun {
                len: u32::try_from(b - a).unwrap_or(u32::MAX),
                style: TextStyle {
                    background: Some(Paint::indexed(slot)),
                    ..run.style
                },
            });
            from = b;
        }
        if from < end {
            out.push(StyleRun {
                len: u32::try_from(end - from).unwrap_or(u32::MAX),
                style: run.style,
            });
        }
        at = end;
    }
    out
}

/// Prepares the feed's rows.
pub struct FeedPrepare {
    /// File previews give pictures the pane width and bound diagram source views.
    pub document: bool,
    /// The text styles.
    pub styles: Styles,
    /// Shaped text kept across rows.
    pub shapes: Arc<ShapeCache>,
    /// Where the pictures of the rows come from.
    pub pictures: Arc<Pictures>,
    /// The session whose rows these are: its blobs are fetched by it.
    pub session: SessionKey,
    /// Where the text goes when not in the reading column: this far in
    /// from both edges of the surface.
    pub edge: Option<f32>,
    pub(crate) rasters: Option<Arc<super::rasters::Rasters>>,
}

impl FeedPrepare {
    /// A painter of `session`'s rows that draws no pictures.
    pub fn new(styles: Styles, shapes: Arc<ShapeCache>) -> Self {
        Self {
            document: false,
            styles,
            shapes,
            pictures: Arc::new(Pictures::none()),
            session: SessionKey::new("", ""),
            edge: None,
            rasters: None,
        }
    }

    /// The left edge and the width of the text on a surface `width` wide.
    pub fn column(&self, width: f32) -> (f32, f32) {
        match self.edge {
            Some(edge) => (edge, (width - 2.0 * edge).max(120.0)),
            None => column(width),
        }
    }
}

/// Shaped text put in a chunk.
pub struct Placed {
    pub shaped: Arc<Shaped>,
    pub lines: Arc<Lines>,
    /// The lines' height.
    pub height: f32,
}

/// What a painter draws with: the chunk under construction, the shared
/// shapes, and the row's geometry.
pub struct Canvas<'a, 'b> {
    pub document: bool,
    pub st: Styles,
    shapes: &'a ShapeCache,
    /// Where the pictures come from, and the session they belong to.
    pub pictures: &'a Arc<Pictures>,
    pub session: &'a SessionKey,
    pub(super) rasters: Option<&'a super::rasters::Rasters>,
    pub cx: &'a mut PrepareCx<'b>,
    pub row: &'a FeedRow,
    /// The left edge of the row's content, with its indentation.
    pub left: f32,
    /// The width of the row's content.
    pub w: f32,
    /// Quads that go over the block's own background, which a painter
    /// puts down last (see [`Canvas::quad_over`]).
    over: Vec<(Rect, u8, f32)>,
    // painters that reserve a blank footer keep it out of the fade extent
    painted_end: Option<f32>,
    plain_prompt_bubble: bool,
}

impl<'a, 'b> Canvas<'a, 'b> {
    pub fn new(p: &'a FeedPrepare, cx: &'a mut PrepareCx<'b>, row: &'a FeedRow) -> Self {
        let (col_left, col_w) = p.column(cx.width);
        let indent = indent_of(row);
        Self {
            document: p.document,
            st: p.styles,
            shapes: &p.shapes,
            pictures: &p.pictures,
            session: &p.session,
            rasters: p.rasters.as_deref(),
            cx,
            row,
            left: col_left + indent,
            w: (col_w - indent).max(80.0),
            over: Vec::new(),
            painted_end: None,
            plain_prompt_bubble: false,
        }
    }

    /// Like [`Canvas::quad`], but over the quads that [`Canvas::flush`]
    /// puts down after the painter's backgrounds.
    pub fn quad_over(&mut self, rect: Rect, slot: u8, radius: f32) {
        self.over.push((rect, slot, radius));
    }

    /// Puts down the quads of [`Canvas::quad_over`], above what was put
    /// down before.
    pub fn flush(&mut self) {
        for (rect, slot, radius) in std::mem::take(&mut self.over) {
            self.quad(rect, slot, radius);
        }
    }

    /// The right edge of the content.
    pub fn right(&self) -> f32 {
        self.left + self.w
    }

    /// Shapes `text` in `runs` through the cache.
    pub fn shape(&self, text: &str, runs: &[StyleRun]) -> Arc<Shaped> {
        self.shapes.shape(self.cx.shaper, text, runs)
    }

    /// The width of `text` in one `style`.
    pub fn width(&self, text: &str, style: TextStyle) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        self.shape(text, &[run(text, style)]).width()
    }

    /// `text` cut to `max` pixels with an ellipsis.
    pub fn fit<'t>(&self, text: &'t str, style: TextStyle, max: f32) -> Cow<'t, str> {
        ellipsize(self.shapes, self.cx.shaper, text, style, max)
    }

    /// Puts `runs` over `text` at `at`, wrapped to `wrap` and aligned in
    /// it when asked.
    pub fn put_runs(
        &mut self,
        (text, runs): (&str, &[StyleRun]),
        at: Point,
        wrap: Option<f32>,
        align: Option<Align>,
    ) -> Placed {
        let shaped = self.shape(text, runs);
        self.put_shaped(shaped, at, wrap, align)
    }

    /// [`Canvas::put_runs`] for a text already shaped.
    pub fn put_shaped(
        &mut self,
        shaped: Arc<Shaped>,
        at: Point,
        wrap: Option<f32>,
        align: Option<Align>,
    ) -> Placed {
        let mut lines = Lines::default();
        shaped.wrap(wrap, &mut lines);
        if let (Some(align), Some(width)) = (align, wrap) {
            lines.align(align, width);
        }
        let height = lines.size.h;
        let lines = Arc::new(lines);
        self.cx.builder.text(
            at,
            &shaped,
            &lines,
            self.cx.shaper,
            self.cx.atlas,
            self.cx.scale,
        );
        Placed {
            shaped,
            lines,
            height,
        }
    }

    /// Puts `text` in one style at `at`, wrapped to `wrap`; returns the
    /// height of its lines.
    pub fn put(&mut self, text: &str, style: TextStyle, at: Point, wrap: Option<f32>) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        self.put_runs((text, &[run(text, style)]), at, wrap, None)
            .height
    }

    /// A one-line label at `(x, y)`; returns its width.
    pub fn label(&mut self, text: &str, style: TextStyle, x: f32, y: f32) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let style = lined(style, LABEL);
        self.put(text, style, Point::new(x, y), None);
        self.width(text, style)
    }

    /// A one-line label that ends at `right`; returns its width.
    pub fn label_right(&mut self, text: &str, style: TextStyle, right: f32, y: f32) -> f32 {
        let style = lined(style, LABEL);
        let width = self.width(text, style);
        if width > 0.0 {
            self.put(text, style, Point::new(right - width, y), None);
        }
        width
    }

    /// A fold chevron in the gutter of the level whose origin is `x`,
    /// centered on a line of `line` points that starts at `top`.
    pub fn gutter_chevron(&mut self, open: bool, x: f32, (top, line): (f32, f32)) {
        let icon = if open {
            crate::icons::Icon::ChevronDown
        } else {
            crate::icons::Icon::ChevronRight
        };
        self.icon(
            icon,
            Point::new(
                x + (LEVEL - GUTTER_CHEVRON) / 2.0,
                top + (line - GUTTER_CHEVRON) / 2.0,
            ),
            GUTTER_CHEVRON,
            crate::theme::slots::FAINT,
        );
    }

    /// A kind icon in the gutter of the level whose origin is `x`,
    /// centered on a line of `line` points that starts at `top`, in the
    /// palette color `ink`.
    pub fn gutter_kind(
        &mut self,
        icon: crate::icons::Icon,
        ink: u8,
        x: f32,
        (top, line): (f32, f32),
    ) {
        self.icon(
            icon,
            Point::new(
                x + (LEVEL - GUTTER_KIND) / 2.0,
                top + (line - GUTTER_KIND) / 2.0,
            ),
            GUTTER_KIND,
            ink,
        );
    }

    /// A rectangle in palette color `slot`.
    pub fn quad(&mut self, rect: Rect, slot: u8, radius: f32) {
        let instance = Instance::quad(rect, Paint::indexed(slot));
        self.cx.builder.back(if radius > 0.0 {
            instance.radius(radius)
        } else {
            instance
        });
    }

    /// An icon `size` points square, its corner at `at`, in the palette
    /// color `ink`.
    pub fn icon(&mut self, icon: crate::icons::Icon, at: Point, size: f32, ink: u8) {
        crate::icons::put(
            (&mut *self.cx.builder, self.cx.atlas, self.cx.scale),
            icon,
            at,
            size,
            ink,
        );
    }

    /// A rectangle filled with palette color `fill` and bordered with
    /// `border`.
    pub fn framed(&mut self, rect: Rect, fill: u8, border: u8, radius: f32) {
        self.cx.builder.back(
            Instance::quad(rect, Paint::indexed(fill))
                .radius(radius)
                .border(1.0, Paint::indexed(border)),
        );
    }

    /// Where the background of a block that is placed later goes: under
    /// everything added from now on, the text's match backgrounds too.
    pub fn mark(&self) -> usize {
        self.cx.builder.back_len()
    }

    /// A block background under what was added since `mark`. Only the
    /// outer ends round, and the translucent tint blends once per row.
    pub fn block_bg_under(
        &mut self,
        mark: usize,
        rect: Rect,
        slot: u8,
        radius: f32,
        (top, bottom): (bool, bool),
    ) {
        let quad = Instance::quad(rect, Paint::indexed(slot)).round_ends(radius, top, bottom);
        self.cx.builder.back_at(mark, [quad]);
    }

    /// A rounded outline under what was added since `mark`.
    pub fn outline_under(&mut self, mark: usize, rect: Rect, border: u8, radius: f32) {
        let quad = Instance::quad(rect, Paint::indexed(slot::BACKGROUND))
            .radius(radius)
            .border(1.0, Paint::indexed(border));
        self.cx.builder.back_at(mark, [quad]);
    }

    /// A hairline across `[x, x + w)` at `y`.
    pub fn rule(&mut self, x: f32, y: f32, w: f32) {
        if w > 0.0 {
            self.quad(Rect::new(x, y, w, 1.0), slot::BORDER, 0.0);
        }
    }

    /// A region that answers a click.
    pub fn hit(&mut self, rect: Rect, hit: Hit) {
        self.cx.builder.hit(rect, hit.id());
    }

    /// Geometry for the feed menu, not a primary action. Draw before the
    /// fold hit, which must remain the primary hit across the whole row.
    pub fn secondary_hit(&mut self, rect: Rect, target: u64) {
        self.cx.builder.hit(rect, target);
    }

    /// `height` rounded up to whole device pixels.
    pub fn snap(&self, height: f32) -> f32 {
        let scale = self.cx.scale.0.max(1.0);
        (height * scale - 0.01).ceil() / scale
    }

    /// The chunk: ends the row at `height` (rounded up to whole device
    /// pixels: the old viewer's lines are fractional, 20.25 points, and a
    /// row that rounded to whole points would drift from it).
    pub fn finish(self, height: f32) -> Prepared {
        let height = self.snap(height).max(1.0);
        let chunk = self
            .cx
            .builder
            .finish(Size::new(self.cx.width, height), self.cx.arena);
        Prepared { height, chunk }
    }
}

/// One column for the activity summary, one for commentary, and one for
/// its tools. Deeper results share the last edge rather than squeezing
/// the reading column further.
pub fn indent_of(row: &FeedRow) -> f32 {
    indentation(row.nesting(), has_text_gutter(row.body()))
}

fn indentation(depth: u8, text_gutter: bool) -> f32 {
    let deepest = if text_gutter {
        2.0 * LEVEL
    } else {
        3.0 * LEVEL
    };
    (f32::from(depth.saturating_sub(1)) * LEVEL).min(deepest)
}

/// Activity leaves a gutter before the text, even without an icon.
fn has_text_gutter(body: &RowBody) -> bool {
    matches!(body, RowBody::Text(b) if b.role == Role::Note)
        || matches!(
            body,
            RowBody::Tool(_)
                | RowBody::Child(_)
                | RowBody::Group(_)
                | RowBody::Thinking(_)
                | RowBody::Plan(_)
                | RowBody::Originals(_)
        )
}

/// How many lines `text` takes in `width` pixels at `per_char` pixels a
/// character, counting bytes and no shaping.
pub fn lines_guess(text: &str, width: f32, per_char: f32) -> f32 {
    let per_line = (width / per_char).max(8.0);
    let mut lines = 0.0;
    for line in text.split('\n').take(400) {
        lines += (line.len() as f32 / per_line).ceil().max(1.0);
    }
    lines
}

impl Prepare for FeedPrepare {
    type Row = FeedRow;

    fn estimate(&self, row: &FeedRow, width: f32) -> f32 {
        if row.hidden_lead() {
            return 0.0;
        }
        self.gap_above(row) + self.estimate_content(row, width)
    }

    fn prepare(&self, row: &FeedRow, cx: &mut PrepareCx<'_>) -> Prepared {
        self.prepare_with_syntax(row, &[], cx)
    }
}

// Keep the content extent with the prepared chunk, not the live row: a
// held chunk can outlive the row revision and its gap. A zero-width hit
// can't receive input, and writing it last makes the lookup constant time.
const CONTENT_EXTENT: u64 = u64::MAX;

pub(super) fn prepared_content_y(chunk: &Chunk) -> Option<(f32, f32)> {
    if chunk.instance_count() == 0 && chunk.images().is_empty() && chunk.image_content().is_none() {
        return None;
    }
    if let Some(extent) = chunk.hit_rect(CONTENT_EXTENT) {
        return Some((extent.y, extent.max().y));
    }
    // the only painted row without a marker is a plain prompt bubble
    let top = text::prompt_bubble_top(chunk.texts().first()?.origin.y);
    Some((top, chunk.size().h))
}

impl FeedPrepare {
    pub(crate) fn prepare_with_syntax(
        &self,
        row: &FeedRow,
        syntax: &[Span],
        cx: &mut PrepareCx<'_>,
    ) -> Prepared {
        if row.hidden_lead() {
            return Canvas::new(self, cx, row).finish(0.0);
        }
        let gap = self.gap_above(row);
        // the row paints below its gap
        cx.builder.shift(gap);
        let mut c = Canvas::new(self, cx, row);
        let height = Self::paint(&mut c, row, syntax);
        let painted_end = c.painted_end.unwrap_or(height);
        // standalone prompt paragraphs can reuse their first text and
        // snapped chunk height. Fall back if snapping changes the endpoint.
        let implicit = c.plain_prompt_bubble
            && text::prompt_bubble_top(gap + text::BUBBLE_PAD_Y).to_bits() == gap.to_bits()
            && (gap + painted_end).to_bits() == c.snap(gap + height).max(1.0).to_bits();
        if !implicit {
            // even a zero extent must not decode as an unmarked bubble.
            // the builder applies the same shift as it did to the content
            c.cx.builder
                .hit(Rect::new(0.0, 0.0, 0.0, painted_end), CONTENT_EXTENT);
        }
        c.finish(gap + height)
    }

    /// [`gap_above`], less the turn's own at the head of a small card: the
    /// reader's bubble there has air enough.
    fn gap_above(&self, row: &FeedRow) -> f32 {
        let first = matches!(row.body(), RowBody::Turn(_)) && row.before() == Before::Other;
        if self.edge.is_some() && first && row.open() {
            0.0
        } else {
            gap_above(row)
        }
    }

    /// The height of the row's content, without the gap above it.
    fn estimate_content(&self, row: &FeedRow, width: f32) -> f32 {
        let (_, col_w) = self.column(width);
        let w = (col_w - indent_of(row)).max(80.0);
        let st = &self.styles;
        // rows that do not fold show everything
        let shown = !row.foldable() || row.open();
        match row.body() {
            RowBody::Turn(_) => turn::estimate_turn(row),
            RowBody::TurnEnd(end) => turn::estimate_end(end, w),
            RowBody::Text(block) => text::estimate(
                (st, &self.pictures),
                row,
                block,
                w,
                self.document.then_some(width),
            ),
            RowBody::Tool(_) | RowBody::Child(_) => tool::height(row),
            RowBody::Group(head) => group::height(head),
            RowBody::Output(chunk) => detail::estimate_output(chunk, w),
            RowBody::Diff(chunk) => detail::estimate_diff(chunk, shown),
            RowBody::Tests(_) | RowBody::TestFile(_) => 26.0,
            RowBody::TestCase(case) => detail::estimate_case(case, w),
            RowBody::Approval(a) => ask::estimate_approval(row, a, w),
            RowBody::Question(q) => ask::estimate_question_row(row, q, w),
            RowBody::AsyncQuestion(q) => ask::estimate_card(row, q, w),
            RowBody::Plan(plan) => ask::estimate_plan(plan, w, shown, st),
            RowBody::Note(n) => note::estimate_note(row, n, w),
            RowBody::Setup(setup) => note::estimate_setup(row, setup, w),
            RowBody::Originals(_) => shell::HEIGHT,
            RowBody::Attachments(a) => attach::estimate(a, w),
            RowBody::Thinking(_) => note::HEAD,
        }
    }

    /// Paints the row's content from its top, which is below the gap
    /// above it; returns the content's height.
    fn paint(c: &mut Canvas<'_, '_>, row: &FeedRow, syntax: &[Span]) -> f32 {
        match row.body() {
            RowBody::Turn(head) => turn::turn(c, head),
            RowBody::TurnEnd(end) => turn::end(c, end),
            RowBody::Text(block) => text::block(c, block, syntax),
            RowBody::Tool(line) => tool::tool(c, line),
            RowBody::Child(child) => tool::child(c, child),
            RowBody::Output(chunk) => detail::output(c, chunk),
            RowBody::Diff(chunk) => detail::diff(c, chunk),
            RowBody::Tests(head) => detail::tests(c, head),
            RowBody::TestFile(file) => detail::test_file(c, file),
            RowBody::TestCase(case) => detail::test_case(c, case),
            RowBody::Group(head) => group::group(c, head),
            RowBody::Approval(approval) => ask::approval(c, approval),
            RowBody::Question(question) => ask::question(c, question),
            RowBody::AsyncQuestion(card) => ask::card(c, card),
            RowBody::Plan(plan) => ask::plan(c, plan),
            RowBody::Note(n) => note::note(c, n),
            RowBody::Setup(setup) => note::setup(c, setup),
            RowBody::Originals(head) => shell::originals(c, head),
            RowBody::Attachments(items) => attach::attachments(c, items),
            RowBody::Thinking(head) => note::thinking(c, head),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::{FeedList, Folds};
    use ev_draw::arena::{Arena, HeapBlocks};
    use ev_draw::atlas::Atlas;
    use ev_draw::chunk::ChunkBuilder;
    use ev_draw::geom::Scale;
    use ev_draw::text::FixedShaper;
    use ev_live::{Fold, Row, RowId, Tree};
    use ev_ui::surface::RowList;

    fn text_rows(text: &str, role: Role) -> FeedList {
        let rows: Tree<Row> = ev_live::row::internals::parse(text, role)
            .blocks
            .into_iter()
            .enumerate()
            .map(|(i, block)| Row {
                id: RowId(i as u64 + 1),
                rev: 1,
                depth: 1,
                fold: Fold::None,
                body: Arc::new(RowBody::Text(block)),
            })
            .collect();
        FeedList::new(rows, Arc::new(Folds::default()))
    }

    #[test]
    fn prompt_fade_extent_matches_the_bubble_with_and_without_a_marker() {
        let heap = Arc::new(HeapBlocks::new());
        let arena = Arena::new(heap.clone(), 1 << 16);
        let atlas = Atlas::default();
        let prepare = FeedPrepare::new(
            Styles::new(&FixedShaper),
            Arc::new(ShapeCache::new(1 << 24)),
        );
        let list = text_rows("a short message", Role::User);
        let row = list.get(0).unwrap();
        assert!(gap_above(&row) > 0.0);
        for (scale, marker) in [(1.0, false), (1.3, true)] {
            let mut builder = ChunkBuilder::new();
            let mut cx = PrepareCx {
                builder: &mut builder,
                shaper: &FixedShaper,
                atlas: &atlas,
                arena: &arena,
                scale: Scale(scale),
                width: 780.0,
            };
            let chunk = prepare.prepare(&row, &mut cx).chunk;
            assert_eq!(
                chunk.hit_rect(CONTENT_EXTENT).is_some(),
                marker,
                "scale {scale}"
            );
            let ink: Vec<_> = chunk
                .back_ranges()
                .flat_map(|range| heap.read(range))
                .collect();
            let [bubble] = ink.as_slice() else {
                panic!("one prompt background")
            };
            let rect = bubble.rect();
            assert_eq!(prepared_content_y(&chunk), Some((rect.y, rect.max().y)));
        }
    }

    #[test]
    fn an_empty_list_item_has_no_fade_extent_in_its_leading_gap() {
        let arena = Arena::new(Arc::new(HeapBlocks::new()), 1 << 16);
        let atlas = Atlas::default();
        let prepare = FeedPrepare::new(
            Styles::new(&FixedShaper),
            Arc::new(ShapeCache::new(1 << 24)),
        );
        let list = text_rows(
            "Before the list.\n\n1. ```sh\n   echo next\n   ```",
            Role::Answer,
        );
        let row = (0..list.len())
            .filter_map(|i| list.get(i))
            .find(|row| {
                matches!(row.body(), RowBody::Text(block) if
                matches!(block.kind, BlockKind::ListItem { .. }) && block.text.is_empty())
            })
            .expect("a list item whose only child is a code fence");
        assert!(gap_above(&row) > 0.0);
        let mut builder = ChunkBuilder::new();
        let mut cx = PrepareCx {
            builder: &mut builder,
            shaper: &FixedShaper,
            atlas: &atlas,
            arena: &arena,
            scale: Scale(1.0),
            width: 780.0,
        };
        let chunk = prepare.prepare(&row, &mut cx).chunk;
        let number = chunk.texts().first().expect("the item number is painted");
        assert_eq!(number.shaped.source(), Some("1."));
        let extent = prepared_content_y(&chunk);
        assert!(!extent.is_some_and(|(top, end)| top < end), "{extent:?}");
    }
}
