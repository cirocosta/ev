//! Shared form fields.
use crate::{editor::Editor, theme};
use ev_gui::{
    Div, Entity, Focusable, FontWeight, IntoElement, ParentElement, Styled, div, prelude::*, px,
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

/// A text box of a form, at least `height` tall. A click anywhere in the
/// box focuses its editor, not only on its text.
pub(crate) fn input(editor: &Entity<Editor>, height: f32) -> Div {
    let focus = editor.clone();
    div()
        .cursor_text()
        .on_mouse_down(ev_gui::MouseButton::Left, move |_, window, cx| {
            focus.read(cx).focus_handle(cx).focus(window);
        })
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
