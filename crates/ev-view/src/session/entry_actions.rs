//! captured explorer entry actions.
use super::SessionView;
pub(crate) use super::files::Target;
use crate::theme;
use ev_gui::{
    AnyElement, Context, IntoElement, ParentElement, Pixels, Point, Styled, Window, anchored,
    deferred, div, prelude::*, px,
};

#[derive(Clone)]
pub(super) struct Menu {
    target: Target,
    generation: u64,
    directory: bool,
    open: bool,
    at: Point<Pixels>,
}

impl SessionView {
    pub(super) fn entry_target(&self, path: String) -> Target {
        if let Some(mut origin) = self.exploring.origin.clone() {
            origin.path = path;
            origin
        } else {
            Target {
                machine: self.machine.clone(),
                session: self.id.clone(),
                client: self.client.clone(),
                cwd: self.transcript.state.session.cwd.clone(),
                skill: None,
                path,
                line: 1,
            }
        }
    }

    pub(super) fn show_entry_menu(
        &mut self,
        path: String,
        directory: bool,
        open: bool,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.exploring.menu = Some(Menu {
            target: self.entry_target(path),
            generation: self.exploring.generation,
            directory,
            open,
            at,
        });
        cx.notify();
    }

    pub(super) fn dismiss_entry_actions(&mut self, cx: &mut Context<Self>) -> bool {
        let dismissed = self.exploring.menu.take().is_some();
        if dismissed {
            cx.notify();
        }
        dismissed
    }

    fn entry_origin_current(&self, target: &Target, generation: u64) -> bool {
        let current = self.entry_target(target.path.clone());
        generation == self.exploring.generation
            && current.same_root(target)
            && current.client.endpoint() == target.client.endpoint()
            && current.cwd == target.cwd
    }

    pub(super) fn entry_overlay(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.exploring.menu.clone()?;
        let can_copy = menu.target.absolute_path().is_some();
        let mut panel = div()
            .id("entry-menu")
            .debug_selector(|| "entry-menu".into())
            .occlude()
            .min_w(px(200.))
            .py_1()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::border())
            .shadow_md()
            .text_size(px(13.))
            .on_mouse_down_out(cx.listener(|view, _, _, cx| {
                view.exploring.menu = None;
                cx.notify();
            }));
        for (id, label, enabled) in [
            (
                "entry-open",
                if menu.directory {
                    if menu.open { "Collapse" } else { "Expand" }
                } else {
                    "Open"
                },
                true,
            ),
            ("entry-copy", "Copy Absolute Path", can_copy),
        ] {
            panel = panel.child(
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .h(px(26.))
                    .mx_1()
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(5.))
                    .text_color(if enabled {
                        theme::text()
                    } else {
                        theme::faint()
                    })
                    .when(enabled, |row| {
                        row.cursor_pointer()
                            .hover(|s| s.bg(theme::hover()))
                            .on_click(cx.listener(
                                move |view, event: &ev_gui::ClickEvent, _window, cx| {
                                    if !event.standard_click() {
                                        return;
                                    }
                                    let Some(menu) = view.exploring.menu.clone() else {
                                        return;
                                    };
                                    if !view.entry_origin_current(&menu.target, menu.generation) {
                                        view.dismiss_entry_actions(cx);
                                        return;
                                    }
                                    match id {
                                        "entry-open" => {
                                            view.exploring.menu = None;
                                            view.activate_explorer_entry(&menu.target.path, cx);
                                        }
                                        "entry-copy" => {
                                            if let Some(path) = menu.target.absolute_path() {
                                                cx.write_to_clipboard(
                                                    ev_gui::ClipboardItem::new_string(path),
                                                );
                                            }
                                            view.exploring.menu = None;
                                        }
                                        _ => {}
                                    }
                                    cx.notify();
                                },
                            ))
                    })
                    .child(label),
            );
        }
        Some(
            deferred(
                anchored()
                    .position(menu.at)
                    .snap_to_window_with_margin(px(8.))
                    .child(panel),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests;
