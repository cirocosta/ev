//! The sidebar's top row, which also holds the traffic lights. It is as
//! tall as the tab strip beside it (36 points), and the lights are
//! centered on it:
//!
//! ```text
//!  sidebar (272)
//!  o o o  <- ->            [=]  (bell)
//! ```
//!
//! It has the navigation controls 80 points from the left edge (below
//! the traffic lights), the sidebar toggle and the bell at the right end.
//! While the sidebar is hidden the toggle is the strip's. A press on the row's own background moves the window (see
//! `Desk::event`).

use ev_draw::color::Paint;
use ev_ui::{Align, Anchor, Edges, Id, Sizing, Style, Ui};

use super::controls::{IconButton, icon_button};
use crate::icons::{Icon, Mark};
use crate::theme::{Styles, Type, height, role, side, size, space};

/// What the reader did in the toolbar.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// The back arrow.
    Back,
    /// The forward arrow.
    Forward,
    /// The sidebar's toggle.
    ToggleSidebar,
    /// The bell: opens or closes the notification panel.
    ToggleInbox,
}

/// What the toolbar shows besides the theme.
#[derive(Copy, Clone, Debug)]
// independent facts of one frame, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Facts<'a> {
    /// The tab history has somewhere to go back to.
    pub can_back: bool,
    /// The tab history has somewhere to go forward to.
    pub can_forward: bool,
    /// The sidebar shows.
    pub sidebar_open: bool,
    /// The sidebar's width, for where its controls sit.
    pub sidebar_width: f32,
    /// The bell's count as text: empty for none, `9+` past nine.
    pub badge: &'a str,
    /// The notification panel, when it is open.
    pub inbox: Option<&'a crate::inbox::View>,
}

/// The room the traffic lights take before the navigation controls.
pub(crate) const LIGHTS: f32 = 80.0;

/// Whether the navigation controls fit in the sidebar's own bar; narrower,
/// they sit in a row of their own below it (old `inline_navigation`).
pub fn inline_navigation(sidebar_width: f32) -> bool {
    sidebar_width >= size::INLINE_NAVIGATION
}

/// What the two buttons say, with the keys as this system marks them.
pub const BACK: &str = if cfg!(target_os = "macos") {
    "Back (\u{2318}[)"
} else {
    "Back (Cmd-[)"
};
pub const FORWARD: &str = if cfg!(target_os = "macos") {
    "Forward (\u{2318}])"
} else {
    "Forward (Cmd-])"
};

/// Back and forward: two icon buttons, 4 apart.
fn navigation(ui: &mut Ui, facts: &Facts, marks: &mut Vec<Mark>, out: &mut Vec<Act>) {
    let row = Style::row()
        .gap(space::S4)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("navigation"), &row, |ui| {
        let back = IconButton::CONTROL.enabled(facts.can_back);
        if icon_button(ui, marks, Id::new("back"), BACK, Icon::ArrowLeft, back) {
            out.push(Act::Back);
        }
        let forward = IconButton::CONTROL.enabled(facts.can_forward);
        if icon_button(
            ui,
            marks,
            Id::new("forward"),
            FORWARD,
            Icon::ArrowRight,
            forward,
        ) {
            out.push(Act::Forward);
        }
    });
}

/// The notification bell: an icon button, an accent count at its corner
/// when something is unread, and the panel under it while it is open.
fn bell(
    ui: &mut Ui,
    styles: &Styles,
    facts: &Facts,
    window: (f32, f32),
    marks: &mut Vec<Mark>,
    out: &mut Vec<Act>,
    panel: &mut crate::inbox::Out,
) {
    let look = IconButton::CONTROL.on(facts.inbox.is_some());
    let id = Id::new("bell");
    panel.bell = Some(ui.scoped(id));
    if icon_button(ui, marks, id, "Notification center", Icon::Bell, look) {
        out.push(Act::ToggleInbox);
    }
    if !facts.badge.is_empty() {
        // a pill a caption line tall over the bell's top right corner
        let tall = Type::CAPTION.line;
        let pill = Style::row()
            .size(Sizing::fit(tall, f32::INFINITY), Sizing::Fixed(tall))
            .padding(Edges::xy(space::S4, 0.0))
            .fill(Paint::indexed(role::ACCENT))
            .radius(tall / 2.0)
            .align(Align::Center, Align::Center);
        let at = Anchor::Inside {
            id,
            x: Align::End,
            y: Align::Start,
            offset: ev_draw::geom::Point::new(0.0, 0.0),
        };
        ui.floating(Id::new("bell-count"), at, &pill, |ui| {
            ui.label(Id::new("l"), facts.badge, &styles.badge, false);
        });
    }
    if let Some(view) = facts.inbox {
        super::inbox::panel(ui, styles, view, id, window, panel);
    }
}

/// The sidebar's half of the bar, for a sidebar `facts.sidebar_width`
/// wide: it is the sidebar's top, over its fill.
pub fn sidebar_bar(
    ui: &mut Ui,
    styles: &Styles,
    facts: &Facts,
    marks: &mut Vec<Mark>,
    out: &mut Vec<Act>,
    panel: &mut crate::inbox::Out,
) {
    let window = ui.input().size;
    let inline = inline_navigation(facts.sidebar_width);
    let bar = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::STRIP))
        .padding(Edges {
            left: if inline { LIGHTS } else { 0.0 },
            // the bell's box ends where the rows' cards do
            right: side::FILL,
            top: 0.0,
            bottom: 0.0,
        })
        .gap(space::S4)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("side-bar"), &bar, |ui| {
        if inline {
            navigation(ui, facts, marks, out);
        }
        ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
        if icon_button(
            ui,
            marks,
            Id::new("sidebar-toggle"),
            "Toggle Sidebar",
            Icon::PanelLeft,
            IconButton::CONTROL,
        ) {
            out.push(Act::ToggleSidebar);
        }
        bell(ui, styles, facts, (window.w, window.h), marks, out, panel);
    });
    if !inline {
        // too narrow for the traffic lights and the controls on one row:
        // the buttons' boxes on the sidebar's fill edge
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(side::FILL, space::S4));
        ui.container(Id::new("side-nav"), &row, |ui| {
            navigation(ui, facts, marks, out);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_is_inline_from_the_old_default_width() {
        assert!(inline_navigation(216.0));
        assert!(inline_navigation(300.0));
        assert!(!inline_navigation(215.0));
        assert!(!inline_navigation(200.0));
    }
}
