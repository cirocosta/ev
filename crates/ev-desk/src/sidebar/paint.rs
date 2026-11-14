//! How a session's row in the sidebar looks. Runs on the prepare pool's
//! threads (and on the UI thread within a budget), so it only reads its
//! row and the shared text machinery.
//!
//! ```text
//!   o  Fix the flaky test in the sche...        <- status dot, title
//!      Working - alpha                    5m    <- state, machine, age
//! ```
//!
//! Children sit one indent deeper than their parent. The title is cut with
//! an ellipsis to the width that is left.

use std::sync::Arc;

use ev_draw::color::{Paint, Rgba};
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::instance::Instance;
use ev_draw::text::{ShapeCache, TextStyle};
use ev_live::SessionStatus;
use ev_ui::LINK;
use ev_ui::surface::{Prepare, PrepareCx, Prepared};

use super::model::{SidebarRow, age};
use crate::text::{ELLIPSIS, ellipsize, first_line, put, run};
use crate::theme::{Styles, size, slots};

const LEFT: f32 = 14.0;
const INDENT: f32 = 14.0;
const RIGHT: f32 = 12.0;
const DOT: f32 = 8.0;
const GAP: f32 = 9.0;
/// The deepest nesting that still indents.
const MAX_DEPTH: u8 = 6;

/// The palette slot of a status dot.
pub fn dot_slot(status: SessionStatus) -> u8 {
    match status {
        SessionStatus::Idle => slots::IDLE,
        SessionStatus::Running => slots::RUNNING,
        SessionStatus::Approval => slots::WAITING,
        SessionStatus::Question => slots::QUESTION,
        SessionStatus::Closed => slots::FAILED,
    }
}

/// The word of a status, the second line's lead.
pub fn status_word(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::Idle => "Idle",
        SessionStatus::Running => "Working",
        SessionStatus::Approval => "Approval",
        SessionStatus::Question => "Question",
        SessionStatus::Closed => "Closed",
    }
}

/// Prepares the sidebar's rows.
pub struct SidebarPrepare {
    /// The text styles.
    pub styles: Styles,
    /// Shaped text kept across rows.
    pub shapes: Arc<ShapeCache>,
}

impl SidebarPrepare {
    /// The status dot: filled, except for a closed session, which is a
    /// ring.
    fn dot(cx: &mut PrepareCx<'_>, row: &SidebarRow, x: f32) {
        let rect = Rect::new(x, 13.0, DOT, DOT);
        let paint = Paint::indexed(dot_slot(row.summary.status));
        let dot = if row.summary.status == SessionStatus::Closed {
            Instance::quad(rect, Paint::Literal(Rgba::TRANSPARENT))
                .radius(DOT / 2.0)
                .border(1.5, paint)
        } else {
            Instance::quad(rect, paint).radius(DOT / 2.0)
        };
        cx.builder.back(dot);
    }

    /// The title, cut to `room`.
    fn title(&self, cx: &mut PrepareCx<'_>, row: &SidebarRow, at: Point, room: f32) {
        let style = self.styles.title;
        let title = if row.summary.title.is_empty() {
            "Untitled"
        } else {
            &row.summary.title
        };
        let shown = ellipsize(&self.shapes, cx.shaper, title, style, room);
        put(cx, &self.shapes, (&shown, &[run(&shown, style)]), at, None);
    }

    /// The second line: the state in its color, the activity, the machine,
    /// and the age at the right edge.
    fn detail(&self, cx: &mut PrepareCx<'_>, row: &SidebarRow, x: f32, right: f32) {
        let y = 28.0;
        let mut when = String::with_capacity(4);
        age(row.now_ms, row.summary.updated_ms, &mut when);
        let small = self.styles.small;
        let when_w = self
            .shapes
            .shape(cx.shaper, &when, &[run(&when, self.styles.faint)])
            .width();
        put(
            cx,
            &self.shapes,
            (&when, &[run(&when, self.styles.faint)]),
            Point::new(right - when_w, y),
            None,
        );
        let word = status_word(row.summary.status);
        let word_style = TextStyle {
            paint: Paint::indexed(dot_slot(row.summary.status)),
            ..small
        };
        let word_w = self
            .shapes
            .shape(cx.shaper, word, &[run(word, word_style)])
            .width();
        put(
            cx,
            &self.shapes,
            (word, &[run(word, word_style)]),
            Point::new(x, y),
            None,
        );
        let mut rest = String::with_capacity(48);
        let activity = first_line(&row.summary.activity);
        if !activity.is_empty() {
            rest.push_str("  ");
            rest.push_str(activity);
        }
        if row.multi {
            rest.push_str(if rest.is_empty() { "  " } else { "  \u{b7}  " });
            rest.push_str(&row.summary.key.machine);
        }
        if rest.is_empty() {
            return;
        }
        let room = right - when_w - GAP - x - word_w;
        let shown = ellipsize(&self.shapes, cx.shaper, &rest, small, room);
        if shown.as_ref() != ELLIPSIS {
            put(
                cx,
                &self.shapes,
                (&shown, &[run(&shown, small)]),
                Point::new(x + word_w, y),
                None,
            );
        }
    }
}

impl Prepare for SidebarPrepare {
    type Row = SidebarRow;

    fn estimate(&self, _: &SidebarRow, _: f32) -> f32 {
        size::ROW
    }

    fn prepare(&self, row: &SidebarRow, cx: &mut PrepareCx<'_>) -> Prepared {
        let indent = INDENT * f32::from(row.summary.depth.min(MAX_DEPTH));
        let dot_x = LEFT + indent;
        let text_x = dot_x + DOT + GAP;
        let right = (cx.width - RIGHT).max(text_x + 20.0);
        // a hit region over the whole row gives the pointing hand
        cx.builder
            .hit(Rect::new(0.0, 0.0, cx.width, size::ROW), LINK);
        Self::dot(cx, row, dot_x);
        self.title(cx, row, Point::new(text_x, 8.0), right - text_x);
        self.detail(cx, row, text_x, right);
        let chunk = cx.builder.finish(Size::new(cx.width, size::ROW), cx.arena);
        Prepared {
            height: size::ROW,
            chunk,
        }
    }
}
