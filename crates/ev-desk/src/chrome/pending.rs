//! The inputs that wait to run, above the composer's box: one line each
//! for a message this viewer sent that the server has not recorded
//! ("Sending"), one the server recorded for the running turn's next step
//! ("Steering"), and one that waits for its own turn ("Queued"). A
//! recorded input has a button that removes it before it runs; the line
//! goes when the server's `discard` event arrives, never before. The old
//! viewer's `waiting_row` in `ev-view/src/composer.rs` is the model:
//! 24 points tall, 8 in from the edges, 12 points of text.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_live::{PendingInput, SubmitMode};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use crate::chrome::composer::Composer;
use crate::icons::{Icon, Mark};
use crate::theme::slots;

/// A line's height.
const ROW: f32 = 24.0;
/// The dot before the label.
const DOT: f32 = 6.0;
/// The remove button's side.
const BUTTON: f32 = 18.0;

/// The word a line starts with.
pub fn label(input: &PendingInput, running: bool) -> &'static str {
    if !input.recorded && input.uncertain {
        "Unconfirmed"
    } else if !input.recorded {
        "Sending"
    } else if running && input.mode == SubmitMode::Steer {
        "Steering"
    } else {
        "Queued"
    }
}

/// Why the line's button does nothing now, in the product's words.
pub fn refusal(input: &PendingInput, controlled_elsewhere: bool) -> Option<&'static str> {
    if !input.recorded && input.uncertain {
        Some("The server may not have received this input")
    } else if !input.recorded {
        Some("Input is still sending")
    } else if controlled_elsewhere {
        Some("Take control first to remove pending input")
    } else if input.removing {
        Some("Removing pending input")
    } else {
        None
    }
}

/// A stable number for an input id: a line keeps its node while others
/// come and go.
fn key(id: &str) -> u64 {
    id.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Declares the lines of `waiting`; returns the id of the input whose
/// remove button was clicked.
// one line's nodes, top to bottom
#[allow(clippy::too_many_lines)]
pub fn show(
    ui: &mut Ui,
    composer: &Composer,
    waiting: &[PendingInput],
    running: bool,
    marks: &mut Vec<Mark>,
) -> Option<String> {
    if waiting.is_empty() {
        return None;
    }
    let t = ui.theme();
    let (caption, accent) = (t.caption, t.accent);
    let muted = caption;
    let faint = TextStyle {
        paint: Paint::indexed(slots::FAINT),
        ..caption
    };
    let elsewhere = composer.other_controller().is_some();
    let list = Style::column().size(Sizing::GROW, Sizing::FIT);
    let mut removed = None;
    ui.container(Id::new("waiting"), &list, |ui| {
        for input in waiting {
            let n = key(&input.id);
            let line = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(ROW))
                .padding(Edges::xy(8.0, 0.0))
                .align(Align::Start, Align::Center);
            ui.container(Id::new("line").with(n), &line, |ui| {
                let dot = Style::row()
                    .size(Sizing::Fixed(DOT), Sizing::Fixed(DOT))
                    .radius(DOT / 2.0)
                    .fill(accent);
                ui.container(Id::new("dot"), &dot, |_| {});
                ui.spacer(Sizing::Fixed(8.0), Sizing::Fixed(1.0));
                ui.label(Id::new("label"), label(input, running), &muted, false);
                ui.spacer(Sizing::Fixed(8.0), Sizing::Fixed(1.0));
                let text = Style::row()
                    .size(Sizing::GROW, Sizing::FIT)
                    .align(Align::Start, Align::Center);
                ui.container(Id::new("text"), &text, |ui| {
                    let first = input.text.lines().next().unwrap_or_default();
                    ui.label_truncated(Id::new("t"), first, &faint);
                });
                ui.spacer(Sizing::Fixed(4.0), Sizing::Fixed(1.0));
                let refused = refusal(input, elsewhere);
                let button = Style::row()
                    .size(Sizing::Fixed(BUTTON), Sizing::Fixed(BUTTON))
                    .radius(4.0)
                    .align(Align::Center, Align::Center);
                let ink = if refused.is_some() {
                    slots::FAINT
                } else {
                    ev_ui::slot::TEXT_DIM
                };
                if refused.is_some() {
                    ui.group(
                        Id::new("remove").with(n),
                        Role::None,
                        refused.unwrap_or_default(),
                        &button,
                        |ui| icon(ui, marks, ink),
                    );
                } else {
                    let r = ui.clickable(
                        Id::new("remove").with(n),
                        Role::Button,
                        "Remove pending input",
                        &button,
                        |ui, _| icon(ui, marks, ink),
                    );
                    if r.clicked() {
                        removed = Some(input.id.to_string());
                    }
                }
            });
        }
    });
    removed
}

/// The remove button's cross.
fn icon(ui: &mut Ui, marks: &mut Vec<Mark>, slot: u8) {
    let at = Style::row().size(Sizing::Fixed(11.0), Sizing::Fixed(11.0));
    marks.push(Mark {
        id: ui.scoped(Id::new("x")),
        icon: Icon::X,
        size: 11.0,
        slot,
    });
    ui.container(Id::new("x"), &at, |_| {});
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(recorded: bool, mode: SubmitMode, removing: bool) -> PendingInput {
        PendingInput {
            id: "a".into(),
            text: "t".into(),
            mode,
            mine: true,
            recorded,
            removing,
            uncertain: false,
        }
    }

    #[test]
    fn a_line_says_sending_steering_or_queued() {
        let steer = input(true, SubmitMode::Steer, false);
        assert_eq!(label(&steer, true), "Steering");
        assert_eq!(label(&steer, false), "Queued", "no turn to steer");
        assert_eq!(
            label(&input(true, SubmitMode::Queue, false), true),
            "Queued"
        );
        assert_eq!(
            label(&input(false, SubmitMode::Steer, false), true),
            "Sending"
        );
    }

    #[test]
    fn an_input_the_server_may_hold_is_unconfirmed_not_sending() {
        let mut cut = input(false, SubmitMode::Steer, false);
        cut.uncertain = true;
        assert_eq!(label(&cut, true), "Unconfirmed");
        assert_eq!(
            refusal(&cut, false),
            Some("The server may not have received this input")
        );
    }

    #[test]
    fn the_button_says_why_it_is_off() {
        let ok = input(true, SubmitMode::Queue, false);
        assert_eq!(refusal(&ok, false), None);
        assert_eq!(
            refusal(&input(false, SubmitMode::Queue, false), false),
            Some("Input is still sending")
        );
        assert_eq!(
            refusal(&ok, true),
            Some("Take control first to remove pending input")
        );
        assert_eq!(
            refusal(&input(true, SubmitMode::Queue, true), false),
            Some("Removing pending input")
        );
    }
}
