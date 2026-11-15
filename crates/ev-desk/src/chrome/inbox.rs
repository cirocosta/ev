//! The notification panel behind the bell: unread notifications under
//! Today and Earlier, each a card with its actions, "Mark all read" in
//! the header and `All caught up` when there is nothing.
//!
//! It floats under the bell, 380 points wide, and is declared in the
//! bell's scope, as a menu is under its trigger. The cards are built by
//! `crate::inbox::Notices::build`; this only declares them.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Anchor, Edges, Id, Role, Side, Sizing, Style, Ui};

use super::controls::{Button, Kind, button};
use crate::inbox::{Card, Out, View};
use crate::theme::{Styles, slots};

/// The panel's width.
const WIDTH: f32 = 380.0;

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
    let t = ui.theme();
    let (raised, border) = (t.raised, t.border);
    let width = (window.0 - 16.0).clamp(1.0, WIDTH);
    let height = (window.1 - 70.0).clamp(120.0, 700.0);
    let style = Style::column()
        .size(Sizing::Fixed(width), Sizing::fit(0.0, height))
        .fill(raised)
        .border(1.0, border)
        .radius(10.0);
    let at = Anchor::Node {
        id: bell,
        side: Side::Below,
        align: Align::End,
        offset: ev_draw::geom::Point::new(0.0, 6.0),
    };
    ui.floating(Id::new("inbox"), at, &style, |ui| {
        header(ui, styles, view, out);
        if view.cards.is_empty() {
            nothing(ui, styles);
            return;
        }
        let body = Style::column()
            .size(Sizing::GROW, Sizing::fit(0.0, height - 44.0))
            .padding(Edges::xy(6.0, 4.0));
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
                let faint = Style::row().padding(Edges::xy(8.0, 6.0));
                ui.container(Id::new("more"), &faint, |ui| {
                    ui.label(
                        Id::new("l"),
                        &format!("{} older notifications are not listed", view.more),
                        &styles.faint,
                        false,
                    );
                });
            }
        });
    });
}

fn header(ui: &mut Ui, styles: &Styles, view: &View, out: &mut Out) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(40.0))
        .padding(Edges::xy(14.0, 0.0))
        .gap(8.0)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("inbox-head"), &row, |ui| {
        ui.label(Id::new("title"), "Notifications", &styles.bold, false);
        if !view.header.is_empty() {
            ui.label(Id::new("count"), &view.header, &styles.faint, false);
        }
        ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
        if !view.cards.is_empty()
            && button(
                ui,
                styles,
                None,
                Id::new("read-all"),
                Button::new(Kind::Ghost, "Mark all read"),
            )
        {
            out.read_all = true;
        }
    });
}

fn nothing(ui: &mut Ui, styles: &Styles) {
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(0.0, 36.0))
        .gap(6.0)
        .align(Align::Center, Align::Center);
    ui.container(Id::new("caught-up"), &column, |ui| {
        ui.label(Id::new("a"), "All caught up", &styles.control_muted, false);
        ui.label(
            Id::new("b"),
            "New notifications will appear here",
            &styles.faint,
            false,
        );
    });
}

fn day(ui: &mut Ui, styles: &Styles, label: &str, at: u64) {
    let row = Style::row().padding(Edges::xy(8.0, 4.0));
    ui.container(Id::new("day").with(at), &row, |ui| {
        ui.label(Id::new("l"), label, &styles.faint, false);
    });
}

fn card(ui: &mut Ui, styles: &Styles, card: &Card, at: usize, out: &mut Out) {
    let note = &card.entry.notification;
    let style = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges::xy(8.0, 8.0))
        .gap(2.0)
        .radius(6.0);
    let response = ui.clickable(
        Id::new("card").with(at as u64),
        Role::Button,
        &note.title,
        &style,
        |ui, _| {
            let top = Style::row()
                .size(Sizing::GROW, Sizing::FIT)
                .gap(8.0)
                .align(Align::Start, Align::Center);
            ui.container(Id::new("top"), &top, |ui| {
                let dot = TextStyle {
                    paint: Paint::indexed(slots::QUESTION),
                    ..styles.faint
                };
                ui.label(Id::new("dot"), "\u{25cf}", &dot, false);
                let name = Style::row().size(Sizing::grow_between(0.0, f32::INFINITY), Sizing::FIT);
                ui.container(Id::new("name"), &name, |ui| {
                    ui.label_truncated(Id::new("l"), &note.title, &styles.bold);
                });
                ui.label(Id::new("ago"), &card.ago, &styles.faint, false);
            });
            if !note.detail.is_empty() && note.question.is_none() {
                let detail = if note.kind == "approval" {
                    asked(&note.detail)
                } else {
                    &note.detail
                };
                ui.label_truncated(Id::new("detail"), detail, &styles.small);
            }
            ui.label_truncated(Id::new("place"), &card.place, &styles.faint);
            if !note.done.is_empty() {
                ui.label(Id::new("done"), &note.done, &styles.small, false);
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
        .gap(4.0)
        .padding(Edges {
            left: 0.0,
            right: 0.0,
            top: 6.0,
            bottom: 0.0,
        });
    let row = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .gap(6.0)
        .align(Align::End, Align::Center);
    ui.container(Id::new("actions"), &column, |ui| {
        if card.armed.is_some() {
            ui.label(
                Id::new("armed"),
                "Another client has control; click again to take it",
                &styles.faint,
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
        // approving answers what waits (amber); another primary action is
        // the ink one; the rest are secondary: the feed's component
        let kind = if action.effect == "approve" {
            Kind::Attention
        } else if action.primary {
            Kind::Primary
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
