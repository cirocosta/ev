//! The inputs that wait to run, above the composer's box: one line each
//! for a message this viewer sent that the server has not recorded
//! ("Sending"), one the server recorded for the running turn's next step
//! ("Steering"), and one that waits for its own turn ("Queued"). A
//! recorded input has a button that removes it before it runs; the line
//! goes when the server's `discard` event arrives, never before. The old
//! viewer's `waiting_row` in `ev-view/src/composer.rs` is the model. A
//! line is a dense row ([`height::SMALL`]) in the label role, its dot on
//! the box's text edge, its remove button's cross on the right text edge.
//! The dot is the second ink: a pending input waits on the agent, not on
//! the reader, and running has no hue.

use ev_draw::color::Paint;
use ev_live::{PendingInput, SubmitMode};
use ev_ui::{Align, Edges, Id, Sizing, Style, Truncate, Ui};

use crate::chrome::composer::Composer;
use crate::chrome::controls::{IconButton, icon_button};
use crate::icons::{Icon, Mark};
use crate::theme::{bleed, height, icon::DOT, role, space};

/// A line's height.
const ROW: f32 = height::SMALL;

/// The word a line starts with.
pub fn label(input: &PendingInput, running: bool) -> &'static str {
    if !input.recorded && input.uncertain {
        "Unconfirmed"
    } else if !input.recorded {
        "Sending"
    } else {
        match (running && input.mode == SubmitMode::Steer, input.from_voice) {
            (true, true) => "Steering · From Live Voice",
            (false, true) => "Queued · From Live Voice",
            (true, false) => "Steering",
            (false, false) => "Queued",
        }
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

/// The message whose remove button was clicked.
#[derive(Debug, PartialEq, Eq)]
pub enum Removed {
    /// An input of the server's queue, by its id.
    Recorded(String),
    /// One this viewer still holds, by its place.
    Held(usize),
}

/// What a line's button removes.
enum Remove<'a> {
    Recorded(&'a str),
    Held(usize),
}

/// What one line shows.
struct Line<'a> {
    n: u64,
    status: &'static str,
    voice: bool,
    text: &'a str,
    refused: Option<&'static str>,
    removes: Remove<'a>,
}

/// Declares the lines of `waiting`, then those of the messages the
/// composer holds until the session takes them. The message the feed
/// already shows has no line.
// one line's nodes, top to bottom
#[allow(clippy::too_many_lines)]
pub fn show(
    ui: &mut Ui,
    composer: &Composer,
    waiting: &[PendingInput],
    running: bool,
    marks: &mut Vec<Mark>,
) -> Option<Removed> {
    if waiting.iter().all(|input| input.opening) && composer.held_messages().next().is_none() {
        return None;
    }
    let caption = ui.theme().caption;
    let label_ink = caption.with_paint(Paint::indexed(role::TEXT));
    let elsewhere = composer.other_controller().is_some();
    let list = Style::column().size(Sizing::GROW, Sizing::FIT);
    let mut removed = None;
    ui.container(Id::new("waiting"), &list, |ui| {
        let recorded = waiting.iter().filter(|input| !input.opening);
        let lines = recorded.map(|input| Line {
            n: key(&input.id),
            status: label(input, running),
            voice: input.recorded && input.from_voice,
            text: &input.text,
            refused: refusal(input, elsewhere),
            removes: Remove::Recorded(&input.id),
        });
        // drawn as a recorded one is: it waits its turn the same way. Its
        // words are borrowed, so a frame makes nothing
        let held = composer.held_messages().map(|(at, text)| Line {
            n: u64::MAX - at as u64,
            status: "Queued",
            voice: false,
            text: if text.is_empty() { "Images" } else { text },
            refused: None,
            removes: Remove::Held(at),
        });
        for Line {
            n,
            status,
            voice,
            text: words,
            refused,
            removes,
        } in lines.chain(held)
        {
            let line = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(ROW))
                // the cross of the inline button ends on the text edge
                .padding(Edges {
                    left: bleed::READING,
                    right: bleed::READING - (height::INLINE - IconButton::INLINE.icon) / 2.0,
                    top: 0.0,
                    bottom: 0.0,
                })
                .align(Align::Start, Align::Center);
            ui.container(Id::new("line").with(n), &line, |ui| {
                let dot = Style::row()
                    .size(Sizing::Fixed(DOT), Sizing::Fixed(DOT))
                    .radius(DOT / 2.0)
                    .fill(Paint::indexed(role::TEXT_2));
                ui.container(Id::new("dot"), &dot, |_| {});
                ui.spacer(Sizing::Fixed(space::S8), Sizing::Fixed(1.0));
                if voice {
                    // Middle elision keeps the action and Voice visible as the
                    // pane narrows, and leaves the full accessible status intact.
                    let share = Sizing::Grow {
                        weight: 0.5,
                        min: 0.0,
                        max: 16.0 * caption.size,
                    };
                    let badge = Style::row().size(share, Sizing::FIT);
                    ui.container(Id::new("voice-status"), &badge, |ui| {
                        ui.label_truncating(Id::new("label"), status, &label_ink, Truncate::Middle);
                    });
                } else {
                    ui.label(Id::new("label"), status, &label_ink, false);
                }
                ui.spacer(Sizing::Fixed(space::S8), Sizing::Fixed(1.0));
                let text = Style::row()
                    .size(Sizing::GROW, Sizing::FIT)
                    .align(Align::Start, Align::Center);
                ui.container(Id::new("text"), &text, |ui| {
                    let first = words.lines().next().unwrap_or_default();
                    ui.label_truncated(Id::new("t"), first, &caption);
                });
                ui.spacer(Sizing::Fixed(space::S4), Sizing::Fixed(1.0));
                let look = IconButton::INLINE.enabled(refused.is_none());
                let name = refused.unwrap_or("Remove pending input");
                if icon_button(ui, marks, Id::new("remove").with(n), name, Icon::X, look) {
                    removed = Some(match removes {
                        Remove::Held(at) => Removed::Held(at),
                        Remove::Recorded(id) => Removed::Recorded(id.to_owned()),
                    });
                }
            });
        }
    });
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(recorded: bool, mode: SubmitMode, removing: bool) -> PendingInput {
        PendingInput {
            id: "a".into(),
            text: "t".into(),
            mode,
            from_voice: false,
            mine: true,
            recorded,
            removing,
            uncertain: false,
            opening: false,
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
    fn a_voice_line_keeps_its_pending_status() {
        let mut voice = input(true, SubmitMode::Steer, false);
        voice.from_voice = true;
        assert_eq!(label(&voice, true), "Steering · From Live Voice");
        assert_eq!(label(&voice, false), "Queued · From Live Voice");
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
