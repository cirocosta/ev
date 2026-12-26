//! Quiet rows: notes of the system, the workspace
//! line before the first turn, and a thinking segment's head.

use std::fmt::Write as _;

use ev_draw::geom::{Point, Rect};
use ev_live::row::{
    NoteKind, NoteRow, SetupLine, SetupState, SourcesLine, ThinkingHead, ThinkingState,
};
use ev_protocol::WorkInput;
use ev_ui::surface::{Prepare, RowList, Surface};
use ev_ui::{Align, Anchor, Id, Style, Ui, slot};

use super::{Canvas, LABEL, LEVEL, fmt, lined, lines_guess, tint};
use crate::chrome::start::button;
use crate::feed::hit::Hit;
use crate::feed::model::FeedRow;
use crate::icons::Icon;
use crate::theme::{Styles, height, slots, space};

/// The workspace line's height.
pub const ESTIMATE_SETUP: f32 = LABEL;
/// The height of a head line (a thinking segment).
pub const HEAD: f32 = LABEL;

pub fn estimate_note(row: &FeedRow, n: &NoteRow, width: f32) -> f32 {
    if n.kind == NoteKind::Compact {
        return LABEL;
    }
    if matches!(n.kind, NoteKind::Automatic(_)) {
        return HEAD;
    }
    if n.kind == NoteKind::Mail {
        return if row.open() && !n.detail.is_empty() {
            HEAD + space::S4 + lines_guess(&n.detail, width - LEVEL, 6.4) * 16.0
        } else {
            HEAD
        };
    }
    let detail = if n.detail.is_empty() {
        0.0
    } else {
        lines_guess(&n.detail, width - LEVEL, 6.4) * 16.0 + 4.0
    };
    lines_guess(&n.text, width - LEVEL, 6.4) * 16.0 + detail
}

/// A note: what the system did, in small ink, with its detail under it.
pub fn note(c: &mut Canvas, n: &NoteRow) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let (glyph, text_style) = match n.kind {
        NoteKind::Close | NoteKind::Mode | NoteKind::Compact => return rule_note(c, &n.text, None),
        NoteKind::Voice => return rule_note(c, &n.text, Some(Icon::Waveform)),
        NoteKind::Automatic(from) => return automatic(c, n, from),
        NoteKind::Error => ("\u{26A0}", st.error),
        NoteKind::Mail => return mail(c, n),
        NoteKind::Fork => ("\u{2442}", st.small),
        NoteKind::CompactRequested => ("\u{2193}", st.small),
        NoteKind::Discard => ("\u{2715}", st.small),
        NoteKind::Diagram | NoteKind::FileEdit => ("\u{2022}", st.small),
    };
    let top = 0.0;
    // a file edit's counts sit at the right as a tool call's do
    let counts = n.lines != (0, 0);
    let w = if counts { w - 90.0 } else { w };
    let glyph_color = if n.kind == NoteKind::Error {
        slots::FAILED
    } else {
        slots::FAINT
    };
    c.label(glyph, tint(st.small, glyph_color), x, top);
    let mut y = top
        + c.put(
            &n.text,
            text_style,
            Point::new(x + LEVEL, top),
            Some(w - LEVEL),
        );
    if counts {
        super::tool::right_side(c, ("", 0), "", n.lines, (c.right(), top));
    }
    if !n.detail.is_empty() {
        y += 4.0;
        y += c.put(
            &n.detail,
            st.small,
            Point::new(x + LEVEL, y),
            Some(w - LEVEL),
        );
    }
    y
}

/// A one-line mail heading, with the body disclosed on demand.
fn mail(c: &mut Canvas, n: &NoteRow) -> f32 {
    let st = c.st;
    let x = c.left;
    let at = x + LEVEL;
    let style = super::activity_text(&st, slot::TEXT_DIM);
    let reserve = if c.row.foldable() { LEVEL } else { 0.0 };
    let title = c.fit(&n.text, style, c.right() - at - reserve);
    c.label("\u{2709}", tint(st.small, slots::FAINT), x, 0.0);
    let end = at + c.label(&title, style, at, 0.0);
    if c.row.foldable() {
        c.gutter_chevron(c.row.open(), end, (0.0, HEAD));
        c.hit(
            Rect::new(x - 4.0, -2.0, end + LEVEL + 4.0 - x, HEAD + 4.0),
            Hit::Fold,
        );
    }
    if c.row.open() && !n.detail.is_empty() {
        let top = HEAD + space::S4;
        return top
            + c.put(
                &n.detail,
                st.small,
                Point::new(at, top),
                Some(c.right() - at),
            );
    }
    HEAD
}

/// An input nobody typed just then: what it is and, while closed, how its
/// text starts.
fn automatic(c: &mut Canvas, n: &NoteRow, from: WorkInput) -> f32 {
    let st = c.st;
    let x = c.left;
    let icon = match from {
        WorkInput::Schedule => Icon::Clock,
        WorkInput::Plan => Icon::Check,
        WorkInput::Goal | WorkInput::Other => Icon::RotateCw,
    };
    c.gutter_kind(icon, slots::FAINT, x, (0.0, HEAD));
    let at = x + LEVEL;
    let mut end = at + c.label(&n.text, super::activity_text(&st, slot::TEXT_DIM), at, 0.0);
    if !c.row.open() && !n.detail.is_empty() {
        let style = tint(st.small, slots::FAINT);
        let start = format!(" \u{b7} {}", n.detail);
        let shown = c.fit(&start, style, c.right() - LEVEL - end);
        end += c.label(&shown, style, end, 0.0);
    }
    c.gutter_chevron(c.row.open(), end, (0.0, HEAD));
    c.hit(
        Rect::new(x - 4.0, -2.0, end + LEVEL + 4.0 - x, HEAD + 4.0),
        Hit::Fold,
    );
    HEAD
}

/// The old viewer's `rule_note`: quiet text set into a hairline across
/// the column, a 24 point stub of the rule before it and the rest after,
/// 8 points of air around the words, after what `icon` marks them with.
fn rule_note(c: &mut Canvas, text: &str, icon: Option<Icon>) -> f32 {
    const STUB: f32 = 16.0;
    const AIR: f32 = 8.0;
    const MARK: f32 = 12.0;
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let top = 0.0;
    let middle = (top + LABEL / 2.0 - 0.5).floor();
    c.rule(x, middle, STUB);
    let mut at = x + STUB + AIR;
    if let Some(icon) = icon {
        let mark = Point::new(at, top + (LABEL - MARK) / 2.0);
        c.icon(icon, mark, MARK, slots::FAINT);
        at += MARK + AIR;
    }
    let after = at + c.label(text, st.small, at, top) + AIR;
    c.rule(after, middle, right - after);
    top + LABEL
}

/// Between the lines of a failure and its actions.
const SETUP_GAP: f32 = space::S8;

/// The region a failed line keeps for its actions: the window's controls
/// float over it, so the keyboard reaches them.
const ACTIONS: u64 = 2;

/// What a failed workspace line offers, over the room its row paints.
#[derive(Default)]
pub(crate) struct SetupActions(Option<Rect>);

impl SetupActions {
    /// Takes the room from the rows just painted, never from a height that
    /// was estimated: the actions would show for a frame somewhere else.
    /// Returns whether it changed.
    pub(crate) fn track<L: RowList, P: Prepare<Row = L::Row>>(
        &mut self,
        surface: &Surface<L, P>,
    ) -> bool {
        let area = surface.shown_viewport();
        let room = surface.shown_rows().find_map(|shown| {
            let local = shown.chunk?.hit_rect(ACTIONS)?;
            let (x, y) = (shown.rect.x + local.x, shown.rect.y + local.y);
            let inside = y >= area.y && y + local.h <= area.y + area.h;
            inside.then(|| Rect::new(x, y, local.w, local.h))
        });
        std::mem::replace(&mut self.0, room) != room
    }

    /// Declares the actions. `edit`: the sources may be changed.
    pub(crate) fn declare(
        &self,
        ui: &mut Ui,
        styles: &Styles,
        feed: Id,
        edit: bool,
    ) -> Option<SetupAct> {
        let (room, area) = (self.0?, ui.rect(feed)?);
        let anchor = Anchor::Inside {
            id: feed,
            x: Align::Start,
            y: Align::Start,
            offset: Point::new(room.x - area.x, room.y - area.y),
        };
        let mut act = None;
        let line = Style::row().gap(SETUP_GAP);
        ui.floating_control(Id::new("setup-actions"), anchor, feed, &line, |ui| {
            if button(ui, styles, Id::new("retry"), "Retry", true) {
                act = Some(SetupAct::Retry);
            }
            if edit && button(ui, styles, Id::new("edit-sources"), "Edit sources", false) {
                act = Some(SetupAct::Edit);
            }
        });
        act
    }
}

/// What the reader chose on a failed workspace line.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum SetupAct {
    Retry,
    Edit,
}

/// The workspace line's height, whole for a failure or an open line.
pub fn estimate_setup(row: &FeedRow, s: &SetupLine, width: f32) -> f32 {
    let Some(sources) = &s.sources else {
        return ESTIMATE_SETUP;
    };
    let more = match (s.state, &s.error) {
        (SetupState::Failed, error) => {
            let error = error.as_deref().unwrap_or_default();
            lines_guess(error, width, 6.4) * LABEL + 2.0 * SETUP_GAP + height::CONTROL
        }
        (SetupState::Ready, _) if row.open() => lines_guess(&sources.detail, width, 7.2) * LABEL,
        _ => 0.0,
    };
    LABEL + more
}

/// What the sources of a session come to: the step under way and how long
/// it has taken, what the session works on, or why it cannot yet.
fn sources(c: &mut Canvas, s: &SetupLine, line: &SourcesLine) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    match s.state {
        SetupState::Pending => {
            // the server's clock began it: one ahead of this machine's
            // reads as no time yet
            let since = chrono::Utc::now().signed_duration_since(line.since);
            let secs = u64::try_from(since.num_seconds()).unwrap_or(0);
            // a step that is over at once shows no clock
            let time = if secs == 0 {
                String::new()
            } else {
                format!(" \u{b7} {}", fmt::seconds(secs))
            };
            let room = c.width(&time, st.small);
            let shown = c.fit(&line.text, st.small, w - room);
            let end = x + c.label(&shown, st.small, x, 0.0);
            c.label(&time, tint(st.small, slots::FAINT), end, 0.0);
            LABEL
        }
        SetupState::Ready => {
            let shown = c.fit(&line.text, st.small, w - LEVEL);
            let end = c.label(&shown, st.small, x, 0.0);
            if !c.row.foldable() {
                return LABEL;
            }
            c.gutter_chevron(c.row.open(), x + end, (0.0, LABEL));
            c.hit(
                Rect::new(x - 4.0, -2.0, end + LEVEL + 4.0, LABEL + 4.0),
                Hit::Fold,
            );
            if !c.row.open() {
                return LABEL;
            }
            let ink = lined(st.mono_small, LABEL);
            LABEL + c.put(&line.detail, ink, Point::new(x, LABEL), Some(w))
        }
        SetupState::Failed => {
            let shown = c.fit(&line.text, st.error, w);
            c.label(&shown, st.error, x, 0.0);
            let mut y = LABEL;
            if let Some(error) = s.error.as_deref().filter(|e| !e.is_empty()) {
                y += c.put(error, lined(st.small, LABEL), Point::new(x, y), Some(w));
            }
            y += SETUP_GAP;
            let room = Rect::new(x, y, w, height::CONTROL);
            c.cx.builder.hit(room, ACTIONS);
            y + height::CONTROL + SETUP_GAP
        }
    }
}

/// The workspace line before the first turn.
pub fn setup(c: &mut Canvas, s: &SetupLine) -> f32 {
    if let Some(line) = &s.sources {
        return sources(c, s, line);
    }
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let (text, style) = match s.state {
        SetupState::Pending => ("Preparing workspace\u{2026}".to_owned(), st.small),
        SetupState::Failed => {
            let why = s.error.as_deref().unwrap_or("workspace failed");
            (format!("Workspace failed: {why}"), st.error)
        }
        SetupState::Ready => {
            let mut line = format!("Working in {}", s.cwd);
            if !s.repository.is_empty() {
                let _ = write!(line, " \u{b7} {}", s.repository);
            }
            if !s.branch.is_empty() {
                let _ = write!(line, " @ {}", s.branch);
            }
            (line, st.small)
        }
    };
    let shown = c.fit(&text, style, w);
    c.label(&shown, style, x, 0.0);
    ESTIMATE_SETUP
}

/// A thinking segment's head and, while folded, its recorded summary preview.
pub fn thinking(c: &mut Canvas, t: &ThinkingHead) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let foldable = c.row.foldable();
    let ink = if t.state == ThinkingState::Live {
        slot::TEXT_DIM
    } else {
        slots::FAINT
    };
    c.gutter_kind(Icon::Brain, ink, x, (0.0, HEAD));
    let at = x + LEVEL;
    let muted = super::activity_text(&st, slot::TEXT_DIM);
    let label = c.fit(&t.label, muted, c.right() - at);
    let meta_at = at + c.width(&label, muted) + space::S8;
    let limit = "(capture limit reached)";
    let limit_width = if t.truncated {
        c.width(limit, st.small)
    } else {
        0.0
    };
    let show_limit = t.truncated && limit_width <= c.right() - meta_at;
    let preview_at = meta_at
        + if show_limit {
            limit_width + space::S8
        } else {
            0.0
        };
    let preview = t
        .preview
        .as_deref()
        .filter(|_| foldable && !c.row.open())
        .and_then(|text| {
            let room = c.right() - preview_at;
            // Measure the complete run first: quote advances can depend on
            // their neighbors. The fitted result must also fit as one run.
            let full = format!("\u{201c}{text}\u{201d}");
            if c.width(&full, muted) <= room {
                return Some(full);
            }
            let snippet = c.fit(text, muted, room - c.width("\u{201c}\u{201d}", muted));
            if snippet.is_empty() || snippet == "\u{2026}" {
                return None;
            }
            let quoted = format!("\u{201c}{snippet}\u{201d}");
            (c.width(&quoted, muted) <= room).then_some(quoted)
        });
    let style = if t.state == ThinkingState::Live || preview.is_some() {
        tint(muted, slot::TEXT)
    } else {
        muted
    };
    c.label(&label, style, at, 0.0);
    if show_limit {
        c.label(limit, st.small, meta_at, 0.0);
    }
    if let Some(preview) = preview {
        c.label(&preview, muted, preview_at, 0.0);
    }
    if foldable {
        c.hit(Rect::new(x - 4.0, -2.0, w + 8.0, HEAD + 4.0), Hit::Fold);
    }
    HEAD
}
