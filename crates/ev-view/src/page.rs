//! Shared machine selection and page presentation.
use crate::{cards::window_bar, theme};
use ev_client::Client;
use ev_gui::{App, Div, div, prelude::*};

#[derive(Debug, Clone)]
pub struct Place {
    pub machine: String,
    pub client: Client,
    pub local: bool,
}

/// A settings-like page: a quiet title in the window bar over a scrolling
/// body centered at the reading measure.
pub(crate) fn page(
    [bar, scroll]: [&'static str; 2],
    title: &'static str,
    body: Div,
    cx: &App,
) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme::ground())
        .child(
            window_bar(bar, cx)
                .text_sm()
                .text_color(theme::muted())
                .child(div().debug_selector(|| "page-title".into()).child(title)),
        )
        .child(
            div()
                .id(scroll)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .border_t_1()
                .border_color(theme::border())
                .px_8()
                .pt_8()
                .pb_12()
                .flex()
                .flex_col()
                .items_center()
                .child(body),
        )
}

pub(crate) fn faint(text: &str) -> Div {
    div()
        .text_xs()
        .text_color(theme::faint())
        .child(text.to_string())
}
