//! Synthetic component pages inside the native showcase window.

use ev_draw::color::{Paint, Rgba};
use ev_draw::text::TextStyle;
use ev_ui::{Align, Direction, Edges, Id, Sizing, Style, TextFieldState, TextFieldStyle, Ui};

use super::controls::{Button, Kind, State, button, button_as, field_edge};
use crate::icons::{Icon, Mark};
use crate::theme::{Styles, radius, role, space};

/// A component section available in the synthetic showcase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Buttons,
    Composers,
}

/// Retained widget state; normal application windows do not allocate it.
pub struct Gallery {
    section: Section,
    composers: super::composer::gallery::Atlas,
    fields: [TextFieldState; 2],
    focus_field: bool,
}

impl Gallery {
    pub fn new(section: Section) -> Self {
        Self {
            section,
            composers: super::composer::gallery::Atlas::new(),
            fields: std::array::from_fn(|_| TextFieldState::default()),
            focus_field: section == Section::Buttons,
        }
    }

    /// Returns a requested whole-window appearance change.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        keys: &crate::keys::Keys,
        marks: &mut Vec<Mark>,
        dark: bool,
    ) -> Option<bool> {
        let mut appearance = None;
        let page = Style::column()
            .grow()
            .padding(Edges::all(space::S12))
            .gap(space::S8);
        ui.container(Id::new("component-gallery"), &page, |ui| {
            let narrow = ui.input().size.w < 700.0;
            let navigation = if narrow {
                Style::column()
            } else {
                Style::row()
            }
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S8)
            .align(
                Align::Start,
                if narrow { Align::Start } else { Align::Center },
            );
            ui.container(Id::new("navigation"), &navigation, |ui| {
                ui.label(
                    Id::new("title"),
                    "Synthetic component states",
                    &styles.title,
                    false,
                );
                let controls = Style::row().size(Sizing::FIT, Sizing::FIT).gap(space::S8);
                ui.container(Id::new("controls"), &controls, |ui| {
                    for (at, section, label) in [
                        (0, Section::Composers, "Composers"),
                        (1, Section::Buttons, "Buttons"),
                    ] {
                        if button(
                            ui,
                            styles,
                            None,
                            Id::new("section").with(at),
                            Button::new(Kind::Secondary, label).on(self.section == section),
                        ) {
                            self.section = section;
                        }
                    }
                    if button(
                        ui,
                        styles,
                        None,
                        Id::new("appearance"),
                        Button::new(Kind::Secondary, if dark { "Light" } else { "Dark" }),
                    ) {
                        appearance = Some(!dark);
                    }
                    if button(
                        ui,
                        styles,
                        None,
                        Id::new("reset"),
                        Button::new(Kind::Ghost, "Reset"),
                    ) {
                        self.composers = super::composer::gallery::Atlas::new();
                        self.fields = std::array::from_fn(|_| TextFieldState::default());
                        self.focus_field = false;
                    }
                });
            });
            ui.label(
                Id::new("local-only"),
                "Real widgets · local interactions only · no requests are sent",
                &styles.small,
                true,
            );
            ui.scroll(
                Id::new("specimens"),
                &Style::column().grow(),
                |ui| match self.section {
                    Section::Buttons => {
                        buttons(ui, styles, marks, &mut self.fields, &mut self.focus_field);
                    }
                    Section::Composers => self.composers.show(ui, styles, keys, marks),
                },
            );
        });
        appearance
    }
}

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
fn buttons(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    fields: &mut [TextFieldState; 2],
    focus_field: &mut bool,
) {
    // a narrow window lays the four states out two by two
    let narrow = ui.input().size.w < 900.0;
    let per = if narrow { 2 } else { STATES.len() };
    let page = Style::column()
        .grow()
        .padding(Edges::all(if narrow { space::S16 } else { space::S32 }))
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
                let grid = Style::column().gap(space::S4);
                ui.container(Id::new("grid"), &grid, |ui| {
                for (line_at, line) in STATES.chunks(per).enumerate() {
                let states = Style::row().gap(space::S8).align(Align::Start, Align::Center);
                ui.container(Id::new("line").with(line_at as u64), &states, |ui| {
                for (n, (state, word)) in line.iter().copied().enumerate() {
                    let state_at = line_at * per + n;
                    let mut spec = Button::new(kind, word);
                    if kind == Kind::Danger {
                        spec = spec.icon(Icon::Square);
                    } else if kind == Kind::Primary {
                        spec = spec.icon_after(Icon::ArrowUp);
                    }
                    // the keyboard ring around the rest button of each kind
                    // (a sample: the window draws the real one on Tab); the
                    // others get a clear wrapper of the same size
                    let ring = if state == State::Rest {
                        Paint::indexed(role::BLUE)
                    } else {
                        Paint::Literal(Rgba::TRANSPARENT)
                    };
                    let wrap = Style::row()
                        .padding(Edges::all(1.0))
                        .radius(radius::CONTROL + 1.0)
                        .border(2.0, ring);
                    ui.container(Id::new("w").with(row_at as u64).with(state_at as u64), &wrap, |ui| {
                        button_as(
                            ui,
                            styles,
                            Some(marks),
                            Id::new("b").with(row_at as u64).with(state_at as u64),
                            spec.enabled(state != State::Disabled),
                            Some(state),
                        );
                    });
                }
                });
                }
                });
            });
        }
        ui.label(
            Id::new("note"),
            "Keyboard focus is drawn here as a sample around each Rest button (2 points, blue, 1 point outside). A text field shows focus with its edge: line_strong at rest, text_2 at 1.5 points while focused.",
            &styles.small,
            true,
        );
        let field_row = Style {
            direction: if narrow { Direction::Column } else { Direction::Row },
            ..Style::row()
        }
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S16);
        ui.container(Id::new("fields"), &field_row, |ui| {
            for (at, (name, state)) in ["First field", "Second field"]
                .into_iter()
                .zip(fields.iter_mut())
                .enumerate()
            {
                let t = ui.theme();
                let mut style = TextFieldStyle::from_theme(t);
                style.radius = radius::BLOCK;
                style.padding = Edges::xy(space::S12, space::S12);
                style.fill = Some(t.background);
                style.placeholder = TextStyle {
                    paint: Paint::indexed(role::TEXT_2),
                    ..t.body
                };
                field_edge(&mut style);
                let column = Style::column().size(Sizing::Fixed(280.0), Sizing::FIT);
                ui.container(Id::new("field-box").with(at as u64), &column, |ui| {
                    if at == 1 && std::mem::take(focus_field) {
                        ui.focus(Id::new("field").with(1));
                    }
                    ui.text_field(Id::new("field").with(at as u64), state, name, &style);
                });
            }
        });
    });
}
