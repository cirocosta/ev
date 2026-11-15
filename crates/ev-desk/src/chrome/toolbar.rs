//! The sidebar's top row, which also holds the traffic lights. It is as
//! tall as the tab strip beside it (36 points), and the lights are
//! centered on it:
//!
//! ```text
//!  sidebar (272)
//!  o o o  <- ->  Home      [=]  (bell)
//! ```
//!
//! It has the navigation controls 80 points from the left edge (below
//! the traffic lights), the sidebar toggle and the bell at the right end.
//! While the sidebar is hidden the toggle is the strip's. Home has no
//! page to go to until the new-session page exists. A press on the
//! row's own background moves the window (see `Desk::event`).

use ev_draw::color::Paint;
use ev_ui::{Align, Anchor, Edges, Id, Role, Sizing, Style, Ui};

use super::controls::{IconButton, icon_button, text_button};
use crate::icons::{Icon, Mark};
use crate::theme::{Styles, height, size, slots};

/// What the reader did in the toolbar.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// The back arrow.
    Back,
    /// The forward arrow.
    Forward,
    /// "Home".
    Home,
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
pub(super) const LIGHTS: f32 = 80.0;

/// Whether the navigation controls fit in the sidebar's own bar; narrower,
/// they sit in a row of their own below it (old `inline_navigation`).
pub fn inline_navigation(sidebar_width: f32) -> bool {
    sidebar_width >= size::INLINE_NAVIGATION
}

fn arrow(
    ui: &mut Ui,
    styles: &Styles,
    id: Id,
    (label, glyph): (&str, &str),
    enabled: bool,
) -> bool {
    let ink = if enabled {
        ev_ui::slot::TEXT_DIM
    } else {
        slots::FAINT
    };
    let text = ev_draw::text::TextStyle {
        paint: Paint::indexed(ink),
        size: 16.0,
        line_height: crate::theme::scale::line(16.0),
        ..styles.nav
    };
    let style = Style::row()
        .size(Sizing::Fixed(28.0), Sizing::Fixed(28.0))
        .radius(6.0)
        .align(Align::Center, Align::Center);
    let draw = |ui: &mut Ui| ui.label(Id::new("l"), glyph, &text, false);
    if enabled {
        ui.clickable(id, Role::Button, label, &style, |ui, _| draw(ui))
            .clicked()
    } else {
        ui.group(id, Role::Button, label, &style, draw);
        false
    }
}

/// Back, forward and Home.
fn navigation(ui: &mut Ui, styles: &Styles, facts: &Facts, out: &mut Vec<Act>) {
    let row = Style::row().gap(4.0).align(Align::Start, Align::Center);
    ui.container(Id::new("navigation"), &row, |ui| {
        if arrow(
            ui,
            styles,
            Id::new("back"),
            ("Back (Cmd-[)", "\u{2190}"),
            facts.can_back,
        ) {
            out.push(Act::Back);
        }
        if arrow(
            ui,
            styles,
            Id::new("forward"),
            ("Forward (Cmd-])", "\u{2192}"),
            facts.can_forward,
        ) {
            out.push(Act::Forward);
        }
        // the new-session page does not exist yet: Home is drawn, inert
        text_button(
            ui,
            Id::new("home"),
            "Home",
            &styles.nav,
            Edges::xy(8.0, 4.0),
            false,
        );
    });
}

/// The notification bell: 28 points square, an icon of 15, a small blue
/// count at its corner when something is unread, and the panel under it
/// while it is open.
fn bell(
    ui: &mut Ui,
    styles: &Styles,
    facts: &Facts,
    window: (f32, f32),
    marks: &mut Vec<Mark>,
    out: &mut Vec<Act>,
    panel: &mut crate::inbox::Out,
) {
    let look = IconButton {
        size: (28.0, 28.0),
        icon: 15.0,
        radius: 7.0,
        on: facts.inbox.is_some(),
        enabled: true,
    };
    let id = Id::new("bell");
    panel.bell = Some(ui.scoped(id));
    if icon_button(ui, marks, id, "Notification center", Icon::Bell, look) {
        out.push(Act::ToggleInbox);
    }
    if !facts.badge.is_empty() {
        let pill = Style::row()
            .size(Sizing::FIT, Sizing::Fixed(13.0))
            .padding(Edges::xy(3.5, 0.0))
            .fill(Paint::indexed(slots::QUESTION))
            .radius(6.5)
            .align(Align::Center, Align::Center);
        let at = Anchor::Inside {
            id,
            x: Align::End,
            y: Align::Start,
            offset: ev_draw::geom::Point::new(-1.0, 2.0),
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
            // 10 from the sidebar's edge, which has a hairline of its own
            right: 9.0,
            top: 0.0,
            bottom: 0.0,
        })
        .align(Align::Start, Align::Center);
    ui.container(Id::new("side-bar"), &bar, |ui| {
        if inline {
            navigation(ui, styles, facts, out);
        }
        ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
        if icon_button(
            ui,
            marks,
            Id::new("sidebar-toggle"),
            "Toggle Sidebar",
            Icon::PanelLeft,
            IconButton::PANEL.on(true),
        ) {
            out.push(Act::ToggleSidebar);
        }
        ui.spacer(Sizing::Fixed(5.0), Sizing::Fixed(1.0));
        bell(ui, styles, facts, (window.w, window.h), marks, out, panel);
    });
    if !inline {
        // too narrow for the traffic lights and the controls on one row
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(16.0, 8.0));
        ui.container(Id::new("side-nav"), &row, |ui| {
            navigation(ui, styles, facts, out);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_is_inline_from_the_old_default_width() {
        assert!(inline_navigation(272.0));
        assert!(inline_navigation(300.0));
        assert!(!inline_navigation(271.0));
        assert!(!inline_navigation(200.0));
    }
}
