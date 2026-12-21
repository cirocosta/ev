//! How a session's row in the sidebar looks. Runs on the prepare pool's
//! threads (and on the UI thread within a budget), so it only reads its
//! row and the shared text machinery.
//!
//! ```text
//!   The nightly import job has sta...          beta  Question
//!   Tune the build cache                                  3h
//! ```
//!
//! A row is one line in a list row's height ([`height::LIST`]). Its text
//! starts on the sidebar's text edge ([`side::TEXT`]) and ends as far
//! from the right. The title is cut with an ellipsis; at the right is the
//! state word, or the age when there is nothing to say, and before it the
//! machine's name for a session on another machine than the reader's own.
//! In a narrow sidebar the machine's name goes first. The selected row's
//! card and the hovered row's are drawn over the chunk (see `page`), one
//! chrome bleed outside the text; a selected row sets its meta text in the
//! second ink, which reads on the card where the faint one does not.

use std::sync::{Arc, OnceLock};

use ev_draw::color::Paint;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::text::{ShapeCache, TextStyle};
use ev_ui::LINK;

use ev_ui::surface::{Prepare, PrepareCx, Prepared};

use super::model::{Mark, SidebarRow, age, display_title};
use crate::text::{baseline_offset, ellipsize, put, run};
use crate::theme::{Styles, Type, height, role, side, space};

/// How far a row's card is in from either edge of the sidebar.
pub const PAD: f32 = side::FILL;
/// The space between a line's parts.
const GAP: f32 = space::S8;
/// A session's row.
pub const ROW: f32 = height::LIST;
/// A row's card: short of the row, so that the selected row's and the
/// hovered row's do not read as one block.
pub const CARD: f32 = ROW - space::S2;
/// The title's top: its line centered in the row.
const TOP: f32 = (ROW - Type::UI.line) / 2.0;
/// The room a title keeps before the machine's name may take any.
const TITLE_MIN: f32 = 120.0;
/// What the row says when the session has no project.
pub const PROJECT: &str = "Unassigned";

/// The state word and its palette slot: approvals and new results in
/// amber, questions in blue, failures in the danger ink, work in the
/// second ink, an unreachable machine faint, and nothing at rest.
pub fn mark_word(mark: Mark) -> Option<(&'static str, u8)> {
    Some(match mark {
        Mark::Approval => ("Approval", role::ACCENT),
        Mark::Question => ("Question", role::QUESTION),
        Mark::Working => ("Working", role::TEXT_2),
        Mark::Offline => ("Offline", role::TEXT_3),
        Mark::NewResult => ("New result", role::ACCENT),
        Mark::Failed => ("Failed", role::DANGER),
        Mark::Quiet => return None,
    })
}

/// `style` at the old viewer's 0.55 opacity for a row whose machine is out
/// of reach.
fn dimmed(style: TextStyle, offline: bool) -> TextStyle {
    match style.paint {
        Paint::Indexed { index, .. } if offline => {
            style.with_paint(Paint::Indexed { index, alpha: 140 })
        }
        _ => style,
    }
}

/// Prepares the sidebar's rows.
pub struct SidebarPrepare {
    /// The text styles.
    pub styles: Styles,
    /// Shaped text kept across rows.
    pub shapes: Arc<ShapeCache>,
    /// The caption's top below the title's, so their baselines meet.
    caption_top: OnceLock<f32>,
}

impl SidebarPrepare {
    /// A painter with `styles` that keeps shapes in `shapes`.
    pub fn new(styles: Styles, shapes: Arc<ShapeCache>) -> Self {
        Self {
            styles,
            shapes,
            caption_top: OnceLock::new(),
        }
    }

    fn width_of(&self, cx: &PrepareCx<'_>, text: &str, style: TextStyle) -> f32 {
        self.shapes
            .shape(cx.shaper, text, &[run(text, style)])
            .width()
    }

    fn text(&self, cx: &mut PrepareCx<'_>, text: &str, style: TextStyle, at: Point) {
        put(cx, &self.shapes, (text, &[run(text, style)]), at, None);
    }

    /// The meta ink: the faint one, and the second one on a row that sits
    /// on a card.
    fn meta(&self, row: &SidebarRow) -> TextStyle {
        if row.lit {
            self.styles
                .row_meta
                .with_paint(Paint::indexed(role::TEXT_2))
        } else {
            self.styles.row_meta
        }
    }

    /// The row's one line: the state word or the age against the right
    /// edge, the machine's name before it, and the title in what is left.
    fn line(&self, cx: &mut PrepareCx<'_>, row: &SidebarRow, x: f32, right: f32) {
        let styles = &self.styles;
        let caption_top = TOP
            + *self
                .caption_top
                .get_or_init(|| baseline_offset(cx.shaper, &styles.ui, &styles.row_meta));
        let mark = row.mark();
        let offline = mark == Mark::Offline;
        let style = if row.summary.title.is_empty() {
            styles.ui.with_paint(Paint::indexed(role::TEXT_3))
        } else if row.unread {
            styles.ui_medium
        } else {
            styles.ui
        };
        let style = dimmed(style, offline);
        let meta = dimmed(self.meta(row), offline);
        let title = display_title(&row.summary.title);

        let mut when = String::new();
        let (word, word_style) = if let Some((word, ink)) = mark_word(mark) {
            (word, dimmed(meta.with_paint(Paint::indexed(ink)), offline))
        } else {
            age(row.now_ms, row.summary.updated_ms, &mut when);
            (when.as_str(), meta)
        };
        let mut edge = right - self.width_of(cx, word, word_style);
        self.text(cx, word, word_style, Point::new(edge, caption_top));

        if row.elsewhere {
            let machine = &*row.summary.key.machine;
            let left = edge - GAP - self.width_of(cx, machine, meta);
            // the name never costs a long title its first words
            if left - GAP - x >= self.width_of(cx, title, style).min(TITLE_MIN) {
                self.text(cx, machine, meta, Point::new(left, caption_top));
                edge = left;
            }
        }

        let room = (edge - GAP - x).max(0.0);
        let shown = ellipsize(&self.shapes, cx.shaper, title, style, room);
        self.text(cx, &shown, style, Point::new(x, TOP));
    }
}

impl Prepare for SidebarPrepare {
    type Row = SidebarRow;

    fn estimate(&self, _: &SidebarRow, _: f32) -> f32 {
        ROW
    }

    fn prepare(&self, row: &SidebarRow, cx: &mut PrepareCx<'_>) -> Prepared {
        let x = side::TEXT;
        let right = (cx.width - side::TEXT).max(x);
        // a hit region over the whole row gives the pointing hand
        cx.builder.hit(Rect::new(0.0, 0.0, cx.width, ROW), LINK);
        self.line(cx, row, x, right);
        let chunk = cx.builder.finish(Size::new(cx.width, ROW), cx.arena);
        Prepared { height: ROW, chunk }
    }
}
