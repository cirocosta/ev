//! Shared form fields and choices.
use crate::{cards::clickable, editor::Editor, theme};
use ev_gui::{
    Div, Entity, Focusable, FontWeight, IntoElement, ParentElement, SharedString, Stateful, Styled,
    div, prelude::*, px,
};

pub(crate) fn field(label: &'static str, body: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .child(
            div()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::muted())
                .child(label),
        )
        .child(body)
}

/// Focuses an editor when its box is clicked anywhere, not only on its
/// text.
fn focusing(editor: &Entity<Editor>, field: Div) -> Div {
    let editor = editor.clone();
    field
        .cursor_text()
        .on_mouse_down(ev_gui::MouseButton::Left, move |_, window, cx| {
            editor.read(cx).focus_handle(cx).focus(window);
        })
}

/// A text box of a form, at least `height` tall.
pub(crate) fn input(editor: &Entity<Editor>, height: f32) -> Div {
    focusing(editor, div())
        .min_h(px(height))
        .px_2p5()
        .py_1p5()
        .rounded(px(7.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::ground())
        .text_size(px(13.))
        .child(editor.clone())
}

pub(crate) fn chip(id: String, label: &str, on: bool) -> Stateful<Div> {
    clickable(ev_gui::ElementId::Name(id.into()))
        .tab_index(0)
        .h(px(26.))
        .px_2p5()
        .flex()
        .items_center()
        .rounded(px(6.))
        .border_1()
        .text_size(px(12.5))
        .when(on, |c| {
            c.bg(theme::selected())
                .border_color(theme::selected())
                .text_color(theme::text())
                .font_weight(FontWeight::MEDIUM)
        })
        .when(!on, |c| {
            c.border_color(theme::border())
                .text_color(theme::muted())
                .hover(|c| c.bg(theme::hover()))
        })
        .child(SharedString::from(label.to_string()))
}
