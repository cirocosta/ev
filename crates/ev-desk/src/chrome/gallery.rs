//! Synthetic component pages inside the native showcase window.

use ev_draw::color::{Paint, Rgba};
use ev_draw::text::TextStyle;
use ev_ui::{
    Align, Context, Direction, Edges, Id, LogicalLayoutCx, PaintCx, Sizing, Style, TextFieldState,
    TextFieldStyle, Ui,
};

use super::controls::{
    self, Button, IconButton, Kind, State, button, button_as, field_edge, icon_button, segmented,
};
use crate::icons::{Icon, Mark};
use crate::theme::{Styles, radius, role, slots, space};

/// A component section available in the synthetic showcase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Buttons,
    Composers,
    Changes,
    #[cfg(all(target_os = "linux", feature = "linux-capture"))]
    Images,
    #[cfg(all(target_os = "linux", feature = "linux-capture"))]
    HitProbe,
}

#[cfg(all(target_os = "linux", feature = "linux-capture"))]
pub const LAB_IMAGE_KEY: ev_draw::image::ImageKey = ev_draw::image::ImageKey(0x4556_4c41_4249_4d47);

/// Retained widget state; normal application windows do not allocate it.
pub struct Gallery {
    section: Section,
    composers: super::composer::gallery::Atlas,
    fields: [TextFieldState; 3],
    icon_on: bool,
    choice: usize,
    focus_field: bool,
    review: Option<crate::review::gallery::Gallery>,
    #[cfg(all(target_os = "linux", feature = "linux-capture"))]
    lab_image: Option<Id>,
    #[cfg(all(target_os = "linux", feature = "linux-capture"))]
    hit_probe: (bool, [u32; 2]),
}

impl Gallery {
    pub fn new(section: Section) -> Self {
        Self {
            section,
            composers: super::composer::gallery::Atlas::new(),
            fields: std::array::from_fn(|_| TextFieldState::default()),
            focus_field: section == Section::Buttons,
            icon_on: false,
            choice: 0,
            review: None,
            #[cfg(all(target_os = "linux", feature = "linux-capture"))]
            lab_image: None,
            #[cfg(all(target_os = "linux", feature = "linux-capture"))]
            hit_probe: (false, [0; 2]),
        }
    }

    #[cfg(all(target_os = "linux", feature = "linux-capture"))]
    pub(crate) fn hit_probe(&mut self) -> bool {
        if self.section != Section::HitProbe {
            return false;
        }
        self.hit_probe.0 = !self.hit_probe.0;
        true
    }

    pub(crate) fn logical_layout(&mut self, cx: &mut LogicalLayoutCx<'_>) -> bool {
        self.section == Section::Changes
            && self.review.as_mut().is_some_and(|review| review.layout(cx))
    }

    pub(crate) fn paint(&mut self, cx: &mut PaintCx) {
        #[cfg(all(target_os = "linux", feature = "linux-capture"))]
        if self.section == Section::Images
            && let Some(id) = self.lab_image
            && let Some(rect) = cx.rect(id)
            && let Some(clip) = cx.clip(id)
            && !rect.intersect(clip).is_empty()
        {
            let slot = cx.frame().slot(ev_draw::frame::Slot::new(
                ev_draw::geom::Point::default(),
                clip,
                1.0,
            ));
            cx.frame().image(
                ev_draw::image::ImageDraw::new(rect, LAB_IMAGE_KEY).radius(radius::CONTROL),
                slot,
            );
        }
        if self.section == Section::Changes
            && let Some(review) = &mut self.review
        {
            review.paint(cx);
        }
    }

    /// Returns a requested whole-window appearance change.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        cx: &Context,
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
            appearance = self.navigation(ui, styles, dark);
            ui.label(
                Id::new("local-only"),
                "Real widgets · local interactions only · no requests are sent",
                &styles.small,
                true,
            );
            if self.section == Section::Changes {
                self.review
                    .get_or_insert_with(|| crate::review::gallery::Gallery::new(cx))
                    .show(ui, cx, styles, marks);
                return;
            }
            ui.scroll(
                Id::new("specimens"),
                &Style::column().grow(),
                |ui| match self.section {
                    Section::Buttons => {
                        buttons(
                            ui,
                            styles,
                            marks,
                            &mut self.fields,
                            &mut self.focus_field,
                            &mut self.icon_on,
                            &mut self.choice,
                        );
                    }
                    Section::Composers => self.composers.show(ui, styles, keys, marks),
                    Section::Changes => {}
                    #[cfg(all(target_os = "linux", feature = "linux-capture"))]
                    Section::HitProbe => {
                        let second = usize::from(self.hit_probe.0);
                        ui.label(
                            Id::new("hit-probe-title"),
                            "Hit test fixture · F11 changes the button",
                            &styles.label,
                            true,
                        );
                        let label = ["Activate A", "Activate B"][second];
                        if button(
                            ui,
                            styles,
                            None,
                            Id::new("hit-probe-button").with(second as u64),
                            Button::new(Kind::Primary, label),
                        ) {
                            self.hit_probe.1[second] += 1;
                            println!("hit-probe activated {}", ["A", "B"][second]);
                        }
                        ui.label(
                            Id::new("hit-probe-counts"),
                            &format!("A: {}  B: {}", self.hit_probe.1[0], self.hit_probe.1[1]),
                            &styles.small,
                            true,
                        );
                    }
                    #[cfg(all(target_os = "linux", feature = "linux-capture"))]
                    Section::Images => {
                        ui.label(
                            Id::new("lab-img-title"),
                            "Attachment preview",
                            &styles.label,
                            true,
                        );
                        ui.label(
                            Id::new("lab-img-subtitle"),
                            "Changes · 837 × 812 PNG",
                            &styles.small,
                            true,
                        );
                        let width = (ui.input().size.w - 2.0 * space::S12).clamp(1.0, 837.0);
                        let height = (width * 812.0 / 837.0).floor();
                        let id = Id::new("linux-lab-image");
                        self.lab_image = Some(ui.scoped(id));
                        ui.container(
                            id,
                            &Style::column()
                                .size(Sizing::Fixed(width), Sizing::Fixed(height))
                                .radius(radius::CONTROL)
                                .fill(Paint::indexed(role::BG)),
                            |_| {},
                        );
                    }
                },
            );
        });
        appearance
    }

    fn navigation(&mut self, ui: &mut Ui, styles: &Styles, dark: bool) -> Option<bool> {
        let mut appearance = None;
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
            let controls = if ui.input().size.w < 460.0 {
                Style::column()
            } else {
                Style::row()
            }
            .size(Sizing::FIT, Sizing::FIT)
            .gap(space::S8);
            ui.container(Id::new("controls"), &controls, |ui| {
                let row = Style::row().size(Sizing::FIT, Sizing::FIT).gap(space::S8);
                ui.container(Id::new("sections"), &row, |ui| {
                    for (at, section, label) in [
                        (0, Section::Composers, "Composers"),
                        (1, Section::Buttons, "Controls"),
                        (2, Section::Changes, "Changes"),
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
                });
                ui.container(Id::new("actions"), &row, |ui| {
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
                        self.icon_on = false;
                        self.choice = 0;
                        self.review = None;
                    }
                });
            });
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
    states: &mut [TextFieldState; 3],
    focus_field: &mut bool,
    icon_on: &mut bool,
    choice: &mut usize,
) {
    // a narrow window lays the four states out two by two
    let narrow = ui.input().size.w < 900.0;
    let per = if narrow { 2 } else { STATES.len() };
    let page = Style::column()
        .grow()
        .padding(Edges::all(if narrow { space::S16 } else { space::S32 }))
        .gap(space::S16);
    ui.container(Id::new("gallery"), &page, |ui| {
        ui.label(Id::new("title"), "Controls", &styles.title, false);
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
        fields(ui, styles, states, focus_field, narrow);
        live_controls(ui, styles, marks, icon_on, choice, narrow);
    });
}

/// The retained normal and validation fields share the production field edge.
fn fields(
    ui: &mut Ui,
    styles: &Styles,
    fields: &mut [TextFieldState; 3],
    focus_field: &mut bool,
    narrow: bool,
) {
    let field_row = Style {
        direction: if narrow {
            Direction::Column
        } else {
            Direction::Row
        },
        ..Style::row()
    }
    .size(Sizing::GROW, Sizing::FIT)
    .gap(space::S16);
    ui.container(Id::new("fields"), &field_row, |ui| {
        for (at, (name, state)) in ["First field", "Second field", "Required field"]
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
            let invalid = at == 2 && state.text().trim().is_empty();
            if invalid {
                let danger = Paint::indexed(slots::FAILED);
                style.border = Some((controls::EDGE, danger));
                style.focus_border = Some((controls::FOCUS_EDGE, danger));
            }
            let column = Style::column().size(Sizing::Fixed(280.0), Sizing::FIT);
            ui.container(Id::new("field-box").with(at as u64), &column, |ui| {
                if at == 1 && std::mem::take(focus_field) {
                    ui.focus(Id::new("field").with(1));
                }
                let response = ui.text_field(Id::new("field").with(at as u64), state, name, &style);
                if response.changed && at == 2 && invalid != state.text().trim().is_empty() {
                    ui.request_frame();
                }
                if invalid {
                    ui.label(
                        Id::new("error"),
                        "A label is required.",
                        &TextStyle {
                            paint: Paint::indexed(slots::FAILED),
                            ..styles.label
                        },
                        true,
                    );
                }
            });
        }
    });
}

fn live_controls(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<Mark>,
    icon_on: &mut bool,
    choice: &mut usize,
    narrow: bool,
) {
    let examples = Style {
        direction: if narrow {
            Direction::Column
        } else {
            Direction::Row
        },
        ..Style::row()
    }
    .size(Sizing::GROW, Sizing::FIT)
    .gap(space::S24);
    ui.container(Id::new("interactive"), &examples, |ui| {
        let stack = Style::column()
            .size(Sizing::GROW, Sizing::FIT)
            .gap(space::S4);
        ui.container(Id::new("choices"), &stack, |ui| {
            ui.label(
                Id::new("heading"),
                "Live icon and segmented controls",
                &styles.label,
                false,
            );
            let row = Style::row()
                .gap(space::S12)
                .align(Align::Start, Align::Center);
            ui.container(Id::new("row"), &row, |ui| {
                if icon_button(
                    ui,
                    marks,
                    Id::new("toggle"),
                    "Toggle local icon",
                    Icon::Square,
                    IconButton::CONTROL.on(*icon_on),
                ) {
                    *icon_on = !*icon_on;
                    ui.request_frame();
                }
                if let Some(at) = segmented(
                    ui,
                    styles,
                    Id::new("choice"),
                    &["Read", "Edit", "Compare"],
                    *choice,
                ) {
                    *choice = at;
                    ui.request_frame();
                }
            });
            ui.label(
                Id::new("icon-status"),
                if *icon_on {
                    "Icon on locally"
                } else {
                    "Icon off locally"
                },
                &styles.label,
                false,
            );
            ui.label(
                Id::new("choice-status"),
                ["Selected: Read", "Selected: Edit", "Selected: Compare"][*choice],
                &styles.label,
                false,
            );
        });
        ui.container(Id::new("tokens"), &stack, |ui| {
            ui.label(
                Id::new("heading"),
                "Forced appearance · selected + focused",
                &styles.label,
                true,
            );
            let backing = Style::column()
                .size(Sizing::GROW, Sizing::FIT)
                .padding(Edges::all(space::S8))
                .fill(Paint::indexed(role::BG_SIDE));
            ui.container(Id::new("side"), &backing, |ui| {
                let selected = Style::column()
                    .size(Sizing::GROW, Sizing::FIT)
                    .padding(Edges::all(space::S8))
                    .fill(Paint::indexed(role::FILL_3));
                ui.container(Id::new("selected"), &selected, |ui| {
                    ui.label(
                        Id::new("secondary"),
                        "Secondary text · TEXT_2 on FILL_3 over BG_SIDE",
                        &styles.label,
                        true,
                    );
                });
            });
        });
    });
}
