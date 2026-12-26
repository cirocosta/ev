//! The message action stop and the independent delegated voice cue.
use crate::theme::{Styles, slots, space};
use ev_draw::color::Paint;
use ev_draw::geom::{Point, Rect};
use ev_ui::{Align, Anchor, Edges, Id, Role, Sizing, Style, Ui};

const DELEGATED: &str = "message-delegated";
const SEE_SENT: &str = "See what was sent";

pub fn sent_clicked(ui: &Ui, head: u64) -> bool {
    ui.last_click_order(Id::within(
        ui.scoped(Id::new(DELEGATED)),
        Id::new("sent").with(head),
    ))
    .is_some()
}
pub fn pointer_on(ui: &Ui) -> bool {
    ui.rect(Id::new(DELEGATED))
        .zip(ui.input().pointer)
        .is_some_and(|(rect, at)| rect.contains(at))
}

/// One labelled button per visible message, in the existing outside margin.
/// It paints only when the keyboard is on it, never over selectable text.
pub fn trigger(ui: &mut Ui, styles: &Styles, row: Rect, identity: Id, label: &str) -> Option<Id> {
    let feed = Id::new("feed");
    let area = ui.rect(feed)?;
    let corner = Anchor::Inside {
        id: feed,
        x: Align::End,
        y: Align::Start,
        offset: Point::new(-2.0, row.y - area.y),
    };
    let style = Style::row().size(Sizing::Fixed(16.0), Sizing::Fixed(16.0));
    let button = ui.painted_button(identity, label, corner, (feed, area.w), &style);
    if button.focused && ui.focus_visible() {
        ui.floating_clipped(identity.with(1), corner, feed, &style, |ui| {
            ui.label(Id::new("l"), "…", &styles.small, false);
        });
    }
    button.clicked().then_some(button.id())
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
