//! The context menu of a tab: a right click opens it at the pointer. Its
//! first lines are the tab's full title and where it is (project and
//! machine), which a cut label cannot say; they are not controls. The one
//! row is Close Tab.

use ev_draw::geom::Point;
use ev_ui::{Align, Anchor, Edges, Id, Role, Sizing, Style, Ui};

use super::titlebar::TabAction;
use crate::theme::{Styles, height, radius, space};

/// A tab's menu, while it is open.
pub struct TabMenu {
    pub title: String,
    /// "project - machine", or the machine alone.
    pub place: String,
    pub close: TabAction,
    pub at: Point,
}

/// What a frame of the menu says.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Out {
    /// Close Tab was chosen.
    pub close: bool,
    /// A press outside: the menu closes.
    pub dismissed: bool,
}

const WIDTH: f32 = 260.0;

/// Declares the menu at the pointer.
pub fn menu(ui: &mut Ui, styles: &Styles, state: &TabMenu) -> Out {
    let mut out = Out::default();
    let float = Id::new("tab-menu");
    if ui.pressed_outside(float) {
        out.dismissed = true;
        return out;
    }
    let t = ui.theme();
    let (raised, border) = (t.raised, t.border);
    let panel = Style::column()
        .size(Sizing::Fixed(WIDTH), Sizing::FIT)
        .fill(raised)
        .border(1.0, border)
        .radius(radius::FLOAT)
        // optical: 6 inside a 12 surface keeps the rows' corners concentric
        .padding(Edges::all(6.0));
    ui.floating(float, Anchor::Point(state.at), &panel, |ui| {
        let head = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(space::S8, space::S4))
            .gap(space::S2);
        ui.container(Id::new("head"), &head, |ui| {
            ui.label_truncated(Id::new("title"), &state.title, &styles.control);
            ui.label_truncated(Id::new("place"), &state.place, &styles.faint);
        });
        let row = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
            .padding(Edges::xy(space::S8, 0.0))
            .radius(radius::CONTROL)
            .align(Align::Start, Align::Center);
        out.close = ui
            .clickable(
                Id::new("close"),
                Role::MenuItem,
                "Close Tab",
                &row,
                |ui, _| {
                    ui.label(Id::new("l"), "Close Tab", &styles.control, false);
                },
            )
            .clicked();
    });
    out
}
