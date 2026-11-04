//! Browser observations read as page details, not as another message bubble.

use super::*;
use crate::tools::{BrowserNode, BrowserSnapshot};

pub(super) fn body(
    key: Key,
    snapshot: &BrowserSnapshot,
    raw: bool,
    view: &Entity<SessionView>,
) -> Div {
    let details = div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1p5()
        .pl_3()
        .border_l_1()
        .border_color(theme::border())
        .child(
            field("title", "browser-title", &snapshot.title, theme::text())
                .text_size(px(theme::SMALL)),
        )
        .child(field("url", "browser-url", &snapshot.url, theme::muted()))
        .child(border::single(
            div()
                .mt_1()
                .pt_2()
                .border_t_1()
                .border_color(theme::border())
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1p5()
                .children(snapshot.nodes.iter().enumerate().map(node)),
        ))
        .children(
            snapshot
                .notice
                .as_ref()
                .map(|notice| field("notice", "browser-notice", notice, theme::muted())),
        )
        .when(snapshot.hidden > 0, |details| {
            details.child(field(
                "hidden",
                "browser-hidden",
                &format!(
                    "{} more nodes; open Raw response to inspect",
                    snapshot.hidden
                ),
                theme::muted(),
            ))
        })
        .child(Controls {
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
        .debug_selector(|| "browser-result".into())
        .child(border::single(details))
}

fn field(
    id: &'static str,
    selector: &'static str,
    text: &str,
    color: ev_gui::Rgba,
) -> Stateful<Div> {
    div()
        .id(id)
        .min_w_0()
        .overflow_hidden()
        .text_color(color)
        .debug_selector(move || selector.into())
        .child(crate::selection::plain(text.to_string()))
}

fn node((index, node): (usize, &BrowserNode)) -> Stateful<Div> {
    let mut content = div().min_w_0().flex_1().flex().flex_col().gap_0p5();
    if let Some(name) = &node.name {
        content = content.child(
            field("name", "browser-node-name", name, theme::code())
                .debug_selector(move || format!("browser-name-{index}")),
        );
    }
    if let Some(value) = &node.value {
        content = content.child(
            field("value", "browser-node-value", value, theme::muted())
                .debug_selector(move || format!("browser-value-{index}")),
        );
    }
    div()
        .id(ElementId::NamedInteger("browser-node".into(), index as u64))
        .min_w_0()
        .flex()
        .items_start()
        .gap_2()
        .debug_selector(move || format!("browser-node-{index}"))
        .child(
            field("role", "browser-node-role", &node.role, theme::muted())
                .debug_selector(move || format!("browser-role-{index}"))
                .w(px(96.))
                .flex_none(),
        )
        .child(content)
        .children(node.reference.as_ref().map(|reference| {
            field(
                "ref",
                "browser-node-ref",
                &format!("ref={reference}"),
                theme::faint(),
            )
            .debug_selector(move || format!("browser-ref-{index}"))
            .font_family(theme::MONO)
            .text_size(px(10.))
            .max_w(px(72.))
            .flex_none()
        }))
}

#[derive(IntoElement)]
struct Controls {
    key: Key,
    raw: bool,
    view: Entity<SessionView>,
}

impl ev_gui::RenderOnce for Controls {
    fn render(self, _: &mut ev_gui::Window, cx: &mut ev_gui::App) -> impl IntoElement {
        let Self { key, raw, view } = self;
        let focus = view.update(cx, |v, cx| v.raw_output_focus(key, cx));
        let (toggle, keyboard) = (view.clone(), view.clone());
        let (copy, copy_key) = (view.clone(), view.clone());
        div()
            .mt_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                link_button(hashed("browser-raw", key))
                    .debug_selector(|| "browser-raw".into())
                    .ml(px(-4.))
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(theme::faint())
                    .track_focus(&focus)
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        window.focus(&focus);
                    })
                    .on_key_down(move |event, _, cx| {
                        if setup_toggle_key(&event.keystroke.key) {
                            cx.stop_propagation();
                            keyboard.update(cx, |v, cx| v.toggle_raw(key, cx));
                        }
                    })
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        toggle.update(cx, |v, cx| v.toggle_raw(key, cx));
                    })
                    .child(chevron(raw))
                    .child("Raw response"),
            )
            .child(
                link_button(hashed("browser-copy-original", key))
                    .debug_selector(|| "browser-copy-original".into())
                    .text_xs()
                    .text_color(theme::faint())
                    .focusable()
                    .tab_index(0)
                    .on_key_down(move |event, _, cx| {
                        if setup_toggle_key(&event.keystroke.key) {
                            cx.stop_propagation();
                            copy_key.update(cx, |v, cx| v.copy_browser_original(key, cx));
                        }
                    })
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        copy.update(cx, |v, cx| v.copy_browser_original(key, cx));
                    })
                    .child("Copy original"),
            )
    }
}

#[cfg(test)]
#[path = "browser_tests.rs"]
mod tests;
