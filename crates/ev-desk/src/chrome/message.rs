//! The controls that appear beside a message while the pointer is on it:
//! Copy, Fork and, for recorded answers, Transcript. They never cover a message's
//! text: outside the column's right edge when the window has room for
//! them, else in the 16 points above the message's first line, aligned
//! to the column's right edge. A message's rows know nothing of them.
//!
//! Fork starts a conversation from the message, as `/fork` does from the
//! latest one: after an answer, or after a prompt's turn. A prompt
//! also carries its turn's actions, since an open turn has no header:
//! Context opens what the model received, and Collapse folds the turn to
//! its line. Both work while the turn runs.

use ev_draw::color::Paint;
use ev_draw::geom::{Point, Rect};
use ev_ui::{Align, Anchor, Edges, Id, Role, Style, Ui};

use crate::chrome::controls::{IconButton, icon_button};
use crate::icons::{FloatMarks, Icon};
use crate::theme::{Styles, radius, slots, space};

/// The id of the floating controls.
const CONTROLS: &str = "message-controls";
/// The id of the floating line under a delegated message.
const DELEGATED: &str = "message-delegated";
const SEE_SENT: &str = "See what was sent";

fn copy_id(head: u64) -> Id {
    Id::new("copy").with(head)
}

/// Activation of the copy button for the message on screen.
pub fn copy_order(ui: &Ui, head: u64) -> Option<usize> {
    ui.last_click_order(full_copy_id(ui, head))
}

fn fork_id(head: u64) -> Id {
    Id::new("fork").with(head)
}

/// Activation of the fork button for the message on screen.
pub fn fork_clicked(ui: &Ui, head: u64) -> bool {
    ui.last_click_order(Id::within(ui.scoped(Id::new(CONTROLS)), fork_id(head)))
        .is_some()
}

/// Activation of the Transcript button for the message on screen.
pub fn transcript_clicked(ui: &Ui, id: Id) -> bool {
    ui.last_click_order(Id::within(ui.scoped(Id::new(CONTROLS)), id))
        .is_some()
}

/// What a prompt's turn actions asked for.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TurnAct {
    Context,
    Collapse,
}

/// Activation of a prompt's turn actions on screen, the latest one.
pub fn turn_act(ui: &Ui, head: u64) -> Option<TurnAct> {
    let scope = ui.scoped(Id::new(CONTROLS));
    let sent = Id::within(ui.scoped(Id::new(DELEGATED)), Id::new("sent").with(head));
    let prompt = ui
        .last_click_order(Id::within(scope, Id::new("prompt").with(head)))
        .max(ui.last_click_order(sent));
    let collapse = ui.last_click_order(Id::within(scope, Id::new("collapse").with(head)));
    match (prompt, collapse) {
        (Some(p), Some(c)) if c > p => Some(TurnAct::Collapse),
        (Some(_), _) => Some(TurnAct::Context),
        (None, Some(_)) => Some(TurnAct::Collapse),
        (None, None) => None,
    }
}

fn full_copy_id(ui: &Ui, head: u64) -> Id {
    Id::within(ui.scoped(Id::new(CONTROLS)), copy_id(head))
}

pub fn copy_focused(ui: &Ui, head: u64) -> bool {
    ui.focus_visible() && ui.focused() == Some(full_copy_id(ui, head))
}

/// Whether the pointer is on the controls of the frame on screen: the
/// message stays hovered while the pointer moves from it to them.
pub fn pointer_on(ui: &Ui) -> bool {
    [CONTROLS, DELEGATED].into_iter().any(|float| {
        ui.rect(Id::new(float))
            .zip(ui.input().pointer)
            .is_some_and(|(rect, at): (Rect, Point)| rect.contains(at))
    })
}

/// The line under a message that Live Voice handed to the main thread. It
/// takes no room from the feed: `bottom` is where the message ends and
/// the gap to the next row begins, `right` the column's right edge.
pub fn delegated(ui: &mut Ui, styles: &Styles, feed: Id, (right, bottom): (f32, f32), head: u64) {
    let Some(area) = ui.rect(feed) else {
        return;
    };
    if bottom < area.y {
        return;
    }
    let corner = Anchor::Inside {
        id: feed,
        x: Align::End,
        y: Align::Start,
        offset: Point::new(right - (area.x + area.w), bottom - area.y),
    };
    // starts at the message's edge, so the pointer crosses no other row
    let look = Style::row()
        .padding(Edges {
            top: space::S4,
            ..Edges::xy(14.0, 0.0)
        })
        .gap(space::S4);
    ui.floating_control(Id::new(DELEGATED), corner, feed, &look, |ui| {
        ui.label(
            Id::new("from"),
            "Delegated from Live voice \u{b7}",
            &styles.small,
            false,
        );
        ui.clickable(
            Id::new("sent").with(head),
            Role::Button,
            SEE_SENT,
            &Style::row(),
            |ui, _| {
                let link = styles.small.with_paint(Paint::indexed(slots::LINK));
                ui.label(Id::new("l"), SEE_SENT, &link, false);
            },
        );
    });
}

// the narrower fallback fits the reserved 16-point gap above a message
const ACTION: IconButton = IconButton {
    size: (space::S24, space::S16),
    ..IconButton::INLINE
};
/// The width of `n` buttons in their row.
fn width(n: f32) -> f32 {
    n * ACTION.size.0 + (n + 1.0) * space::S2
}
/// The air between the column's edge and the controls beside it.
const AIR: f32 = space::S8;

/// Where the controls float: `top` is the window y of the message's top,
/// where its gap above begins (or the feed's, while the message is
/// scrolled under it) and `right` the window x of the column's right
/// edge; `feed` is the node that clips them.
pub fn controls(
    ui: &mut Ui,
    marks: &mut FloatMarks,
    feed: Id,
    (right, top): (f32, f32),
    (head, history): (u64, bool),
    answer: bool,
    transcript: Option<Id>,
) {
    let t = ui.theme();
    let (raised, border) = (t.raised, t.border);
    let Some(area) = ui.rect(feed) else {
        return;
    };
    let room = area.x + area.w - right;
    let actions = match (answer, transcript.is_some()) {
        _ if history => 1.0,
        (true, true) => 3.0,
        (true, false) => 2.0,
        (false, _) => 4.0,
    };
    let in_gutter = room >= width(actions) + 2.0 * AIR;
    if !in_gutter && top < area.y {
        return;
    }
    let corner = if in_gutter {
        // outside the column, level with the message's first line
        Anchor::Inside {
            id: feed,
            x: Align::Start,
            y: Align::Start,
            offset: Point::new(right + AIR - area.x, (top - area.y).max(0.0)),
        }
    } else {
        Anchor::Inside {
            id: feed,
            x: Align::End,
            y: Align::Start,
            offset: Point::new(right - (area.x + area.w), top - area.y),
        }
    };
    let style = Style::row()
        .padding(Edges::xy(space::S2, 0.0))
        .gap(space::S2)
        .radius(radius::CONTROL)
        .fill(raised)
        .border(1.0, border)
        .align(Align::Center, Align::Center);
    let float = Id::new(CONTROLS);
    let full = ui.scoped(float);
    ui.floating_control(float, corner, feed, &style, |ui| {
        icon_button(
            ui,
            marks.marks(),
            copy_id(head),
            if answer {
                "Copy answer"
            } else {
                "Copy message"
            },
            Icon::Copy,
            ACTION,
        );
        if history {
            return;
        }
        icon_button(
            ui,
            marks.marks(),
            fork_id(head),
            if answer {
                "Fork from this answer"
            } else {
                "Fork from this turn"
            },
            Icon::GitFork,
            ACTION,
        );
        if let Some(id) = transcript {
            icon_button(
                ui,
                marks.marks(),
                id,
                "Show answer in Transcript",
                Icon::FileText,
                ACTION,
            );
        }
        if !answer {
            icon_button(
                ui,
                marks.marks(),
                Id::new("prompt").with(head),
                "Context",
                Icon::MessageSquareText,
                ACTION,
            );
            icon_button(
                ui,
                marks.marks(),
                Id::new("collapse").with(head),
                "Collapse turn",
                Icon::ChevronUp,
                ACTION,
            );
        }
    });
    marks.seal(full);
}
