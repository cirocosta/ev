//! The page of every button: each kind in rest, hover, pressed and
//! disabled, side by side, and the keyboard focus ring around one. A
//! showcase pose lays it out so the component can be judged in light and
//! dark; the reader never reaches it.

use ev_draw::color::Paint;
use ev_ui::{Align, Edges, Id, Sizing, Style, Ui};

use super::controls::{Button, Kind, State, button_as};
use crate::icons::{Icon, Mark};
use crate::theme::{Styles, radius, role, space};

const KINDS: [(Kind, &str); 6] = [
    (Kind::Primary, "Primary"),
    (Kind::Attention, "Attention"),
    (Kind::Secondary, "Secondary"),
    (Kind::Ghost, "Ghost"),
    (Kind::Danger, "Danger"),
    (Kind::Link, "Link"),
];

const STATES: [(State, &str); 4] = [
    (State::Rest, "Rest"),
    (State::Hover, "Hover"),
    (State::Pressed, "Pressed"),
    (State::Disabled, "Disabled"),
];

/// Declares the page.
pub fn buttons(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>) {
    let page = Style::column()
        .grow()
        .padding(Edges::all(space::S32))
        .gap(space::S16);
    ui.container(Id::new("gallery"), &page, |ui| {
        ui.label(Id::new("title"), "Buttons", &styles.title, false);
        let row = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S24)
            .align(Align::Start, Align::Center);
        for (row_at, (kind, name)) in KINDS.into_iter().enumerate() {
            ui.container(Id::new("row").with(row_at as u64), &row, |ui| {
                let head = Style::row().size(Sizing::Fixed(96.0), Sizing::FIT);
                ui.container(Id::new("name"), &head, |ui| {
                    ui.label(Id::new("l"), name, &styles.small, false);
                });
                for (state_at, (state, word)) in STATES.into_iter().enumerate() {
                    let mut spec = Button::new(kind, word);
                    if kind == Kind::Danger {
                        spec = spec.icon(Icon::Square);
                    } else if kind == Kind::Primary {
                        spec = spec.icon_after(Icon::ArrowUp);
                    }
                    button_as(
                        ui,
                        styles,
                        Some(marks),
                        Id::new("b").with(row_at as u64).with(state_at as u64),
                        spec.enabled(state != State::Disabled),
                        Some(state),
                    );
                }
            });
        }
        ui.label(
            Id::new("ring-note"),
            "Keyboard focus (drawn here as a sample: 2 points, blue, 1 point outside)",
            &styles.small,
            false,
        );
        // the ring as the toolkit draws it: a transparent quad one point
        // larger than the control, with the control's radius plus one
        let ring = Style::row()
            .padding(Edges::all(1.0))
            .radius(radius::CONTROL + 1.0)
            .border(2.0, Paint::indexed(role::BLUE));
        ui.container(Id::new("ring"), &ring, |ui| {
            button_as(
                ui,
                styles,
                None,
                Id::new("focused"),
                Button::new(Kind::Secondary, "Focused"),
                Some(State::Rest),
            );
        });
    });
}
