//! How a session's row in the sidebar looks. Runs on the prepare pool's
//! threads (and on the UI thread within a budget), so it only reads its
//! row and the shared text machinery.
//!
//! ```text
//!   The nightly import job has started t   v 2   19h    <- title, fold, age
//!   Unassigned . local                       Question   <- project . machine, state
//! ```
//!
//! The row is 48 points tall ([`height::SESSION_ROW`]): 8 of padding, the
//! title's 18-point `ui` line, the 14-point `caption` line, 8 of padding.
//! Its text starts on the sidebar's text edge ([`side::TEXT`]) and ends as
//! far from the right; the age sits in a column of fixed width at the
//! right, and a branch's fold control in a fixed column left of it, so
//! neither floats with the title. The selected row's card and the hovered
//! row's are drawn over the chunk (see `page`), one chrome bleed outside
//! the text; a selected row sets its second line in the second ink, which
//! reads on the card where the faint one does not. Children sit one step
//! (16 points) deeper than their parent, with no guide: the indent carries
//! the branch.

use std::sync::{Arc, OnceLock};

use ev_draw::color::Paint;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::text::{ShapeCache, TextStyle};
use ev_ui::LINK;

use crate::icons::Icon;
use ev_ui::surface::{Prepare, PrepareCx, Prepared};

use super::model::{Fold, Mark, SidebarRow, age, display_title};
use crate::text::{baseline_offset, clip, put, run};
use crate::theme::{Styles, Type, height, icon, role, side, space};

/// How far a row's card is in from the sidebar's right edge.
pub const PAD: f32 = side::FILL;
/// How far each level of a branch moves a row in.
pub const STEP: f32 = side::STEP;
/// The padding inside the card, beside the text: the chrome bleed.
const INSET: f32 = side::TEXT - side::FILL;
/// The space between a line's parts, and between the title and the
/// columns at its right.
const GAP: f32 = space::S8;
/// The padding above the first line.
const TOP: f32 = space::S8;
/// The height of the title's line: the `ui` role.
const TITLE_LINE: f32 = Type::UI.line;
/// The deepest nesting that still indents.
const MAX_DEPTH: u8 = 6;
/// The height of a "View more" row: a list row.
pub const MORE_HEIGHT: f32 = height::LIST;
/// A session's row.
pub const ROW: f32 = height::SESSION_ROW;
/// The hit id of a row's fold control, apart from the row's own.
pub const FOLD: u64 = LINK | 1;
/// The side of the fold control's chevron.
const CHEVRON: f32 = icon::SMALL;
/// Between the chevron and the count.
const FOLD_GAP: f32 = space::S4;
/// What the row says when the session has no project.
pub const PROJECT: &str = "Unassigned";

/// How far in the row's card starts, for a row `depth` levels deep.
pub fn card_left(depth: u8, width: f32) -> f32 {
    // leave enough room for a short title even beside the fold and age
    let step = (12.0 + (width - 200.0) / f32::from(MAX_DEPTH)).clamp(12.0, STEP);
    side::FILL + step * f32::from(depth.min(MAX_DEPTH))
}

/// The state word of a row's mark and the palette slot it reads in: what
/// waits for the reader (an approval, a question, a new result) in the
/// accent, a failed turn in the danger ink, work in the second ink
/// (running has no hue), an unreachable machine faint, and nothing for a
/// row at rest.
pub fn mark_word(mark: Mark) -> Option<(&'static str, u8)> {
    Some(match mark {
        Mark::Approval => ("Approval", role::ACCENT),
        Mark::Question => ("Question", role::ACCENT),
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
    /// The widths of the age's and the fold's columns, measured once.
    columns: OnceLock<Columns>,
}

/// The fixed columns at the right of a row's first line, and where the
/// caption sits so its baseline is the title's.
#[derive(Copy, Clone)]
struct Columns {
    /// The widest age (`now`, `59m`, `12w`).
    age: f32,
    /// Minimum fold lane: the chevron, its gap and a two-digit count.
    fold: f32,
    /// The caption's top below the title's.
    caption_top: f32,
}

impl SidebarPrepare {
    /// A painter with `styles` that keeps shapes in `shapes`.
    pub fn new(styles: Styles, shapes: Arc<ShapeCache>) -> Self {
        Self {
            styles,
            shapes,
            columns: OnceLock::new(),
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

    fn columns(&self, cx: &PrepareCx<'_>) -> Columns {
        *self.columns.get_or_init(|| {
            let meta = self.styles.row_meta;
            let age = ["now", "00m", "00w"]
                .iter()
                .map(|t| self.width_of(cx, t, meta))
                .fold(0.0, f32::max);
            Columns {
                age: age.ceil(),
                fold: (CHEVRON + FOLD_GAP + self.width_of(cx, "00", meta)).ceil(),
                caption_top: baseline_offset(cx.shaper, &self.styles.ui, &meta),
            }
        })
    }

    /// The "View more (N)" row: the `label` role, centered in the row.
    fn more_line(&self, cx: &mut PrepareCx<'_>, more: &super::model::More, x: f32) {
        let style = self.styles.label;
        let top = (MORE_HEIGHT - style.line_height) / 2.0;
        self.text(cx, &more.label(), style, Point::new(x, top));
    }

    /// The first line: the title, cut at the fold's column (or the age's),
    /// the fold control, and the age right-aligned in its column, both on
    /// the title's baseline.
    fn title_line(&self, cx: &mut PrepareCx<'_>, row: &SidebarRow, x: f32, right: f32) -> bool {
        let styles = &self.styles;
        let columns = self.columns(cx);
        let untitled = row.summary.title.is_empty();
        let offline = row.mark() == Mark::Offline;
        let style = if untitled {
            TextStyle {
                paint: Paint::indexed(role::TEXT_3),
                ..styles.ui
            }
        } else if row.unread {
            styles.ui_medium
        } else {
            styles.ui
        };
        let title = display_title(&row.summary.title);
        let (style, meta) = (dimmed(style, offline), dimmed(self.meta(row), offline));
        let caption_top = TOP + columns.caption_top;
        let mut when = String::with_capacity(4);
        age(row.now_ms, row.summary.updated_ms, &mut when);
        let when_w = self.width_of(cx, &when, meta);
        self.text(cx, &when, meta, Point::new(right - when_w, caption_top));
        let age_left = right - columns.age;
        let mut room = age_left - GAP - x;
        let mut cue_on_detail = false;
        if row.fold != Fold::None {
            let count = row.descendants.to_string();
            let fold = columns
                .fold
                .max(CHEVRON + FOLD_GAP + self.width_of(cx, &count, meta).ceil());
            let left = age_left - GAP - fold;
            room = (left - GAP - x).max(0.0);
            if let Some(cue) = row.failure_cue() {
                let cue_style = dimmed(
                    TextStyle {
                        paint: Paint::indexed(role::TEXT_2),
                        ..meta
                    },
                    offline,
                );
                let cue_left = left - GAP - self.width_of(cx, &cue, cue_style);
                let title_room = cue_left - GAP - x;
                if title_room >= self.width_of(cx, title, style).min(32.0) {
                    self.text(cx, &cue, cue_style, Point::new(cue_left, caption_top));
                    room = title_room;
                } else {
                    cue_on_detail = true;
                }
            }
            // the control's hit area covers the row's height and a bleed
            // beside it
            cx.builder
                .hit(Rect::new(left - INSET, 0.0, fold + 2.0 * INSET, ROW), FOLD);
            let chevron = if row.fold == Fold::Folded {
                Icon::ChevronRight
            } else {
                Icon::ChevronDown
            };
            crate::icons::put(
                (&mut *cx.builder, cx.atlas, cx.scale),
                chevron,
                Point::new(left, TOP + (TITLE_LINE - CHEVRON) / 2.0),
                CHEVRON,
                role::TEXT_3,
            );
            self.text(
                cx,
                &count,
                meta,
                Point::new(left + CHEVRON + FOLD_GAP, caption_top),
            );
        }
        // the old rows clip a title without an ellipsis
        let shown = clip(&self.shapes, cx.shaper, title, style, room);
        self.text(cx, &shown, style, Point::new(x, TOP));
        cue_on_detail
    }

    /// The second line's ink: the faint one, and the second one on a row
    /// that sits on a card.
    fn meta(&self, row: &SidebarRow) -> TextStyle {
        if row.lit {
            TextStyle {
                paint: Paint::indexed(role::TEXT_2),
                ..self.styles.row_meta
            }
        } else {
            self.styles.row_meta
        }
    }

    /// The second line: the project and the machine, and the state word
    /// at the right edge.
    fn detail_line(
        &self,
        cx: &mut PrepareCx<'_>,
        row: &SidebarRow,
        x: f32,
        right: f32,
        cue_on_detail: bool,
    ) {
        let y = TOP + TITLE_LINE;
        let mark = row.mark();
        let offline = mark == Mark::Offline;
        let meta = dimmed(self.meta(row), offline);
        let mut edge = right;
        let own = row.own_mark();
        let extra = (mark != own && own == Mark::Failed).then_some(own);
        for (text, ink) in [Some(mark), extra]
            .into_iter()
            .flatten()
            .filter_map(mark_word)
        {
            let style = dimmed(
                TextStyle {
                    paint: Paint::indexed(ink),
                    ..meta
                },
                offline,
            );
            let left = edge - self.width_of(cx, text, style);
            self.text(cx, text, style, Point::new(left, y));
            edge = left - GAP;
        }
        if cue_on_detail && let Some(cue) = row.failure_cue() {
            let style = dimmed(
                TextStyle {
                    paint: Paint::indexed(role::TEXT_2),
                    ..meta
                },
                offline,
            );
            // Use the detail line before sacrificing the owning title.
            // Keep the full wording unless it would collide with the states.
            let available = edge - side::TEXT;
            let mut cue = cue;
            let mut width = self.width_of(cx, &cue, style);
            if width > available {
                cue = format!("{} failed", row.hidden.failed).into();
                width = self.width_of(cx, &cue, style);
            }
            if width > available && row.hidden.failed >= 1000 {
                cue = format!("{}k failed", row.hidden.failed / 1000).into();
                width = self.width_of(cx, &cue, style);
            }
            if width > available {
                cue = "… failed".into();
                width = self.width_of(cx, &cue, style);
            }
            if width <= available {
                let left = edge - width;
                self.text(cx, &cue, style, Point::new(left, y));
                edge = left - GAP;
            }
        }
        let project = match (&row.project_name, row.project_assigned) {
            (Some(name), _) => name.as_ref(),
            (None, true) => "Project unavailable",
            (None, false) => PROJECT,
        };
        let detail = format!("{project} \u{b7} {}", row.summary.key.machine);
        let room = (edge.min(right - GAP) - x).max(0.0);
        let shown = clip(&self.shapes, cx.shaper, &detail, meta, room);
        if !shown.is_empty() {
            self.text(cx, &shown, meta, Point::new(x, y));
        }
    }
}

impl Prepare for SidebarPrepare {
    type Row = SidebarRow;

    fn estimate(&self, row: &SidebarRow, _: f32) -> f32 {
        if row.more.is_some() { MORE_HEIGHT } else { ROW }
    }

    fn prepare(&self, row: &SidebarRow, cx: &mut PrepareCx<'_>) -> Prepared {
        let depth = row.depth.min(MAX_DEPTH);
        let x = card_left(depth, cx.width) + INSET;
        let right = (cx.width - PAD - INSET).max(x);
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
        cx.builder.hit(Rect::new(0.0, 0.0, cx.width, ROW), LINK);
        let cue_on_detail = self.title_line(cx, row, x, right);
        self.detail_line(cx, row, x, right, cue_on_detail);
        let chunk = cx.builder.finish(Size::new(cx.width, ROW), cx.arena);
        Prepared { height: ROW, chunk }
    }
}
