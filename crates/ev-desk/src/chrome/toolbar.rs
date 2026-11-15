//! The toolbar along the top of the window, which also holds the traffic
//! lights, as the old viewer lays it out. It is 46 points tall and has two
//! halves:
//!
//! ```text
//!  sidebar (272)                       | session
//!  o o o  <- ->  Home      [=]  (bell) | Unassigned > Title of the session   [fold] [panel]
//! ```
//!
//! The sidebar's half has the navigation controls 80 points from the left
//! edge (below the traffic lights), the sidebar toggle and the bell at the
//! right end. When the sidebar is hidden the toggle moves to the session's
//! half, past the traffic lights. The session's half has the crumbs, the
//! title and the buttons of the session, 24 points in from both edges.
//!
//! What has no feature behind it yet is drawn in place and disabled:
//! the timeline. Home has no page
//! to go to until the new-session page exists. A press on the bar's own
//! background moves the window (see `Desk::event`).

use ev_draw::color::Paint;
use ev_live::summary::EditTotals;
use ev_ui::{Align, Anchor, Edges, Id, Role, Sizing, Style, Ui};

use super::controls::{IconButton, icon_button, text_button};
use crate::icons::{Icon, Mark};
use crate::theme::{Styles, size, slots};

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
    /// Compact mode's toggle.
    ToggleCompact,
    /// The right panel's toggle.
    ToggleInspector,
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
    /// Compact mode is on.
    pub compact: bool,
    /// The right panel is not on screen: its toggle is in this bar.
    pub panel_toggle: bool,
    /// The width the session's bar has, for what it may show.
    pub main_width: f32,
    /// The session's title, when one is open.
    pub title: Option<&'a str>,
    /// The lines the session's file edits added and removed, when a
    /// session is open. The session's own: the old bar also adds the
    /// children it follows, which the summary does not carry (see
    /// `docs/ev-desk/parity.md`).
    pub edits: Option<EditTotals>,
    /// The project of the session, for the breadcrumb.
    pub project: &'a str,
    /// The bell's count as text: empty for none, `9+` past nine.
    pub badge: &'a str,
    /// The notification panel, when it is open.
    pub inbox: Option<&'a crate::inbox::View>,
}

/// The room the traffic lights take before the navigation controls.
const LIGHTS: f32 = 80.0;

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
        .size(Sizing::GROW, Sizing::Fixed(size::BAR))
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

/// The session's half of the bar: the crumbs and title, and the buttons.
/// `fill` is the bar's paint.
pub fn main_bar(
    ui: &mut Ui,
    styles: &Styles,
    facts: &Facts,
    marks: &mut Vec<Mark>,
    out: &mut Vec<Act>,
) {
    let t = ui.theme();
    let (background, border) = (t.background, t.border);
    let bar = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(size::BAR))
        .fill(background)
        .padding(Edges {
            left: if facts.sidebar_open { 24.0 } else { 0.0 },
            right: 24.0,
            top: 0.0,
            bottom: 0.0,
        })
        .align(Align::Start, Align::Center);
    ui.container(Id::new("main-bar"), &bar, |ui| {
        if !facts.sidebar_open {
            // the traffic lights, then the toggle, then the old 24-point
            // padding past the lights' reserved 96
            ui.spacer(Sizing::Fixed(LIGHTS), Sizing::Fixed(1.0));
            if icon_button(
                ui,
                marks,
                Id::new("sidebar-toggle"),
                "Toggle Sidebar",
                Icon::PanelLeft,
                IconButton::PANEL,
            ) {
                out.push(Act::ToggleSidebar);
            }
            ui.spacer(
                Sizing::Fixed(size::CHROME + 24.0 - LIGHTS - 29.0),
                Sizing::Fixed(1.0),
            );
        }
        if let Some(title) = facts.title {
            crumbs(ui, styles, title, facts, marks);
        } else {
            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
        }
        if facts.title.is_some() {
            session_buttons(ui, styles, facts, marks, out);
        }
    });
    // the hairline between the bar and a session's page; the empty pages
    // have none
    if facts.title.is_some() {
        let line = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(1.0))
            .fill(border);
        ui.container(Id::new("main-bar-line"), &line, |_| {});
    }
}

/// "Unassigned > Title": the project's crumb (the directory carries no
/// project yet, so every session is unassigned), a chevron, and the
/// session's title, which takes what is left and ends with an ellipsis.
/// Whether the project's crumb shows in a bar `facts.main_width` wide: the
/// title is the last thing to lose width, so the crumb goes first.
pub fn shows_project(facts: &Facts) -> bool {
    let left = if facts.sidebar_open {
        24.0
    } else {
        size::CHROME + 24.0
    };
    // compact, timeline, the panel's toggle when it is here, and the gaps
    let buttons = 16.0
        + 29.0
        + 4.0
        + changes_width(facts)
        + 4.0
        + 29.0
        + if facts.panel_toggle { 4.0 + 29.0 } else { 0.0 };
    facts.main_width - left - 24.0 - buttons >= size::CRUMB_ROOM
}

fn crumbs(ui: &mut Ui, styles: &Styles, title: &str, facts: &Facts, marks: &mut Vec<Mark>) {
    // the row clips what does not fit, as the old one does: the project's
    // crumb keeps its width and the title is what a narrow bar loses
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .align(Align::Start, Align::Center)
        .clip();
    ui.container(Id::new("crumbs"), &row, |ui| {
        if shows_project(facts) {
            ui.label(
                Id::new("crumb-project"),
                facts.project,
                &styles.crumb,
                false,
            );
            // the separator: 6 points of space, a 12-point chevron, 6 more
            let sep = Style::row()
                .size(Sizing::Fixed(24.0), Sizing::Fixed(12.0))
                .align(Align::Center, Align::Center);
            marks.push(Mark {
                id: ui.scoped(Id::new("crumb-sep")),
                icon: Icon::ChevronRight,
                size: 12.0,
                slot: slots::FAINT,
            });
            ui.container(Id::new("crumb-sep"), &sep, |_| {});
        }
        let name = Style::row()
            .size(Sizing::grow_between(96.0, f32::INFINITY), Sizing::FIT)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("crumb-title"), &name, |ui| {
            ui.label_truncated(Id::new("l"), title, &styles.crumb_title);
        });
    });
}

/// The change totals as text: `+10,-12`, or `+10,0` when nothing was
/// removed (the same words as `EditTotals::label`), on the stack so that
/// a steady frame allocates nothing.
struct Totals {
    bytes: [u8; 48],
    len: usize,
    /// Where the comma sits.
    comma: usize,
}

impl Totals {
    fn new(edits: EditTotals) -> Self {
        use std::fmt::Write;
        let mut totals = Self {
            bytes: [0; 48],
            len: 0,
            comma: 0,
        };
        // 20 digits at most each: the buffer always fits
        let _ = write!(totals, "+{}", edits.added);
        totals.comma = totals.len;
        let _ = if edits.removed == 0 {
            write!(totals, ",0")
        } else {
            write!(totals, ",-{}", edits.removed)
        };
        totals
    }

    fn text(&self) -> &str {
        std::str::from_utf8(self.bytes.get(..self.len).unwrap_or(&[])).unwrap_or("")
    }
}

impl std::fmt::Write for Totals {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let end = self.len + s.len();
        self.bytes
            .get_mut(self.len..end)
            .ok_or(std::fmt::Error)?
            .copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// The width of the totals' button as the old bar gives it: 16 points
/// of padding and 8 for each character; nothing without a session.
fn changes_width(facts: &Facts) -> f32 {
    facts.edits.map_or(0.0, |edits| {
        16.0 + f32::from(u8::try_from(Totals::new(edits).len).unwrap_or(48)) * 8.0
    })
}

/// The totals in a 21-point row: the added count and the removed count
/// in their inks, the comma in the muted one, as the old bar paints it.
fn changes(ui: &mut Ui, styles: &Styles, facts: &Facts) {
    let Some(edits) = facts.edits else { return };
    let totals = Totals::new(edits);
    let (added, rest) = totals.text().split_at(totals.comma);
    let ink = |slot| ev_draw::text::TextStyle {
        paint: Paint::indexed(slot),
        ..styles.mono_small
    };
    let style = Style::row()
        .size(Sizing::Fixed(changes_width(facts)), Sizing::Fixed(21.0))
        .radius(6.0)
        .align(Align::Center, Align::Center);
    ui.group(
        Id::new("changes"),
        Role::Group,
        totals.text(),
        &style,
        |ui| {
            ui.label(Id::new("added"), added, &ink(slots::RUNNING), false);
            ui.label(Id::new("comma"), ",", &styles.mono_small, false);
            ui.label(
                Id::new("removed"),
                rest.get(1..).unwrap_or(""),
                &ink(slots::FAILED),
                false,
            );
        },
    );
}

/// Compact, the changes, the timeline, and the right panel's toggle.
fn session_buttons(
    ui: &mut Ui,
    styles: &Styles,
    facts: &Facts,
    marks: &mut Vec<Mark>,
    out: &mut Vec<Act>,
) {
    ui.spacer(Sizing::Fixed(16.0), Sizing::Fixed(1.0));
    if icon_button(
        ui,
        marks,
        Id::new("compact"),
        if facts.compact {
            "Compact, on"
        } else {
            "Compact, off"
        },
        Icon::FoldVertical,
        IconButton::PANEL.on(facts.compact),
    ) {
        out.push(Act::ToggleCompact);
    }
    ui.spacer(Sizing::Fixed(4.0), Sizing::Fixed(1.0));
    changes(ui, styles, facts);
    ui.spacer(Sizing::Fixed(4.0), Sizing::Fixed(1.0));
    icon_button(
        ui,
        marks,
        Id::new("timeline"),
        "Timeline",
        Icon::ChartGantt,
        IconButton::PANEL.enabled(false),
    );
    if facts.panel_toggle {
        ui.spacer(Sizing::Fixed(4.0), Sizing::Fixed(1.0));
        if icon_button(
            ui,
            marks,
            Id::new("panel"),
            "Toggle files and session details",
            Icon::PanelRight,
            IconButton::PANEL,
        ) {
            out.push(Act::ToggleInspector);
        }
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

    #[test]
    fn the_totals_read_as_the_summary_words_them() {
        for (added, removed) in [(0, 0), (10, 0), (10, 12), (u64::MAX, u64::MAX)] {
            let edits = EditTotals { added, removed };
            let totals = Totals::new(edits);
            assert_eq!(totals.text(), edits.label());
            assert_eq!(&totals.text()[totals.comma..=totals.comma], ",");
        }
    }
}
