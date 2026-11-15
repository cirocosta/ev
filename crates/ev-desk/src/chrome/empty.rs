//! The page with no session open, in the two forms the old viewer has.
//!
//! - Home, the new-session page: "What would you like to do?" over a
//!   message box. A window launched with no session to open starts here.
//! - "Ready when you are", a card with a "New directory session" button
//!   and "Start without a project": the pane after a session the window
//!   was asked to open is not there, or after the last tab closed. With no
//!   session listed at all it says "Start your first session" instead.
//!
//! The new-session composer does not exist yet: the box is drawn with its
//! placeholder, and the buttons are drawn and do nothing.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use crate::icons::{Icon, Mark};
use crate::theme::{Styles, scale, size, slots};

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

/// The new-session page, under a bar of `size::BAR` points.
pub fn home(ui: &mut Ui, styles: &Styles, facts: &Facts) {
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
                top: (top - size::BAR).max(0.0),
                bottom: 0.0,
            })
            .gap(12.0);
        ui.container(Id::new("column"), &column, |ui| {
            let heading = sized(styles.body, 24.0, None);
            // the heading's 39-point line and the 8 points under it
            let gap = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(47.0))
                .padding(Edges {
                    left: 0.0,
                    right: 0.0,
                    top: 0.0,
                    bottom: 8.0,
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
            let message = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(48.0))
                .fill(background)
                // the old box's ring while it has the keyboard: the muted
                // ink at 0.55 opacity
                .border(
                    1.0,
                    Paint::Indexed {
                        index: ev_draw::color::PaletteIndex(ev_ui::slot::TEXT_DIM),
                        alpha: 140,
                    },
                )
                .radius(8.0)
                .padding(Edges::xy(10.0, 0.0))
                .align(Align::Start, Align::Center);
            ui.group(
                Id::new("message"),
                Role::Group,
                "New session message",
                &message,
                |ui| {
                    let faint = TextStyle {
                        paint: Paint::indexed(slots::FAINT),
                        ..styles.body
                    };
                    ui.label(
                        Id::new("placeholder"),
                        "Send a message. Type @ to add context",
                        &faint,
                        false,
                    );
                },
            );
            if let Some(machine) = facts.machine {
                let note = format!("Runs on {machine}");
                ui.label(Id::new("runs-on"), &note, &styles.control_muted, false);
            }
        });
    });
}

/// The card: "Ready when you are", or the first-session words.
pub fn ready(ui: &mut Ui, styles: &Styles, facts: &Facts, marks: &mut Vec<Mark>) {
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
            bottom: 24.0 + size::BAR - 18.0,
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
            actions(ui, styles, marks);
        });
    });
}

/// "New directory session" and "Start without a project": the pages they
/// lead to do not exist yet, so both are drawn and inert.
fn actions(ui: &mut Ui, styles: &Styles, marks: &mut Vec<Mark>) {
    let primary = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(30.0))
        .padding(Edges::xy(14.0, 0.0))
        .fill(Paint::indexed(ev_ui::slot::TEXT))
        .radius(8.0)
        .align(Align::Center, Align::Center);
    let on_ink = TextStyle {
        paint: Paint::indexed(ev_ui::slot::BACKGROUND),
        ..sized(styles.body, 13.0, Some(styles.crumb_title.font))
    };
    ui.group(
        Id::new("new-directory"),
        Role::Button,
        "New directory session",
        &primary,
        |ui| ui.label(Id::new("l"), "New directory session", &on_ink, false),
    );
    let plain = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(30.0))
        .gap(6.0)
        .align(Align::Start, Align::Center);
    ui.group(
        Id::new("start-general"),
        Role::Button,
        "Start without a project",
        &plain,
        |ui| {
            let glyph = Style::row().size(Sizing::Fixed(12.0), Sizing::Fixed(12.0));
            marks.push(Mark {
                id: ui.scoped(Id::new("plus")),
                icon: Icon::Plus,
                size: 12.0,
                slot: slots::FAINT,
            });
            ui.container(Id::new("plus"), &glyph, |_| {});
            let muted = sized(styles.body, 13.0, None);
            let muted = TextStyle {
                paint: Paint::indexed(ev_ui::slot::TEXT_DIM),
                ..muted
            };
            ui.label(Id::new("l"), "Start without a project", &muted, false);
        },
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
