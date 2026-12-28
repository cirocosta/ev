//! An activity group's header.
//!
//! The outer activity summary leads with a chevron. Inside it, a commentary
//! reads as prose with a plain call count and chevron on the trailing edge.
//! The whole header is a fold target in either layout.

use ev_draw::geom::{Point, Rect};
use ev_draw::text::Align as TextAlign;
use ev_live::row::GroupHead;
use ev_ui::slot;

use super::tool::right_side;
use super::{Canvas, LABEL, LEVEL, LINE, fmt, tint};
use crate::feed::hit::Hit;
use crate::icons::Icon;
use crate::theme::{slots, space};

const PAD: f32 = space::S2;
const HEIGHT: f32 = LINE + 2.0 * PAD;

pub(super) fn height(head: &GroupHead) -> f32 {
    if head.compact_on == head.compact_off {
        LINE
    } else {
        HEIGHT
    }
}

fn summary_title_room(width: f32) -> f32 {
    width - 2.0 * LEVEL - space::S8
}

fn failures(n: u32) -> String {
    match n {
        0 => String::new(),
        1 => "1 call failed".to_owned(),
        n => format!("{n} calls failed"),
    }
}

struct CommentaryTail {
    count: String,
    failure: String,
    title_room: f32,
}

fn commentary_tail(
    width: f32,
    calls: u32,
    failed: u32,
    running: bool,
    measure: impl Fn(&str) -> f32,
) -> CommentaryTail {
    let mut room = width - LEVEL - super::GUTTER_CHEVRON - space::S4;
    if running {
        room -= LEVEL;
    }
    if failed > 0 {
        room -= LEVEL;
    }
    // retain some prose before spending the rest of the row on metadata.
    let min_title = (width * 0.38).min(110.0);
    // the failure label already includes the total if every call failed.
    if calls == failed && failed > 0 {
        let failure = failures(failed);
        let extra = measure(&failure) + space::S8 - LEVEL;
        if extra + min_title <= room {
            return CommentaryTail {
                count: String::new(),
                failure,
                title_room: room - extra,
            };
        }
    }
    let mut count = if calls == 1 {
        "1 call".to_owned()
    } else {
        format!("{calls} calls")
    };
    if measure(&count) + space::S8 + min_title > room {
        count = calls.to_string();
    }
    if measure(&count) + space::S8 + min_title <= room {
        room -= measure(&count) + space::S8;
    } else {
        count.clear();
    }
    let mut failure = failures(failed);
    if !failure.is_empty() {
        let extra = measure(&failure) + space::S8 - LEVEL;
        if extra + min_title <= room {
            room -= extra;
        } else {
            failure.clear();
        }
    }
    CommentaryTail {
        count,
        failure,
        title_room: room.max(0.0),
    }
}

fn commentary(c: &mut Canvas, head: &GroupHead) -> f32 {
    let style = super::activity_text(&c.st, slot::TEXT);
    let left = c.left + LEVEL;
    c.gutter_kind(Icon::MessageSquareText, slots::FAINT, c.left, (0.0, LINE));
    let tail = commentary_tail(c.w, head.calls, head.failed, head.running, |s| {
        c.width(s, c.st.faint)
    });
    let at = Point::new(left, 0.0);
    let lead = c.row.commentary();
    let height = if let Some(block) = lead.filter(|_| c.row.open()) {
        super::text::inline(
            c,
            block,
            style,
            0..block.text.len(),
            at,
            tail.title_room.max(1.0),
            TextAlign::Start,
        )
    } else if c.row.open() && head.full_lead_intent {
        c.put(head.title(), style, at, Some(tail.title_room.max(1.0)))
    } else {
        let title = lead.map_or_else(|| head.title(), |block| &block.text);
        let label = c.fit(title, style, tail.title_room);
        c.label(&label, style, left, 0.0);
        LINE
    };

    let chevron = if c.row.open() {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    let mut edge = c.right() - super::GUTTER_CHEVRON;
    c.icon(
        chevron,
        Point::new(edge, (LINE - super::GUTTER_CHEVRON) / 2.0),
        super::GUTTER_CHEVRON,
        slots::FAINT,
    );
    edge -= space::S4;
    if !tail.count.is_empty() {
        edge -= c.label_right(&tail.count, tint(c.st.faint, slot::TEXT_DIM), edge, 0.0) + space::S8;
    }
    if head.running {
        edge -= LEVEL;
        c.gutter_kind(Icon::Loader, slot::TEXT_DIM, edge, (0.0, LINE));
    }
    if head.failed > 0 {
        if tail.failure.is_empty() {
            c.gutter_kind(Icon::CircleAlert, slots::FAILED, edge - LEVEL, (0.0, LINE));
        } else {
            c.label_right(&tail.failure, tint(c.st.faint, slots::FAILED), edge, 0.0);
        }
    }
    height
}

/// The group's header line: disclosure, label, status and tally, then
/// the failures, lines changed and time at the right. The state mark
/// follows the label to keep text on the feed's nesting grid.
pub fn group(c: &mut Canvas, head: &GroupHead) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let top = PAD;
    let bounds = |h| Rect::new(x - PAD, 0.0, right - x + 2.0 * PAD, h);
    if head.compact_on == head.compact_off {
        let height = commentary(c, head);
        c.hit(bounds(height), Hit::Fold);
        return height;
    }
    let height = HEIGHT;
    let bounds = bounds(height);
    let text = top + (LINE - LABEL) / 2.0;
    // one glyph in the gutter: the fold chevron
    c.gutter_chevron(c.row.open(), x, (top, LINE));
    let mut at = x + LEVEL;
    // disclosure, the primary label and the state survive at narrow widths.
    let title_style = super::activity_title(&st);
    let label = c.fit(head.title(), title_style, summary_title_room(c.w));
    at += c.label(&label, title_style, at, text) + space::S8;
    let failed = failures(head.failed);
    let timing = head.elapsed_ms.and_then(fmt::notable).unwrap_or_default();
    // reserve secondary summaries before painting either end of the line.
    // a failure remains visible in the icon when its count cannot fit.
    let mut room = right - at - LEVEL - space::S8;
    let failed_width = c.width(&failed, st.faint) + space::S12;
    let show_failed = !failed.is_empty() && failed_width <= room;
    if show_failed {
        room -= failed_width;
    }
    // the counts of each edit add up while the run goes on. once it is
    // over the turn's own list says what changed, each line once
    let (added, removed) = if head.running {
        (head.added, head.removed)
    } else {
        (0, 0)
    };
    let mut changes_width = 0.0;
    if added > 0 {
        changes_width += c.width(&format!("+{added}"), st.faint) + space::S12;
    }
    if removed > 0 {
        changes_width += c.width(&format!("-{removed}"), st.faint) + space::S4;
    }
    let show_changes = changes_width <= room;
    if show_changes {
        room -= changes_width;
    }
    let show_timing = c.width(&timing, st.faint) + space::S8 <= room;
    // the failures sit left of the lines changed here, unlike a call's
    // status, which is the last thing on its line
    let mut edge = right_side(
        c,
        ("", slots::FAINT),
        if show_timing { &timing } else { "" },
        if show_changes {
            (added, removed)
        } else {
            (0, 0)
        },
        (right, text),
    );
    if show_failed {
        edge -= c.label_right(&failed, tint(st.faint, slots::FAILED), edge, text) + space::S12;
    }
    let preview = head.preview.as_deref().filter(|hint| !hint.is_empty());
    // use one status slot. when the failure count cannot fit, keep its
    // ink even if the live call has no preview.
    let hidden_failure = head.failed > 0 && !show_failed;
    let preview_room = edge - at - space::S8 - if hidden_failure { LEVEL } else { 0.0 };
    let mark = if head.running && (preview.is_none() || preview_room <= 24.0) {
        let ink = if hidden_failure {
            slots::FAILED
        } else {
            slot::TEXT_DIM
        };
        Some((Icon::Loader, ink))
    } else if hidden_failure {
        Some((Icon::CircleAlert, slots::FAILED))
    } else {
        None
    };
    if let Some((icon, ink)) = mark {
        c.gutter_kind(icon, ink, at, (top, LINE));
        at += LEVEL;
    }
    let (words, style) = match (preview, head.running) {
        (Some(preview), true) => (preview, super::activity_path(&st)),
        _ => (
            head.tally.as_ref(),
            super::activity_text(&st, slot::TEXT_DIM),
        ),
    };
    let room = edge - at - space::S8;
    if room > 24.0 && !words.is_empty() {
        let shown = c.fit(words, style, room);
        c.label(&shown, style, at, text);
    }
    c.hit(bounds, Hit::Fold);
    HEIGHT
}
