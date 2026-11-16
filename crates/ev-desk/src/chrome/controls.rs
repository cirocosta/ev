//! The controls the window shares: a quiet icon button ([`IconButton`],
//! a fill while it is on), a text button of the same look, and the
//! button component every action is drawn with ([`button`]).

use ev_draw::color::{Paint, PaletteIndex};
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldStyle, Ui};

use crate::icons::{Icon, Mark};
use crate::theme::{Styles, Type, bleed, height, icon, radius, role, slots, space};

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
    /// The icon button of the design system: [`height::CONTROL`] square,
    /// an icon of [`icon::ROW`], [`radius::CONTROL`] corners.
    pub const CONTROL: IconButton = IconButton {
        size: (height::CONTROL, height::CONTROL),
        icon: icon::ROW,
        radius: radius::CONTROL,
        on: false,
        enabled: true,
    };

    /// The inline button of a field or a chip (clear, remove):
    /// [`height::INLINE`] square, an icon of [`icon::SMALL`].
    pub const INLINE: IconButton = IconButton {
        size: (height::INLINE, height::INLINE),
        icon: icon::SMALL,
        radius: radius::CONTROL,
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

/// What a button is for. Every button of the window is one of these, at
/// one size: [`height::CONTROL`] tall, [`radius::CONTROL`] corners,
/// [`space::S12`] beside the label, the label in the `ui` role at weight
/// 500 (400 for Ghost), an icon of [`icon::ROW`] with [`space::S8`] to the label. There
/// are no outlined buttons and no white ones.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The one action of a region: an ink fill with the background as its
    /// label (Send, Start, Save).
    Primary,
    /// The action that answers what waits for the reader: an amber fill
    /// (Approve, the submit of an answer). Amber means nothing else.
    Attention,
    /// Everything else: `fill_1` at rest, `fill_2` on hover, `fill_3`
    /// pressed, no border (Deny, Cancel, Clear, Reload from disk).
    Secondary,
    /// No fill at rest, `fill_1` on hover (Mark all read).
    Ghost,
    /// A secondary button with a danger icon and label (Stop).
    Danger,
    /// Blue text, no fill (View more).
    Link,
}

/// How a button looks to the reader right now.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Nothing happens to it.
    Rest,
    /// The pointer is over it.
    Hover,
    /// The primary button is down on it.
    Pressed,
    /// It does nothing now.
    Disabled,
}

/// The colors of a button: its fill as a palette slot and an alpha, and
/// the slot of its label and icon.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Look {
    /// The fill, if any: `(slot, alpha)`.
    pub fill: Option<(u8, u8)>,
    /// The label and the icon.
    pub ink: u8,
}

/// The look of a kind in a state. The ink and amber fills step through
/// colors mixed in the palette (a fill that is the text color cannot step
/// by tint, and an alpha would wash a pressed button out); the quiet kinds
/// step through `fill_1`, `fill_2` and `fill_3`.
pub fn look(kind: Kind, state: State) -> Look {
    let solid = |rest: u8, hover: u8, pressed: u8, ink: u8| Look {
        fill: Some((
            match state {
                State::Hover => hover,
                State::Pressed => pressed,
                _ => rest,
            },
            255,
        )),
        ink,
    };
    let quiet = |ink: u8| Look {
        fill: Some((
            match state {
                State::Rest => role::FILL_1,
                State::Hover => role::FILL_2,
                _ => role::FILL_3,
            },
            255,
        )),
        ink,
    };
    if state == State::Disabled {
        return Look {
            fill: match kind {
                Kind::Ghost | Kind::Link => None,
                _ => Some((role::FILL_1, 255)),
            },
            ink: role::TEXT_3,
        };
    }
    match kind {
        Kind::Primary => solid(role::TEXT, role::INK_HOVER, role::INK_PRESSED, role::BG),
        Kind::Attention => solid(
            role::ACCENT,
            role::ACCENT_HOVER,
            role::ACCENT_PRESSED,
            role::ON_ACCENT,
        ),
        Kind::Secondary => quiet(role::TEXT),
        Kind::Danger => quiet(role::DANGER),
        Kind::Ghost => Look {
            fill: match state {
                State::Rest => None,
                State::Hover => Some((role::FILL_1, 255)),
                _ => Some((role::FILL_2, 255)),
            },
            ink: role::TEXT,
        },
        Kind::Link => Look {
            fill: None,
            ink: role::BLUE,
        },
    }
}

/// A button: its kind, its words, and an icon.
#[derive(Copy, Clone, Debug)]
// independent options of how one button looks, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Button<'a> {
    /// What it is for.
    pub kind: Kind,
    /// The label, which is also what a screen reader says.
    pub label: &'a str,
    /// An icon beside the label.
    pub icon: Option<Icon>,
    /// The icon follows the label (Send's arrow) instead of leading it.
    pub icon_after: bool,
    /// It does something now: a disabled one takes no input.
    pub enabled: bool,
    /// What a screen reader says when it is not the label ("Record Quit"
    /// on a button that reads "Record").
    pub name: Option<&'a str>,
    /// The first button of a row that starts on its column's text edge: no
    /// padding before the label. The toolkit does not lay out a negative
    /// margin, so the box cannot bleed past the edge; a hover fill hugs the
    /// label on that side.
    pub flush: bool,
    /// The padding beside the label: [`space::S12`] in reading columns,
    /// the chrome bleed ([`bleed::CHROME`]) in the sidebar and menus.
    pub pad: f32,
    /// What it opens is open (a menu button's menu): a ghost shows the
    /// fill of its pressed state.
    pub on: bool,
    /// A menu button: a 12-point chevron after the label.
    pub chevron: bool,
    /// The label may be cut with an ellipsis when the row is short of
    /// room, instead of pushing out of it.
    pub truncate: bool,
    /// The icon's side: [`icon::ROW`], or [`icon::SMALL`] for a glyph that
    /// must not outweigh its label (the plus of "+ New").
    pub icon_size: f32,
    /// Laid out, named and reachable, but not drawn: the actions of a
    /// list row that show only while the row is under the pointer or
    /// holds the keyboard, so a long list does not repeat them.
    pub concealed: bool,
}

impl<'a> Button<'a> {
    /// A button of `kind` with no icon, enabled.
    pub fn new(kind: Kind, label: &'a str) -> Self {
        Self {
            kind,
            label,
            icon: None,
            icon_after: false,
            enabled: true,
            name: None,
            flush: false,
            pad: space::S12,
            on: false,
            chevron: false,
            truncate: false,
            icon_size: icon::ROW,
            concealed: false,
        }
    }

    /// The same with its icon at [`icon::SMALL`], 4 from the label.
    #[must_use]
    pub fn small_icon(self) -> Self {
        Self {
            icon_size: icon::SMALL,
            ..self
        }
    }

    /// The same with the chrome's padding: its fill hangs one chrome
    /// bleed beside the label.
    #[must_use]
    pub fn chrome(self) -> Self {
        Self {
            pad: bleed::CHROME,
            ..self
        }
    }

    /// The same, with what it opens open or not.
    #[must_use]
    pub fn on(self, on: bool) -> Self {
        Self { on, ..self }
    }

    /// The same as a menu button: a chevron after the label.
    #[must_use]
    pub fn menu(self) -> Self {
        Self {
            chevron: true,
            ..self
        }
    }

    /// The same, drawn or not (see [`Button::concealed`]).
    #[must_use]
    pub fn concealed(self, concealed: bool) -> Self {
        Self { concealed, ..self }
    }

    /// The same, its label cut to the room it gets.
    #[must_use]
    pub fn truncate(self) -> Self {
        Self {
            truncate: true,
            ..self
        }
    }

    /// The same with an icon before the label.
    #[must_use]
    pub fn icon(self, icon: Icon) -> Self {
        Self {
            icon: Some(icon),
            ..self
        }
    }

    /// The same with an icon after the label.
    #[must_use]
    pub fn icon_after(self, icon: Icon) -> Self {
        Self {
            icon: Some(icon),
            icon_after: true,
            ..self
        }
    }

    /// The same, enabled or not.
    #[must_use]
    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    /// The same, starting flush on the column's text edge.
    #[must_use]
    pub fn flush(self, flush: bool) -> Self {
        Self { flush, ..self }
    }

    /// The same, with the name a screen reader says.
    #[must_use]
    pub fn named(self, name: &'a str) -> Self {
        Self {
            name: Some(name),
            ..self
        }
    }
}

fn paint((slot, alpha): (u8, u8)) -> Paint {
    Paint::Indexed {
        index: PaletteIndex(slot),
        alpha,
    }
}

/// Declares a button; returns whether it was clicked. An icon is noted in
/// `marks` for the paint.
pub fn button(
    ui: &mut Ui,
    styles: &Styles,
    marks: Option<&mut Vec<Mark>>,
    id: Id,
    spec: Button<'_>,
) -> bool {
    button_as(ui, styles, marks, id, spec, None)
}

/// A button shown in `shown` whatever the pointer does: for the showcase
/// page that lays every state out side by side.
pub fn button_as(
    ui: &mut Ui,
    styles: &Styles,
    marks: Option<&mut Vec<Mark>>,
    id: Id,
    spec: Button<'_>,
    shown: Option<State>,
) -> bool {
    button_styled(
        ui,
        (styles.row_title, styles.row_title_new),
        marks,
        id,
        spec,
        shown,
    )
}

/// The label's text style of a kind from the `ui` role at its two
/// weights, `(regular, medium)`. The spec gives weight 500 to the filled
/// and quiet-filled kinds (Primary, Attention, Secondary, Danger); a
/// Ghost button is a quiet control among text and reads at regular
/// weight, so it does not outweigh the words around it.
pub fn label_style(kind: Kind, (regular, medium): (TextStyle, TextStyle)) -> TextStyle {
    match kind {
        Kind::Ghost => regular,
        _ => medium,
    }
}

/// [`button_as`] for a caller that holds the label's text styles (the
/// `ui` role, regular and medium) and not the window's [`Styles`].
pub fn button_styled(
    ui: &mut Ui,
    labels: (TextStyle, TextStyle),
    mut marks: Option<&mut Vec<Mark>>,
    id: Id,
    spec: Button<'_>,
    shown: Option<State>,
) -> bool {
    let node = ui.scoped(id);
    let state = if let Some(state) = shown {
        state
    } else if !spec.enabled {
        State::Disabled
    } else if ui.pressed() == Some(node) && ui.hovered() == Some(node) {
        State::Pressed
    } else if ui.hovered() == Some(node) {
        State::Hover
    } else {
        State::Rest
    };
    // an open menu's button looks pressed while the pointer is elsewhere
    let state = if spec.on && matches!(state, State::Rest | State::Hover) {
        State::Pressed
    } else {
        state
    };
    let mut look = look(spec.kind, state);
    if spec.concealed {
        look.fill = None;
    }
    let name = spec.name.unwrap_or(spec.label);
    let mut style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::CONTROL))
        .padding(Edges {
            left: if spec.flush { 0.0 } else { spec.pad },
            right: spec.pad,
            top: 0.0,
            bottom: 0.0,
        })
        // a 16-point icon takes 8 to the label; a 12-point one, as a lone
        // chevron, 4
        .gap(if spec.icon.is_some() && spec.icon_size > icon::SMALL {
            space::S8
        } else {
            space::S4
        })
        .radius(radius::CONTROL)
        .align(Align::Center, Align::Center);
    if let Some(fill) = look.fill {
        style = style.fill(paint(fill));
    }
    let text = TextStyle {
        paint: if spec.concealed {
            Paint::Indexed {
                index: PaletteIndex(look.ink),
                alpha: 0,
            }
        } else {
            Paint::indexed(look.ink)
        },
        line_height: Type::UI.line,
        ..label_style(spec.kind, labels)
    };
    let glyph = Style::row().size(Sizing::Fixed(spec.icon_size), Sizing::Fixed(spec.icon_size));
    let mut body = |ui: &mut Ui| {
        let mut mark = |ui: &mut Ui| {
            if let (Some(i), Some(marks)) = (spec.icon, marks.as_deref_mut()) {
                // a concealed button keeps the icon's room, not its mark
                if spec.concealed {
                    ui.container(Id::new("icon"), &glyph, |_| {});
                    return;
                }
                marks.push(Mark {
                    id: ui.scoped(Id::new("icon")),
                    icon: i,
                    size: spec.icon_size,
                    slot: look.ink,
                });
                ui.container(Id::new("icon"), &glyph, |_| {});
            }
        };
        if !spec.icon_after {
            mark(ui);
        }
        if spec.truncate {
            ui.label_truncated(Id::new("l"), spec.label, &text);
        } else {
            ui.label(Id::new("l"), spec.label, &text, false);
        }
        if spec.icon_after {
            mark(ui);
        }
        if let (true, false, Some(marks)) = (spec.chevron, spec.concealed, marks.as_deref_mut()) {
            marks.push(Mark {
                id: ui.scoped(Id::new("chevron")),
                icon: Icon::ChevronDown,
                size: icon::SMALL,
                slot: chevron_ink(state),
            });
            let chevron = Style::row().size(Sizing::Fixed(icon::SMALL), Sizing::Fixed(icon::SMALL));
            ui.container(Id::new("chevron"), &chevron, |_| {});
        }
    };
    if spec.enabled && shown.is_none() {
        ui.control(id, Role::Button, name, &style, |ui, _| body(ui))
            .clicked()
    } else {
        ui.group(id, Role::None, name, &style, |ui| body(ui));
        false
    }
}

/// Declares a Ghost button that is only an icon: [`height::CONTROL`]
/// square, an icon of [`icon::ROW`] in the second ink, no fill at rest and
/// the Ghost fills under the pointer. `name` is what a screen reader says.
/// Returns whether it was clicked.
pub fn ghost_icon(
    ui: &mut Ui,
    marks: &mut Vec<Mark>,
    id: Id,
    name: &str,
    icon: Icon,
    on: bool,
) -> bool {
    let node = ui.scoped(id);
    let state = if ui.pressed() == Some(node) && ui.hovered() == Some(node) {
        State::Pressed
    } else if ui.hovered() == Some(node) {
        State::Hover
    } else {
        State::Rest
    };
    // what it opens is open: the pressed fill, as a menu button shows it
    let state = if on && state != State::Pressed {
        State::Pressed
    } else {
        state
    };
    let look = look(Kind::Ghost, state);
    let mut style = Style::row()
        .size(
            Sizing::Fixed(height::CONTROL),
            Sizing::Fixed(height::CONTROL),
        )
        .radius(radius::CONTROL)
        .align(Align::Center, Align::Center);
    if let Some(fill) = look.fill {
        style = style.fill(paint(fill));
    }
    let glyph = Style::row().size(Sizing::Fixed(icon::ROW), Sizing::Fixed(icon::ROW));
    ui.control(id, Role::Button, name, &style, |ui, _| {
        marks.push(Mark {
            id: ui.scoped(Id::new("icon")),
            icon,
            size: icon::ROW,
            slot: role::TEXT_2,
        });
        ui.container(Id::new("icon"), &glyph, |_| {});
    })
    .clicked()
}

/// A menu button's chevron: the second ink, the faint one when the
/// button does nothing.
fn chevron_ink(state: State) -> u8 {
    if state == State::Disabled {
        role::TEXT_3
    } else {
        role::TEXT_2
    }
}

/// The width of a field's resting edge. A text field keeps its text
/// this far further in, so the edge never moves it.
pub const EDGE: f32 = 1.0;

/// The width of a focused field's edge: it steps from the resting edge
/// enough to read as focused while the caret blinks off.
pub const FOCUS_EDGE: f32 = 1.5;

/// The edge of a text field that shows its box: `line_strong` at one
/// point, stepping to `text_2` at one and a half while the field has
/// focus. It stays clear while the caret is in the off phase of its
/// blink, and no ring is needed.
pub fn field_edge(style: &mut TextFieldStyle) {
    style.border = Some((EDGE, Paint::indexed(role::LINE_STRONG)));
    style.focus_border = Some((FOCUS_EDGE, Paint::indexed(role::TEXT_2)));
}

/// A segmented Ghost control: one segment per label, the one at `on`
/// filled (`fill_2`), the others transparent with `fill_1` under the
/// pointer, 2 apart, each a control's height with its padding bled.
/// Returns the index of the segment clicked this frame. The segments'
/// ids are their labels, under the group `id`.
pub fn segmented(
    ui: &mut Ui,
    styles: &Styles,
    id: Id,
    labels: &[&str],
    on: usize,
) -> Option<usize> {
    let group = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(height::CONTROL))
        .gap(space::S2)
        .align(Align::Start, Align::Center);
    let mut clicked = None;
    ui.container(id, &group, |ui| {
        for (at, label) in labels.iter().enumerate() {
            let selected = at == on;
            let node = ui.scoped(Id::new(label));
            let hovered = ui.hovered() == Some(node);
            let mut look = Style::row()
                .size(Sizing::FIT, Sizing::Fixed(height::CONTROL))
                .padding(Edges::xy(space::S12, 0.0))
                .radius(radius::CONTROL)
                .align(Align::Center, Align::Center);
            if selected {
                look = look.fill(Paint::indexed(role::FILL_2));
            } else if hovered {
                look = look.fill(Paint::indexed(role::FILL_1));
            }
            let text = TextStyle {
                font: styles.fonts.regular,
                size: Type::UI.size,
                line_height: Type::UI.line,
                paint: Paint::indexed(if selected { role::TEXT } else { role::TEXT_2 }),
                ..styles.row_title
            };
            let pressed = ui
                .control(Id::new(label), Role::Button, label, &look, |ui, _| {
                    ui.label(Id::new("l"), label, &text, false);
                })
                .clicked();
            if pressed {
                clicked = Some(at);
            }
        }
    });
    clicked
}
