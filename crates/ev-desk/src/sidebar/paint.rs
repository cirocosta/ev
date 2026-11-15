//! How a session's row in the sidebar looks, as the old viewer draws it.
//! Runs on the prepare pool's threads (and on the UI thread within a
//! budget), so it only reads its row and the shared text machinery.
//!
//! ```text
//!   The nightly import job has started t   19h    <- title, age
//!   Unassigned . local                  Question   <- project . machine, state
//! ```
//!
//! The row is 53 points tall: 6 of padding, a 21-point line, 2 of gap, an
//! 18-point line, 6 of padding. The selected row's card and the hovered
//! row's are drawn over the chunk (see `page`), so selecting a row
//! prepares nothing again. Children sit one step (14 points) deeper than
//! their parent, beside one faint guide a level.

use std::sync::Arc;

use ev_draw::color::{Paint, PaletteIndex};
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::instance::Instance;
use ev_draw::text::{ShapeCache, TextStyle};
use ev_ui::LINK;

use crate::icons::Icon;
use ev_ui::surface::{Prepare, PrepareCx, Prepared};

use super::model::{Fold, Mark, SidebarRow, age};
use crate::text::{clip, put, run};
use crate::theme::{Styles, scale, size, slots};

/// How far a row's card is in from the sidebar's edges (old `SIDE_PAD`).
pub const PAD: f32 = size::SIDE_PAD;
/// How far each level of a branch moves a row in (old `STEP`).
pub const STEP: f32 = 14.0;
/// The padding inside the card.
const INSET: f32 = 8.0;
/// The space between a line's parts.
const GAP: f32 = 8.0;
/// The padding above the first line.
const TOP: f32 = 6.0;
/// The height of the title's line.
const TITLE_LINE: f32 = 21.0;
/// The space between the two lines.
const LINES: f32 = 2.0;
/// The deepest nesting that still indents.
const MAX_DEPTH: u8 = 6;
/// The height of a "View more" row (the old `ROW_HEIGHT`).
pub const MORE_HEIGHT: f32 = 32.0;
/// The hit id of a row's fold control, apart from the row's own.
pub const FOLD: u64 = LINK | 1;
/// The side of the fold control's chevron.
const CHEVRON: f32 = 11.0;
/// The padding at each side of the fold control's content.
const FOLD_PAD: f32 = 4.0;
/// The space between the title and the fold control (old `ml_2`).
const FOLD_GAP: f32 = 8.0;
/// What the row says of the project: the directory carries none yet.
pub const PROJECT: &str = "Unassigned";

/// How far in the row's card starts, for a row `depth` levels deep.
pub fn card_left(depth: u8) -> f32 {
    PAD + STEP * f32::from(depth.min(MAX_DEPTH))
}

/// The state word of a row's mark and the palette slot it reads in, as
/// the old viewer says it: an approval in the accent, a question in the
/// attention blue, a new result in the accent, a failed turn in red, work in the muted ink, an
/// unreachable machine faint, and nothing for a row at rest.
pub fn mark_word(mark: Mark) -> Option<(&'static str, u8)> {
    Some(match mark {
        Mark::Approval => ("Approval", ev_ui::slot::ACCENT),
        Mark::Question => ("Question", slots::QUESTION),
        Mark::Working => ("Working", ev_ui::slot::TEXT_DIM),
        Mark::Offline => ("Offline", slots::FAINT),
        Mark::NewResult => ("New result", ev_ui::slot::ACCENT),
        Mark::Failed => ("Failed", slots::FAILED),
        Mark::Quiet => return None,
    })
}

/// `style` at the old viewer's 0.55 opacity for a row whose machine is out
/// of reach.
fn dimmed(style: TextStyle, offline: bool) -> TextStyle {
    match style.paint {
        Paint::Indexed { index, .. } if offline => TextStyle {
            paint: Paint::Indexed { index, alpha: 140 },
            ..style
        },
        _ => style,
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
    fn width_of(&self, cx: &PrepareCx<'_>, text: &str, style: TextStyle) -> f32 {
        self.shapes
            .shape(cx.shaper, text, &[run(text, style)])
            .width()
    }

    fn text(&self, cx: &mut PrepareCx<'_>, text: &str, style: TextStyle, at: Point) {
        put(cx, &self.shapes, (text, &[run(text, style)]), at, None);
    }

    /// The first line: the title, cut to what the age leaves, and the age
    /// at the right edge.
    /// The "View more (N)" row: faint 12-point text, 8 in from the card.
    fn more_line(&self, cx: &mut PrepareCx<'_>, more: &super::model::More, x: f32) {
        let style = TextStyle {
            size: 12.0,
            line_height: scale::line(12.0),
            ..self.styles.row_meta
        };
        let top = (MORE_HEIGHT - scale::line(12.0)) / 2.0;
        self.text(cx, &more.label(), style, Point::new(x, top));
    }

    fn title_line(&self, cx: &mut PrepareCx<'_>, row: &SidebarRow, x: f32, right: f32) {
        let styles = &self.styles;
        let untitled = row.summary.title.is_empty();
        let offline = row.mark() == Mark::Offline;
        let style = if untitled {
            TextStyle {
                paint: Paint::indexed(slots::FAINT),
                ..styles.row_title
            }
        } else if row.unread {
            styles.row_title_new
        } else {
            styles.row_title
        };
        let title = if untitled {
            "No input yet"
        } else {
            &row.summary.title
        };
        let (style, meta) = (dimmed(style, offline), dimmed(styles.row_meta, offline));
        let mut when = String::with_capacity(4);
        age(row.now_ms, row.summary.updated_ms, &mut when);
        let when_w = self.width_of(cx, &when, meta);
        // the age's line is centered in the title's
        let meta_top = TOP + (TITLE_LINE - scale::line(11.0)) / 2.0;
        self.text(cx, &when, meta, Point::new(right - when_w, meta_top));
        let mut room = right - when_w - GAP - x;
        // the toggle keeps its width: the title is what a narrow row loses
        let count_style = TextStyle {
            size: 12.0,
            line_height: scale::line(12.0),
            ..styles.row_meta
        };
        let fold = (row.fold != Fold::None).then(|| {
            let count = row.descendants.to_string();
            let width = 2.0 * FOLD_PAD + CHEVRON + 2.0 + self.width_of(cx, &count, count_style);
            room = (room - width - FOLD_GAP).max(0.0);
            (count, width)
        });
        // the old rows clip a title without an ellipsis
        let shown = clip(&self.shapes, cx.shaper, title, style, room);
        self.text(cx, &shown, style, Point::new(x, TOP));
        if let Some((count, width)) = fold {
            let left = x + self.width_of(cx, &shown, style) + FOLD_GAP;
            cx.builder
                .hit(Rect::new(left, TOP, width, TITLE_LINE), FOLD);
            let chevron = if row.fold == Fold::Folded {
                Icon::ChevronRight
            } else {
                Icon::ChevronDown
            };
            crate::icons::put(
                (&mut *cx.builder, cx.atlas, cx.scale),
                chevron,
                Point::new(left + FOLD_PAD, TOP + (TITLE_LINE - CHEVRON) / 2.0),
                CHEVRON,
                slots::FAINT,
            );
            let at = Point::new(
                left + FOLD_PAD + CHEVRON + 2.0,
                TOP + (TITLE_LINE - scale::line(12.0)) / 2.0,
            );
            self.text(cx, &count, count_style, at);
        }
    }

    /// The second line: the project and the machine, and the state word
    /// at the right edge.
    fn detail_line(&self, cx: &mut PrepareCx<'_>, row: &SidebarRow, x: f32, right: f32) {
        let y = TOP + TITLE_LINE + LINES;
        let offline = row.mark() == Mark::Offline;
        let meta = dimmed(self.styles.row_meta, offline);
        let word_w = mark_word(row.mark()).map_or(0.0, |(text, ink)| {
            let style = dimmed(
                TextStyle {
                    paint: Paint::indexed(ink),
                    ..meta
                },
                offline,
            );
            let width = self.width_of(cx, text, style);
            self.text(cx, text, style, Point::new(right - width, y));
            width
        });
        let detail = format!("{PROJECT} \u{b7} {}", row.summary.key.machine);
        // the gap before the state word is there even when it is empty
        let room = right - word_w - GAP - x;
        let shown = clip(&self.shapes, cx.shaper, &detail, meta, room);
        if !shown.is_empty() {
            self.text(cx, &shown, meta, Point::new(x, y));
        }
    }
}

impl Prepare for SidebarPrepare {
    type Row = SidebarRow;

    fn estimate(&self, row: &SidebarRow, _: f32) -> f32 {
        if row.more.is_some() {
            MORE_HEIGHT
        } else {
            size::ROW
        }
    }

    fn prepare(&self, row: &SidebarRow, cx: &mut PrepareCx<'_>) -> Prepared {
        let depth = row.depth.min(MAX_DEPTH);
        let left = card_left(depth);
        let x = left + INSET;
        let right = (cx.width - PAD - INSET).max(x + 20.0);
        if let Some(more) = &row.more {
            cx.builder
                .hit(Rect::new(0.0, 0.0, cx.width, MORE_HEIGHT), LINK);
            self.more_line(cx, more, x);
            let chunk = cx
                .builder
                .finish(Size::new(cx.width, MORE_HEIGHT), cx.arena);
            return Prepared {
                height: MORE_HEIGHT,
                chunk,
            };
        }
        // a hit region over the whole row gives the pointing hand
        cx.builder
            .hit(Rect::new(0.0, 0.0, cx.width, size::ROW), LINK);
        // one faint guide a level, beside the branch's rows
        let guide = Paint::Indexed {
            index: PaletteIndex(slots::FAINT),
            alpha: 89,
        };
        for level in 0..depth {
            let at = PAD + (f32::from(level) + 0.5) * STEP;
            cx.builder
                .back(Instance::quad(Rect::new(at, 0.0, 1.0, size::ROW), guide));
        }
        self.title_line(cx, row, x, right);
        self.detail_line(cx, row, x, right);
        let chunk = cx.builder.finish(Size::new(cx.width, size::ROW), cx.arena);
        Prepared {
            height: size::ROW,
            chunk,
        }
    }
}
