//! Native peer and owner-local auxiliary surfaces.
use super::{Key, Root, workbench::Auxiliary};
use crate::theme;
use gpui::{
    AnyElement, AnyView, Context, IntoElement, ParentElement, Styled, Window, div, prelude::*, px,
};
impl Root {
    pub(super) fn workbench_pane(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        self.bind_context_docks(cx);
        let mounted = self.mounted_surfaces();
        let legacy_owner = (self.workbench.columns.len() == 1)
            .then(|| self.workbench.columns[0].active.clone())
            .flatten()
            .filter(|owner| {
                !self.workbench.groups.iter().any(|group| {
                    &group.owner == owner
                        && (group.mode != Auxiliary::Hidden || !group.companions.is_empty())
                }) && self.direct_children(owner, cx).is_empty()
            });
        for (key, view) in &self.retained {
            view.update(cx, |view, cx| {
                if legacy_owner.as_ref() != Some(key) {
                    view.set_tab_strip(None, cx);
                }
                view.set_full_surfaces(&mounted, cx);
            });
        }
        self.peer_tab_views
            .retain(|id, _| self.workbench.columns.iter().any(|column| column.id == *id));
        if let Some(owner) = legacy_owner.as_ref()
            && let Some(view) = self.retained.get(owner).cloned()
        {
            self.column_reveal.borrow_mut().take();
            let strip =
                (self.workbench.columns[0].tabs.len() > 1).then(|| self.tab_strip_view(window, cx));
            view.update(cx, |view, cx| {
                view.surface_mode(false, self.selected.as_ref() == Some(owner), cx);
                view.set_tab_strip(strip, cx);
            });
            return super::frame::main_pane(AnyView::from(view).into_any_element())
                .h_full()
                .into_any_element();
        }
        let columns = self.workbench.columns.clone();
        let many = columns.len() > 1;
        let root = cx.weak_entity();
        let mut row = div()
            .on_children_prepainted(move |_, _, cx| {
                let _ = root.update(cx, |root, cx| {
                    let Some(key) = root.column_reveal.borrow_mut().take() else {
                        return;
                    };
                    let owner = root.workbench.owner_of(&key).unwrap_or(key);
                    if let Some(index) = root
                        .workbench
                        .columns
                        .iter()
                        .position(|c| c.tabs.contains(&owner))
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
            .track_scroll(&self.workbench_scroll);
        for column in columns {
            row = row.child(self.peer_column(&column, many, window, cx));
        }
        let inspector = self
            .focused_session()
            .as_ref()
            .and_then(|view| view.read(cx).workbench_inspector(cx));
        let _ = window;
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(row)
            .children(inspector)
            .on_drag_move(
                |event: &gpui::DragMoveEvent<crate::inspector::Resizing>, _, cx| {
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

    fn mounted_surfaces(&self) -> std::rc::Rc<std::collections::HashSet<Key>> {
        std::rc::Rc::new(
            self.workbench
                .columns
                .iter()
                .filter_map(|column| column.active.as_ref())
                .flat_map(|owner| {
                    let auxiliary = self
                        .workbench
                        .groups
                        .iter()
                        .find(|g| &g.owner == owner)
                        .and_then(|group| match group.mode {
                            Auxiliary::Hidden => None,
                            Auxiliary::Companion => group.companion.as_ref(),
                            Auxiliary::Children => group.child.as_ref(),
                        });
                    std::iter::once(owner).chain(auxiliary)
                })
                .cloned()
                .collect(),
        )
    }

    fn peer_column(
        &mut self,
        column: &super::workbench::Column,
        many: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(key) = column.active.clone() else {
            return div().into_any_element();
        };
        let column_id = column.id;
        let focused = self.selected.as_ref() == Some(&key)
            || self
                .selected
                .as_ref()
                .and_then(|k| self.workbench.owner_of(k))
                .as_ref()
                == Some(&key);
        let mut pane = div()
            .id(("peer-column", column.id))
            .debug_selector(move || format!("peer-column-{column_id}"))
            .flex()
            .flex_col()
            .h_full()
            .min_w(px(400.))
            .border_l_1()
            .border_color(if focused && many {
                theme::muted()
            } else {
                theme::border()
            });
        pane = if many {
            pane.w(px(column.width)).flex_shrink_0()
        } else {
            pane.flex_1()
        };
        let auxiliary = self
            .workbench
            .groups
            .iter()
            .any(|g| g.owner == key && g.mode != Auxiliary::Hidden);
        if !many && !auxiliary {
            let strip = (column.tabs.len() > 1).then(|| self.tab_strip_view(window, cx));
            if let Some(view) = self.retained.get(&key) {
                view.update(cx, |view, cx| view.set_tab_strip(strip, cx));
            }
        } else if many || column.tabs.len() > 1 {
            let strip = self.peer_strip_view(column, window, cx);
            pane = pane
                .child(
                    div()
                        .h(px(24.))
                        .px_2()
                        .text_xs()
                        .text_color(theme::muted())
                        .truncate()
                        .child(self.tab_title(&key).to_owned()),
                )
                .child(strip.cached(gpui::StyleRefinement {
                    size: gpui::SizeRefinement {
                        width: Some(gpui::relative(1.).into()),
                        height: Some(px(theme::TABS).into()),
                    },
                    flex_shrink: Some(0.),
                    ..Default::default()
                }));
        }

        pane = pane.child(self.owner_group(&key, cx));
        if many {
            let id = column.id;
            pane = pane
                .relative()
                .on_drag_move(cx.listener(
                    move |root, event: &gpui::DragMoveEvent<PeerEdge>, _, cx| {
                        if event.drag(cx).0 == id
                            && let Some(column) =
                                root.workbench.columns.iter_mut().find(|c| c.id == id)
                        {
                            column.width = f32::from(event.event.position.x - event.bounds.left())
                                .clamp(400., 1600.);
                            cx.notify();
                        }
                    },
                ))
                .child(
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
                        .on_drag(PeerEdge(id), |edge, _, _, cx| cx.new(|_| edge.clone())),
                );
        }
        pane.into_any_element()
    }

    fn surface(&mut self, key: &Key, cx: &mut Context<Self>) -> AnyElement {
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
        view.update(cx, |view, cx| {
            view.workbench_mode(self.selected.as_ref() == Some(key), cx);
        });
        let focus = key.clone();
        let retry_close = key.clone();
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
            .child(AnyView::from(view.clone()))
            .when(self.workbench.pending_closes.contains(key), |surface| {
                surface.relative().child(
                    div()
                        .absolute()
                        .top(px(crate::theme::BAR + crate::theme::TABS))
                        .left_0()
                        .right_0()
                        .px_3()
                        .py_1()
                        .bg(theme::panel())
                        .text_xs()
                        .text_color(theme::danger())
                        .id(crate::cards::hashed("aside-close-pending", key))
                        .cursor_pointer()
                        .child("Close pending: not yet acknowledged. Click to reconcile and retry.")
                        .on_click(cx.listener(move |root, _, _, cx| {
                            root.close_recorded_aside(&retry_close, cx);
                        })),
                )
            });
        view.read(cx)
            .measured_surface(body.into_any_element(), view.downgrade())
    }

    fn select_surface(&mut self, key: &Key, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(key) {
            return;
        }
        self.select_tab(key, cx);
        // focus before the target handles the press, so editors and
        // selectable text can keep their own pointer behavior. prevent
        // the enclosing session's default focus from taking it back.
        self.composer_focus = None;
        window.prevent_default();
        if let Some(view) = &self.session {
            view.read(cx).focus_box(window, cx);
        }
    }

    fn direct_children(&self, owner: &Key, cx: &gpui::App) -> Vec<Key> {
        let Ok(machines) = &self.machines else {
            return Vec::new();
        };
        let mut keys: Vec<Key> = machines
            .iter()
            .flat_map(|m| {
                m.sessions
                    .as_ref()
                    .into_iter()
                    .flatten()
                    .filter_map(move |s| {
                        let parent = s.parent.as_ref()?;
                        (parent.session == owner.1
                            && (parent.machine.is_empty() || parent.machine == owner.0))
                            .then(|| (m.server.machine.clone(), s.id.clone()))
                    })
            })
            .collect();
        if let Some(view) = self.retained.get(owner) {
            keys.extend(view.read(cx).direct_child_keys());
        }
        keys.sort();
        keys.dedup();
        keys
    }

    fn owner_group(&mut self, owner: &Key, cx: &mut Context<Self>) -> AnyElement {
        let group = self.workbench.group(owner).clone();
        let children = self.direct_children(owner, cx);
        let toolbar = self.auxiliary_bar(owner, &children, cx);
        let mut body = div()
            .id(crate::cards::hashed("owner-group", owner))
            .debug_selector({
                let owner = owner.clone();
                move || format!("owner-group-{}", owner.1)
            })
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .on_drag_move(
                cx.listener(|root, event: &gpui::DragMoveEvent<DeckEdge>, _, cx| {
                    let owner = event.drag(cx).0.clone();
                    let height = f32::from(event.bounds.size.height).max(1.);
                    let ratio = (f32::from(event.bounds.bottom() - event.event.position.y)
                        / height)
                        .clamp(0., 0.9);
                    if ratio < 0.1 {
                        root.workbench.group(&owner).mode = Auxiliary::Hidden;
                        root.select_tab(&owner, cx);
                        root.focus_composer(cx);
                    } else if let Some(child) = root.workbench.group(&owner).child.clone() {
                        root.open_child_deck(&owner, &child, cx);
                        root.workbench.group(&owner).child_height = ratio;
                    }
                    cx.notify();
                }),
            );
        let companion = group
            .companion
            .as_ref()
            .filter(|key| !self.workbench.columns.iter().any(|c| c.tabs.contains(key)));
        if group.mode == Auxiliary::Companion
            && let Some(companion) = companion
        {
            return body
                .child(toolbar)
                .child(self.companion_group(owner, companion, &group, cx))
                .into_any_element();
        }
        if group.mode == Auxiliary::Children
            && let Some(child) = group.child.as_ref()
        {
            let max = group.child_height >= 0.85;
            body = if max {
                body.child(
                    div()
                        .h(px(36.))
                        .px_3()
                        .text_sm()
                        .child(format!("Parent: {}", self.tab_title(owner))),
                )
            } else {
                body.child(div().flex_1().min_h_0().child(self.surface(owner, cx)))
            };
            body = body.child(toolbar).child(
                div()
                    .h(gpui::relative(if max { 1. } else { group.child_height }))
                    .min_h(px(100.))
                    .child(self.surface(child, cx)),
            );
        } else {
            body = body
                .child(div().flex_1().min_h_0().child(self.surface(owner, cx)))
                .child(toolbar);
        }
        body.into_any_element()
    }

    fn companion_group(
        &mut self,
        owner: &Key,
        companion: &Key,
        group: &super::workbench::Group,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (left, right) = if group.swapped {
            (companion, owner)
        } else {
            (owner, companion)
        };
        let right_key = right.clone();
        let owner_key = owner.clone();
        let scroll = self
            .companion_scroll
            .entry(owner.clone())
            .or_default()
            .clone();
        let root = cx.weak_entity();
        let left = self.surface(left, cx);
        let right = self.surface(right, cx);
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .on_children_prepainted(move |_, _, cx| {
                let _ = root.update(cx, |root, cx| {
                    if root.companion_reveal.borrow().as_ref().is_some_and(|key| {
                        key == &owner_key
                            || key == &right_key
                            || root.workbench.owner_of(key).as_ref() == Some(&owner_key)
                    }) {
                        let key = root.companion_reveal.borrow_mut().take().unwrap();
                        scroll.scroll_to_item(usize::from(key == right_key));
                        let entity = cx.entity();
                        cx.defer(move |cx| cx.notify(entity.entity_id()));
                    }
                });
            })
            .id(crate::cards::hashed("companion-scroller", owner))
            .track_scroll(&self.companion_scroll[owner])
            .overflow_x_scroll()
            .on_drag_move(
                cx.listener(|root, event: &gpui::DragMoveEvent<CompanionEdge>, _, cx| {
                    let owner = event.drag(cx).0.clone();
                    root.workbench.group(&owner).companion_width =
                        f32::from(event.bounds.right() - event.event.position.x).clamp(400., 1200.);
                    cx.notify();
                }),
            )
            .child(div().flex_1().min_w(px(400.)).h_full().child(left))
            .child(
                div()
                    .id(crate::cards::hashed("companion-slot", owner))
                    .relative()
                    .child(
                        div()
                            .id(crate::cards::hashed("companion-divider", owner))
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(6.))
                            .cursor_col_resize()
                            .hover(|edge| edge.bg(theme::border()))
                            .on_drag(CompanionEdge(owner.clone()), |edge, _, _, cx| {
                                cx.new(|_| edge.clone())
                            }),
                    )
                    .w(px(group.companion_width))
                    .min_w(px(400.))
                    .flex_shrink_0()
                    .h_full()
                    .border_l_1()
                    .border_color(theme::border())
                    .child(right),
            )
            .into_any_element()
    }

    fn auxiliary_bar(&self, owner: &Key, children: &[Key], cx: &mut Context<Self>) -> AnyElement {
        let group = self.workbench.groups.iter().find(|g| &g.owner == owner);
        let focus = owner.clone();
        let shell = div()
            .id(crate::cards::hashed("auxiliary-bar", owner))
            .debug_selector({
                let owner = owner.clone();
                move || format!("auxiliary-bar-{}", owner.1)
            })
            .capture_any_mouse_down(cx.listener(move |root, _, window, cx| {
                root.select_surface(&focus, window, cx);
            }))
            .cursor_row_resize()
            .on_drag(DeckEdge(owner.clone()), |edge, _, _, cx| {
                cx.new(|_| edge.clone())
            })
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .text_size(px(11.))
            .text_color(theme::muted())
            .border_t_1()
            .border_color(theme::border());
        if children.is_empty()
            && group.is_none_or(|g| g.companions.iter().all(|key| g.dock.as_ref() == Some(key)))
            && group.is_none_or(|g| g.mode == Auxiliary::Hidden)
        {
            return div().into_any_element();
        }
        shell
            .child(self.auxiliary_selectors(owner, children, cx))
            .child(self.auxiliary_controls(owner, cx))
            .into_any_element()
    }

    fn auxiliary_selectors(
        &self,
        owner: &Key,
        children: &[Key],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group = self.workbench.groups.iter().find(|g| &g.owner == owner);
        let mut bar = div()
            .id(crate::cards::hashed("auxiliary-selectors", owner))
            .flex()
            .items_center()
            .h(px(28.))
            .min_w_0()
            .overflow_x_scroll()
            .gap_2()
            .px_2();
        for child in children {
            let (owner, target) = (owner.clone(), child.clone());
            bar = bar.child(
                div()
                    .id(crate::cards::hashed("child-deck-tab", child))
                    .flex()
                    .items_center()
                    .gap_1()
                    .w(px(160.))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(crate::attention::dot(self.tab_mark(child), None))
                    .cursor_pointer()
                    .child(div().truncate().child(self.tab_title(child).to_owned()))
                    .on_click(cx.listener(move |root, _, _, cx| {
                        root.open_child_deck(&owner, &target, cx);
                    })),
            );
        }
        if let Some(group) = group {
            for companion in group
                .companions
                .iter()
                .filter(|key| group.dock.as_ref() != Some(key))
            {
                let (owner, target) = (owner.clone(), companion.clone());
                bar = bar.child(
                    div()
                        .id(crate::cards::hashed("companion-link", companion))
                        .flex()
                        .items_center()
                        .gap_1()
                        .w(px(160.))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .child(crate::attention::dot(self.tab_mark(companion), None))
                        .cursor_pointer()
                        .child(
                            div()
                                .truncate()
                                .child(format!("Companion: {}", self.tab_title(companion))),
                        )
                        .on_click(cx.listener(move |root, _, _, cx| {
                            root.workbench.companion(&owner, &target);
                            root.select_tab(&target, cx);
                            root.focus_composer(cx);
                            cx.notify();
                        })),
                );
            }
        }
        bar.into_any_element()
    }

    fn auxiliary_controls(&self, owner: &Key, cx: &mut Context<Self>) -> AnyElement {
        let group = self.workbench.groups.iter().find(|g| &g.owner == owner);
        let mut controls = div()
            .id(crate::cards::hashed("auxiliary-controls", owner))
            .debug_selector(|| "auxiliary-controls".into())
            .flex()
            .items_center()
            .h(px(28.))
            .flex_shrink_0()
            .gap_2()
            .px_2();
        if let Some(target) = group
            .and_then(|group| group.companion.as_ref())
            .filter(|_| group.is_some_and(|group| group.mode == Auxiliary::Companion))
        {
            let close = target.clone();
            let hint = format!("Close {}", self.tab_title(target));
            controls = controls.child(
                div()
                    .id(crate::cards::hashed("close-companion", target))
                    .tooltip(move |_, cx| cx.new(|_| AuxiliaryHint(hint.clone())).into())
                    .cursor_pointer()
                    .child("Close companion")
                    .on_click(
                        cx.listener(move |root, _, _, cx| root.close_tab_by_reader(&close, cx)),
                    ),
            );
        }
        controls = controls
            .child(div().flex_1())
            .child(
                div()
                    .id(crate::cards::hashed("collapse-aux", owner))
                    .cursor_pointer()
                    .child("Collapse")
                    .on_click(cx.listener(|root, _, _, cx| root.collapse_auxiliary(cx))),
            )
            .when(
                group.is_some_and(|g| g.mode == Auxiliary::Children),
                |controls| {
                    controls.child(
                        div()
                            .id(crate::cards::hashed("expand-deck", owner))
                            .cursor_pointer()
                            .child("Expand")
                            .on_click(cx.listener(|root, _, _, cx| root.expand_children(cx))),
                    )
                },
            )
            .when(
                group.is_some_and(|g| g.mode == Auxiliary::Companion),
                |controls| {
                    controls.child(
                        div()
                            .id(crate::cards::hashed("swap-companion", owner))
                            .debug_selector(|| "swap-companion".into())
                            .cursor_pointer()
                            .child("Swap")
                            .on_click(cx.listener(|root, _, _, cx| root.swap_companion(cx))),
                    )
                },
            )
            .child(
                div()
                    .id(crate::cards::hashed("promote-surface", owner))
                    .cursor_pointer()
                    .child("Promote")
                    .on_click(cx.listener(|root, _, _, cx| root.promote_surface(cx))),
            );
        controls.into_any_element()
    }

    fn open_child_deck(&mut self, owner: &Key, child: &Key, cx: &mut Context<Self>) {
        if self.workbench.visible(child) {
            self.select_tab(child, cx);
            self.focus_composer(cx);
            return;
        }
        if let Some(client) = self.client_for(&child.0) {
            self.ensure_tab(child.clone(), &client, cx);
        }
        self.workbench.detach(child);
        self.workbench.remove(child);
        let group = self.workbench.group(owner);
        group.child = Some(child.clone());
        group.mode = Auxiliary::Children;
        group.swapped = false;
        self.select_tab(child, cx);
        self.focus_composer(cx);
    }

    pub(super) fn resize_focused(&mut self, delta: f32, cx: &mut Context<Self>) {
        if let Some(owner) = self.focused_owner()
            && let Some(column) = self
                .workbench
                .columns
                .iter_mut()
                .find(|c| c.tabs.contains(&owner))
        {
            column.width = (column.width + delta).clamp(400., 1600.);
            cx.notify();
        }
    }

    fn focused_owner(&self) -> Option<Key> {
        let key = self.selected.clone()?;
        Some(self.workbench.owner_of(&key).unwrap_or(key))
    }
    pub(super) fn collapse_auxiliary(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.focused_owner() {
            self.workbench.group(&owner).mode = Auxiliary::Hidden;
            self.select_tab(&owner, cx);
            self.focus_composer(cx);
            cx.notify();
        }
    }
    pub(super) fn swap_companion(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.focused_owner() {
            let group = self.workbench.group(&owner);
            if group.mode == Auxiliary::Companion {
                group.swapped = !group.swapped;
                cx.notify();
            }
        }
    }
    pub(super) fn promote_surface(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.focused_owner() {
            let group = self.workbench.group(&owner);
            let target = match group.mode {
                Auxiliary::Companion => group.companion.clone(),
                Auxiliary::Children => group.child.clone(),
                Auxiliary::Hidden => None,
            };
            if let Some(target) = target {
                self.workbench.beside(&target);
                self.select_tab(&target, cx);
                self.focus_composer(cx);
                cx.notify();
            }
        }
    }
    pub(super) fn expand_children(&mut self, cx: &mut Context<Self>) {
        let Some(mut key) = self.selected.clone() else {
            return;
        };
        if let Some(owner) = self.workbench.owner_of(&key) {
            if self.workbench.group(&owner).mode == Auxiliary::Children {
                key = owner;
            } else {
                self.workbench.beside(&key);
            }
        }
        let group = self.workbench.group(&key).clone();
        if group.mode == Auxiliary::Children {
            self.workbench.group(&key).child_height =
                if group.child_height < 0.85 { 0.9 } else { 0.45 };
        } else if let Some(child) = group
            .child
            .or_else(|| self.direct_children(&key, cx).first().cloned())
        {
            self.open_child_deck(&key, &child, cx);
        }
        cx.notify();
    }

    pub(super) fn peer_tabs(
        &self,
        column: &super::workbench::Column,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = column.id;
        let root = cx.weak_entity();
        div()
            .on_children_prepainted(move |_, _, cx| {
                let _ = root.update(cx, |root, cx| root.reveal_peer_tab(id, cx));
            })
            .id(("peer-tabs", id))
            .debug_selector(move || format!("peer-tabs-{id}"))
            .overflow_x_scroll()
            .track_scroll(&self.peer_tab_scroll[&id])
            .flex()
            .h(px(theme::TABS))
            .flex_shrink_0()
            .bg(theme::ground())
            .children(column.tabs.iter().map(|key| {
                let select = key.clone();
                let close = key.clone();
                let mark = self.tab_mark(key);
                div()
                    .id(crate::cards::hashed("peer-tab", key))
                    .flex()
                    .items_center()
                    .min_w_0()
                    .w(px(180.))
                    .flex_shrink_0()
                    .px_2()
                    .text_size(px(12.))
                    .text_color(if column.active.as_ref() == Some(key) {
                        theme::text()
                    } else {
                        theme::muted()
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |root, _, _, cx| {
                        root.select_tab(&select, cx);
                        root.focus_composer(cx);
                    }))
                    .when(mark != crate::attention::Mark::Quiet, |tab| {
                        tab.child(crate::attention::dot(mark, None))
                    })
                    .child(
                        div()
                            .truncate()
                            .flex_1()
                            .child(self.tab_title(key).to_owned()),
                    )
                    .child(
                        div()
                            .id(crate::cards::hashed("peer-tab-close", key))
                            .debug_selector({
                                let key = key.clone();
                                move || format!("peer-close-{}", key.1)
                            })
                            .px_1()
                            .child("x")
                            .on_click(cx.listener(move |root, _, _, cx| {
                                cx.stop_propagation();
                                root.close_tab_by_reader(&close, cx);
                            })),
                    )
            }))
            .into_any_element()
    }
}

#[derive(Clone)]
struct PeerEdge(u64);
#[derive(Clone)]
struct CompanionEdge(Key);
#[derive(Clone)]
struct DeckEdge(Key);
struct AuxiliaryHint(String);
impl gpui::Render for AuxiliaryHint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .p_2()
            .bg(theme::panel())
            .text_xs()
            .child(self.0.clone())
    }
}
macro_rules! empty_drag {
    ($name:ident) => {
        impl gpui::Render for $name {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                gpui::Empty
            }
        }
    };
}
empty_drag!(PeerEdge);
empty_drag!(CompanionEdge);
empty_drag!(DeckEdge);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{attention::Seen, root::fixture};
    use gpui::TestAppContext;
    fn key(id: usize) -> Key {
        ("mac".into(), format!("{id:032x}"))
    }

    #[gpui::test]
    fn standalone_keeps_collapsed_child_navigation(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (_, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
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
            cx.debug_bounds("auxiliary-controls").is_some(),
            "the standalone path hid the parent's collapsed child tabs"
        );
    }

    #[gpui::test]
    fn standalone_resize_draws_transcript_once(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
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
        cx.simulate_resize(gpui::size(px(1100.), px(900.)));
        cx.run_until_parked();
        let after = session.read_with(cx, crate::session::SessionView::transcript_render_count);
        assert_eq!(
            after - before,
            1,
            "standalone resize scheduled an extra transcript frame"
        );
    }

    #[gpui::test]
    fn companion_focus_reveals_inner_right_surface(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.ensure_tab(key(6), &root.client_for("mac").unwrap(), cx);
            root.workbench.companion(&key(5), &key(6));
            root
        });
        cx.simulate_resize(gpui::size(px(700.), px(900.)));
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

    #[gpui::test]
    fn column_navigation_survives_companion_swap_and_max_child(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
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
        cx.simulate_resize(gpui::size(px(700.), px(900.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("peer-tabs-1").is_some());
        root.update(cx, |root, cx| {
            root.workbench.remove(&key(6));
            root.select_tab(&key(7), cx);
            root.workbench.beside(&key(7));
            root.workbench.companion(&key(5), &key(6));
            root.workbench
                .columns
                .iter_mut()
                .for_each(|c| c.width = 400.);
            root.select_tab(&key(5), cx);
        });
        cx.run_until_parked();
        let controls = cx.debug_bounds("auxiliary-controls").unwrap();
        assert!(controls.size.width <= px(400.), "{controls:?}");
        for _ in 0..3 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
        }
        let swap = cx.debug_bounds("swap-companion").unwrap();
        assert!(swap.left() >= controls.left() && swap.right() <= controls.right());
        assert!(
            swap.left() >= px(0.) && swap.right() <= px(700.),
            "swap={swap:?}, controls={controls:?}"
        );
        cx.simulate_click(swap.center(), gpui::Modifiers::default());
        root.update(cx, |root, _| assert!(root.workbench.group(&key(5)).swapped));
        cx.run_until_parked();
        assert!(cx.debug_bounds("peer-tabs-1").is_some());
        root.update(cx, |root, cx| {
            root.open_child_deck(&key(5), &key(8), cx);
            root.expand_children(cx);
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("peer-tabs-1").is_some());
    }

    #[gpui::test]
    fn narrow_column_focus_reveals_new_bounds(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root
        });
        cx.simulate_resize(gpui::size(px(700.), px(900.)));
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

    #[gpui::test]
    fn hidden_owner_child_transfer_detaches_previous_mount(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..9).map(fixture::session)));
            root.select_tab(&key(5), cx); // a
            root.open_child_deck(&key(5), &key(8), cx); // x
            root.select_tab(&key(6), cx); // d hides a
            root.select_tab(&key(7), cx); // b
            root.workbench.beside(&key(7));
            root.select_tab(&key(6), cx);
            root.open_child_deck(&key(7), &key(8), cx);
            root
        });
        root.update(cx, |root, cx| {
            assert_eq!(root.workbench.group(&key(5)).mode, Auxiliary::Hidden);
            assert_eq!(root.workbench.group(&key(5)).child, Some(key(8)));
            root.select_tab(&key(5), cx);
            assert_eq!(root.workbench.owner_of(&key(8)), Some(key(7)));
        });
    }

    #[gpui::test]
    fn closing_owner_repairs_selected_auxiliary(cx: &mut TestAppContext) {
        for companion in [false, true] {
            let (_, rx) = async_channel::bounded(1);
            let (root, cx) = cx.add_window_view(|_, cx| {
                let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
                root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
                root.select_tab(&key(5), cx);
                root.select_tab(&key(7), cx);
                root.workbench.beside(&key(7));
                root.select_tab(&key(5), cx);
                root.open_child_deck(&key(5), &key(6), cx);
                if companion {
                    root.workbench.detach(&key(6));
                    root.workbench.companion(&key(5), &key(6));
                }
                root
            });
            cx.simulate_resize(gpui::size(px(1800.), px(900.)));
            cx.run_until_parked();
            let child = root.read_with(cx, |root, _| root.retained[&key(6)].clone());
            child.update(cx, |view, cx| view.prefill("retained draft", cx));
            cx.update(|window, cx| child.read(cx).focus_box(window, cx));
            let close = cx
                .debug_bounds("peer-close-00000000000000000000000000000005")
                .expect("owner close control");
            cx.simulate_click(close.center(), gpui::Modifiers::default());
            cx.run_until_parked();
            let visible = root.read_with(cx, |root, _| {
                assert_eq!(root.selected.as_ref(), Some(&key(7)));
                assert!(root.workbench.visible(&key(7)));
                assert_eq!(root.retained[&key(6)], child);
                root.retained[&key(7)].clone()
            });
            cx.update(|window, cx| assert!(visible.read(cx).box_focused(window, cx)));
            child.read_with(cx, |view, cx| {
                assert_eq!(view.box_text(cx), "retained draft");
            });
        }
    }

    #[gpui::test]
    fn dragging_old_deck_does_not_duplicate_child(cx: &mut TestAppContext) {
        for transfer in [false, true] {
            let (_, rx) = async_channel::bounded(1);
            let (root, cx) = cx.add_window_view(|_, cx| {
                let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
                root.machines = Ok(fixture::listing((5..9).map(|id| {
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
                root.open_child_deck(&key(5), &key(6), cx);
                if transfer {
                    root.select_tab(&key(8), cx);
                    root.workbench.beside(&key(8));
                    root.select_tab(&key(5), cx);
                    root.select_tab(&key(7), cx);
                    root.open_child_deck(&key(8), &key(6), cx);
                    root.select_tab(&key(5), cx);
                } else {
                    root.promote_surface(cx);
                }
                root
            });
            cx.simulate_resize(gpui::size(px(2200.), px(900.)));
            cx.run_until_parked();
            let group = cx
                .debug_bounds("owner-group-00000000000000000000000000000005")
                .unwrap();
            let bar = cx
                .debug_bounds("auxiliary-bar-00000000000000000000000000000005")
                .unwrap();
            let grip = gpui::point(bar.left() + px(5.), bar.top() + px(2.));
            let target = gpui::point(grip.x, group.center().y);
            cx.simulate_mouse_down(grip, gpui::MouseButton::Left, gpui::Modifiers::default());
            cx.simulate_mouse_move(
                grip - gpui::point(px(0.), px(10.)),
                gpui::MouseButton::Left,
                gpui::Modifiers::default(),
            );
            cx.run_until_parked();
            cx.simulate_mouse_move(target, gpui::MouseButton::Left, gpui::Modifiers::default());
            cx.simulate_mouse_up(target, gpui::MouseButton::Left, gpui::Modifiers::default());
            cx.run_until_parked();
            root.update(cx, |root, _| {
                assert_eq!(
                    root.workbench.group(&key(5)).mode,
                    Auxiliary::Hidden,
                    "transfer={transfer}"
                );
                let mounts = root
                    .workbench
                    .columns
                    .iter()
                    .filter(|c| c.active.as_ref() == Some(&key(6)))
                    .count()
                    + root
                        .workbench
                        .groups
                        .iter()
                        .filter(|g| {
                            g.mode == Auxiliary::Children && g.child.as_ref() == Some(&key(6))
                        })
                        .count();
                assert_eq!(mounts, 1);
            });
        }
    }

    #[gpui::test]
    fn clicked_peer_routes_focus_and_typing_without_replacing_entities(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|window, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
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
        cx.simulate_resize(gpui::size(px(1800.), px(900.)));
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
        cx.simulate_click(bounds.center(), gpui::Modifiers::default());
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
        let composer = cx.debug_bounds("session-composer").unwrap();
        cx.simulate_click(
            gpui::point(composer.left() + px(24.), composer.top() + px(20.)),
            gpui::Modifiers::default(),
        );
        cx.run_until_parked();
        cx.update(|window, cx| assert!(right.read(cx).box_focused(window, cx)));
        cx.simulate_input("start ");
        right.read_with(cx, |view, cx| {
            assert_eq!(view.box_text(cx), "start right draft");
        });
    }

    #[gpui::test]
    fn background_peer_question_never_takes_foreground_composer_focus(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.select_tab(&key(6), cx);
            root.workbench.beside(&key(6));
            root.select_tab(&key(5), cx);
            root
        });
        cx.simulate_resize(gpui::size(px(1800.), px(900.)));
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

    #[gpui::test]
    fn child_deck_promotion_and_collapse_keep_the_same_surface_and_draft(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.select_tab(&key(5), cx);
            root.open_child_deck(&key(5), &key(6), cx);
            root.session
                .as_ref()
                .unwrap()
                .update(cx, |view, cx| view.prefill("child draft", cx));
            root
        });
        cx.run_until_parked();
        let child = root.read_with(cx, |root, _| root.retained[&key(6)].clone());
        root.update(cx, |root, cx| {
            root.expand_children(cx);
            assert_eq!(root.workbench.group(&key(5)).child_height, 0.9);
            root.collapse_auxiliary(cx);
            assert_eq!(root.selected.as_ref(), Some(&key(5)));
            root.open_child_deck(&key(5), &key(6), cx);
            root.promote_surface(cx);
            assert_eq!(root.session.as_ref(), Some(&child));
            assert_eq!(root.workbench.columns.len(), 2);
        });
        child.read_with(cx, |view, cx| assert_eq!(view.box_text(cx), "child draft"));
        cx.run_until_parked();
        assert!(cx.debug_bounds("peer-column-1").is_some());
        assert!(cx.debug_bounds("peer-column-2").is_some());
    }
}
