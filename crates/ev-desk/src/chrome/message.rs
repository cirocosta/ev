//! The controls that appear beside a message while the pointer is on it:
//! copy, and fork. They float over the feed and never cover a message's
//! text: outside the column's right edge when the window has room for
//! them, else in the 16 points above the message's first line, aligned
//! to the column's right edge. A message's rows know nothing of them.
//!
//! Fork starts a conversation from the message; forks do not exist in
//! ev-desk yet, so its control is shown and cannot be clicked.

use ev_draw::geom::{Point, Rect};
use ev_ui::{Align, Anchor, Edges, Id, Role, Style, Ui};

/// What the user did in the controls.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Copy was clicked.
    pub copy: bool,
}

/// The id of the floating controls.
const CONTROLS: &str = "message-controls";

/// Whether the pointer is on the controls of the frame on screen: the
/// message stays hovered while the pointer moves from it to them.
pub fn pointer_on(ui: &Ui) -> bool {
    ui.rect(Id::new(CONTROLS))
        .zip(ui.input().pointer)
        .is_some_and(|(rect, at): (Rect, Point)| rect.contains(at))
}

/// The controls' height: a 14 point caption and a hairline each side, so
/// they fit the 16 points of gap above a message.
pub const HEIGHT: f32 = 16.0;
/// The controls' width, for the room they need beside the column.
const WIDTH: f32 = 84.0;
/// The air between the column's edge and the controls beside it.
const AIR: f32 = 8.0;

/// Where the controls float: `top` is the window y of the message's top,
/// where its gap above begins (or the feed's, while the message is
/// scrolled under it) and `right` the window x of the column's right
/// edge; `feed` is the node that clips them.
pub fn controls(ui: &mut Ui, feed: Id, (right, top): (f32, f32), answer: bool) -> Outcome {
    let t = ui.theme();
    let (raised, border, caption) = (t.raised, t.border, t.caption);
    let dim = ev_draw::text::TextStyle {
        paint: ev_draw::color::Paint::indexed(ev_ui::slot::TEXT_DIM),
        ..caption
    };
    let Some(area) = ui.rect(feed) else {
        return Outcome::default();
    };
    let room = area.x + area.w - right;
    let corner = if room >= WIDTH + 2.0 * AIR {
        // outside the column, level with the message's first line
        Anchor::Inside {
            id: feed,
            x: Align::Start,
            y: Align::Start,
            offset: Point::new(right + AIR - area.x, top - area.y),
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
        .padding(Edges::xy(4.0, 0.0))
        .gap(2.0)
        .radius(6.0)
        .fill(raised)
        .border(1.0, border)
        .align(Align::Center, Align::Center);
    let mut out = Outcome::default();
    ui.floating_clipped(Id::new(CONTROLS), corner, feed, &style, |ui| {
        let button = Style::row()
            .padding(Edges::xy(4.0, 0.0))
            .radius(4.0)
            .align(Align::Center, Align::Center);
        let copy = ui.clickable(
            Id::new("copy"),
            Role::Button,
            if answer {
                "Copy answer"
            } else {
                "Copy message"
            },
            &button,
            |ui, _| ui.label(Id::new("l"), "Copy", &caption, false),
        );
        out.copy = copy.clicked();
        // forks do not exist yet: the control is there and dim
        ui.container(Id::new("fork"), &button, |ui| {
            ui.label(Id::new("l"), "Fork", &dim, false);
        });
    });
    out
}
