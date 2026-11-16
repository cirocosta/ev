//! The notification panel behind the bell: unread notifications under
//! Today and Earlier, each a card with its actions, "Mark all read" in
//! the header and `All caught up` when there is nothing.
//!
//! It floats under the bell, 380 points wide, and is declared in the
//! bell's scope, as a menu is under its trigger, in the popup look
//! (`chrome::popup`). A card: the title in the ui role at 500, the body
//! in the label role's second ink, where and when in the caption role,
//! the actions right-aligned, 8 apart. The cards are built by
//! `crate::inbox::Notices::build`; this only declares them.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Anchor, Edges, Id, Role, Side, Sizing, Style, Ui};

use super::controls::{Button, Kind, button};
use super::popup::Popup;
use crate::inbox::{Card, Out, View};
use crate::theme::{Styles, height, role, space};

/// The panel's width.
const WIDTH: f32 = 380.0;
/// The tallest the panel gets.
const HEIGHT: f32 = 700.0;
/// The least the panel keeps, in a short window.
const LEAST: f32 = 120.0;

/// Declares the panel under `bell`. `window` is the window's size.
pub fn panel(
    ui: &mut Ui,
    styles: &Styles,
    view: &View,
    bell: Id,
    window: (f32, f32),
    out: &mut Out,
) {
    if ui.pressed_outside(bell) {
        out.close = true;
        return;
    }
    let popup = Popup::MENU;
    // within the window: the strip above and a margin below
    let width = (window.0 - 2.0 * space::S16).clamp(1.0, WIDTH);
    let height = (window.1 - height::STRIP - space::S32).clamp(LEAST, HEIGHT);
    let style = popup
        .panel()
        .size(Sizing::Fixed(width), Sizing::fit(0.0, height));
    let at = Anchor::Node {
        id: bell,
        side: Side::Below,
        align: Align::End,
        offset: ev_draw::geom::Point::new(0.0, space::S4),
    };
    ui.floating(Id::new("inbox"), at, &style, |ui| {
        header(ui, styles, view, out);
        if view.cards.is_empty() {
            nothing(ui, styles);
            return;
        }
        let body = Style::column()
            .size(Sizing::GROW, Sizing::fit(0.0, height - height::STRIP))
            .gap(space::S4);
        ui.scroll(Id::new("inbox-list"), &body, |ui| {
            if view.today > 0 {
                day(ui, styles, "Today", 0);
            }
            for (at, card) in view.cards.iter().enumerate() {
                if at == view.today {
                    day(ui, styles, "Earlier", at as u64 + 1);
                }
                self::card(ui, styles, card, at, out);
            }
            if view.more > 0 {
                let faint = Style::row().padding(Edges::xy(popup.inset, space::S8));
                ui.container(Id::new("more"), &faint, |ui| {
                    ui.label(Id::new("l"), &view.more_text, &styles.caption, false);
                });
            }
        });
    });
}

fn header(ui: &mut Ui, styles: &Styles, view: &View, out: &mut Out) {
    // the heading on the cards' text edge; Mark all read's box ends on
    // the panel's padding
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::STRIP))
        .padding(Edges {
            left: Popup::MENU.inset,
            right: 0.0,
            top: 0.0,
            bottom: 0.0,
        })
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("inbox-head"), &row, |ui| {
        ui.label(Id::new("title"), "Notifications", &styles.ui_strong, false);
        if !view.header.is_empty() {
            ui.label(Id::new("count"), &view.header, &styles.caption, false);
        }
        ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
        if !view.cards.is_empty()
            && button(
                ui,
                styles,
                None,
                Id::new("read-all"),
                Button::new(Kind::Ghost, "Mark all read").chrome(),
            )
        {
            out.read_all = true;
        }
    });
}

fn nothing(ui: &mut Ui, styles: &Styles) {
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(0.0, space::S32))
        .gap(space::S4)
        .align(Align::Center, Align::Center);
    ui.container(Id::new("caught-up"), &column, |ui| {
        ui.label(Id::new("a"), "All caught up", &styles.ui, false);
        ui.label(
            Id::new("b"),
            "New notifications will appear here",
            &styles.label,
            false,
        );
    });
}

fn day(ui: &mut Ui, styles: &Styles, label: &str, at: u64) {
    Popup::MENU.section(ui, styles, Id::new("day").with(at), label);
}

fn card(ui: &mut Ui, styles: &Styles, card: &Card, at: usize, out: &mut Out) {
    let note = &card.entry.notification;
    let popup = Popup::MENU;
    let style = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(popup.inset, space::S8))
        .gap(space::S2)
        .radius(popup.row_radius());
    let response = ui.clickable(
        Id::new("card").with(at as u64),
        Role::Button,
        &note.title,
        &style,
        |ui, _| {
            let top = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(space::S8)
                .align(Align::Start, Align::Center);
            ui.container(Id::new("top"), &top, |ui| {
                // unread: the accent, which means "this waits for you"
                let dot = TextStyle {
                    paint: Paint::indexed(role::ACCENT),
                    ..styles.caption
                };
                ui.label(Id::new("dot"), "\u{25cf}", &dot, false);
                let name = Style::row().size(Sizing::grow_between(0.0, f32::INFINITY), Sizing::FIT);
                ui.container(Id::new("name"), &name, |ui| {
                    ui.label_truncated(Id::new("l"), &note.title, &styles.ui_medium);
                });
                ui.label(Id::new("ago"), &card.ago, &styles.caption, false);
            });
            if !note.detail.is_empty() && note.question.is_none() {
                let detail = if note.kind == "approval" {
                    asked(&note.detail)
                } else {
                    &note.detail
                };
                ui.label_truncated(Id::new("detail"), detail, &styles.label);
            }
            ui.label_truncated(Id::new("place"), &card.place, &styles.caption);
            if !note.done.is_empty() {
                ui.label(Id::new("done"), &note.done, &styles.label, false);
            } else if note.question.is_none() {
                actions(ui, styles, card, at, out);
            }
            if let Some(why) = &card.failure {
                ui.label(Id::new("why"), why, &styles.error, true);
            }
        },
    );
    if response.clicked() && out.act.is_none() {
        out.open = Some(at);
    }
}

fn actions(ui: &mut Ui, styles: &Styles, card: &Card, at: usize, out: &mut Out) {
    let note = &card.entry.notification;
    if note.actions.is_empty() {
        return;
    }
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S4)
        .padding(Edges {
            left: 0.0,
            right: 0.0,
            top: space::S8,
            bottom: 0.0,
        });
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(space::S8)
        .align(Align::End, Align::Center);
    ui.container(Id::new("actions"), &column, |ui| {
        if card.armed.is_some() {
            ui.label(
                Id::new("armed"),
                "Another client has control; click again to take it",
                &styles.label,
                true,
            );
        }
        ui.container(Id::new("buttons"), &row, |ui| {
            buttons(ui, styles, card, at, out);
        });
    });
}

fn buttons(ui: &mut Ui, styles: &Styles, card: &Card, at: usize, out: &mut Out) {
    let note = &card.entry.notification;
    for (index, action) in note.actions.iter().enumerate() {
        if action.effect == "answer" {
            continue;
        }
        let label = if card.busy {
            "Sending"
        } else if card.armed.as_deref() == Some(&action.id) {
            "Click again"
        } else {
            &action.label
        };
        // approving answers what waits (amber); every other action is
        // secondary, even one the server marks primary: the panel shows
        // one filled kind
        let kind = if action.effect == "approve" {
            Kind::Attention
        } else {
            Kind::Secondary
        };
        let spec = Button::new(kind, label).enabled(!card.busy);
        if button(ui, styles, None, Id::new("act").with(index as u64), spec) {
            out.act = Some((at, index));
        }
    }
}

/// What an approval notification asks to allow: its detail is the
/// session's title, `: `, the tool and its hint, and the title could use
/// up the one line the card has, so the tool and the command lead. The
/// title is whatever precedes the first `: ` that a tool name follows; a
/// detail with no such place stays whole.
fn asked(detail: &str) -> &str {
    let mut from = 0;
    while let Some(at) = detail[from..].find(": ") {
        let rest = &detail[from + at + 2..];
        let tool = rest.split(' ').next().unwrap_or_default();
        if !tool.is_empty()
            && tool.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-')
            })
        {
            return rest;
        }
        from += at + 2;
    }
    detail
}

#[cfg(test)]
mod tests {
    use super::asked;

    #[test]
    fn an_approval_card_leads_with_the_tool_and_the_command_not_the_title() {
        assert_eq!(
            asked("Fix the flaky scheduler test: shell rm -rf build"),
            "shell rm -rf build"
        );
        // a title that holds a colon of its own
        assert_eq!(
            asked("Run these: 'touch a' and then: shell run touch hello.txt in /tmp/proj"),
            "shell run touch hello.txt in /tmp/proj"
        );
        assert_eq!(asked("no tool here"), "no tool here");
    }
}
