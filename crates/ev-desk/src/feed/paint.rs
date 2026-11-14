//! How a row of the feed looks, one small function per row kind.
//!
//! This is the one module that reads the shape of `ev_live::RowBody`.
//! The data plane is replacing the simple body (one row per item) with
//! richer kinds (Markdown blocks, tool lines, output and diff chunks,
//! groups); when it lands, rewrite the functions here and nothing else:
//! the model, the view, and the chrome see only [`FeedRow`], its id and
//! revision and depth, and [`foldable`].
//!
//! Painters run on the prepare pool's threads (and on the UI thread
//! within a budget), so they only read their row and the shared text
//! machinery. A row's cost stays bounded: long text and long output are
//! cut, with a line that says how much is hidden, until the data plane
//! splits big content into several rows.

// counts of lines and characters, far below f32 precision
#![allow(clippy::cast_precision_loss)]

use std::fmt::Write as _;
use std::sync::Arc;

use ev_draw::color::Paint;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::instance::Instance;
use ev_draw::text::{ShapeCache, TextStyle};
use ev_live::{RowBody, ToolState};
use ev_ui::LINK;
use ev_ui::surface::{Prepare, PrepareCx, Prepared};

use super::model::FeedRow;
use crate::text::{ellipsize, put, run};
use crate::theme::{MONO_LINE, Styles, TEXT_LINE, size, slots};

/// The longest text a row shapes, in bytes.
const MAX_TEXT: usize = 6000;
/// The most lines of tool output a row shows.
const MAX_OUTPUT_LINES: usize = 30;
/// The longest output line, in characters.
const MAX_LINE: usize = 180;
const BLOCK_PAD: f32 = 12.0;
const TOOL_LINE: f32 = 28.0;

/// Whether the reader can fold the row (a click toggles it).
pub fn foldable(body: &RowBody) -> bool {
    matches!(body, RowBody::Tool { output: Some(out), .. } if !out.is_empty())
}

/// Where a row's text goes: the column's left edge and width.
fn column(width: f32) -> (f32, f32) {
    let inner = (width - 2.0 * size::INSET).max(120.0);
    let w = inner.min(size::MEASURE);
    (size::INSET + (inner - w) / 2.0, w)
}

/// `text` cut at a character boundary to `MAX_TEXT` bytes, with how many
/// bytes were left out.
fn clipped(text: &str) -> (&str, usize) {
    if text.len() <= MAX_TEXT {
        return (text, 0);
    }
    let mut end = MAX_TEXT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], text.len() - end)
}

/// Prepares the feed's rows.
pub struct FeedPrepare {
    /// The text styles.
    pub styles: Styles,
    /// Shaped text kept across rows.
    pub shapes: Arc<ShapeCache>,
}

impl FeedPrepare {
    fn text(
        &self,
        cx: &mut PrepareCx<'_>,
        text: &str,
        style: TextStyle,
        at: Point,
        width: Option<f32>,
    ) -> f32 {
        put(cx, &self.shapes, (text, &[run(text, style)]), at, width)
    }

    /// A hairline from `x` across `w` at `y`.
    fn rule(cx: &mut PrepareCx<'_>, x: f32, y: f32, w: f32) {
        if w > 0.0 {
            cx.builder.back(Instance::quad(
                Rect::new(x, y, w, 1.0),
                Paint::indexed(ev_ui::slot::BORDER),
            ));
        }
    }

    fn setup(&self, cx: &mut PrepareCx<'_>, cwd: &str) -> f32 {
        let (x, w) = column(cx.width);
        let line = format!("Working in {cwd}");
        let shown = ellipsize(&self.shapes, cx.shaper, &line, self.styles.faint, w);
        self.text(cx, &shown, self.styles.faint, Point::new(x, 8.0), None);
        30.0
    }

    /// `Turn N`, then a hairline to the right edge.
    fn turn_start(&self, cx: &mut PrepareCx<'_>, turn: u32) -> f32 {
        let (x, w) = column(cx.width);
        let label = format!("Turn {turn}");
        let style = TextStyle {
            paint: Paint::indexed(ev_ui::slot::TEXT_DIM),
            ..self.styles.title
        };
        self.text(cx, &label, style, Point::new(x, 14.0), None);
        let used = self
            .shapes
            .shape(cx.shaper, &label, &[run(&label, style)])
            .width();
        Self::rule(cx, x + used + 12.0, 23.0, w - used - 12.0);
        42.0
    }

    /// The reader's message: a tinted block.
    fn user(&self, cx: &mut PrepareCx<'_>, text: &str) -> f32 {
        let (x, w) = column(cx.width);
        let (text, more) = clipped(text);
        let shown = if more > 0 {
            format!("{text}\n[{more} more bytes]")
        } else {
            text.to_owned()
        };
        let inner = w - 2.0 * BLOCK_PAD;
        // the block is behind the text, so the text is put first to learn
        // its height and the block takes its place before it in `back`
        let top = 8.0;
        let words = self
            .shapes
            .shape(cx.shaper, &shown, &[run(&shown, self.styles.body)]);
        let mut lines = ev_draw::text::Lines::default();
        words.wrap(Some(inner), &mut lines);
        let height = lines.size.h + 2.0 * 10.0;
        cx.builder.back(
            Instance::quad(Rect::new(x, top, w, height), Paint::indexed(slots::BUBBLE))
                .radius(10.0),
        );
        cx.builder.text(
            Point::new(x + BLOCK_PAD, top + 10.0),
            &words,
            &Arc::new(lines),
            cx.shaper,
            cx.atlas,
            cx.scale,
        );
        top + height + 10.0
    }

    /// The model's text, wrapped; used for the recorded answer and for
    /// the stream tail.
    fn answer(&self, cx: &mut PrepareCx<'_>, text: &str, style: TextStyle) -> f32 {
        let (x, w) = column(cx.width);
        let (text, more) = clipped(text);
        let shown = if more > 0 {
            format!("{text}\n[{more} more bytes]")
        } else {
            text.to_owned()
        };
        let height = self.text(cx, &shown, style, Point::new(x, 6.0), Some(w));
        6.0 + height + 10.0
    }

    /// One line: a state mark, a chevron when it folds, the verb, and the
    /// target; the output beneath when the reader opened it.
    fn tool(
        &self,
        cx: &mut PrepareCx<'_>,
        row: &FeedRow,
        (name, summary, state, output): (&str, &str, ToolState, Option<&str>),
    ) -> f32 {
        let (x, w) = column(cx.width);
        let mark = match state {
            ToolState::Running => slots::RUNNING,
            ToolState::Done => slots::IDLE,
            ToolState::Failed => slots::FAILED,
        };
        cx.builder
            .back(Instance::quad(Rect::new(x, 11.0, 7.0, 7.0), Paint::indexed(mark)).radius(3.5));
        let has_output = output.is_some_and(|o| !o.is_empty());
        let mut at = x + 16.0;
        if has_output {
            let chevron = if row.open() { "\u{25BE}" } else { "\u{25B8}" };
            self.text(cx, chevron, self.styles.mono_dim, Point::new(at, 5.0), None);
            at += 14.0;
        }
        let verb = format!("{name}  ");
        self.text(cx, &verb, self.styles.mono_verb, Point::new(at, 5.0), None);
        let verb_w = self
            .shapes
            .shape(cx.shaper, &verb, &[run(&verb, self.styles.mono_verb)])
            .width();
        let room = x + w - at - verb_w;
        let target = ellipsize(&self.shapes, cx.shaper, summary, self.styles.mono_dim, room);
        self.text(
            cx,
            &target,
            self.styles.mono_dim,
            Point::new(at + verb_w, 5.0),
            None,
        );
        if has_output {
            cx.builder
                .hit(Rect::new(x - 6.0, 0.0, w + 12.0, TOOL_LINE), LINK);
        }
        let mut height = TOOL_LINE;
        if let (true, Some(out)) = (row.open() && has_output, output) {
            height += self.output(cx, out, (x, height, w));
        }
        height + 4.0
    }

    /// Tool output in a block of monospace lines.
    fn output(&self, cx: &mut PrepareCx<'_>, out: &str, (x, top, w): (f32, f32, f32)) -> f32 {
        let mut text = String::with_capacity(out.len().min(MAX_OUTPUT_LINES * MAX_LINE));
        let mut shown = 0;
        for line in out.lines().take(MAX_OUTPUT_LINES) {
            if shown > 0 {
                text.push('\n');
            }
            text.extend(line.chars().take(MAX_LINE));
            shown += 1;
        }
        let total = out.lines().count();
        if total > shown {
            let _ = write!(text, "\n... {} more lines", total - shown);
            shown += 1;
        }
        let height = shown as f32 * MONO_LINE + 2.0 * 8.0;
        cx.builder.back(
            Instance::quad(
                Rect::new(x, top + 2.0, w, height),
                Paint::indexed(slots::CODE_BG),
            )
            .radius(6.0),
        );
        self.text(
            cx,
            &text,
            self.styles.mono,
            Point::new(x + 10.0, top + 10.0),
            None,
        );
        height + 6.0
    }

    /// The thinking text, muted.
    fn thinking(&self, cx: &mut PrepareCx<'_>, text: &str) -> f32 {
        self.answer(cx, text, self.styles.muted)
    }

    /// The end of a turn: a faint line with its status.
    fn turn_end(&self, cx: &mut PrepareCx<'_>, status: &str) -> f32 {
        let (x, w) = column(cx.width);
        let label = if status.is_empty() {
            "Turn ended".to_owned()
        } else {
            format!("Turn ended \u{b7} {status}")
        };
        let shown = ellipsize(&self.shapes, cx.shaper, &label, self.styles.faint, w);
        self.text(cx, &shown, self.styles.faint, Point::new(x, 6.0), None);
        30.0
    }

    /// A note of the system, small and muted.
    fn note(&self, cx: &mut PrepareCx<'_>, text: &str) -> f32 {
        let (x, w) = column(cx.width);
        let (text, _) = clipped(text);
        let height = self.text(cx, text, self.styles.small, Point::new(x, 6.0), Some(w));
        6.0 + height + 8.0
    }
}

/// The body's lines of text for an estimate: no shaping, a guess.
fn lines_guess(text: &str, width: f32, per_char: f32) -> f32 {
    let per_line = (width / per_char).max(8.0);
    let mut lines = 0.0;
    for line in text.split('\n').take(400) {
        lines += (line.chars().count() as f32 / per_line).ceil().max(1.0);
    }
    lines
}

impl Prepare for FeedPrepare {
    type Row = FeedRow;

    fn estimate(&self, row: &FeedRow, width: f32) -> f32 {
        let (_, w) = column(width);
        match row.body() {
            RowBody::Setup { .. } | RowBody::TurnEnd { .. } => 30.0,
            RowBody::TurnStart { .. } => 42.0,
            RowBody::User { text } => {
                36.0 + lines_guess(clipped(text).0, w - 24.0, 7.2) * TEXT_LINE
            }
            RowBody::Assistant { text } | RowBody::Thinking { text } | RowBody::Stream { text } => {
                16.0 + lines_guess(clipped(text).0, w, 7.2) * TEXT_LINE
            }
            RowBody::Tool { output, .. } => {
                let extra = match output {
                    Some(out) if row.open() => {
                        (out.lines().count().min(MAX_OUTPUT_LINES + 1)) as f32 * MONO_LINE + 22.0
                    }
                    _ => 0.0,
                };
                TOOL_LINE + 4.0 + extra
            }
            RowBody::Note { text } => 14.0 + lines_guess(text, w, 6.6) * 16.0,
        }
    }

    fn prepare(&self, row: &FeedRow, cx: &mut PrepareCx<'_>) -> Prepared {
        let height = match row.body() {
            RowBody::Setup { cwd } => self.setup(cx, cwd),
            RowBody::TurnStart { turn } => self.turn_start(cx, *turn),
            RowBody::User { text } => self.user(cx, text),
            RowBody::Assistant { text } | RowBody::Stream { text } => {
                self.answer(cx, text, self.styles.body)
            }
            RowBody::Thinking { text } => self.thinking(cx, text),
            RowBody::Tool {
                name,
                summary,
                state,
                output,
            } => self.tool(cx, row, (name, summary, *state, output.as_deref())),
            RowBody::TurnEnd { status } => self.turn_end(cx, status),
            RowBody::Note { text } => self.note(cx, text),
        };
        let height = height.ceil();
        let chunk = cx.builder.finish(Size::new(cx.width, height), cx.arena);
        Prepared { height, chunk }
    }
}
