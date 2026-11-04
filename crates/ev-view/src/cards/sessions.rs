//! Readable session identities and bounded passive listings.
use super::*;

pub(super) fn body(
    key: Key,
    result: &tools::SessionResult,
    full: bool,
    raw: bool,
    view: &Entity<SessionView>,
) -> Div {
    let count = if full {
        result.rows.len()
    } else {
        result.preview_rows
    };
    let details = div()
        .flex()
        .flex_col()
        .gap_1p5()
        .min_w_0()
        .when(result.listing, |body| {
            body.child(
                div()
                    .text_color(theme::text())
                    .font_weight(ev_gui::FontWeight::MEDIUM)
                    .child(result.heading.clone()),
            )
        })
        .children(result.notices.iter().map(|notice| {
            div()
                .text_color(theme::muted())
                .child(crate::selection::plain(notice.clone()))
        }))
        .children(result.rows.iter().take(count).map(|row| {
            if result.listing {
                div()
                    .min_w_0()
                    .py_0p5()
                    .child(
                        div()
                            .truncate()
                            .text_color(theme::text())
                            .font_weight(ev_gui::FontWeight::MEDIUM)
                            .child(crate::selection::plain(row.label.clone())),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(theme::faint())
                            .child(crate::selection::plain(row.value.clone())),
                    )
            } else {
                div()
                    .flex()
                    .min_w_0()
                    .gap_3()
                    .child(
                        div()
                            .w(px(88.))
                            .flex_none()
                            .text_color(theme::faint())
                            .child(row.label.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::text())
                            .child(crate::selection::plain(row.value.clone())),
                    )
            }
        }))
        .when(result.rows.len() > result.preview_rows, |details| {
            let mouse = view.clone();
            let keyboard = view.clone();
            details.child(
                link_button(hashed("sessions-more", key))
                    .focusable()
                    .tab_index(0)
                    .on_key_down(move |event, _, cx| {
                        if setup_toggle_key(&event.keystroke.key) {
                            cx.stop_propagation();
                            keyboard.update(cx, |v, cx| v.toggle_full(key, cx));
                        }
                    })
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        mouse.update(cx, |v, cx| v.toggle_full(key, cx));
                    })
                    .child(if full { "View less" } else { "View more" }),
            )
        })
        .child(Original {
            key,
            raw,
            view: view.clone(),
        });
    div()
        .ml(px(DISCLOSURE_WIDTH + MARK_WIDTH))
        .py_1()
        .mb_1()
        .min_w_0()
        .text_xs()
        .text_color(theme::muted())
        .child(details)
}

#[derive(IntoElement)]
struct Original {
    key: Key,
    raw: bool,
    view: Entity<SessionView>,
}
impl ev_gui::RenderOnce for Original {
    fn render(self, _: &mut ev_gui::Window, cx: &mut ev_gui::App) -> impl IntoElement {
        let Self { key, raw, view } = self;
        let focus = view.update(cx, |v, cx| v.raw_output_focus(key, cx));
        let keyboard = view.clone();
        link_button(hashed("sessions-raw", key))
            .flex()
            .items_center()
            .gap_1()
            .track_focus(&focus)
            .tab_index(0)
            .on_key_down(move |event, _, cx| {
                if setup_toggle_key(&event.keystroke.key) {
                    cx.stop_propagation();
                    keyboard.update(cx, |v, cx| v.toggle_raw(key, cx));
                }
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                view.update(cx, |v, cx| v.toggle_raw(key, cx));
            })
            .child(chevron(raw))
            .child("Raw output")
    }
}
