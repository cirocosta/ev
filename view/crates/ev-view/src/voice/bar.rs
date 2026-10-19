//! What the voice looks like in a session: the bar in the message box,
//! the lines spoken, the mark of a delegated input, and the sidebar's
//! mark.

use ev_client::{
    REQUEST_ACCEPTED, REQUEST_DONE, REQUEST_FAILED, REQUEST_RUNNING, VOICE_ERROR, VOICE_MUTED,
};
use gpui::{
    AnyElement, App, Entity, FontWeight, IntoElement, ParentElement, Styled, div, prelude::*, px,
    relative,
};

use super::Voice;
use crate::cards::{clickable, link_button};
use crate::icons::{self, Icon};
use crate::theme;

/// The bar of one session's message box.
pub struct Bar<'a> {
    pub hub: &'a Entity<Voice>,
    pub machine: &'a str,
    pub session: &'a str,
    /// Starts the voice on this session again.
    pub retry: Box<dyn Fn(&mut App)>,
}

/// The bar while the voice is on this session, or failed there: its
/// level meter, what it does, and its controls.
pub fn bar(b: Bar, cx: &App) -> Option<AnyElement> {
    let voice = b.hub.read(cx);
    if let Some(problem) = voice.problem_on(b.machine, b.session) {
        return Some(problem_row(b.hub, &problem.text, b.retry));
    }
    let state = voice
        .on(b.machine, b.session)
        .filter(|s| s.status != VOICE_ERROR)?;
    let muted = state.status == VOICE_MUTED;
    let mic = if muted { Icon::MicOff } else { Icon::Mic };
    let mut words = div().ml_2().flex().items_center().min_w_0().child(
        div()
            .flex_none()
            .text_color(theme::text())
            .font_weight(FontWeight::MEDIUM)
            .child(voice.word()),
    );
    if let Some(machine) = voice.remote(b.machine) {
        words = words.child(
            div()
                .ml_1p5()
                .min_w_0()
                .truncate()
                .text_color(theme::faint())
                .child(format!("on {machine}")),
        );
    }
    if voice.test_audio() {
        words = words.child(
            div()
                .ml_1p5()
                .flex_none()
                .text_color(theme::faint())
                .child("test audio"),
        );
    }
    let mute = {
        let hub = b.hub.clone();
        quiet_button(
            "voice-mute",
            if muted { "Unmute" } else { "Mute" },
            theme::text(),
        )
        .on_click(move |_, _, cx| hub.update(cx, |v, cx| v.mute(!muted, cx)))
    };
    let end = {
        let hub = b.hub.clone();
        quiet_button("voice-end", "End", theme::danger())
            .on_click(move |_, _, cx| hub.update(cx, super::Voice::stop))
    };
    let slot = voice.meter.read(cx).slot.clone();
    Some(
        div()
            .h(px(30.))
            .mb_1p5()
            .px_2()
            .flex()
            .items_center()
            .rounded(px(8.))
            .bg(theme::fade(theme::bubble(), 0.6))
            .text_size(px(12.5))
            .child(icons::icon(
                mic,
                13.,
                if muted {
                    theme::faint()
                } else {
                    theme::muted()
                },
            ))
            .child(div().ml_2().child(super::slot(&slot)))
            .child(words)
            .child(div().flex_1())
            .child(mute)
            .child(div().ml_1().child(end))
            .into_any_element(),
    )
}

/// Why the voice stopped, with Retry and a close button.
fn problem_row(hub: &Entity<Voice>, text: &str, retry: Box<dyn Fn(&mut App)>) -> AnyElement {
    let dismiss = hub.clone();
    let again = hub.clone();
    div()
        .mb_1p5()
        .px_2()
        .py_1p5()
        .flex()
        .items_start()
        .rounded(px(8.))
        .bg(theme::fade(theme::danger(), 0.07))
        .text_size(px(12.5))
        .child(div().h(px(18.)).flex().items_center().child(icons::icon(
            Icon::CircleAlert,
            13.,
            theme::danger(),
        )))
        .child(
            div()
                .ml_2()
                .flex_1()
                .min_w_0()
                .text_color(theme::text())
                .child(text.to_string()),
        )
        .child(
            link_button("voice-retry")
                .ml_2()
                .flex_none()
                .on_click(move |_, _, cx| {
                    again.update(cx, super::Voice::dismiss);
                    retry(cx);
                })
                .child("Retry"),
        )
        .child(
            clickable("voice-dismiss")
                .ml_1()
                .p(px(3.))
                .rounded_sm()
                .hover(|b| b.bg(theme::hover()))
                .on_click(move |_, _, cx| dismiss.update(cx, super::Voice::dismiss))
                .child(icons::icon(Icon::X, 12., theme::faint())),
        )
        .into_any_element()
}

/// A small text button that fills under the pointer, its text turning
/// `hover`.
fn quiet_button(
    id: &'static str,
    label: &'static str,
    hover: gpui::Rgba,
) -> gpui::Stateful<gpui::Div> {
    clickable(id)
        .h(px(22.))
        .px_2()
        .flex()
        .items_center()
        .rounded_md()
        .text_color(theme::muted())
        .hover(move |b| b.bg(theme::hover()).text_color(hover))
        .child(label)
}

/// A line spoken in the voice: the person's as a quiet bubble with a
/// microphone, the voice's as quiet text. A line still being spoken
/// reads fainter and keeps the same size, so the final one takes its
/// place without a jump.
pub fn spoken(role: &str, text: &str, partial: bool) -> AnyElement {
    let user = role == ev_protocol::ROLE_USER;
    let mark = div()
        .w(px(crate::cards::MARK_WIDTH))
        .h(px(26.))
        .flex_none()
        .flex()
        .items_center()
        .child(icons::icon(
            if user { Icon::Mic } else { Icon::AudioLines },
            12.,
            theme::faint(),
        ));
    let color = if partial {
        theme::faint()
    } else if user {
        theme::text()
    } else {
        theme::muted()
    };
    let words = div()
        .text_size(px(theme::SMALL))
        .text_color(color)
        .child(text.trim().to_string());
    let body = if user {
        div()
            .max_w(relative(0.9))
            .px(px(10.))
            .py(px(4.))
            .rounded(px(8.))
            .bg(theme::fade(theme::bubble(), 0.55))
            .child(words)
    } else {
        div().flex_1().min_w_0().py(px(4.)).child(words)
    };
    div()
        .flex()
        .items_start()
        .child(mark)
        .child(body)
        .into_any_element()
}

/// The mark under an input a voice delegated: where it came from and
/// how far the work is.
pub fn delegation(status: &str) -> AnyElement {
    let (icon, color, word) = match status {
        REQUEST_DONE => (Icon::Check, theme::faint(), "Done"),
        REQUEST_FAILED => (Icon::CircleX, theme::danger(), "Failed"),
        REQUEST_RUNNING => (Icon::Loader, theme::accent(), "Running"),
        REQUEST_ACCEPTED => (Icon::Check, theme::faint(), "Accepted"),
        _ => (Icon::ArrowUp, theme::faint(), "Sent"),
    };
    div()
        .mt_1()
        .flex()
        .items_center()
        .text_xs()
        .text_color(theme::faint())
        .child(icons::icon(Icon::Mic, 11., theme::faint()))
        .child(div().ml_1().child("From voice"))
        .child(div().mx_1p5().child("\u{b7}"))
        .child(icons::icon(icon, 11., color))
        .child(
            div()
                .ml_1()
                .text_color(if status == REQUEST_FAILED {
                    theme::danger()
                } else {
                    theme::muted()
                })
                .child(word),
        )
        .into_any_element()
}

/// The sidebar's mark of the session the voice is on.
pub fn sidebar_mark(muted: bool) -> AnyElement {
    let icon = if muted { Icon::MicOff } else { Icon::Mic };
    div()
        .ml_1p5()
        .flex_none()
        .child(icons::icon(icon, 11., theme::accent()))
        .into_any_element()
}

/// The inspector's line of the voice on its session: live or muted, with
/// Mute and End.
pub fn inspector_line(hub: &Entity<Voice>, muted: bool) -> AnyElement {
    let (mute, end) = (hub.clone(), hub.clone());
    div()
        .flex()
        .items_center()
        .min_w_0()
        .child(icons::icon(
            if muted { Icon::MicOff } else { Icon::Mic },
            13.,
            theme::accent(),
        ))
        .child(
            div()
                .ml_2()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::text())
                .child(if muted { "Voice muted" } else { "Voice live" }),
        )
        .child(
            link_button("inspector-voice-mute")
                .text_xs()
                .on_click(move |_, _, cx| mute.update(cx, |v, cx| v.mute(!muted, cx)))
                .child(if muted { "Unmute" } else { "Mute" }),
        )
        .child(
            link_button("inspector-voice-end")
                .ml_1()
                .text_xs()
                .on_click(move |_, _, cx| end.update(cx, super::Voice::stop))
                .child("End"),
        )
        .into_any_element()
}
