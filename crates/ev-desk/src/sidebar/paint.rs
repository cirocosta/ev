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

use super::model::{Mark, SidebarRow, age};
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

/// The word of a row's mark and the palette slot it reads in: what
/// waits, working, offline in faint ink, a new result in the accent.
pub fn mark_word(mark: Mark) -> Option<(&'static str, u8)> {
    Some(match mark {
        Mark::Approval => ("Approval", slots::WAITING),
        Mark::Question => ("Question", slots::QUESTION),
        Mark::Working => ("Working", slots::RUNNING),
        Mark::Offline => ("Offline", slots::FAINT),
        Mark::NewResult => ("New result", ev_ui::slot::ACCENT),
        Mark::Quiet => return None,
    })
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

    /// The title, cut to `room`: heavier while the row has a new result,
    /// faint while its machine is out of reach.
    fn title(&self, cx: &mut PrepareCx<'_>, row: &SidebarRow, at: Point, room: f32) {
        let style = if row.mark() == Mark::Offline {
            TextStyle {
                paint: Paint::indexed(slots::FAINT),
                ..self.styles.row_title
            }
        } else if row.unread {
            self.styles.title
        } else {
            self.styles.row_title
        };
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
        // a session that waits or runs says so; one that is idle says
        // nothing unless it has a new result, or its machine is gone
        let mark = row.mark();
        let (word, color) = mark_word(mark).unwrap_or((
            if row.summary.status == SessionStatus::Idle {
                ""
            } else {
                status_word(row.summary.status)
            },
            dot_slot(row.summary.status),
        ));
        let word_style = TextStyle {
            paint: Paint::indexed(color),
            ..small
        };
        let word_w = if word.is_empty() {
            0.0
        } else {
            let width = self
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
            width
        };
        // the activity and the machine follow the word, set off by space
        let lead = if word.is_empty() { "" } else { "  " };
        let mut rest = String::with_capacity(48);
        let activity = first_line(&row.summary.activity);
        if !activity.is_empty() {
            rest.push_str(lead);
            rest.push_str(activity);
        }
        if row.multi {
            rest.push_str(if rest.is_empty() { lead } else { "  \u{b7}  " });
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
