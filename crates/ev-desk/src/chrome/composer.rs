//! The composer's place at the bottom of the feed.
//!
//! This is a placeholder: a bordered box that says "Message" in muted ink
//! and, to its right, what the session waits for: Approve and Deny when an
//! approval is pending, and the state of the request that was sent (the
//! number of commands in flight, or the error that came back). The text
//! field comes in a later task: replace [`composer`] and keep its
//! contract, which reports a click and never sends anything itself.

use ev_draw::color::Paint;
use ev_draw::text::TextStyle;
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use crate::theme::{size, slots};

/// What the composer shows besides its field.
pub struct ComposerState<'a> {
    /// The tool call that waits for a decision, as text.
    pub approval: Option<&'a str>,
    /// Commands sent for the session and not finished.
    pub pending: u32,
    /// Why the last command failed.
    pub error: Option<&'a str>,
}

/// What the reader chose.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ComposerAction {
    /// Approve the waiting tool call.
    Approve,
    /// Deny it.
    Deny,
}

/// Declares the composer and returns what the reader clicked.
pub fn composer(ui: &mut Ui, state: &ComposerState) -> Option<ComposerAction> {
    let t = ui.theme();
    let (surface, border, caption, body, radius) =
        (t.surface, t.border, t.caption, t.body, t.radius);
    let accent_fill = t.accent;
    let faint = TextStyle {
        paint: Paint::indexed(slots::FAINT),
        ..body
    };
    let failed = TextStyle {
        paint: Paint::indexed(slots::FAILED),
        ..caption
    };
    let on_accent = TextStyle {
        paint: Paint::indexed(slots::ON_ACCENT),
        ..body
    };
    let outer = Style::row()
        .size(Sizing::GROW, Sizing::FIT)
        .fill(surface)
        .padding(Edges::xy(size::INSET, 12.0))
        .align(Align::Center, Align::Start);
    let mut action = None;
    ui.container(Id::new("composer"), &outer, |ui| {
        let boxed = Style::row()
            .size(
                Sizing::grow_between(0.0, size::MEASURE),
                Sizing::Fixed(46.0),
            )
            .padding(Edges::xy(14.0, 0.0))
            .gap(10.0)
            .radius(radius + 4.0)
            .border(1.0, border)
            .align(Align::Start, Align::Center);
        ui.container(Id::new("box"), &boxed, |ui| {
            ui.label(Id::new("placeholder"), "Message", &faint, false);
            ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
            if let Some(error) = state.error {
                ui.label(Id::new("error"), error, &failed, false);
            }
            if state.pending > 0 {
                ui.label(Id::new("sending"), "Sending\u{2026}", &caption, false);
            }
            if let Some(what) = state.approval {
                ui.label(Id::new("approval"), what, &caption, false);
                let deny = ui.button(Id::new("deny"), "Deny");
                let approve_style = Style::row()
                    .padding(Edges::xy(12.0, 6.0))
                    .fill(accent_fill)
                    .radius(radius)
                    .align(Align::Center, Align::Center);
                let approve = ui.clickable(
                    Id::new("approve"),
                    Role::Button,
                    "Approve",
                    &approve_style,
                    |ui, _| ui.label(Id::new("l"), "Approve", &on_accent, false),
                );
                if deny.clicked() {
                    action = Some(ComposerAction::Deny);
                }
                if approve.clicked() {
                    action = Some(ComposerAction::Approve);
                }
            }
        });
    });
    action
}
