//! One look for every floating surface: the menus (the sidebar's filters
//! and More, the pickers, the strip's view menu, the tab and row menus),
//! the notification panel, the palette and the find bar. No popup sets
//! its own corner, padding, row height or shadow: they come from a
//! [`Popup`].
//!
//! ```text
//!  .------------------------.   bg_raised, a 1-point `line` edge, the
//!  | [ Row label      Cmd-K ]|  float shadow, radius 8 (12: the palette),
//!  |   Row label        v    |  4 of padding; rows 32 tall, their text 8
//!  |  ----------------------  |  in, a shortcut or a check right-aligned
//!  |   SECTION               |  8 in; a rule with 4 above and below
//!  '------------------------'
//! ```
//!
//! The keyboard's row is `fill_2`, the pointer's `fill_1` (the toolkit's
//! hover); a row's corner is the surface's less its padding.

use ev_draw::color::Paint;
use ev_ui::{Align, Edges, Id, Response, Role, Sizing, Style, Ui};

use crate::theme::{FLOAT_SHADOW, Styles, height, radius, role, space};

/// The metrics of a floating surface.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Popup {
    /// The surface's corner.
    pub radius: f32,
    /// Between the surface's edge and its rows.
    pub padding: f32,
    /// A row's height.
    pub row: f32,
    /// A row's text from the row's edge: the chrome bleed.
    pub inset: f32,
    /// Above and below a rule.
    pub rule_gap: f32,
    /// The lift.
    pub shadow: ev_ui::Shadow,
}

impl Popup {
    /// Menus, pickers, the notification panel and the find bar.
    pub const MENU: Popup = Popup {
        radius: radius::BLOCK,
        padding: space::S4,
        row: height::LIST,
        inset: space::S8,
        rule_gap: space::S4,
        shadow: FLOAT_SHADOW,
    };

    /// The palette: the floating radius, otherwise a menu.
    pub const PALETTE: Popup = Popup {
        radius: radius::FLOAT,
        ..Popup::MENU
    };

    /// A row's corner: the surface's less its padding, so the two run
    /// parallel.
    pub const fn row_radius(&self) -> f32 {
        self.radius - self.padding
    }

    /// The surface: a column on `bg_raised` with the `line` edge, the
    /// corner, the padding and the shadow. The caller sets its size.
    pub fn panel(&self) -> Style {
        Style::column()
            .fill(Paint::indexed(role::BG_RAISED))
            .border(1.0, Paint::indexed(role::LINE))
            .radius(self.radius)
            .padding(Edges::all(self.padding))
            .shadow(self.shadow)
    }

    /// A row: as wide as the surface, `row` tall, its text `inset` in, the
    /// keyboard's row (`cursor`) in `fill_2`.
    pub fn row(&self, cursor: bool) -> Style {
        // a wrapped aside makes its row taller rather than spill into the next
        let style = Style::row()
            .size(Sizing::GROW, Sizing::fit(self.row, f32::INFINITY))
            .padding(Edges::xy(self.inset, 0.0))
            .gap(space::S8)
            .radius(self.row_radius())
            .align(Align::Start, Align::Center);
        if cursor {
            style.fill(Paint::indexed(role::FILL_2))
        } else {
            style
        }
    }

    /// A rule between groups of rows: 1 point of `line`, `rule_gap` above
    /// and below.
    pub fn rule(&self, ui: &mut Ui, id: Id) {
        let pad = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .padding(Edges::xy(0.0, self.rule_gap));
        ui.container(id, &pad, |ui| {
            let line = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(1.0))
                .fill(Paint::indexed(role::LINE));
            ui.container(Id::new("line"), &line, |_| {});
        });
    }

    /// A section's label: the caption role in the faint ink, on the rows'
    /// text edge, a small row tall.
    pub fn section(&self, ui: &mut Ui, styles: &Styles, id: Id, text: &str) {
        let row = Style::row()
            .size(Sizing::GROW, Sizing::Fixed(height::SMALL))
            .padding(Edges::xy(self.inset, 0.0))
            .align(Align::Start, Align::Center);
        ui.container(id, &row, |ui| {
            ui.label_truncated(Id::new("l"), text, &styles.caption);
        });
    }
}

/// What [`backdrop`] declared.
pub struct Backdrop {
    /// The dimmed window. Its click is the modal's Escape.
    pub scrim: Response,
    /// The panel on it.
    pub panel: Response,
}

/// A modal's dimmed window with its panel on it, for every modal that
/// Escape dismisses. `covering` is the scrim: the window's size, and
/// where the panel sits in it. A click on the scrim, a press and its
/// release both off the panel, is the modal's Escape: the owner does on
/// `scrim.clicked()` what its Escape does. The panel takes its own
/// presses, so a drag that starts on it and ends on the dim, or the
/// reverse, clicks nothing. Neither draws a hover. The scrim is a button
/// a screen reader names, so it is also a Tab stop whose Enter is the
/// same Escape.
pub fn backdrop(
    ui: &mut Ui,
    scrim_label: &str,
    covering: &Style,
    panel_label: &str,
    panel: &Style,
    body: impl FnOnce(&mut Ui),
) -> Backdrop {
    let mut inner = None;
    let scrim = ui.control(
        Id::new("scrim"),
        Role::Button,
        scrim_label,
        covering,
        |ui, _| {
            inner = Some(ui.control(
                Id::new("panel"),
                Role::Group,
                panel_label,
                panel,
                |ui, _| body(ui),
            ));
        },
    );
    Backdrop {
        scrim,
        panel: inner.expect("the panel is declared"),
    }
}

/// Right-hand text, either on one line or wrapped as a detail.
#[derive(Copy, Clone, Debug)]
pub enum Aside<'a> {
    /// A single line, omitted when empty.
    Text(&'a str),
    /// A detail that wraps in its own column.
    Wrapped(&'a str),
}

/// One row of a menu.
#[derive(Copy, Clone, Debug)]
pub struct Item<'a> {
    /// What it says, in the `ui` role.
    pub label: &'a str,
    /// What it says at the right: a shortcut or a detail, in the label
    /// role's faint ink. Empty for none.
    pub aside: Aside<'a>,
    /// It is the chosen one: a check at the right.
    pub checked: bool,
    /// It does something now: a disabled one is in the faint ink.
    pub enabled: bool,
    /// The keyboard is on it.
    pub cursor: bool,
}

impl<'a> Item<'a> {
    /// An enabled row saying `label`.
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            aside: Aside::Text(""),
            checked: false,
            enabled: true,
            cursor: false,
        }
    }
}

/// The check of a chosen row: a glyph of the font, since a floating layer
/// paints above the icons.
const CHECK: &str = "\u{2713}";

/// The widest a prose aside gets before it wraps.
const ASIDE_MAX: f32 = 240.0;

/// Declares a menu row; returns whether it was clicked.
pub fn item(ui: &mut Ui, styles: &Styles, popup: &Popup, id: Id, item: Item<'_>) -> bool {
    let style = popup.row(item.cursor);
    let text = if item.enabled {
        styles.ui
    } else {
        styles.ui.with_paint(Paint::indexed(role::TEXT_3))
    };
    let aside = styles.label.with_paint(Paint::indexed(role::TEXT_3));
    let check = styles.ui.with_paint(Paint::indexed(role::TEXT_2));
    let draw = |ui: &mut Ui| {
        let room = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("text"), &room, |ui| {
            ui.label_truncated(Id::new("l"), item.label, &text);
        });
        match item.aside {
            Aside::Wrapped(detail) => {
                let column = Style::row().size(Sizing::fit(0.0, ASIDE_MAX), Sizing::FIT);
                ui.container(Id::new("aside"), &column, |ui| {
                    ui.label(Id::new("k"), detail, &aside, true);
                });
            }
            Aside::Text(text) if !text.is_empty() => {
                ui.label(Id::new("k"), text, &aside, false);
            }
            Aside::Text(_) => {}
        }
        if item.checked {
            ui.label(Id::new("check"), CHECK, &check, false);
        }
    };
    if item.enabled {
        ui.clickable(id, Role::MenuItem, item.label, &style, |ui, _| draw(ui))
            .clicked()
    } else {
        ui.group(id, Role::MenuItem, item.label, &style, draw);
        false
    }
}
