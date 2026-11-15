//! The small controls the toolbar, the sidebar and the tab strip share:
//! a quiet icon button as the old viewer draws it (29 by 21 points, an
//! icon of 13, a 6-point corner, a fill while it is on), and a text button
//! of the same look.

use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use crate::icons::{Icon, Mark};
use crate::theme::slots;

/// How an icon button looks.
#[derive(Copy, Clone, Debug)]
pub struct IconButton {
    /// Width and height.
    pub size: (f32, f32),
    /// The icon's side.
    pub icon: f32,
    /// The corner radius.
    pub radius: f32,
    /// The button is on: a fill and the full ink.
    pub on: bool,
    /// The button does something: a disabled one is drawn in the faint
    /// ink and takes no input.
    pub enabled: bool,
}

impl IconButton {
    /// The old panel toggle: 29 by 21, a 13-point icon.
    pub const PANEL: IconButton = IconButton {
        size: (29.0, 21.0),
        icon: 13.0,
        radius: 6.0,
        on: false,
        enabled: true,
    };

    /// The same, `on` or off.
    #[must_use]
    pub fn on(self, on: bool) -> Self {
        Self { on, ..self }
    }

    /// The same, enabled or not.
    #[must_use]
    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    /// The palette slot of the icon: the text's while on, the muted ink
    /// while off, the faint one while disabled.
    pub fn ink(self) -> u8 {
        if !self.enabled {
            slots::FAINT
        } else if self.on {
            ev_ui::slot::TEXT
        } else {
            ev_ui::slot::TEXT_DIM
        }
    }
}

/// Declares an icon button; returns whether it was clicked. The icon is
/// noted in `marks` for the paint.
pub fn icon_button(
    ui: &mut Ui,
    marks: &mut Vec<Mark>,
    id: Id,
    label: &str,
    icon: Icon,
    look: IconButton,
) -> bool {
    let selected = ui.theme().raised;
    let mut style = Style::row()
        .size(Sizing::Fixed(look.size.0), Sizing::Fixed(look.size.1))
        .radius(look.radius)
        .align(Align::Center, Align::Center);
    if look.on {
        style = style.fill(ev_draw::color::Paint::indexed(slots::SELECTED));
    }
    let _ = selected;
    let glyph = Style::row().size(Sizing::Fixed(look.icon), Sizing::Fixed(look.icon));
    let mut note = |ui: &mut Ui| {
        marks.push(Mark {
            id: ui.scoped(Id::new("i")),
            icon,
            size: look.icon,
            slot: look.ink(),
        });
        ui.container(Id::new("i"), &glyph, |_| {});
    };
    if look.enabled {
        ui.clickable(id, Role::Button, label, &style, |ui, _| note(ui))
            .clicked()
    } else {
        ui.group(id, Role::Button, label, &style, |ui| note(ui));
        false
    }
}

/// Declares a text button of the same look (a padded row with a corner
/// and a hover); returns whether it was clicked.
pub fn text_button(
    ui: &mut Ui,
    id: Id,
    label: &str,
    text: &TextStyle,
    padding: Edges,
    enabled: bool,
) -> bool {
    let style = Style::row()
        .padding(padding)
        .radius(6.0)
        .align(Align::Center, Align::Center);
    let draw = |ui: &mut Ui| ui.label(Id::new("l"), label, text, false);
    if enabled {
        ui.clickable(id, Role::Button, label, &style, |ui, _| draw(ui))
            .clicked()
    } else {
        ui.group(id, Role::Button, label, &style, draw);
        false
    }
}
