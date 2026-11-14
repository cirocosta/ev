//! Independent session columns with aligned compact navigation.
use super::{Key, Root, TabDestination, split, workbench::Surface};
use crate::theme;
use ev_gui::{
    AnyElement, AnyView, Context, IntoElement, ParentElement, Styled, Window, div, prelude::*, px,
};
impl Root {
    pub(super) fn workbench_pane(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        self.bind_retained(cx);
        self.peer_tab_views
            .retain(|id, _| self.workbench.columns.iter().any(|column| column.id == *id));
        if self.workbench.columns.len() == 1
            // a dragged tab needs the column laid out as a pane: the drop
            // target, its bounds, and the split overlay live there.
            && cx.active_drag::<PaneTab>().is_none()
        {
            let column = &self.workbench.columns[0];
            let focused = self.workbench.focused == column.active;
            let tabbed = column.tabs.len() > 1;
            if let Some(Surface::Session(key)) = column.active.as_ref()
                && let Some(view) = self.retained.get(key).cloned()
            {
                self.column_reveal = None;
                let strip = tabbed.then(|| self.tab_strip_view(window, cx));
                view.update(cx, |view, cx| {
                    view.surface_mode(false, focused, cx);
                    view.set_tab_strip(strip, cx);
                });
                return super::frame::main_pane(AnyView::from(view).into_any_element())
                    .h_full()
                    .into_any_element();
            }
        }
        let columns = self.workbench.columns.clone();
        let many = columns.len() > 1;
        let root = cx.weak_entity();
        let widths = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let measured_widths = widths.clone();
        let mut row = div()
            .on_children_prepainted(move |_, window, cx| {
                let _ = root.update(cx, |root, cx| {
                    if root.update_tab_destination(window.mouse_position(), cx) {
                        let entity = cx.entity();
                        cx.defer(move |cx| cx.notify(entity.entity_id()));
                    }
                    // tracked scrolling retains child layout bounds on the handle.
                    *measured_widths.borrow_mut() = (0..root.workbench.columns.len())
                        .filter_map(|index| root.workbench_scroll.bounds_for_item(index))
                        .map(|bounds| f32::from(bounds.size.width))
                        .collect();
                    let Some(key) = root.column_reveal.take() else {
                        return;
                    };
                    if let Some(index) = root
                        .workbench
                        .columns
                        .iter()
                        .position(|c| c.tabs.contains(&key))
                    {
                        root.workbench_scroll.scroll_to_item(index);
                        let entity = cx.entity();
                        cx.defer(move |cx| cx.notify(entity.entity_id()));
                    }
                });
            })
            .id("workbench-columns")
            .debug_selector(|| "workbench-columns".into())
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_x_scroll()
            .track_scroll(&self.workbench_scroll)
            .on_drag_move(cx.listener(
                move |root, event: &ev_gui::DragMoveEvent<PaneTab>, _, cx| {
                    // only semantic transitions dirty the root and its strip digests.
                    if root.update_tab_destination(event.event.position, cx) {
                        cx.notify();
                    }
                },
            ));
        for column in columns {
            row = row.child(self.peer_column(&column, many, widths.clone(), window, cx));
        }
        let inspector = self
            .session
            .as_ref()
            .and_then(|view| view.read(cx).workbench_inspector(cx));
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(row)
            .children(inspector)
            .on_drag_move(
                |event: &ev_gui::DragMoveEvent<crate::inspector::Resizing>, _, cx| {
                    let width = f32::from(event.bounds.right() - event.event.position.x);
                    crate::layout::Panes::drag_to(
                        width,
                        f32::from(event.bounds.size.width),
                        event.drag(cx).from,
                        cx,
                    );
                },
            )
            .on_drop(|_: &crate::inspector::Resizing, _, cx| crate::layout::Panes::save(cx))
            .into_any_element()
    }

    /// Tells every retained view its dock and which surfaces are mounted,
    /// when either changed since the last frame. A view the root touches
    /// while it renders redraws the window whenever it changes, so the
    /// views of tabs out of sight are left alone while nothing moved.
    fn bind_retained(&mut self, cx: &mut Context<Self>) {
        let mounted = self.mounted_surfaces();
        let mut views: Vec<_> = self
            .retained
            .iter()
            .map(|(key, view)| {
                (
                    view.entity_id(),
                    self.dock_target(key).map(ev_gui::Entity::entity_id),
                )
            })
            .collect();
        views.sort_unstable();
        let bound = (mounted, views);
        if self.bound.as_ref() == Some(&bound) {
            return;
        }
        self.bind_context_docks(cx);
        for view in self.retained.values() {
            view.update(cx, |view, cx| {
                view.set_full_surfaces(&bound.0, cx);
            });
        }
        self.bound = Some(bound);
    }

    fn mounted_surfaces(&self) -> std::rc::Rc<std::collections::HashSet<Key>> {
        std::rc::Rc::new(
            self.workbench
                .columns
                .iter()
                .filter_map(|column| column.active.as_ref().and_then(Surface::session))
                .cloned()
                .collect(),
        )
    }

    fn peer_column(
        &mut self,
        column: &super::workbench::Column,
        many: bool,
        widths: std::rc::Rc<std::cell::RefCell<Vec<f32>>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(key) = column.active.clone() else {
            return div().into_any_element();
        };
        let column_id = column.id;
        let focused = self.workbench.focused.as_ref() == Some(&key);
        let mut pane = div()
            .id(("peer-column", column.id))
            .debug_selector(move || format!("peer-column-{column_id}"))
            .flex()
            .flex_col()
            .h_full()
            .min_w(px(400.))
            .relative()
            .on_drop(cx.listener(move |root, tab: &PaneTab, _, cx| {
                let at = root
                    .tab_destination
                    .unwrap_or(TabDestination::Column(column_id));
                root.tab_destination = None;
                root.drop_tab(&tab.0, at, cx);
                cx.notify();
            }))
            .border_l_1()
            .border_color(if focused && many {
                theme::muted()
            } else {
                theme::border()
            });
        pane = if many {
            pane.w(px(column.width)).flex_grow().max_w(px(1600.))
        } else {
            pane.flex_1()
        };
        let strip = if many {
            self.peer_strip_view(column, window, cx)
        } else {
            self.tab_strip_view(window, cx)
        };
        if let Some(view) = key.session().and_then(|key| self.retained.get(key)) {
            view.update(cx, |view, cx| view.set_tab_strip(Some(strip), cx));
        } else {
            // unavailable sessions have no view to host navigation below the window bar.
            pane = pane
                .child(crate::cards::window_bar("unavailable-session-bar", cx))
                .child({
                    let mut style = ev_gui::StyleRefinement::default();
                    style.size.width = Some(ev_gui::relative(1.).into());
                    style.min_size.width = Some(px(0.).into());
                    style.size.height = Some(px(theme::TABS).into());
                    style.flex_shrink = Some(0.);
                    strip.cached(style)
                });
        }
        pane = pane.child(div().flex_1().min_h_0().child(self.surface(&key, cx)));
        if many
            && self
                .workbench
                .columns
                .last()
                .is_some_and(|last| last.id != column.id)
        {
            let id = column.id;
            pane = pane
                .relative()
                .on_drag_move(cx.listener(
                    move |root, event: &ev_gui::DragMoveEvent<PeerEdge>, _, cx| {
                        let edge = event.drag(cx).clone();
                        if edge.id == id {
                            let start = edge.start.borrow();
                            resize_columns(
                                &mut root.workbench.columns,
                                id,
                                &start.widths,
                                f32::from(event.event.position.x) - start.pointer,
                            );
                            cx.notify();
                        }
                    },
                ))
                .child(Self::peer_divider(id, widths));
        }
        // last, or the pane it covers would paint over it.
        if let Some(overlay) = self.split_overlay(column_id, cx) {
            pane = pane.child(overlay);
        }
        if self.tab_destination == Some(TabDestination::Column(column_id)) {
            pane = pane.child(
                div()
                    .debug_selector(|| "tab-body-cue".into())
                    .absolute()
                    .top(px(theme::BAR + theme::TABS + 4.))
                    .bottom(px(4.))
                    .left(px(4.))
                    .right(px(4.))
                    .border_1()
                    .border_color(theme::accent())
                    .rounded_sm(),
            );
        }
        pane.into_any_element()
    }

    fn peer_divider(
        id: u64,
        widths: std::rc::Rc<std::cell::RefCell<Vec<f32>>>,
    ) -> impl IntoElement {
        div()
            .id(("peer-divider", id))
            .debug_selector(move || format!("peer-divider-{id}"))
            .absolute()
            .right_0()
            .top_0()
            .bottom_0()
            .w(px(6.))
            .cursor_col_resize()
            .hover(|edge| edge.bg(theme::border()))
            .on_drag(
                PeerEdge {
                    id,
                    start: std::rc::Rc::default(),
                },
                move |edge, _, window, cx| {
                    *edge.start.borrow_mut() = PeerResize {
                        pointer: f32::from(window.mouse_position().x),
                        widths: widths.borrow().clone(),
                    };
                    cx.new(|_| edge.clone())
                },
            )
    }

    fn surface(&mut self, surface: &Surface, cx: &mut Context<Self>) -> AnyElement {
        // a terminal needs none of the owner's session view, so it is drawn
        // before the lookup that would call it unavailable.
        if let Surface::Terminal { owner, id } = surface {
            return self.terminal_surface(owner, id, cx);
        }
        let key = surface.owner();
        let Some(view) = self.retained.get(key).cloned() else {
            let retry = key.clone();
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .p_4()
                .text_color(theme::muted())
                .child(format!("{} on {} is unavailable", key.1, key.0))
                .child(
                    div()
                        .id(crate::cards::hashed("retry-surface", key))
                        .cursor_pointer()
                        .child("Retry this session")
                        .on_click(cx.listener(move |root, _, _, cx| {
                            if let Some(client) = root.client_for(&retry.0) {
                                root.ensure_tab(retry.clone(), &client, cx);
                                root.select_tab(&retry, cx);
                            } else {
                                root.report(
                                    "failed",
                                    "Machine unavailable",
                                    format!("Reconnect {} and retry this session.", retry.0),
                                    cx,
                                );
                            }
                        })),
                )
                .into_any_element();
        };
        let file = matches!(surface, Surface::File { .. });
        let changes = matches!(surface, Surface::Changes { .. });
        let focused = self.workbench.focused.as_ref() == Some(surface);
        if changes && view.read(cx).changes_tab().is_none() {
            // a restored tab shown before it was ever focused.
            view.update(cx, |view, cx| {
                view.open_changes(cx);
            });
        }
        view.update(cx, |view, cx| {
            if !file && !changes {
                view.workbench_mode(focused, cx);
            }
        });
        let focus = surface.clone();
        let body = div()
            .id(crate::cards::hashed("workbench-surface", key))
            .debug_selector({
                let key = key.clone();
                move || format!("surface-{}-{}", key.0, key.1)
            })
            .size_full()
            .min_w_0()
            .min_h_0()
            .capture_any_mouse_down(cx.listener(move |root, _, window, cx| {
                root.select_surface(&focus, window, cx);
            }))
            .child(if file {
                view.read(cx).file_surface()
            } else if let Some(tab) = view.read(cx).changes_tab().filter(|_| changes) {
                AnyView::from(tab.clone()).into_any_element()
            } else {
                AnyView::from(view.clone()).into_any_element()
            });
        if file || changes {
            body.into_any_element()
        } else {
            view.read(cx)
                .measured_surface(body.into_any_element(), view.downgrade())
        }
    }

    pub(super) fn select_surface(
        &mut self,
        key: &Surface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workbench.focused.as_ref() == Some(key) {
            return;
        }
        self.without_visits(|root| root.activate_surface(key, cx));
        // focus before the target handles the press, so editors and
        // selectable text can keep their own pointer behavior. prevent
        // the enclosing session's default focus from taking it back.
        self.composer_focus = None;
        window.prevent_default();
        if matches!(key, Surface::Terminal { .. }) {
            if let Some(terminal) = self.focused_terminal() {
                let handle = terminal.read(cx).focus().clone();
                window.focus(&handle);
            }
            return;
        }
        if let Some(view) = &self.session {
            view.read(cx).focus_box(window, cx);
        }
    }

    pub(super) fn resize_focused(&mut self, delta: f32, cx: &mut Context<Self>) {
        if let Some(key) = &self.workbench.focused
            && let Some(column) = self
                .workbench
                .columns
                .iter_mut()
                .find(|c| c.tabs.contains(key))
        {
            column.width = (column.width + delta).clamp(400., 1600.);
            cx.notify();
        }
    }

    pub(super) fn collapse_auxiliary(&mut self, cx: &mut Context<Self>) {
        self.workbench.close_column();
        self.reveal_focused_column();
        cx.notify();
    }
    pub(super) fn swap_companion(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.workbench.focused.as_ref()
            && let Some(index) = self
                .workbench
                .columns
                .iter()
                .position(|c| c.tabs.contains(key))
            && self.workbench.columns.len() > 1
        {
            let next = (index + 1) % self.workbench.columns.len();
            self.workbench.columns.swap(index, next);
            self.reveal_focused_column();
            cx.notify();
        }
    }

    pub(super) fn update_tab_destination(
        &mut self,
        position: ev_gui::Point<ev_gui::Pixels>,
        cx: &ev_gui::App,
    ) -> bool {
        let destination = cx.active_drag::<PaneTab>().and_then(|tab| {
            if !self.workbench_scroll.bounds().contains(&position) {
                return None;
            }
            self.workbench
                .columns
                .iter()
                .enumerate()
                .find_map(|(index, column)| {
                    let mut bounds = self.workbench_scroll.bounds_for_item(index)?;
                    bounds.origin += self.workbench_scroll.offset();
                    if !bounds.contains(&position) {
                        return None;
                    }
                    // the bar and the strip under it only ever mean "into this
                    // column": a press-and-wobble on a tab must not split.
                    let header = px(theme::BAR + theme::TABS);
                    let zone = if position.y < bounds.origin.y + header {
                        split::Zone::Middle
                    } else {
                        split::zone(position.x, bounds)
                    };
                    let accepts = match zone {
                        split::Zone::Middle => self.accepts_tab(&tab.0, column.id),
                        split::Zone::Left | split::Zone::Right => {
                            self.workbench.can_split(&tab.0, column.id)
                        }
                    };
                    accepts.then(|| zone.destination(column.id))
                })
        });
        if self.tab_destination == destination {
            return false;
        }
        self.tab_destination = destination;
        true
    }

    /// The dimmed half a drop here would take, while a tab is dragged over it.
    fn split_overlay(&self, column: u64, cx: &ev_gui::App) -> Option<impl IntoElement> {
        let Some(TabDestination::Split { column: at, side }) = self.tab_destination else {
            return None;
        };
        if at != column {
            return None;
        }
        let held = cx.active_drag::<PaneTab>()?.0.clone();
        Some(split::overlay(side, self.surface_title(&held, cx)))
    }

    fn accepts_tab(&self, key: &Surface, column: u64) -> bool {
        self.workbench.columns.iter().any(|c| c.tabs.contains(key))
            && self
                .workbench
                .columns
                .iter()
                .any(|c| c.id == column && !c.tabs.contains(key))
    }

    fn drop_tab(&mut self, key: &Surface, at: TabDestination, cx: &mut Context<Self>) {
        match at {
            TabDestination::Column(column) => {
                if !self.accepts_tab(key, column) {
                    return;
                }
                self.workbench.place_in_column(key, column);
            }
            TabDestination::Split { column, side } => {
                if self.workbench.split_with(key, column, side).is_none() {
                    return;
                }
            }
        }
        self.activate_surface(key, cx);
        self.focus_composer(cx);
    }
    pub(super) fn peer_tabs(
        &self,
        column: &super::workbench::Column,
        scroll: &ev_gui::ScrollHandle,
        reveal_active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = column.id;
        let root = cx.weak_entity();
        let reveal_active = std::cell::Cell::new(reveal_active);
        div()
            .on_children_prepainted(move |_, _, cx| {
                let _ = root.update(cx, |root, cx| {
                    root.reveal_peer_tab(id, reveal_active.replace(false), cx);
                });
            })
            .id(("peer-tabs", id))
            .debug_selector(move || format!("peer-tabs-{id}"))
            .relative()
            .w_full()
            .min_w_0()
            .flex()
            .h(px(theme::TABS))
            .flex_shrink_0()
            .bg(theme::ground())
            .child(
                div()
                    .id(("peer-tabs-scroll", id))
                    .flex()
                    .size_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .track_scroll(scroll)
                    .children(column.tabs.iter().enumerate().map(|(index, key)| {
                        self.conversation_tab(
                            index,
                            key,
                            column.active.as_ref() == Some(key),
                            true,
                            cx,
                        )
                    })),
            )
            .when(
                self.tab_destination == Some(TabDestination::Column(id)),
                |strip| strip.child(Self::tab_append_cue()),
            )
            .into_any_element()
    }
}

#[derive(Clone)]
struct PeerEdge {
    id: u64,
    start: std::rc::Rc<std::cell::RefCell<PeerResize>>,
}

#[derive(Default)]
struct PeerResize {
    pointer: f32,
    widths: Vec<f32>,
}

fn resize_columns(columns: &mut [super::workbench::Column], id: u64, widths: &[f32], delta: f32) {
    let Some(index) = columns.iter().position(|column| column.id == id) else {
        return;
    };
    if widths.len() != columns.len() || index + 1 >= columns.len() {
        return;
    }
    let neighbor = index + 1;
    // freeze the rendered allocation and trade room with a neighbor so flex
    // growth cannot add spare room back on top of the pointer's movement.
    let delta = delta.clamp(
        (400. - widths[index]).max(widths[neighbor] - 1600.),
        (1600. - widths[index]).min(widths[neighbor] - 400.),
    );
    for (column, width) in columns.iter_mut().zip(widths) {
        column.width = *width;
    }
    columns[index].width += delta;
    columns[neighbor].width -= delta;
}
#[derive(Clone)]
pub(super) struct PaneTab(pub(super) Surface);
macro_rules! empty_drag {
    ($name:ident) => {
        impl ev_gui::Render for $name {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                ev_gui::Empty
            }
        }
    };
}
empty_drag!(PeerEdge);
empty_drag!(PaneTab);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{attention::Seen, root::fixture};
    use ev_gui::TestAppContext;
    fn key(id: usize) -> Key {
        ("mac".into(), format!("{id:032x}"))
    }

    fn peer_tab_offset(root: &Root, cx: &ev_gui::App) -> ev_gui::Point<ev_gui::Pixels> {
        root.peer_tab_views[&1].read(cx).scroll.offset()
    }

    #[ev_gui::test]
    fn inactive_file_close_reveals_guard_and_settings_dismisses_path_menu(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.retained[&key(5)].update(cx, |view, cx| {
                view.show_file("/remote/a.rs", "draft".into(), cx);
                view.file_editor()
                    .unwrap()
                    .update(cx, |editor, cx| editor.saved("baseline".into(), cx));
            });
            root.select_tab(&key(6), cx);
            root
        });
        cx.run_until_parked();
        cx.redraw();
        let close = cx
            .debug_bounds("file-close-00000000000000000000000000000005")
            .unwrap()
            .center();
        cx.simulate_mouse_move(close, None, ev_gui::Modifiers::default());
        cx.simulate_click(close, ev_gui::Modifiers::default());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.selected.as_ref(), Some(&key(5)));
        });
        assert!(cx.debug_bounds("file-discard").is_some());
        assert!(cx.debug_bounds("file-keep").is_some());
        cx.redraw();
        let tab = cx
            .debug_bounds("file-tab-00000000000000000000000000000005")
            .unwrap()
            .center();
        let focus = cx.update(|window, cx| window.focused(cx));
        cx.simulate_mouse_down(
            tab,
            ev_gui::MouseButton::Right,
            ev_gui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            tab,
            ev_gui::MouseButton::Right,
            ev_gui::Modifiers::default(),
        );
        cx.run_until_parked();
        assert!(cx.debug_bounds("file-path-menu").is_some());
        root.update(cx, Root::request_settings);
        cx.run_until_parked();
        root.read_with(cx, |root, _| assert!(root.file_path_menu.is_none()));
        root.update(cx, |root, cx| {
            root.dismiss_settings(cx);
        });
        cx.run_until_parked();
        cx.update(|window, _| {
            if let Some(focus) = focus {
                assert!(focus.is_focused(window));
            }
        });
    }

    #[ev_gui::test]
    fn markdown_preview_shortcut_paints_in_the_file_tab(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.bind_keys(crate::shortcuts::bindings(
                &std::collections::BTreeMap::default(),
            ));
        });
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root
        });
        let view = root.read_with(cx, |root, _| root.retained[&key(5)].clone());
        view.update(cx, |view, cx| {
            view.show_file(
                "CONTRIBUTING.md",
                include_str!("../../../../CONTRIBUTING.md").into(),
                cx,
            );
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            view.read(cx)
                .file_editor()
                .unwrap()
                .read(cx)
                .focus(window, cx);
        });
        cx.simulate_keystrokes("cmd-shift-v");
        cx.run_until_parked();
        for _ in 0..2 {
            cx.update(|window, cx| window.draw(cx).clear());
            let block = cx
                .debug_bounds("preview-block-0")
                .expect("preview must paint its heading");
            let pane = cx.debug_bounds("file-pane").unwrap();
            assert!(
                block.size.width > px(100.),
                "preview block {block:?}; pane {pane:?}"
            );
            assert!(block.size.height > px(0.));
            assert!(block.top() >= pane.top() && block.bottom() <= pane.bottom());
        }
    }

    #[ev_gui::test]
    fn file_and_conversation_are_visible_together(cx: &mut TestAppContext) {
        cx.update(|cx| cx.bind_keys(crate::file_editor::bindings()));
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
        let view = root.read_with(cx, |root, _| root.retained[&key(5)].clone());
        view.update(cx, |view, cx| {
            view.show_file("src/main.rs", "text".into(), cx);
        });
        root.update(cx, |root, cx| {
            root.workbench.beside(Surface::File { owner: key(5) });
            cx.notify();
        });
        cx.run_until_parked();
        cx.redraw();
        assert!(cx.debug_bounds("file-name").is_some());
        let file = cx.debug_bounds("file-pane").unwrap();
        assert_eq!(
            file.bottom(),
            cx.debug_bounds("surface-mac-00000000000000000000000000000005")
                .unwrap()
                .bottom()
        );
        let composer = cx.debug_bounds("session-composer").unwrap();
        assert!(composer.right() <= file.left());
        let editor = view.read_with(cx, |view, _| view.file_editor().unwrap());
        assert_eq!(
            editor.read_with(cx, |editor, _| editor.footer_bounds().bottom()),
            file.bottom()
        );
        let field = cx.debug_bounds("composer-field").unwrap();
        cx.simulate_click(field.center(), ev_gui::Modifiers::default());
        cx.simulate_input("conversation input");
        assert_eq!(
            view.read_with(cx, crate::session::SessionView::box_text),
            "conversation input"
        );
        cx.simulate_click(
            ev_gui::point(file.left() + px(40.), file.top() + px(30.)),
            ev_gui::Modifiers::default(),
        );
        cx.simulate_keystrokes("i");
        cx.simulate_input("file input ");
        assert!(editor.read_with(cx, |editor, _| editor.text().contains("file input ")));
        assert_eq!(
            view.read_with(cx, crate::session::SessionView::box_text),
            "conversation input"
        );
        root.update(cx, |root, cx| root.select_tab(&key(6), cx));
        cx.run_until_parked();
        cx.redraw();
        assert!(
            cx.debug_bounds("file-pane").is_some(),
            "switching the conversation must leave the file visible"
        );
    }

    #[ev_gui::test]
    fn independent_file_retains_owner_and_guards_cancel_close(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
        let view = root.read_with(cx, |root, _| root.retained[&key(5)].clone());
        view.update(cx, |view, cx| {
            view.recover_text("retained composer", cx);
            view.show_file("a.rs", "file draft".into(), cx);
            view.file_editor()
                .unwrap()
                .update(cx, |editor, cx| editor.saved("baseline".into(), cx));
        });
        cx.run_until_parked();
        let editor = view.read_with(cx, |view, _| view.file_editor().unwrap());
        root.update(cx, |root, cx| {
            root.close_surface(&Surface::Session(key(5)), cx);
        });
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            assert!(!root.tabs.contains(&key(5)));
            assert_eq!(root.retained[&key(5)], view);
            assert!(root.session_events.contains_key(&key(5)));
            assert_eq!(view.read(cx).capture_local(cx).1, "retained composer");
            assert_eq!(
                root.workbench.columns[0].tabs,
                [Surface::File { owner: key(5) }]
            );
        });
        root.update(cx, Root::close_selected_tab);
        cx.run_until_parked();
        cx.redraw();
        let cancel = cx.debug_bounds("file-keep").unwrap().center();
        cx.simulate_click(cancel, ev_gui::Modifiers::default());
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            assert_eq!(
                root.workbench.columns[0].tabs,
                [Surface::File { owner: key(5) }]
            );
            assert_eq!(view.read(cx).file_editor().unwrap(), editor);
            assert_eq!(editor.read(cx).text(), "file draft");
            assert!(view.read(cx).dirty_file(cx));
        });
        root.update(cx, Root::close_selected_tab);
        cx.run_until_parked();
        cx.redraw();
        let discard = cx.debug_bounds("file-discard").unwrap().center();
        cx.simulate_click(discard, ev_gui::Modifiers::default());
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            assert_eq!(
                root.workbench.columns,
                [] as [super::super::workbench::Column; 0]
            );
            assert!(view.read(cx).file_editor().is_none());
            assert_eq!(root.retained[&key(5)], view);
            assert_eq!(view.read(cx).capture_local(cx).1, "retained composer");
        });
    }

    #[ev_gui::test]
    fn blocked_file_switch_keeps_layout_draft_and_focused_session(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.select_tab(&key(7), cx);
            root.workbench.beside(&key(7));
            root.select_tab(&key(5), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
        let view = root.read_with(cx, |root, _| root.retained[&key(5)].clone());
        view.update(cx, |view, cx| view.show_file("a.rs", "draft".into(), cx));
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(
                root.workbench.columns[0].tabs,
                [
                    Surface::Session(key(5)),
                    Surface::Session(key(6)),
                    Surface::File { owner: key(5) }
                ]
            );
            assert_eq!(
                root.workbench.focused,
                Some(Surface::File { owner: key(5) })
            );
        });
        let editor = view.read_with(cx, |view, _| view.file_editor().unwrap());
        editor.update(cx, |editor, cx| editor.saved("baseline".into(), cx));
        root.update(cx, |root, cx| root.select_tab(&key(6), cx));
        let before = root.read_with(cx, |root, _| root.workbench.clone());
        view.update(cx, |view, cx| view.open_workspace_file("blocked.rs", cx));
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            assert_eq!(root.workbench, before);
            assert_eq!(root.selected, Some(key(6)));
            assert_eq!(view.read(cx).file_editor().unwrap(), editor);
            assert_eq!(editor.read(cx).text(), "draft");
            assert_eq!(view.read(cx).file_tab(cx).unwrap().path, "a.rs");
        });
        editor.update(cx, |editor, cx| editor.saved("draft".into(), cx));
        view.update(cx, |view, _| view.stage_file_save());
        view.update(cx, |view, cx| {
            view.open_workspace_file("also-blocked.rs", cx);
        });
        cx.run_until_parked();
        root.read_with(cx, |root, _| assert_eq!(root.workbench, before));
        root.update(cx, |root, cx| {
            root.close_surface(&Surface::File { owner: key(5) }, cx);
        });
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            assert!(view.read(cx).file_save_pending());
            assert!(
                root.workbench.columns[0]
                    .tabs
                    .contains(&Surface::File { owner: key(5) })
            );
        });
    }

    #[ev_gui::test]
    fn independent_file_moves_reopens_and_reveals_in_narrow_window(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(700.), px(900.)));
        cx.run_until_parked();
        let view = root.read_with(cx, |root, _| root.retained[&key(5)].clone());
        view.update(cx, |view, cx| view.show_file("a.rs", "text".into(), cx));
        root.update(cx, |root, cx| {
            root.workbench.beside(Surface::File { owner: key(5) });
            root.reveal_focused_column();
            cx.notify();
        });
        cx.run_until_parked();
        let bounds = cx.debug_bounds("peer-column-2").unwrap();
        assert!(
            bounds.left() < px(700.) && bounds.right() <= px(701.),
            "{bounds:?}"
        );
        let editor = view.read_with(cx, |view, _| view.file_editor().unwrap());
        let file = Surface::File { owner: key(5) };
        root.update(cx, |root, cx| {
            root.workbench
                .move_to_column(super::super::workbench::Direction::Previous);
            root.reveal_focused_column();
            cx.notify();
        });
        cx.run_until_parked();
        cx.redraw();
        root.read_with(cx, |root, _| {
            assert_eq!(root.workbench.columns.len(), 1);
            assert_eq!(
                root.workbench.columns[0].tabs,
                [Surface::Session(key(5)), file.clone()]
            );
        });
        assert!(cx.debug_bounds("file-name").is_some());
        root.update(cx, |root, cx| root.select_tab(&key(5), cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("session-composer").is_some());
        assert!(cx.debug_bounds("file-pane").is_none());
        view.update(cx, |view, cx| view.open_workspace_file("a.rs", cx));
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            assert_eq!(
                root.workbench.columns.len(),
                1,
                "reopen does not move an existing file"
            );
            assert_eq!(root.workbench.columns[0].tabs.len(), 2);
            assert_eq!(root.workbench.focused, Some(file));
            assert_eq!(view.read(cx).file_editor().unwrap(), editor);
        });
        assert!(cx.debug_bounds("file-pane").is_some());
    }

    #[ev_gui::test]
    fn file_tabs_single_peer_and_dirty_cache(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("conversation-tabs").is_none());
        let view = root.read_with(cx, |root, _| root.retained[&key(5)].clone());
        view.update(cx, |view, cx| {
            view.show_file("src/main.rs", "text".into(), cx);
        });
        root.update(cx, |root, cx| {
            root.workbench.beside(Surface::File { owner: key(5) });
            cx.notify();
        });
        cx.run_until_parked();
        cx.redraw();
        assert!(cx.debug_bounds("file-name").is_some());
        assert!(cx.debug_bounds("file-header").is_none());
        let editor = view.read_with(cx, |view, _| view.file_editor().unwrap());
        let renders = |cx: &mut ev_gui::VisualTestContext| {
            root.read_with(cx, |root, cx| {
                root.workbench
                    .columns
                    .iter()
                    .map(|column| cx.view_renders(root.peer_tab_views[&column.id].entity_id()))
                    .collect::<Vec<_>>()
            })
        };
        let clean = renders(cx);
        editor.update(cx, |editor, cx| editor.saved("baseline".into(), cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let dirty = renders(cx);
        assert_eq!(
            clean[0], dirty[0],
            "the conversation strip does not show file metadata"
        );
        assert!(dirty[1] > clean[1]);
        assert!(cx.debug_bounds("file-modified").is_some());
        editor.update(cx, |editor, cx| {
            editor.saved("different baseline".into(), cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(
            renders(cx),
            dirty,
            "typing without metadata changes keeps tab strips cached"
        );
        editor.update(cx, |editor, cx| editor.saved("text".into(), cx));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("file-modified").is_none());
        let close = cx
            .debug_bounds("file-close-00000000000000000000000000000005")
            .unwrap()
            .center();
        cx.simulate_mouse_move(close, None, ev_gui::Modifiers::default());
        cx.simulate_click(close, ev_gui::Modifiers::default());
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            assert!(root.tabs.contains(&key(5)));
            assert!(root.retained[&key(5)].read(cx).file_tab(cx).is_none());
            assert_eq!(root.workbench.columns.len(), 1);
        });
    }

    #[ev_gui::test]
    fn file_tab_menu_moves_the_clicked_file_beside(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.retained[&key(5)].update(cx, |view, cx| {
                view.show_file("/remote/project/a.rs", "draft".into(), cx);
            });
            root
        });
        let editor = root.read_with(cx, |root, cx| {
            root.retained[&key(5)].read(cx).file_editor().unwrap()
        });
        editor.update(cx, |editor, cx| editor.saved("baseline".into(), cx));
        for keyboard in [false, true] {
            root.update(cx, |root, cx| root.select_tab(&key(6), cx));
            cx.run_until_parked();
            let tab = cx
                .debug_bounds("file-tab-00000000000000000000000000000005")
                .unwrap()
                .center();
            cx.simulate_mouse_down(
                tab,
                ev_gui::MouseButton::Right,
                ev_gui::Modifiers::default(),
            );
            cx.simulate_mouse_up(
                tab,
                ev_gui::MouseButton::Right,
                ev_gui::Modifiers::default(),
            );
            cx.run_until_parked();
            if keyboard {
                cx.simulate_keystrokes("tab enter");
            } else {
                let action = cx.debug_bounds("file-tab-beside").unwrap().center();
                cx.simulate_click(action, ev_gui::Modifiers::default());
            }
            cx.run_until_parked();
            root.read_with(cx, |root, cx| {
                assert!(root.file_path_menu.is_none());
                assert_eq!(
                    root.workbench.focused,
                    Some(Surface::File { owner: key(5) })
                );
                assert_eq!(root.workbench.columns.len(), 2);
                assert_eq!(
                    root.workbench.columns[1].tabs,
                    [Surface::File { owner: key(5) }]
                );
                assert_eq!(
                    root.retained[&key(5)].read(cx).file_editor().unwrap(),
                    editor
                );
                assert_eq!(editor.read(cx).text(), "draft");
                assert!(root.retained[&key(5)].read(cx).dirty_file(cx));
            });
            cx.update(|window, cx| {
                assert!(ev_gui::Focusable::focus_handle(editor.read(cx), cx).is_focused(window));
            });
        }
    }

    #[ev_gui::test]
    fn file_tab_menu_copies_inactive_origin_and_dismisses_stale(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.retained[&key(5)].update(cx, |view, cx| {
                view.show_file("/remote/project/a.rs", "text".into(), cx);
            });
            root.select_tab(&key(6), cx);
            root
        });
        cx.run_until_parked();
        for action in ["enter", "escape", "outside", "stale", "click"] {
            root.update(cx, |root, cx| root.select_tab(&key(6), cx));
            cx.run_until_parked();
            cx.redraw();
            let tab = cx
                .debug_bounds("file-tab-00000000000000000000000000000005")
                .unwrap()
                .center();
            let focus = cx.update(|window, cx| window.focused(cx));
            cx.simulate_mouse_down(
                tab,
                ev_gui::MouseButton::Right,
                ev_gui::Modifiers::default(),
            );
            cx.simulate_mouse_up(
                tab,
                ev_gui::MouseButton::Right,
                ev_gui::Modifiers::default(),
            );
            cx.run_until_parked();
            assert!(cx.debug_bounds("copy-file-path").is_some());
            assert!(cx.debug_bounds("tab-menu-beside").is_none());
            match action {
                "enter" | "escape" => cx.simulate_keystrokes(action),
                "outside" => cx.simulate_mouse_down(
                    ev_gui::point(px(900.), px(500.)),
                    ev_gui::MouseButton::Left,
                    ev_gui::Modifiers::default(),
                ),
                "stale" => root.update(cx, |root, cx| {
                    root.retained[&key(5)].update(cx, |view, cx| {
                        view.show_file("/remote/project/b.rs", "text".into(), cx);
                    });
                }),
                _ => {
                    let at = cx.debug_bounds("copy-file-path").unwrap().center();
                    cx.simulate_click(at, ev_gui::Modifiers::default());
                }
            }
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert!(root.file_path_menu.is_none(), "{action} must dismiss menu");
                assert_eq!(
                    root.selected.as_ref(),
                    Some(&key(if action == "stale" { 5 } else { 6 }))
                );
            });
            if action == "enter" || action == "click" {
                let expected = if action == "click" {
                    "/remote/project/b.rs"
                } else {
                    "/remote/project/a.rs"
                };
                cx.update(|_, cx| {
                    assert_eq!(
                        cx.read_from_clipboard().unwrap().text().as_deref(),
                        Some(expected)
                    );
                });
            }
            if action != "outside" && action != "stale" {
                cx.update(|window, _| {
                    if let Some(focus) = focus {
                        assert!(focus.is_focused(window));
                    }
                });
            }
        }
    }

    #[ev_gui::test]
    fn unavailable_active_remote_keeps_local_tab_accessible(cx: &mut TestAppContext) {
        for many in [false, true] {
            let remote = ("offline".to_string(), format!("{:032x}", 9));
            let (root, cx) = cx.add_window_view(|_, cx| {
                let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
                root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
                root.select_tab(&key(5), cx);
                if many {
                    root.select_tab(&key(6), cx);
                    root.workbench.beside(&key(6));
                    root.select_tab(&key(5), cx);
                }
                root.tabs.push(remote.clone());
                root.workbench.focus(&remote);
                root.selected = Some(remote.clone());
                root.session = None;
                root.rebind_workbench(cx);
                assert!(!root.retained.contains_key(&remote));
                root
            });
            cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
            cx.run_until_parked();
            cx.redraw();
            let strip = cx
                .debug_bounds(if many {
                    "peer-tabs-1"
                } else {
                    "conversation-tabs"
                })
                .expect("unavailable surface must retain its column's navigation");
            assert_eq!(strip.top(), px(theme::BAR));
            assert_eq!(strip.size.height, px(theme::TABS));
            if many {
                assert_eq!(strip.top(), cx.debug_bounds("peer-tabs-2").unwrap().top());
            }
            let tab = cx
                .debug_bounds(if many {
                    "peer-tab-00000000000000000000000000000005"
                } else {
                    "conversation-tab-0"
                })
                .expect("available inactive local tab must remain reachable");
            cx.simulate_click(tab.center(), ev_gui::Modifiers::default());
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert_eq!(root.selected.as_ref(), Some(&key(5)));
                assert_eq!(
                    root.workbench.columns[0].active.as_ref(),
                    Some(&Surface::Session(key(5)))
                );
            });
        }
    }

    #[ev_gui::test]
    fn dropping_an_inactive_tab_in_its_own_column_is_a_noop(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.workbench.beside(&key(6));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(7), cx);
            root.select_tab(&key(5), cx);
            root
        });
        root.update(cx, |root, cx| {
            let column = root.workbench.columns[0].id;
            let before = root.workbench.columns[0].tabs.clone();
            root.drop_tab(
                &Surface::Session(key(7)),
                TabDestination::Column(column),
                cx,
            );
            assert_eq!(root.workbench.columns[0].tabs, before);
            assert_eq!(
                root.workbench.columns[0].active,
                Some(Surface::Session(key(5)))
            );
            assert_eq!(root.selected, Some(key(5)));
        });
    }

    #[ev_gui::test]
    fn stationary_tab_target_clears_on_mouse_exit(cx: &mut TestAppContext) {
        stationary_tab_target_cleanup(cx, false);
    }

    #[ev_gui::test]
    fn stationary_tab_target_tracks_horizontal_wheel(cx: &mut TestAppContext) {
        stationary_tab_target_cleanup(cx, true);
    }

    fn stationary_tab_target_cleanup(cx: &mut TestAppContext, wheel: bool) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.workbench.beside(&key(6));
            root.select_tab(&key(5), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(900.), px(900.)));
        cx.run_until_parked();
        cx.redraw();
        let before = root.read_with(cx, |root, _| root.workbench.clone());
        let from = cx
            .debug_bounds("peer-tab-00000000000000000000000000000005")
            .unwrap()
            .center();
        let modifiers = ev_gui::Modifiers::default();
        cx.simulate_mouse_down(from, ev_gui::MouseButton::Left, modifiers);
        cx.simulate_mouse_move(
            from + ev_gui::point(px(20.), px(0.)),
            Some(ev_gui::MouseButton::Left),
            modifiers,
        );
        root.update(cx, |root, cx| {
            root.workbench_scroll.scroll_to_item(1);
            cx.notify();
        });
        cx.run_until_parked();
        cx.redraw();
        let row = cx.debug_bounds("workbench-columns").unwrap();
        // the middle third of that column: the zone that moves rather than splits.
        let to = ev_gui::point(row.left() + px(300.), row.center().y);
        cx.simulate_mouse_move(to, Some(ev_gui::MouseButton::Left), modifiers);
        cx.run_until_parked();
        cx.redraw();
        root.read_with(cx, |root, _| {
            assert_eq!(root.tab_destination.map(TabDestination::column), Some(2));
        });
        cx.update(|window, cx| {
            if wheel {
                window.dispatch_event(
                    ev_gui::PlatformInput::ScrollWheel(ev_gui::ScrollWheelEvent {
                        position: to,
                        delta: ev_gui::ScrollDelta::Pixels(ev_gui::point(px(1000.), px(0.))),
                        ..Default::default()
                    }),
                    cx,
                );
            } else {
                window.dispatch_event(
                    ev_gui::PlatformInput::MouseExited(ev_gui::MouseExitEvent {
                        position: ev_gui::point(px(-10.), to.y),
                        ..Default::default()
                    }),
                    cx,
                );
            }
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        root.read_with(cx, |root, cx| {
            if wheel {
                assert_eq!(
                    root.workbench_scroll.offset().x,
                    px(0.),
                    "wheel actually scrolled the workbench"
                );
            }
            assert!(
                cx.active_drag::<PaneTab>().is_some(),
                "cleanup must not end a still-held drag"
            );
            assert_eq!(root.workbench, before);
            assert_eq!(
                root.tab_destination, None,
                "cue tracks exit/layout changes without a mouse move"
            );
        });
        cx.redraw();
        assert!(cx.debug_bounds("tab-append-cue").is_none());
        assert!(cx.debug_bounds("tab-body-cue").is_none());
        cx.simulate_keystrokes("escape");
        cx.simulate_mouse_up(to, ev_gui::MouseButton::Left, modifiers);
    }

    #[ev_gui::test]
    fn file_body_drop_preserves_shared_owner_and_dirty_drafts(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            root.select_tab(&key(5), cx);
            root.retained[&key(5)].update(cx, |view, cx| {
                view.prefill("composer draft", cx);
                view.show_file("a.rs", "dirty file draft".into(), cx);
                view.file_editor()
                    .unwrap()
                    .update(cx, |editor, cx| editor.saved("baseline".into(), cx));
            });
            root
        });
        cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            root.workbench.beside(Surface::File { owner: key(5) });
            assert_eq!(root.workbench.columns.len(), 2);
            cx.notify();
        });
        cx.redraw();
        let owner = root.read_with(cx, |root, _| root.retained[&key(5)].clone());
        let editor = owner.read_with(cx, |view, _| view.file_editor().unwrap());
        let from = cx
            .debug_bounds("file-tab-00000000000000000000000000000005")
            .unwrap()
            .center();
        let to = cx.debug_bounds("peer-column-1").unwrap().center();
        let modifiers = ev_gui::Modifiers::default();
        cx.simulate_mouse_down(from, ev_gui::MouseButton::Left, modifiers);
        cx.simulate_mouse_move(
            from + ev_gui::point(px(20.), px(0.)),
            Some(ev_gui::MouseButton::Left),
            modifiers,
        );
        cx.redraw();
        cx.simulate_mouse_move(to, Some(ev_gui::MouseButton::Left), modifiers);
        cx.simulate_mouse_up(to, ev_gui::MouseButton::Left, modifiers);
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            assert_eq!(root.workbench.columns.len(), 1);
            assert_eq!(
                root.workbench.columns[0].tabs,
                [Surface::Session(key(5)), Surface::File { owner: key(5) }]
            );
            assert_eq!(root.retained.len(), 1);
            assert_eq!(root.retained[&key(5)], owner);
            assert_eq!(owner.read(cx).file_editor().unwrap(), editor);
            assert_eq!(editor.read(cx).text(), "dirty file draft");
            assert!(owner.read(cx).dirty_file(cx));
            assert_eq!(owner.read(cx).box_text(cx), "composer draft");
            assert_eq!(root.tabs, [key(5)]);
            assert_eq!(root.closed_tabs, [] as [Key; 0]);
        });
    }

    #[ev_gui::test]
    fn pane_tab_target_uses_scrolled_clipped_bounds(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.workbench.beside(&key(6));
            root.select_tab(&key(5), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(900.), px(900.)));
        cx.run_until_parked();
        cx.redraw();
        let from = cx
            .debug_bounds("peer-tab-00000000000000000000000000000005")
            .unwrap()
            .center();
        let modifiers = ev_gui::Modifiers::default();
        cx.simulate_mouse_down(from, ev_gui::MouseButton::Left, modifiers);
        cx.simulate_mouse_move(
            from + ev_gui::point(px(20.), px(0.)),
            Some(ev_gui::MouseButton::Left),
            modifiers,
        );
        root.update(cx, |root, cx| {
            root.workbench_scroll.scroll_to_item(1);
            cx.notify();
        });
        cx.run_until_parked();
        cx.redraw();
        let row = cx.debug_bounds("workbench-columns").unwrap();
        let target = cx.debug_bounds("peer-column-2").unwrap();
        root.read_with(cx, |root, _| {
            assert!(root.workbench_scroll.offset().x < px(0.));
        });
        let to = ev_gui::point(
            (target.left().max(row.left()) + target.right().min(row.right())) / 2.,
            row.center().y,
        );
        cx.simulate_mouse_move(to, Some(ev_gui::MouseButton::Left), modifiers);
        cx.run_until_parked();
        cx.redraw();
        root.read_with(cx, |root, _| {
            assert_eq!(root.tab_destination.map(TabDestination::column), Some(2));
        });
        let cue = cx.debug_bounds("tab-append-cue").unwrap();
        assert!(
            cue.right() <= target.right(),
            "append label stays in the strip viewport"
        );
        let outside = ev_gui::point(row.left() - px(1.), to.y);
        cx.simulate_mouse_move(outside, Some(ev_gui::MouseButton::Left), modifiers);
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(
                root.tab_destination, None,
                "clipped panes cannot become targets outside the viewport"
            );
        });
        cx.simulate_mouse_move(to, Some(ev_gui::MouseButton::Left), modifiers);
        cx.simulate_mouse_up(to, ev_gui::MouseButton::Left, modifiers);
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.workbench.columns.len(), 1);
            assert_eq!(root.workbench.columns[0].id, 2);
            assert_eq!(
                root.workbench.columns[0].tabs.last(),
                Some(&Surface::Session(key(5)))
            );
        });
    }

    #[ev_gui::test]
    fn primary_strip_rejects_its_source_and_fast_peer_drop_works(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.select_tab(&key(5), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
        cx.run_until_parked();
        cx.redraw();
        let before = root.read_with(cx, |root, _| root.workbench.clone());
        let from = cx.debug_bounds("conversation-tab-1").unwrap().center();
        let modifiers = ev_gui::Modifiers::default();
        cx.simulate_mouse_down(from, ev_gui::MouseButton::Left, modifiers);
        cx.simulate_mouse_move(
            from + ev_gui::point(px(20.), px(0.)),
            Some(ev_gui::MouseButton::Left),
            modifiers,
        );
        cx.redraw();
        assert!(cx.debug_bounds("tab-append-cue").is_none());
        cx.simulate_mouse_up(from, ev_gui::MouseButton::Left, modifiers);
        root.read_with(cx, |root, _| assert_eq!(root.workbench, before));
        root.update(cx, |root, cx| {
            root.workbench.beside(&key(6));
            cx.notify();
        });
        cx.run_until_parked();
        cx.redraw();
        let from = cx
            .debug_bounds("peer-tab-00000000000000000000000000000005")
            .unwrap()
            .center();
        let to = cx.debug_bounds("peer-column-2").unwrap().center();
        cx.simulate_mouse_down(from, ev_gui::MouseButton::Left, modifiers);
        cx.simulate_mouse_move(to, Some(ev_gui::MouseButton::Left), modifiers);
        cx.simulate_mouse_up(to, ev_gui::MouseButton::Left, modifiers);
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.workbench.columns.len(), 1);
            assert_eq!(
                root.workbench.columns[0].tabs.last(),
                Some(&Surface::Session(key(5)))
            );
        });
    }

    #[ev_gui::test]
    fn pane_tab_destinations_are_symmetric_and_cancel_cleanly(cx: &mut TestAppContext) {
        for (source, destination, body) in
            [(7, 2, true), (6, 1, true), (7, 2, false), (6, 1, false)]
        {
            let (root, cx) = cx.add_window_view(|_, cx| {
                let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
                root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
                // keep threaded follow events out of this cache-only movement assertion.
                for id in 5..8 {
                    let owner = key(id);
                    let view = cx.new(|cx| crate::session::closed_view("mac", &owner.1, cx));
                    root.retained.insert(owner, view);
                }
                root.select_tab(&key(5), cx);
                root.select_tab(&key(6), cx);
                root.workbench.beside(&key(6));
                root.select_tab(&key(5), cx);
                root.select_tab(&key(7), cx);
                root.retained[&key(source)].update(cx, |view, cx| view.prefill("drag draft", cx));
                root.select_tab(&key(if source == 6 { 6 } else { 5 }), cx);
                root
            });
            cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
            cx.run_until_parked();
            cx.redraw();
            let before = root.read_with(cx, |root, _| root.workbench.clone());
            let owners = root.read_with(cx, |root, _| root.retained.clone());
            let tabs = root.read_with(cx, |root, _| root.tabs.clone());
            let from = cx
                .debug_bounds(if source == 7 {
                    "peer-tab-00000000000000000000000000000007"
                } else {
                    "peer-tab-00000000000000000000000000000006"
                })
                .unwrap()
                .center();
            let to = cx
                .debug_bounds(match (destination, body) {
                    (1, true) => "peer-column-1",
                    (2, true) => "peer-column-2",
                    (1, false) => "peer-tabs-1",
                    _ => "peer-tabs-2",
                })
                .unwrap()
                .center();
            let modifiers = ev_gui::Modifiers::default();
            for cancel in [true, false] {
                cx.simulate_mouse_move(from, None, modifiers);
                cx.simulate_mouse_down(from, ev_gui::MouseButton::Left, modifiers);
                cx.simulate_mouse_move(
                    from + ev_gui::point(px(20.), px(0.)),
                    Some(ev_gui::MouseButton::Left),
                    modifiers,
                );
                cx.redraw();
                assert!(
                    cx.debug_bounds("tab-append-cue").is_none(),
                    "source is not a destination"
                );
                cx.simulate_mouse_move(to, Some(ev_gui::MouseButton::Left), modifiers);
                cx.run_until_parked();
                cx.redraw();
                assert!(
                    cx.debug_bounds("tab-append-cue").is_some(),
                    "destination has an explicit append cue: source={source} destination={destination} body={body} semantic={:?}",
                    root.read_with(cx, |root, _| root.tab_destination)
                );
                assert!(cx.debug_bounds("tab-body-cue").is_some());
                assert_cached_tab_hover(&root, cx, to);
                root.read_with(cx, |root, _| {
                    assert_eq!(
                        root.workbench, before,
                        "hover must not mutate placement or focus"
                    );
                    assert_eq!(root.tabs, tabs);
                    assert_eq!(root.retained, owners);
                    assert_eq!(root.closed_tabs, [] as [Key; 0]);
                });
                finish_tab_drag(cx, to, cancel);
                root.read_with(cx, |root, cx| {
                    if cancel {
                        assert_eq!(root.workbench, before, "Escape then release must not move");
                    } else {
                        let column = root
                            .workbench
                            .columns
                            .iter()
                            .find(|c| c.id == destination)
                            .unwrap();
                        assert_eq!(column.tabs.last(), Some(&Surface::Session(key(source))));
                        assert_eq!(column.active, Some(Surface::Session(key(source))));
                    }
                    assert_eq!(root.tabs, tabs);
                    assert_eq!(root.retained, owners);
                    assert_eq!(root.closed_tabs, [] as [Key; 0]);
                    assert_eq!(owners[&key(source)].read(cx).box_text(cx), "drag draft");
                });
            }
        }
    }

    fn finish_tab_drag(
        cx: &mut ev_gui::VisualTestContext,
        to: ev_gui::Point<ev_gui::Pixels>,
        cancel: bool,
    ) {
        let modifiers = ev_gui::Modifiers::default();
        // leaving all panes clears the semantic destination, not just the preview.
        cx.simulate_mouse_move(
            ev_gui::point(px(1.), px(1.)),
            Some(ev_gui::MouseButton::Left),
            modifiers,
        );
        cx.run_until_parked();
        cx.redraw();
        assert!(cx.debug_bounds("tab-append-cue").is_none());
        cx.simulate_mouse_move(to, Some(ev_gui::MouseButton::Left), modifiers);
        cx.run_until_parked();
        if cancel {
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            cx.redraw();
            assert!(cx.debug_bounds("tab-append-cue").is_none());
            assert!(cx.debug_bounds("tab-body-cue").is_none());
        }
        cx.simulate_mouse_up(to, ev_gui::MouseButton::Left, modifiers);
        cx.run_until_parked();
        cx.redraw();
        assert!(cx.debug_bounds("tab-append-cue").is_none());
        assert!(cx.debug_bounds("tab-body-cue").is_none());
    }

    fn assert_cached_tab_hover(
        root: &ev_gui::Entity<Root>,
        cx: &mut ev_gui::VisualTestContext,
        to: ev_gui::Point<ev_gui::Pixels>,
    ) {
        let modifiers = ev_gui::Modifiers::default();
        let renders = |cx: &mut ev_gui::VisualTestContext| {
            root.read_with(cx, |root, cx| {
                (
                    root.peer_tab_views
                        .values()
                        .map(|strip| cx.view_renders(strip.entity_id()))
                        .sum::<usize>(),
                    root.retained
                        .values()
                        .map(|view| view.read(cx).transcript_render_count(cx))
                        .sum::<usize>(),
                )
            })
        };
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let cached = renders(cx);
        for offset in 1..5_u16 {
            cx.simulate_mouse_move(
                to + ev_gui::point(px(f32::from(offset)), px(0.)),
                Some(ev_gui::MouseButton::Left),
                modifiers,
            );
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
            assert_eq!(
                renders(cx),
                cached,
                "movement within a destination reuses strips and transcripts"
            );
        }
    }

    #[ev_gui::test]
    fn dragging_an_inactive_tab_across_columns_retains_drafts(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.workbench.beside(&key(6));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(7), cx);
            root.session
                .as_ref()
                .unwrap()
                .update(cx, |view, cx| view.prefill("dragged draft", cx));
            root.select_tab(&key(5), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
        cx.run_until_parked();
        cx.redraw();
        let retained = root.read_with(cx, |root, _| root.retained[&key(7)].clone());
        let from = cx
            .debug_bounds("peer-tab-00000000000000000000000000000007")
            .unwrap()
            .center();
        let to = cx.debug_bounds("peer-tabs-2").unwrap().center();
        cx.simulate_mouse_down(
            from,
            ev_gui::MouseButton::Left,
            ev_gui::Modifiers::default(),
        );
        cx.simulate_mouse_move(
            from + ev_gui::point(px(12.), px(0.)),
            Some(ev_gui::MouseButton::Left),
            ev_gui::Modifiers::default(),
        );
        cx.redraw();
        assert!(
            cx.debug_bounds("pane-tab-preview").is_some(),
            "drag preview must be visible"
        );
        cx.simulate_mouse_move(
            to,
            Some(ev_gui::MouseButton::Left),
            ev_gui::Modifiers::default(),
        );
        cx.simulate_mouse_up(to, ev_gui::MouseButton::Left, ev_gui::Modifiers::default());
        cx.run_until_parked();
        root.read_with(cx, |root, cx| {
            assert_eq!(
                root.workbench.columns[0].active.as_ref(),
                Some(&Surface::Session(key(5)))
            );
            assert_eq!(
                root.workbench.columns[1].tabs,
                [Surface::Session(key(6)), Surface::Session(key(7))]
            );
            assert_eq!(root.selected.as_ref(), Some(&key(7)));
            assert_eq!(root.retained[&key(7)], retained);
            assert_eq!(retained.read(cx).box_text(cx), "dragged draft");
        });
    }

    #[ev_gui::test]
    fn background_creation_keeps_reader_in_destination_column(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.workbench.beside(&key(6));
            root
        });
        let source = root.read_with(cx, |root, _| root.retained[&key(5)].clone());
        source.update(cx, |_, cx| {
            cx.emit(crate::session::CompanionCreated {
                session: crate::session::OpenSession {
                    machine: "mac".into(),
                    session: key(7).1,
                },
                dock: false,
            });
        });
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.selected.as_ref(), Some(&key(6)));
            assert_eq!(
                root.workbench.columns[1].active.as_ref(),
                Some(&Surface::Session(key(6)))
            );
            assert!(
                root.workbench.columns[1]
                    .tabs
                    .contains(&Surface::Session(key(7)))
            );
            assert_eq!(root.session.as_ref(), root.retained.get(&key(6)));
        });
    }

    #[ev_gui::test]
    fn inactive_tab_menu_moves_its_own_tab_and_merges_without_closing(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.workbench.beside(&key(6));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(7), cx);
            root.select_tab(&key(5), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
        cx.run_until_parked();
        cx.redraw();
        let tab = cx
            .debug_bounds("peer-tab-00000000000000000000000000000007")
            .unwrap();
        cx.simulate_mouse_down(
            tab.center(),
            ev_gui::MouseButton::Right,
            ev_gui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            tab.center(),
            ev_gui::MouseButton::Right,
            ev_gui::Modifiers::default(),
        );
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.selected.as_ref(), Some(&key(5)));
        });
        let beside = cx.debug_bounds("tab-menu-beside").unwrap();
        cx.simulate_click(beside.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.workbench.columns.len(), 2);
            assert_eq!(
                root.workbench.columns[0].active.as_ref(),
                Some(&Surface::Session(key(5)))
            );
            assert_eq!(
                root.workbench.columns[1].tabs,
                [Surface::Session(key(6)), Surface::Session(key(7))]
            );
            assert_eq!(root.selected.as_ref(), Some(&key(7)));
        });
        root.update(cx, |root, cx| {
            root.open_menu(key(5), ev_gui::point(px(400.), px(100.)), cx);
        });
        cx.run_until_parked();
        let merge = cx.debug_bounds("tab-menu-merge").unwrap();
        cx.simulate_click(merge.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.workbench.columns.len(), 1);
            assert_eq!(root.workbench.columns[0].tabs.len(), 3);
            assert_eq!(root.retained.len(), 3);
            assert_eq!(root.closed_tabs, [] as [Key; 0]);
            assert_eq!(root.selected.as_ref(), Some(&key(5)));
        });
    }

    fn peer_tab_frames(cx: &mut ev_gui::VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            cx.simulate_modifiers_change(ev_gui::Modifiers::default());
        }
        cx.run_until_parked();
    }

    fn context_dock_split(
        cx: &mut TestAppContext,
    ) -> (
        ev_gui::Entity<Root>,
        &mut ev_gui::VisualTestContext,
        ev_gui::Entity<crate::session::SessionView>,
    ) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..9).map(fixture::session)));
            for id in 5..8 {
                root.select_tab(&key(id), cx);
            }
            root.focus_composer(cx);
            root
        });
        cx.update(|window, cx| {
            crate::shortcuts::init(cx);
            super::super::window_keys::window_keys(&root.downgrade(), window.window_handle(), cx);
            window.activate_window();
        });
        cx.simulate_resize(ev_gui::size(px(1450.), px(900.)));
        peer_tab_frames(cx);
        let single_offset = root.read_with(cx, |root, cx| {
            root.tab_view.as_ref().unwrap().read(cx).scroll.offset()
        });
        cx.redraw();
        assert_eq!(
            root.read_with(cx, |root, cx| root
                .tab_view
                .as_ref()
                .unwrap()
                .read(cx)
                .scroll
                .offset()),
            single_offset
        );
        let single = cx.debug_bounds("conversation-tabs").unwrap();
        let tab = cx.debug_bounds("conversation-tab-2").unwrap();
        assert!(
            tab.left() >= single.left() && tab.right() <= single.right(),
            "single tab {tab:?}, strip {single:?}"
        );
        let source = root.read_with(cx, |root, _| root.retained[&key(7)].clone());
        source.update(cx, |view, cx| view.prefill("retained C draft", cx));
        source.update(cx, |_, cx| {
            cx.emit(crate::session::CompanionCreated {
                session: crate::session::OpenSession {
                    machine: "mac".into(),
                    session: key(8).1,
                },
                dock: true,
            });
        });
        peer_tab_frames(cx);
        source.update(cx, |_, cx| cx.emit(crate::session::OpenContextDock));
        peer_tab_frames(cx);
        (root, cx, source)
    }

    #[ev_gui::test]
    fn context_dock_split_reveals_retained_active_peer_tab(cx: &mut TestAppContext) {
        let (root, cx, source) = context_dock_split(cx);
        let mounted_offset = root.read_with(cx, peer_tab_offset);
        cx.redraw();
        assert_eq!(root.read_with(cx, peer_tab_offset), mounted_offset);
        let mounted_strip = cx.debug_bounds("peer-tabs-1").unwrap();
        let mounted_tab = cx
            .debug_bounds("peer-tab-00000000000000000000000000000007")
            .unwrap();
        let mounted_close = cx
            .debug_bounds("peer-close-00000000000000000000000000000007")
            .unwrap();
        assert!(
            mounted_tab.left() >= mounted_strip.left()
                && mounted_tab.right() <= mounted_strip.right(),
            "new peer strip must reveal active C: tab {mounted_tab:?}, close {mounted_close:?}, strip {mounted_strip:?}, offset {mounted_offset:?}"
        );
        assert!(
            mounted_close.left() >= mounted_strip.left()
                && mounted_close.right() <= mounted_strip.right()
        );
        cx.simulate_event(ev_gui::ScrollWheelEvent {
            position: mounted_strip.center(),
            delta: ev_gui::ScrollDelta::Pixels(ev_gui::point(px(500.), px(0.))),
            modifiers: ev_gui::Modifiers::default(),
            touch_phase: ev_gui::TouchPhase::Moved,
        });
        peer_tab_frames(cx);
        assert_eq!(root.read_with(cx, peer_tab_offset).x, px(0.));
        cx.simulate_keystrokes("cmd-alt-[");
        peer_tab_frames(cx);
        root.read_with(cx, |root, cx| {
            assert_eq!(root.workbench.columns.len(), 2);
            assert_eq!(root.selected, Some(key(7)));
            assert_eq!(root.session.as_ref().unwrap(), &source);
            assert_eq!(source.read(cx).box_text(cx), "retained C draft");
        });
        cx.update(|window, cx| assert!(source.read(cx).box_focused(window, cx)));
        let settled = root.read_with(cx, peer_tab_offset);
        cx.redraw();
        assert_eq!(
            root.read_with(cx, peer_tab_offset),
            settled,
            "sampling must not finish the reveal"
        );
        let strip = cx.debug_bounds("peer-tabs-1").unwrap();
        let tab = cx
            .debug_bounds("peer-tab-00000000000000000000000000000007")
            .unwrap();
        let close = cx
            .debug_bounds("peer-close-00000000000000000000000000000007")
            .unwrap();
        assert_eq!(tab.size.width, px(200.));
        assert!(
            tab.left() >= strip.left() && tab.right() <= strip.right(),
            "selected C must fit: tab {tab:?}, strip {strip:?}, offset {settled:?}"
        );
        assert!(close.left() >= strip.left() && close.right() <= strip.right());
    }

    #[ev_gui::test]
    fn peer_tab_manual_scroll_survives_frames_until_navigation(cx: &mut TestAppContext) {
        let (root, cx, source) = context_dock_split(cx);
        cx.simulate_keystrokes("cmd-alt-[");
        peer_tab_frames(cx);
        assert!(source.read_with(cx, |view, cx| view.box_text(cx) == "retained C draft"));
        let settled = root.read_with(cx, peer_tab_offset);
        cx.redraw();
        let strip = cx.debug_bounds("peer-tabs-1").unwrap();
        // a reader can deliberately scroll away from the active tab. ordinary
        // frames and typing must not undo that choice, but navigation must.
        cx.simulate_event(ev_gui::ScrollWheelEvent {
            position: strip.center(),
            delta: ev_gui::ScrollDelta::Pixels(ev_gui::point(px(500.), px(0.))),
            modifiers: ev_gui::Modifiers::default(),
            touch_phase: ev_gui::TouchPhase::Moved,
        });
        peer_tab_frames(cx);
        let manual = root.read_with(cx, peer_tab_offset);
        assert_eq!(manual.x, px(0.));
        assert_ne!(manual, settled);
        root.update(cx, |_, cx| cx.notify());
        cx.simulate_keystrokes("x");
        peer_tab_frames(cx);
        assert_eq!(
            source.read_with(cx, crate::session::SessionView::box_text),
            "retained C draftx"
        );
        assert_eq!(root.read_with(cx, peer_tab_offset), manual);
        cx.redraw();
        assert_eq!(root.read_with(cx, peer_tab_offset), manual);
        cx.simulate_keystrokes("cmd-alt-]");
        peer_tab_frames(cx);
        cx.simulate_keystrokes("cmd-alt-[");
        peer_tab_frames(cx);
        assert_eq!(root.read_with(cx, peer_tab_offset), settled);
        cx.redraw();
        assert_eq!(root.read_with(cx, peer_tab_offset), settled);
        let tab = cx
            .debug_bounds("peer-tab-00000000000000000000000000000007")
            .unwrap();
        let close = cx
            .debug_bounds("peer-close-00000000000000000000000000000007")
            .unwrap();
        assert!(tab.left() >= strip.left() && tab.right() <= strip.right());
        assert!(close.left() >= strip.left() && close.right() <= strip.right());
    }

    #[ev_gui::test]
    fn peer_tab_cache_tracks_title_attention_and_selection_not_unrelated_frames(
        cx: &mut TestAppContext,
    ) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.workbench.beside(&key(6));
            root.select_tab(&key(7), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let renders =
            |root: &Root, cx: &ev_gui::App| cx.view_renders(root.peer_tab_views[&2].entity_id());
        let before = root.read_with(cx, renders);
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(root.read_with(cx, renders), before);
        for change in 0..3 {
            let before = root.read_with(cx, renders);
            root.update(cx, |root, cx| {
                match change {
                    0 => {
                        root.machines.as_mut().unwrap()[0].sessions_mut().unwrap()[1].title =
                            "new pane title".into();
                    }
                    1 => {
                        root.machines.as_mut().unwrap()[0].sessions_mut().unwrap()[1].status =
                            ev_client::SESSION_RUNNING.into();
                    }
                    _ => root.select_tab(&key(6), cx),
                }
                cx.notify();
            });
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
            assert!(
                root.read_with(cx, renders) > before,
                "change {change} must invalidate cached tabs"
            );
        }
    }

    #[ev_gui::test]
    fn standalone_parent_has_no_bottom_child_bar(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            let mut child = fixture::session(6);
            child.parent = Some(ev_protocol::Parent {
                session: key(5).1,
                machine: "mac".into(),
                call: "child".into(),
            });
            root.machines = Ok(fixture::listing([fixture::session(5), child].into_iter()));
            root.select_tab(&key(5), cx);
            root
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("auxiliary-controls").is_none(),
            "subagents must not add a bar beneath the parent composer"
        );
    }

    #[ev_gui::test]
    fn child_links_open_in_either_focused_column(cx: &mut TestAppContext) {
        for focused in [0, 1] {
            let (root, cx) = cx.add_window_view(|_, cx| {
                let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
                root.machines = Ok(fixture::listing((5..8).map(|id| {
                    let mut session = fixture::session(id);
                    if id == 6 {
                        session.parent = Some(ev_protocol::Parent {
                            session: key(5).1,
                            machine: "mac".into(),
                            call: "child".into(),
                        });
                    }
                    session
                })));
                root.select_tab(&key(5), cx);
                root.session.as_ref().unwrap().update(cx, |view, cx| {
                    view.prefill("parent draft", cx);
                });
                root.select_tab(&key(7), cx);
                root.workbench.beside(&key(7));
                root.select_tab(&key(if focused == 0 { 5 } else { 7 }), cx);
                root
            });
            cx.run_until_parked();
            let source = root.read_with(cx, |root, _| root.session.clone().unwrap());
            source.update(cx, |_, cx| {
                cx.emit(crate::session::OpenSession {
                    machine: "mac".into(),
                    session: key(6).1,
                });
            });
            cx.run_until_parked();
            root.read_with(cx, |root, cx| {
                assert_eq!(root.workbench.columns.len(), 2);
                assert_eq!(
                    root.workbench.columns[focused].active,
                    Some(Surface::Session(key(6)))
                );
                let other = if focused == 0 { 7 } else { 5 };
                assert_eq!(
                    root.workbench.columns[1 - focused].active,
                    Some(Surface::Session(key(other)))
                );
                assert_eq!(root.selected.as_ref(), Some(&key(6)));
                assert_eq!(root.retained[&key(5)].read(cx).box_text(cx), "parent draft");
            });
            assert!(cx.debug_bounds("auxiliary-controls").is_none());
        }
    }

    #[ev_gui::test]
    fn standalone_resize_draws_transcript_once(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            let (_, feed) = async_channel::unbounded();
            let clients = root.clients.clone();
            let session = cx.new(|cx| {
                crate::session::SessionView::with_feed(
                    "mac".into(),
                    key(5).1,
                    crate::bench_client(),
                    clients,
                    feed,
                    cx,
                )
            });
            root.retained.insert(key(5), session);
            root.select_tab(&key(5), cx);
            root
        });
        cx.run_until_parked();
        let session = root.read_with(cx, |root, _| root.retained[&key(5)].clone());
        let before = session.read_with(cx, crate::session::SessionView::transcript_render_count);
        cx.simulate_resize(ev_gui::size(px(1100.), px(900.)));
        cx.run_until_parked();
        let after = session.read_with(cx, crate::session::SessionView::transcript_render_count);
        assert_eq!(
            after - before,
            1,
            "standalone resize scheduled an extra transcript frame"
        );
    }

    #[ev_gui::test]
    fn grown_column_divider_moves_without_jumping(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.workbench.beside(&key(6));
            root.select_tab(&key(5), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(2400.), px(900.)));
        cx.run_until_parked();
        let left = cx.debug_bounds("peer-column-1").unwrap();
        let right = cx.debug_bounds("peer-column-2").unwrap();
        let widths = [f32::from(left.size.width), f32::from(right.size.width)];
        assert!(widths[0] > 560.);
        for delta in [0., 8., -8.] {
            root.update(cx, |root, cx| {
                resize_columns(&mut root.workbench.columns, 1, &widths, delta);
                cx.notify();
            });
            cx.run_until_parked();
            let resized = cx.debug_bounds("peer-column-1").unwrap();
            let neighbor = cx.debug_bounds("peer-column-2").unwrap();
            assert_eq!(resized.right(), left.right() + px(delta));
            assert_eq!(neighbor.right(), right.right());
        }
        cx.redraw();
        let before = cx.debug_bounds("peer-column-1").unwrap();
        let from = cx.debug_bounds("peer-divider-1").unwrap().center();
        let modifiers = ev_gui::Modifiers::default();
        cx.simulate_mouse_down(from, ev_gui::MouseButton::Left, modifiers);
        cx.simulate_mouse_move(
            from + ev_gui::point(px(20.), px(0.)),
            Some(ev_gui::MouseButton::Left),
            modifiers,
        );
        cx.redraw();
        let to = from + ev_gui::point(px(28.), px(0.));
        cx.simulate_mouse_move(to, Some(ev_gui::MouseButton::Left), modifiers);
        cx.simulate_mouse_up(to, ev_gui::MouseButton::Left, modifiers);
        cx.run_until_parked();
        cx.redraw();
        assert_eq!(
            cx.debug_bounds("peer-column-1").unwrap().right(),
            before.right() + px(8.)
        );
    }

    #[ev_gui::test]
    fn dragged_columns_contract_after_resize_and_restore(cx: &mut TestAppContext) {
        for count in [2, 3] {
            let (root, cx) = cx.add_window_view(|_, cx| {
                let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
                root.machines = Ok(fixture::listing((5..5 + count).map(fixture::session)));
                root.select_tab(&key(5), cx);
                for id in 6..5 + count {
                    root.select_tab(&key(id), cx);
                    root.workbench.beside(&key(id));
                }
                root.select_tab(&key(5), cx);
                root
            });
            cx.simulate_resize(ev_gui::size(px(3000.), px(900.)));
            cx.run_until_parked();
            let selectors = ["peer-column-1", "peer-column-2", "peer-column-3"];
            let widths: Vec<_> = selectors[..count]
                .iter()
                .map(|selector| f32::from(cx.debug_bounds(selector).unwrap().size.width))
                .collect();
            assert!(widths.iter().all(|width| *width > 560.));
            root.update(cx, |root, cx| {
                resize_columns(&mut root.workbench.columns, 1, &widths, 8.);
                cx.notify();
            });
            for restore in [false, true] {
                if restore {
                    root.update(cx, |root, cx| {
                        let saved = serde_json::to_vec(&root.workbench).unwrap();
                        root.workbench = serde_json::from_slice(&saved).unwrap();
                        root.workbench.validate();
                        cx.notify();
                    });
                }
                cx.simulate_resize(ev_gui::size(px(2000.), px(900.)));
                cx.run_until_parked();
                let row = cx.debug_bounds("workbench-columns").unwrap();
                let total = selectors[..count]
                    .iter()
                    .map(|selector| cx.debug_bounds(selector).unwrap().size.width)
                    .fold(px(0.), |total, width| total + width);
                assert!(
                    total <= row.size.width + px(1.),
                    "{count} columns, restored {restore}: {total:?} in {row:?}"
                );
            }
        }
    }

    #[ev_gui::test]
    fn split_columns_grow_with_available_room(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.workbench.beside(&key(6));
            root.select_tab(&key(5), cx);
            root
        });
        for width in [1800., 2400., 4000.] {
            cx.simulate_resize(ev_gui::size(px(width), px(900.)));
            cx.run_until_parked();
            let row = cx.debug_bounds("workbench-columns").unwrap();
            let left = cx.debug_bounds("peer-column-1").unwrap();
            let right = cx.debug_bounds("peer-column-2").unwrap();
            assert_eq!(left.size.width, right.size.width);
            assert!(left.size.width > px(560.), "{left:?}");
            if width > 3200. {
                assert_eq!(left.size.width, px(1600.));
            } else {
                assert!(
                    (right.right() - row.right()).abs() <= px(1.),
                    "unused room: row {row:?}, right {right:?}"
                );
            }
        }
    }

    #[ev_gui::test]
    fn beside_focus_reveals_independent_right_column(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.ensure_tab(key(6), &root.client_for("mac").unwrap(), cx);
            root.workbench.open_right(&key(5), &key(6));
            root
        });
        cx.simulate_resize(ev_gui::size(px(700.), px(900.)));
        cx.run_until_parked();
        root.update(cx, |root, cx| root.select_tab(&key(6), cx));
        cx.run_until_parked();
        let bounds = cx
            .debug_bounds("surface-mac-00000000000000000000000000000006")
            .unwrap();
        assert!(
            bounds.left() < px(700.) && bounds.right() <= px(701.),
            "{bounds:?}"
        );
        root.update(cx, |root, cx| root.select_tab(&key(5), cx));
        cx.run_until_parked();
        let bounds = cx
            .debug_bounds("surface-mac-00000000000000000000000000000005")
            .unwrap();
        assert!(
            bounds.left() >= px(0.) && bounds.left() < px(700.),
            "{bounds:?}"
        );
    }

    #[ev_gui::test]
    fn compact_aligned_columns_swap_and_merge_without_losing_tabs(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..9).map(|id| {
                let mut session = fixture::session(id);
                session.title =
                    "A very long session title repeated to overflow the selector".repeat(4);
                session
            })));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.workbench.beside(&key(6));
            root.select_tab(&key(5), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(700.), px(900.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("peer-tabs-1").is_some());
        root.update(cx, |root, cx| {
            root.workbench.remove(&key(6));
            root.select_tab(&key(7), cx);
            root.workbench.beside(&key(7));
            root.workbench.open_right(&key(5), &key(6));
            root.workbench
                .columns
                .iter_mut()
                .for_each(|c| c.width = 400.);
            root.select_tab(&key(5), cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("auxiliary-controls").is_none());
        cx.redraw();
        let left = cx.debug_bounds("peer-tabs-1").unwrap();
        let right = cx.debug_bounds("peer-tabs-3").unwrap();
        assert_eq!(left.top(), right.top());
        assert_eq!(left.size.height, px(theme::TABS));
        assert!(left.size.width <= px(400.));
        assert_eq!(
            left.right() + px(1.),
            right.left(),
            "one-pixel column divider"
        );
        root.update(cx, |root, cx| {
            let ids: Vec<_> = root.workbench.columns.iter().map(|c| c.id).collect();
            root.swap_companion(cx);
            assert_eq!(root.workbench.columns[0].id, ids[1]);
            assert_eq!(root.workbench.columns[1].id, ids[0]);
            assert_eq!(root.selected.as_ref(), Some(&key(5)));
            root.collapse_auxiliary(cx);
            assert_eq!(root.workbench.columns.len(), 1);
            for id in [5, 6, 7] {
                assert!(
                    root.workbench.columns[0]
                        .tabs
                        .contains(&Surface::Session(key(id)))
                );
                assert!(root.retained.contains_key(&key(id)));
            }
        });
        cx.run_until_parked();
    }

    #[ev_gui::test]
    fn narrow_column_focus_reveals_new_bounds(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(700.), px(900.)));
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            root.workbench.beside(&key(6));
            root.select_tab(&key(6), cx);
        });
        cx.run_until_parked();
        let bounds = cx.debug_bounds("peer-column-2").unwrap();
        assert!(
            bounds.left() < px(700.) && bounds.right() <= px(701.),
            "{bounds:?}"
        );
        root.update(cx, |root, cx| root.select_tab(&key(5), cx));
        cx.run_until_parked();
        let bounds = cx.debug_bounds("peer-column-1").unwrap();
        assert!(bounds.left() >= px(0.), "{bounds:?}");
    }

    #[ev_gui::test]
    fn closing_source_preserves_independent_selected_pane(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(7), cx);
            root.workbench.beside(&key(7));
            root.select_tab(&key(5), cx);
            root.ensure_tab(key(6), &root.client_for("mac").unwrap(), cx);
            root.workbench.open_right(&key(5), &key(6));
            root.select_tab(&key(6), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
        cx.run_until_parked();
        let child = root.read_with(cx, |root, _| root.retained[&key(6)].clone());
        child.update(cx, |view, cx| view.prefill("retained draft", cx));
        cx.update(|window, cx| child.read(cx).focus_box(window, cx));
        let close = cx
            .debug_bounds("peer-close-00000000000000000000000000000005")
            .expect("owner close control");
        cx.simulate_click(close.center(), ev_gui::Modifiers::default());
        cx.run_until_parked();
        let visible = root.read_with(cx, |root, _| {
            assert_eq!(root.selected.as_ref(), Some(&key(6)));
            assert!(root.workbench.visible(&key(6)));
            assert_eq!(root.retained[&key(6)], child);
            root.retained[&key(6)].clone()
        });
        cx.update(|window, cx| assert!(visible.read(cx).box_focused(window, cx)));
        child.read_with(cx, |view, cx| {
            assert_eq!(view.box_text(cx), "retained draft");
        });
    }

    #[ev_gui::test]
    fn clicked_peer_routes_focus_and_typing_without_replacing_entities(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|window, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            // controlled feeds keep network failure timing out of the render assertion.
            for id in 5..7 {
                let (_, feed) = async_channel::unbounded();
                let clients = root.clients.clone();
                let session = cx.new(|cx| {
                    crate::session::SessionView::with_feed(
                        "mac".into(),
                        key(id).1,
                        crate::bench_client(),
                        clients,
                        feed,
                        cx,
                    )
                });
                root.retained.insert(key(id), session);
            }
            root.select_tab(&key(5), cx);
            root.session
                .as_ref()
                .unwrap()
                .update(cx, |view, cx| view.prefill("left draft", cx));
            root.select_tab(&key(6), cx);
            root.session
                .as_ref()
                .unwrap()
                .update(cx, |view, cx| view.prefill("right draft", cx));
            root.workbench.beside(&key(6));
            root.select_tab(&key(5), cx);
            root.watch_window(window, cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
        cx.run_until_parked();
        let (left, right) = root.read_with(cx, |root, _| {
            (
                root.retained[&key(5)].clone(),
                root.retained[&key(6)].clone(),
            )
        });
        let bounds = cx
            .debug_bounds("surface-mac-00000000000000000000000000000006")
            .unwrap();
        assert!(bounds.size.width >= px(400.));
        cx.update(|window, cx| left.read(cx).focus_box(window, cx));
        cx.simulate_click(bounds.center(), ev_gui::Modifiers::default());
        root.read_with(cx, |root, _| {
            assert_eq!(root.selected.as_ref(), Some(&key(6)));
            assert_eq!(root.session.as_ref(), Some(&right));
        });
        cx.update(|window, cx| assert!(right.read(cx).box_focused(window, cx)));
        cx.run_until_parked();
        for _ in 0..3 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
        }
        let before = left.read_with(cx, crate::session::SessionView::transcript_render_count);
        cx.simulate_input("typed in right");
        cx.dispatch_action(crate::editor::Newline);
        cx.run_until_parked();
        assert_eq!(
            left.read_with(cx, crate::session::SessionView::transcript_render_count),
            before,
            "typing in a peer rebuilt the other transcript"
        );
        left.read_with(cx, |view, cx| assert_eq!(view.box_text(cx), "left draft"));
        right.read_with(cx, |view, cx| {
            assert!(view.box_text(cx).contains("typed in right\n"));
        });
        root.update(cx, |root, cx| {
            root.resize_focused(120., cx);
            root.select_tab(&key(5), cx);
        });
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.retained[&key(5)], left);
            assert_eq!(root.retained[&key(6)], right);
            assert_eq!(root.workbench.columns[1].width, 680.);
        });
        assert!(cx.debug_bounds("peer-column-1").unwrap().size.width >= px(400.));
        right.update(cx, |view, cx| view.prefill("right draft", cx));
        cx.run_until_parked();
        cx.update(|window, cx| left.read(cx).focus_box(window, cx));
        let text = cx.debug_bounds("composer-text").unwrap();
        cx.simulate_click(
            ev_gui::point(text.left() + px(1.), text.top() + px(10.)),
            ev_gui::Modifiers::default(),
        );
        cx.run_until_parked();
        cx.update(|window, cx| assert!(right.read(cx).box_focused(window, cx)));
        cx.simulate_input("start ");
        right.read_with(cx, |view, cx| {
            assert_eq!(view.box_text(cx), "start right draft");
        });
    }

    #[ev_gui::test]
    fn background_peer_question_never_takes_foreground_composer_focus(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.workbench.beside(&key(6));
            root.select_tab(&key(5), cx);
            root
        });
        cx.simulate_resize(ev_gui::size(px(1800.), px(900.)));
        cx.run_until_parked();
        let (left, right) = root.read_with(cx, |root, _| {
            (
                root.retained[&key(5)].clone(),
                root.retained[&key(6)].clone(),
            )
        });
        cx.update(|window, cx| left.read(cx).focus_box(window, cx));
        for (index, mut value) in [serde_json::json!({"type":"session","session":{"id":"right","cwd":"/tmp"}}), serde_json::json!({"type":"question","question":{"id":"q","call_id":"c","questions":[{"question":"Which?","options":[{"title":"This"},{"title":"That"}]}]}})].into_iter().enumerate() {
            value["seq"] = (index + 1).into(); value["time"] = "2026-10-19T00:00:00Z".into();
            let event = serde_json::from_value(value).unwrap();
            right.update(cx, |view, cx| view.apply_workbench_event(event, cx));
        }
        cx.run_until_parked();
        root.read_with(cx, |root, _| {
            assert_eq!(root.selected.as_ref(), Some(&key(5)));
        });
        cx.update(|window, cx| assert!(left.read(cx).box_focused(window, cx)));
        cx.simulate_input("still left");
        left.read_with(cx, |view, cx| {
            assert!(view.box_text(cx).contains("still left"));
        });
        right.read_with(cx, |view, cx| assert_eq!(view.box_text(cx), ""));
    }
}
