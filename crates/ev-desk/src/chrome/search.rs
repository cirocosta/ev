//! The find bar floats at the top right of the conversation or document.
//!
//! ```text
//!                         8
//!   .--------------------------------------------.
//!   | [ Search this chat         ]  3/27  ^  v  x | 8
//!   '--------------------------------------------'
//! ```
//!
//! The surface is [`Popup::MENU`]'s panel; the field is a control tall
//! with the field's resting and focused edges; the count is in the label
//! role's readable secondary ink; Previous, Next and Close are icon
//! buttons; 8 between the parts and 8 from the column's top and right edges.
//!
//! Keys in the field: Enter goes to the next match, Shift-Enter to the
//! previous one, Esc closes the search (see `feed::search`).

use ev_draw::color::Paint;
use ev_draw::geom::Point;
use ev_draw::text::TextStyle;
use ev_host::{Event, Key, KeyState};
use ev_ui::{Align, Anchor, Direction, Edges, Id, Sizing, Style, TextFieldStyle, Ui};

use super::controls::{self, IconButton, icon_button};
use super::popup::Popup;
use crate::icons::{FloatMarks, Icon, Mark};
use crate::theme::{Styles, height, role, space};

/// The bar's width when the column has the room.
const WIDTH: f32 = 400.0;
/// From the content column's top and right edges.
const MARGIN: f32 = space::S8;
/// The bar's height: a control and the popup's padding around it.
const HEIGHT: f32 = height::CONTROL + 2.0 * Popup::MENU.padding;
/// How much of the feed's top the bar covers, with a gap under it: a
/// match the search goes to shows below it.
pub const REVEAL_INSET: f32 = MARGIN + HEIGHT + space::S8;

/// What the reader did in the bar during a frame.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
// independent facts of one frame, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Outcome {
    /// The query changed.
    pub changed: bool,
    /// Shift-Enter or the previous-match button.
    pub previous: bool,
    /// The next-match button.
    pub next: bool,
    /// Enter in the field (the caller decides whether to step or commit).
    pub submitted: bool,
    /// Esc in the field or the close button.
    pub close: bool,
}

/// The field: a control tall, the field's edges, no fill of its own on
/// the raised surface, its text one chrome bleed in.
fn field_style(ui: &Ui, styles: &Styles, popup: &Popup) -> TextFieldStyle {
    let mut style = TextFieldStyle::from_theme(ui.theme()).single_line();
    style.radius = popup.row_radius();
    style.padding = Edges::xy(
        popup.inset - controls::EDGE,
        (height::CONTROL - styles.ui.line_height) / 2.0 - controls::EDGE,
    );
    style.fill = None;
    controls::field_edge(&mut style);
    style.text = styles.ui;
    style.caret = Paint::indexed(role::TEXT);
    // the placeholder says what the field is for: the second ink
    style.placeholder = TextStyle {
        paint: Paint::indexed(role::TEXT_2),
        ..styles.ui
    };
    style
}

/// The file editor's find bar in the same look (`ev-edit` cannot name
/// the desk's tokens): the popup panel, the field, the count in the
/// label role's readable secondary ink, and icon buttons painted by the
/// desk ([`editor_icons`]).
pub fn editor_look(ui: &Ui, styles: &Styles) -> ev_edit::editor::FindLook {
    let popup = Popup::MENU;
    let button = IconButton::CONTROL;
    ev_edit::editor::FindLook {
        panel: popup.panel(),
        width: WIDTH,
        margin: MARGIN,
        gap: space::S8,
        field: field_style(ui, styles, &popup),
        count: TextStyle {
            paint: Paint::indexed(role::TEXT_2),
            ..styles.label
        },
        button: button.size.0,
        button_radius: button.radius,
        icon: Some(button.icon),
    }
}

/// Notes the icons of an editor's find bar, when it shows, in `marks`:
/// they paint in the bar's float.
pub fn editor_icons(editor: &ev_edit::editor::Editor, marks: &mut FloatMarks) {
    let Some(icons) = editor.find_icons() else {
        return;
    };
    let step = IconButton::CONTROL.enabled(icons.steps);
    for (id, icon, look) in [
        (icons.previous, Icon::ChevronUp, step),
        (icons.next, Icon::ChevronDown, step),
        (icons.close, Icon::X, IconButton::CONTROL),
    ] {
        marks.marks().push(Mark {
            id,
            icon,
            size: look.icon,
            slot: look.ink(),
        });
    }
    marks.seal(icons.float);
}

/// Presentation state borrowed from any find implementation.
pub struct Input<'a> {
    pub field: &'a mut ev_ui::TextFieldState,
    pub count: &'a str,
    pub any: bool,
    pub focus: bool,
}

/// Declares a clipped bar at the target's top right, shifted down by
/// `down` to avoid an early match. Icons go to `marks`, which paint in
/// the float's layer.
pub fn bar(
    ui: &mut Ui,
    styles: &Styles,
    Input {
        field: state,
        count: words,
        any,
        focus,
    }: Input<'_>,
    marks: &mut FloatMarks,
    (target, width): (Id, f32),
    down: f32,
    placeholder: &str,
) -> Outcome {
    let popup = Popup::MENU;
    let width = (width - 2.0 * MARGIN).clamp(1.0, WIDTH);
    let panel = Style {
        direction: Direction::Row,
        ..popup.panel()
    }
    .size(Sizing::Fixed(width), Sizing::Fixed(HEIGHT))
    .gap(space::S8)
    .align(Align::Start, Align::Center);
    let corner = Anchor::Inside {
        id: target,
        x: Align::End,
        y: Align::Start,
        offset: Point::new(-MARGIN, MARGIN + down),
    };
    let field = field_style(ui, styles, &popup);
    let count = TextStyle {
        paint: Paint::indexed(role::TEXT_2),
        ..styles.label
    };
    let float = ui.scoped(Id::new("find"));
    let mut out = Outcome::default();
    ui.floating_clipped(Id::new("find"), corner, target, &panel, |ui| {
        let room = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("query"), &room, |ui| {
            if focus {
                ui.focus(Id::new("field"));
            }
            let id = ui.scoped(Id::new("field"));
            let typed = ui.text_field(Id::new("field"), state, placeholder, &field);
            out.changed = typed.changed;
            out.submitted = typed.submitted;
            out.close = typed.escaped;
            // the field leaves Shift-Enter alone on one line
            for e in ui.events() {
                if let Event::Key(k) = &e.event
                    && e.target == Some(id)
                    && !e.consumed()
                    && k.state == KeyState::Down
                    && k.key == Key::Enter
                    && k.modifiers.shift()
                {
                    out.previous = true;
                    e.consume();
                }
            }
        });
        ui.label(Id::new("count"), words, &count, false);
        let step = IconButton::CONTROL.enabled(any);
        out.previous |= icon_button(
            ui,
            marks.marks(),
            Id::new("previous"),
            "Previous match",
            Icon::ChevronUp,
            step,
        );
        out.next |= icon_button(
            ui,
            marks.marks(),
            Id::new("next"),
            "Next match",
            Icon::ChevronDown,
            step,
        );
        out.close |= icon_button(
            ui,
            marks.marks(),
            Id::new("close"),
            "Close search",
            Icon::X,
            IconButton::CONTROL,
        );
    });
    marks.seal(float);
    out
}
