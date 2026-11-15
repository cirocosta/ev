//! The search field that takes the composer's place: "Search this chat",
//! how many matches there are and which one the reader is on, and
//! buttons for the previous and the next match.
//!
//! The field is one line. Enter keeps the query and moves the keyboard to
//! the feed, where `n` and `N` move between matches, `/` edits the query
//! again and Esc leaves search (see `feed::search`).

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldStyle, Ui};

use crate::feed::search::Search;
use crate::theme::{size, slots};

/// What the reader did in the bar during a frame.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
// independent facts of one frame, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Outcome {
    /// The query changed.
    pub changed: bool,
    /// Enter: keep the query.
    pub submitted: bool,
    /// Esc in the field.
    pub escaped: bool,
    /// The previous-match button was clicked.
    pub previous: bool,
    /// The next-match button was clicked.
    pub next: bool,
}

/// Declares the bar.
pub fn bar(ui: &mut Ui, search: &mut Search) -> Outcome {
    let t = ui.theme();
    let (surface, caption, body, radius) = (t.surface, t.caption, t.body, t.radius);
    let mut style = TextFieldStyle::from_theme(t);
    style.single_line = true;
    style.max_lines = 1;
    style.radius = radius + 4.0;
    style.placeholder = TextStyle {
        paint: Paint::indexed(slots::FAINT),
        ..body
    };
    let outer = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .fill(surface)
        .padding(Edges::xy(size::INSET, 12.0))
        .align(Align::Center, Align::Start);
    let mut out = Outcome::default();
    ui.container(Id::new("search-bar"), &outer, |ui| {
        let column = Style::row()
            .size(Sizing::grow_between(0.0, size::MEASURE), Sizing::FIT)
            .gap(8.0)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("search-row"), &column, |ui| {
            if search.take_focus() {
                ui.focus(Id::new("search-field"));
            }
            let field = ui.text_field(
                Id::new("search-field"),
                &mut search.field,
                "Search this chat",
                &style,
            );
            out.changed = field.changed;
            out.submitted = field.submitted;
            out.escaped = field.escaped;
            ui.label(Id::new("count"), search.count(), &caption, false);
            let button = Style::row()
                .padding(Edges::xy(8.0, 5.0))
                .radius(6.0)
                .align(Align::Center, Align::Center);
            let previous = ui.clickable(
                Id::new("previous"),
                Role::Button,
                "Previous match",
                &button,
                |ui, _| ui.label(Id::new("l"), "\u{2191}", &caption, false),
            );
            let next = ui.clickable(
                Id::new("next"),
                Role::Button,
                "Next match",
                &button,
                |ui, _| ui.label(Id::new("l"), "\u{2193}", &caption, false),
            );
            out.previous = previous.clicked();
            out.next = next.clicked();
        });
    });
    out
}
