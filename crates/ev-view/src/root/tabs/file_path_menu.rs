//! The context menu of a file tab's path.

use ev_gui::{Context, IntoElement, ParentElement, Styled, Window, div, prelude::*, px};

use super::super::{Key, Root};
use crate::{
    icons::{self, Icon},
    theme,
};

/// Retains the clicked file, not whichever session later receives selection.
pub(in crate::root) struct FilePathMenu {
    key: Key,
    file: crate::session::FileTab,
    at: ev_gui::Point<ev_gui::Pixels>,
    focus: ev_gui::FocusHandle,
    return_focus: Option<ev_gui::FocusHandle>,
    beside_selected: bool,
}

impl Root {
    pub(super) fn open_file_path_menu(
        &mut self,
        key: Key,
        file: crate::session::FileTab,
        at: ev_gui::Point<ev_gui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_file_path_menu(window, cx);
        self.menu = None;
        self.hide_card(cx);
        let focus = cx.focus_handle();
        let return_focus = window.focused(cx);
        focus.focus(window);
        self.file_path_menu = Some(FilePathMenu {
            key,
            file,
            at,
            focus,
            return_focus,
            beside_selected: false,
        });
        cx.notify();
    }

    fn valid_file_path_menu(&self) -> bool {
        self.file_path_menu.as_ref().is_some_and(|menu| {
            self.workbench.columns.iter().any(|c| {
                c.tabs.contains(&super::super::workbench::Surface::File {
                    owner: menu.key.clone(),
                })
            }) && self
                .file_tabs
                .get(&menu.key)
                .is_some_and(|file| file.same_file(&menu.file))
        })
    }

    pub(in crate::root) fn dismiss_file_path_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(menu) = self.file_path_menu.take() {
            if menu.focus.is_focused(window)
                && let Some(focus) = menu.return_focus
            {
                focus.focus(window);
            }
            cx.notify();
        }
    }

    fn copy_file_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.valid_file_path_menu()
            && let Some(path) = self
                .file_path_menu
                .as_ref()
                .unwrap()
                .file
                .absolute_path
                .clone()
        {
            cx.write_to_clipboard(ev_gui::ClipboardItem::new_string(path));
        }
        self.dismiss_file_path_menu(window, cx);
    }

    fn move_file_beside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let surface = self
            .valid_file_path_menu()
            .then(|| super::super::workbench::Surface::File {
                owner: self.file_path_menu.as_ref().unwrap().key.clone(),
            });
        self.dismiss_file_path_menu(window, cx);
        if let Some(surface) = surface {
            self.workbench.beside(&surface);
            self.activate_surface(&surface, cx);
            self.focus_composer(cx);
        }
    }

    fn file_beside_item(selected: bool, cx: &Context<Self>) -> impl IntoElement {
        div()
            .id("file-tab-beside")
            .debug_selector(|| "file-tab-beside".into())
            .px_2()
            .py_1()
            .rounded(px(5.))
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(theme::text())
            .when(selected, |row| row.bg(theme::selected()))
            .hover(|row| row.bg(theme::hover()))
            .on_click(cx.listener(|root, _, window, cx| root.move_file_beside(window, cx)))
            .child("Move Tab Beside")
    }

    pub(in crate::root) fn file_path_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ev_gui::AnyElement> {
        if self.file_path_menu.is_some() && (!self.valid_file_path_menu() || self.menu.is_some()) {
            self.dismiss_file_path_menu(window, cx);
        }
        let menu = self.file_path_menu.as_ref()?;
        let at = menu.at;
        let available = menu.file.absolute_path.is_some();
        let panel = div()
            .id("file-path-menu")
            .debug_selector(|| "file-path-menu".into())
            .track_focus(&menu.focus)
            .occlude()
            .p_1()
            .rounded(px(8.))
            .bg(theme::panel())
            .border_1()
            .border_color(theme::border())
            .shadow_md()
            .on_key_down(
                cx.listener(|root, event: &ev_gui::KeyDownEvent, window, cx| {
                    match event.keystroke.key.as_str() {
                        "tab" | "up" | "down" => {
                            if let Some(menu) = &mut root.file_path_menu {
                                menu.beside_selected = !menu.beside_selected;
                                cx.notify();
                            }
                        }
                        "enter" | "space" => {
                            if root
                                .file_path_menu
                                .as_ref()
                                .is_some_and(|menu| menu.beside_selected)
                            {
                                root.move_file_beside(window, cx);
                            } else {
                                root.copy_file_path(window, cx);
                            }
                        }
                        "escape" => root.dismiss_file_path_menu(window, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }),
            )
            .on_mouse_down_out(
                cx.listener(|root, _, window, cx| root.dismiss_file_path_menu(window, cx)),
            )
            .child(
                div()
                    .id("copy-file-path")
                    .debug_selector(|| "copy-file-path".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(!available, |row| {
                        row.opacity(0.5).tooltip(|_, cx| {
                            cx.new(|_| crate::cards::Tip("Origin directory unavailable"))
                                .into()
                        })
                    })
                    .text_size(px(12.))
                    .text_color(theme::text())
                    .hover(|row| row.bg(theme::hover()))
                    .on_click(cx.listener(|root, _, window, cx| root.copy_file_path(window, cx)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(22.))
                            .rounded(px(4.))
                            .bg(theme::fade(theme::link(), 0.1))
                            .child(icons::icon(Icon::Copy, 13., theme::link())),
                    )
                    .child("Copy absolute path")
                    .when(available && !menu.beside_selected, |row| {
                        row.child(div().ml_2().text_color(theme::faint()).child("Enter"))
                    }),
            )
            .child(Self::file_beside_item(menu.beside_selected, cx));
        Some(
            ev_gui::deferred(
                ev_gui::anchored()
                    .position(at)
                    .snap_to_window_with_margin(px(8.))
                    .child(panel),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}
