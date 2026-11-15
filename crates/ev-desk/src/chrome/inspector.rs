//! The right panel's container, as the old viewer lays it out: a column
//! 280 points wide by default (220 to 640, kept in `view-layout.json`)
//! beside the session, on the panel's fill with a hairline at its left edge.
//! Its bar is the toolbar's height and holds the "Files" and "Details" tab
//! headers and the panel's toggle; the body is below a hairline.
//!
//! The container holds three tabs: Files (a lazy tree of the workspace,
//! [`files`](super::files)), Details (the session's facts and sections,
//! [`details`](super::details)) and Prompt (what the model was given for a
//! turn, [`prompt`](super::prompt)). The tabs switch, the toggle and the
//! edge resize and persist. A tab whose contents the application has not
//! handed to [`panel`] says so in its body. The page the feed gets is what
//! is left of the window after the sidebar and this panel, which is what
//! sets the feed's column and the composer's width, as in the old window.
//!
//! The panel shows beside a session only: the empty pages have none.

use ev_draw::color::Paint;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use super::controls::{IconButton, icon_button};
use crate::icons::{Icon, Mark};
use crate::theme::{Styles, size, slots};

/// The panel's tabs.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    /// The workspace's files.
    Files,
    /// The session's details: the one the old panel opens on.
    #[default]
    Details,
    /// What the model was given for one turn: opened by the turn header's
    /// "Prompt" control, and listed while it holds one.
    Prompt,
}

impl Tab {
    /// The header's words.
    pub fn label(self) -> &'static str {
        match self {
            Tab::Files => "Files",
            Tab::Details => "Details",
            Tab::Prompt => "Prompt",
        }
    }

    /// What the body says while it has no contents.
    pub fn empty(self) -> &'static str {
        match self {
            Tab::Files => "Files are not built yet",
            Tab::Details => "Details are not built yet",
            Tab::Prompt => "Choose Prompt on a turn to read what the model was given",
        }
    }
}

/// How the right panel sits in the window.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Beside the session, at its own width.
    Docked,
    /// Not shown: the reader hid it, or the window is too narrow for the
    /// session column to keep [`size::FEED_MIN`].
    Collapsed,
    /// Over the right of the session, which keeps its own width: the
    /// reader opened it in a window too narrow to dock it.
    Overlay,
}

/// Whether the session column would keep [`size::FEED_MIN`] with the panel
/// docked, in a window `window` wide with a sidebar `sidebar` wide (0 while
/// hidden) and a panel `panel` wide.
pub fn fits(window: f32, sidebar: f32, panel: f32) -> bool {
    window - sidebar - panel >= size::FEED_MIN
}

/// Where the panel sits. `open` is the reader's choice, which is saved;
/// `overlay` is the choice to look at it in a window too narrow to dock
/// it, which is not.
pub fn mode(fits: bool, open: bool, overlay: bool) -> Mode {
    match (fits, open, overlay) {
        (true, true, _) => Mode::Docked,
        (false, _, true) => Mode::Overlay,
        _ => Mode::Collapsed,
    }
}

/// What the reader did in the panel.
#[derive(Default)]
pub struct Out {
    /// The tab chosen.
    pub tab: Option<Tab>,
    /// The toggle was clicked.
    pub toggle: bool,
    /// The edge was dragged: how far it moved (negative widens), and
    /// whether the drag ended.
    pub drag: Option<(f32, bool)>,
    /// What the reader did in the Details tab.
    pub details: super::details::Out,
    /// What the reader did in the Files tab, and whether it asks for a
    /// reload.
    pub files: super::files::Out,
    pub files_refresh: bool,
}

/// What the Prompt and Details tabs show.
pub struct Pages<'a> {
    pub prompt: Option<&'a mut super::prompt::Page>,
    pub body: Option<Body<'a>>,
    pub files: Option<FilesBody<'a>>,
}

/// The workspace tree the Files tab shows.
pub struct FilesBody<'a> {
    pub tree: &'a mut super::files::Tree,
    pub machine: &'a str,
    pub running: bool,
}

/// The session the Details tab shows.
pub struct Body<'a> {
    pub details: &'a mut super::details::Details,
    pub snap: &'a ev_live::SessionSnap,
    pub context: super::details::Context<'a>,
}

/// Declares the panel, `width` points wide.
pub fn panel(
    ui: &mut Ui,
    styles: &Styles,
    tab: Tab,
    width: f32,
    overlay: bool,
    marks: &mut Vec<Mark>,
    pages: Pages,
) -> Out {
    let Pages {
        prompt,
        mut body,
        mut files,
    } = pages;
    let t = ui.theme();
    let (surface, border) = (t.surface, t.border);
    let mut out = Out::default();
    let outer = Style::row()
        .size(Sizing::Fixed(width), Sizing::GROW)
        .fill(surface);
    ui.container(Id::new("inspector"), &outer, |ui| {
        // the hairline at the left edge
        let edge = Style::row()
            .size(Sizing::Fixed(1.0), Sizing::GROW)
            .fill(border);
        ui.container(Id::new("edge"), &edge, |_| {});
        let column = Style::column().size(Sizing::GROW, Sizing::GROW);
        ui.container(Id::new("column"), &column, |ui| {
            let bar = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(size::BAR))
                .padding(Edges {
                    left: 12.0,
                    right: 24.0,
                    top: 0.0,
                    bottom: 0.0,
                })
                .gap(12.0)
                .align(Align::Start, Align::Center);
            ui.container(Id::new("bar"), &bar, |ui| {
                let tabs: &[Tab] = if prompt.is_some() {
                    &[Tab::Files, Tab::Details, Tab::Prompt]
                } else {
                    &[Tab::Files, Tab::Details]
                };
                for &which in tabs {
                    if header(ui, styles, which, which == tab) {
                        out.tab = Some(which);
                    }
                }
                ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
                if overlay {
                    // a floating layer paints above the icons: the close
                    // is a glyph of the font
                    let style = Style::row()
                        .size(Sizing::Fixed(29.0), Sizing::Fixed(21.0))
                        .radius(6.0)
                        .align(Align::Center, Align::Center);
                    let label = "Toggle files and session details";
                    let close = ui
                        .clickable(Id::new("toggle"), Role::Button, label, &style, |ui, _| {
                            ui.label(Id::new("x"), "\u{d7}", &styles.nav, false);
                        })
                        .clicked();
                    out.toggle |= close;
                } else if icon_button(
                    ui,
                    marks,
                    Id::new("toggle"),
                    "Toggle files and session details",
                    Icon::PanelRight,
                    IconButton::PANEL.on(true),
                ) {
                    out.toggle = true;
                }
            });
            let line = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(1.0))
                .fill(border);
            ui.container(Id::new("line"), &line, |_| {});
            let frame = Style::column().size(Sizing::GROW, Sizing::GROW).padding(
                if matches!(tab, Tab::Prompt | Tab::Details) {
                    Edges::default()
                } else {
                    Edges::all(16.0)
                },
            );
            ui.container(Id::new("body"), &frame, |ui| match (tab, prompt) {
                (Tab::Prompt, Some(page)) => super::prompt::show(ui, styles, page),
                (Tab::Details, _) if body.is_some() => {
                    if let Some(b) = body.as_mut() {
                        out.details =
                            super::details::show(ui, styles, marks, b.details, b.snap, &b.context);
                    }
                }
                (Tab::Files, _) if files.is_some() => {
                    if let Some(f) = files.as_mut() {
                        let look = super::details::Look::new(styles);
                        (out.files, out.files_refresh) =
                            super::files::show(ui, &look, marks, f.tree, f.machine, f.running);
                    }
                }
                _ => ui.label(Id::new("empty"), tab.empty(), &styles.control_muted, true),
            });
        });
    });
    out.drag = edge_drag(ui);
    out
}

/// The strip over the panel's left edge, 6 points wide, that resizes it.
fn edge_drag(ui: &mut Ui) -> Option<(f32, bool)> {
    let height = ui.rect(Id::new("inspector")).map_or(0.0, |r| r.h);
    let at = ev_ui::Anchor::Node {
        id: Id::new("inspector"),
        side: ev_ui::Side::Left,
        align: Align::Start,
        offset: ev_draw::geom::Point::new(size::GRIP / 2.0, 0.0),
    };
    let strip = Style::row()
        .size(Sizing::Fixed(size::GRIP), Sizing::Fixed(height))
        .cursor(ev_host::Cursor::ResizeHorizontal);
    let mut drag = None;
    ui.floating(Id::new("inspector-grip-float"), at, &strip, |ui| {
        let response = ui.clickable(
            Id::new("grip"),
            Role::None,
            "Resize Panel",
            &Style::row().size(Sizing::GROW, Sizing::GROW),
            |_, _| {},
        );
        if let Some(d) = response.drag() {
            drag = Some((d.delta.x, d.ended));
        }
    });
    drag
}

/// A tab's header: 12 points of text, in the full ink while it is the
/// tab shown and in the faint one otherwise.
fn header(ui: &mut Ui, styles: &Styles, tab: Tab, shown: bool) -> bool {
    let ink = if shown {
        ev_ui::slot::TEXT
    } else {
        slots::FAINT
    };
    let text = ev_draw::text::TextStyle {
        paint: Paint::indexed(ink),
        ..styles.control
    };
    let style = Style::row()
        .padding(Edges::xy(8.0, 4.0))
        .radius(6.0)
        .align(Align::Center, Align::Center);
    ui.clickable(
        Id::new("tab").with(tab as u64),
        Role::Tab,
        tab.label(),
        &style,
        |ui, _| ui.label(Id::new("l"), tab.label(), &text, false),
    )
    .clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_docks_only_while_the_session_keeps_its_minimum() {
        // 272 of sidebar and 280 of panel leave the session what is over
        assert!(fits(1072.0, 272.0, 280.0));
        assert!(!fits(1071.0, 272.0, 280.0));
        // without a sidebar the same window has more room
        assert!(fits(800.0, 0.0, 280.0));
        assert_eq!(mode(true, true, false), Mode::Docked);
        assert_eq!(mode(true, false, false), Mode::Collapsed);
        // a narrow window collapses it whatever the saved choice says, and
        // the reader's look at it floats over the session
        assert_eq!(mode(false, true, false), Mode::Collapsed);
        assert_eq!(mode(false, true, true), Mode::Overlay);
        assert_eq!(mode(false, false, true), Mode::Overlay);
        // a wide window ends the overlay
        assert_eq!(mode(true, false, true), Mode::Collapsed);
    }
}
