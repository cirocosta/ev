//! The end of a turn whose connection had no API key: which connection,
//! and the way to its settings.

use ev_gui::{
    AnyElement, Context, Entity, IntoElement, ParentElement, Styled, div, prelude::*, px,
};

use super::{OpenConnectionSettings, SessionView};
use crate::{cards, theme};

impl SessionView {
    /// Asks the window to open the settings on `connection` of this
    /// session's machine.
    pub fn open_connection_settings(&mut self, connection: &str, cx: &mut Context<Self>) {
        cx.emit(OpenConnectionSettings {
            machine: self.machine.clone(),
            connection: connection.into(),
        });
    }
}

/// The end of `turn`, which sent nothing because `connection` has no key.
pub(super) fn missing_key_end(
    turn: &ev_protocol::Turn,
    connection: &str,
    view: &Entity<SessionView>,
) -> AnyElement {
    let view = view.clone();
    let target = connection.to_owned();
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .min_w_0()
        .max_w(px(theme::READING_MEASURE))
        .text_sm()
        .child(
            div()
                .debug_selector(|| format!("missing-key-{connection}"))
                .whitespace_normal()
                .text_color(theme::danger())
                .font_weight(ev_gui::FontWeight::MEDIUM)
                .child(format!("No API key for connection {connection}")),
        )
        .child(
            div()
                .whitespace_normal()
                .text_color(theme::muted())
                .child("Nothing was sent. Save a key for the connection, then send your message again; this conversation is kept."),
        )
        .child(
            div().mt_1().flex().child(
                crate::notify::button(
                    "open-connection-settings".into(),
                    "Open connection settings",
                    true,
                    false,
                )
                .debug_selector(|| "open-connection-settings".into())
                .on_click(move |_, _, cx| {
                    view.update(cx, |view, cx| view.open_connection_settings(&target, cx));
                }),
            ),
        )
        .child(cards::turn_end(turn))
        .into_any_element()
}
