//! The page with no session open, in the two forms the old viewer has.
//!
//! - Home, the new-session page: "What would you like to do?" over a
//!   message box. A window launched with no session to open starts here.
//! - "Ready when you are", a card with a "New directory session" button
//!   and "Start without a project": the pane after a session the window
//!   was asked to open is not there, or after the last tab closed. With no
//!   session listed at all it says "Start your first session" instead.
//!
//! The Home box takes the first message; sending it asks the server for a
//! session (`start.rs`). "New directory session" opens the directory page;
//! "Start without a project" starts a General session at once.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, TextFieldState, Ui};

use super::controls::{Button, Kind as ButtonKind, button};
use super::{composer, mentions};
use crate::icons::{Icon, Mark};
use crate::mention::{Kind, Mention};
use crate::theme::{Styles, Type, height, scale, slots, space};

/// What the page needs to know.
#[derive(Copy, Clone, Debug)]
pub struct Facts<'a> {
    /// The window's height, for where the heading sits.
    pub height: f32,
    /// Some machine lists a session.
    pub any_sessions: bool,
    /// The only machine, when there is one: "Runs on local".
    pub machine: Option<&'a str>,
}

/// Which page, from what the window knows: `home` is true for a window
/// that has not opened any session and waits for none.
pub fn is_home(ever_opened: bool, waiting_for_one: bool) -> bool {
    !ever_opened && !waiting_for_one
}

/// The strings of the card, by whether any session is listed.
pub fn card_words(any_sessions: bool) -> (&'static str, &'static str) {
    if any_sessions {
        (
            "Ready when you are",
            "Open a session from the sidebar, or start something new.",
        )
    } else {
        (
            "Start your first session",
            "Choose a directory or project to work in.",
        )
    }
}

fn sized(base: TextStyle, size: f32, weight_font: Option<ev_draw::text::FontId>) -> TextStyle {
    TextStyle {
        size,
        line_height: scale::line(size),
        font: weight_font.unwrap_or(base.font),
        ..base
    }
}

/// What the reader did on the card.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Out {
    /// "New directory session".
    pub directory: bool,
    /// "Start without a project".
    pub general: bool,
}

/// What Home shows besides its box.
pub(crate) struct HomeFacts<'a> {
    /// The window's height, for where the heading sits.
    pub height: f32,
    /// The mentions taken, as chips in the box.
    pub mentions: &'a [Mention],
    /// Where the session will run.
    pub line: &'a mentions::Line,
    /// The picker, while the box holds an `@` query.
    pub picker: Option<mentions::PickerView<'a>>,
    /// Why a mention or a start was refused.
    pub notice: Option<&'a str>,
}

/// What the reader did on Home.
// independent things a frame's keys and clicks can say, not a state machine
#[allow(clippy::struct_excessive_bools)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct HomeOut {
    /// A message was sent from the box.
    pub submitted: bool,
    /// Escape in the box, not taken by the picker.
    pub escaped: bool,
    /// The box's text changed.
    pub changed: bool,
    /// Keys the picker and the chips took.
    pub keys: mentions::Keys,
    /// A row of the picker was clicked.
    pub clicked: Option<usize>,
    /// A press outside the picker and the box.
    pub dismissed: bool,
    /// The remove control of a chip.
    pub remove: Option<usize>,
    /// A word of the line under the box: change that part.
    pub change: Option<Kind>,
}

/// The placeholder of Home's box.
pub const PLACEHOLDER: &str = "Send a message. Type @ to add context";

/// The new-session page, under the strip's 36 points: the heading, the
/// box (the composer's field, with the taken mentions as chips before the
/// text), the line that says where the session runs, and the picker.
/// `focus` puts the keyboard in the box.
pub(crate) fn home(
    ui: &mut Ui,
    styles: &Styles,
    facts: &HomeFacts,
    message: &mut TextFieldState,
    focus: &mut bool,
    marks: &mut Vec<Mark>,
) -> HomeOut {
    let mut out = HomeOut::default();
    let t = ui.theme();
    let background = t.background;
    // the old page measures from the window's top, where the bar is
    let top = if facts.height < 650.0 {
        28.0
    } else {
        (facts.height * 0.20).min(180.0)
    };
    let page = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .fill(background)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("home"), &page, |ui| {
        let column = Style::column()
            .size(
                Sizing::grow_between(0.0, scale::READING_MEASURE + 2.0 * scale::READING_INSET),
                Sizing::FIT,
            )
            .padding(Edges {
                left: scale::READING_INSET,
                right: scale::READING_INSET,
                top: (top - height::STRIP).max(0.0),
                bottom: 0.0,
            })
            .gap(space::S8);
        ui.container(Id::new("column"), &column, |ui| {
            let heading = TextStyle {
                font: styles.fonts.bold,
                size: Type::DISPLAY.size,
                line_height: Type::DISPLAY.line,
                ..styles.body
            };
            // the heading's text on the box's text edge, 16 above the box
            let gap = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .padding(Edges {
                    left: space::S12,
                    right: space::S12,
                    top: 0.0,
                    bottom: space::S8,
                })
                .align(Align::Start, Align::Center);
            ui.container(Id::new("heading-box"), &gap, |ui| {
                ui.label(
                    Id::new("heading"),
                    "What would you like to do?",
                    &heading,
                    false,
                );
            });
            message_box(ui, styles, facts, message, focus, marks, &mut out);
            if let Some(view) = &facts.picker {
                let picked = mentions::picker(ui, styles, Id::new("message"), view);
                out.clicked = picked.clicked;
                out.dismissed = picked.dismissed;
            }
            out.change = mentions::line(ui, styles, facts.line);
            if let Some(notice) = facts.notice {
                let at = Style::row()
                    .size(Sizing::GROW, Sizing::FIT)
                    .padding(Edges::xy(space::S12, 0.0));
                ui.container(Id::new("notice-box"), &at, |ui| {
                    ui.label(Id::new("notice"), notice, &styles.error, true);
                });
            }
        });
    });
    out
}

/// The box: the composer's field (its edge, radius, padding and caret),
/// drawn by a row that holds the chips and then the text, so that the
/// chips sit in the box. The row draws the field's edge, focused or not.
fn message_box(
    ui: &mut Ui,
    styles: &Styles,
    facts: &HomeFacts,
    message: &mut TextFieldState,
    focus: &mut bool,
    marks: &mut Vec<Mark>,
    out: &mut HomeOut,
) {
    let field = composer::field_style(ui);
    let id = Id::new("message");
    let full = Id::within(ui.scoped(id), Id::new("message-field"));
    let edge = if ui.focused() == Some(full) {
        field.focus_border
    } else {
        field.border
    };
    let mut style = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .radius(field.radius)
        .padding(field.padding)
        .align(Align::Start, Align::Start);
    if let Some(fill) = field.fill {
        style = style.fill(fill);
    }
    if let Some((width, paint)) = edge {
        style = style.border(width, paint);
    }
    ui.group(id, Role::Group, "New session message", &style, |ui| {
        out.remove = mentions::chips(ui, styles, facts.mentions, marks);
        if std::mem::take(focus) {
            ui.focus(Id::new("message-field"));
        }
        let at_start = message.selection() == (0, 0);
        out.keys = mentions::keys(
            ui,
            full,
            facts.picker.is_some(),
            at_start,
            !facts.mentions.is_empty(),
        );
        let mut inner = field;
        inner.padding = Edges::all(0.0);
        inner.fill = None;
        inner.border = None;
        inner.radius = 0.0;
        // the row draws the edge: a ring of no ink, as `None` would give
        // the toolkit's own
        inner.focus_border = Some((0.0, Paint::indexed(slots::FAINT)));
        // while the picker shows, Tab takes its row instead of moving focus
        inner.wants_tabs = facts.picker.is_some();
        let response = ui.text_field(Id::new("message-field"), message, PLACEHOLDER, &inner);
        out.submitted = response.submitted && !message.text().trim().is_empty();
        // Escape that closed the picker does not close the page
        out.escaped = response.escaped && !out.keys.dismiss;
        out.changed = response.changed;
    });
}

/// The card: "Ready when you are", or the first-session words.
pub fn ready(ui: &mut Ui, styles: &Styles, facts: &Facts, marks: &mut Vec<Mark>) -> Out {
    let mut out = Out::default();
    let (title, body) = card_words(facts.any_sessions);
    let t = ui.theme();
    let background = t.background;
    let page = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .fill(background)
        // the old card sits about 9 points under the center of the whole
        // window, bar included (measured in the pair)
        .padding(Edges {
            left: 24.0,
            right: 24.0,
            top: 24.0,
            bottom: 24.0 + height::STRIP - 18.0,
        })
        .align(Align::Center, Align::Center);
    ui.container(Id::new("ready"), &page, |ui| {
        let card = Style::column()
            .size(Sizing::grow_between(0.0, 320.0), Sizing::FIT)
            .align(Align::Start, Align::Start);
        ui.container(Id::new("card"), &card, |ui| {
            let glyph = Style::row().size(Sizing::Fixed(24.0), Sizing::Fixed(24.0));
            marks.push(Mark {
                id: ui.scoped(Id::new("icon")),
                icon: Icon::MessageSquarePlus,
                size: 24.0,
                slot: ev_ui::slot::TEXT_DIM,
            });
            ui.container(Id::new("icon"), &glyph, |_| {});
            ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(16.0));
            let medium = styles.crumb_title.font;
            ui.label(
                Id::new("title"),
                title,
                &sized(styles.body, 20.0, Some(medium)),
                false,
            );
            ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(8.0));
            let words = TextStyle {
                paint: Paint::indexed(ev_ui::slot::TEXT_DIM),
                line_height: 19.5,
                ..styles.body
            };
            ui.label(Id::new("body"), body, &words, true);
            ui.spacer(Sizing::Fixed(1.0), Sizing::Fixed(20.0));
            actions(ui, styles, marks, &mut out);
        });
    });
    out
}

/// "New directory session" (the one primary action of the pane) and
/// "Start without a project" (a ghost button with a plus).
fn actions(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>, out: &mut Out) {
    out.directory = button(
        ui,
        styles,
        None,
        Id::new("new-directory"),
        Button::new(ButtonKind::Primary, "New directory session"),
    );
    out.general = button(
        ui,
        styles,
        Some(marks),
        Id::new("start-general"),
        Button::new(ButtonKind::Ghost, "Start without a project").icon(Icon::Plus),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_says_what_the_old_one_says() {
        assert_eq!(
            card_words(true),
            (
                "Ready when you are",
                "Open a session from the sidebar, or start something new."
            )
        );
        assert_eq!(card_words(false).0, "Start your first session");
    }

    #[test]
    fn home_is_for_a_window_that_opened_nothing_and_waits_for_nothing() {
        assert!(is_home(false, false));
        assert!(!is_home(true, false));
        assert!(!is_home(false, true));
    }
}
