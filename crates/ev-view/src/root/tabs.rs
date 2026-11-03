//! Open conversations belong to the window, not to their sidebar groups.

use std::hash::{Hash, Hasher};

use super::workbench::Direction;
use super::{Key, Root};
use crate::{
    icons::{self, Icon},
    theme,
};
use gpui::{
    AnyView, Context, IntoElement, ParentElement, Render, Styled, WeakEntity, Window, div,
    prelude::*, px,
};

/// How many conversations stay open: opening another closes the one used
/// longest ago that holds no local work, so hidden views and their
/// streams stay bounded.
pub(super) const MAX_TABS: usize = 12;

/// The width of a tab.
const TAB: f32 = 200.;

/// The strip of open conversations, drawn again only when what it shows
/// changes; the root owns every tab.
pub(super) struct Strip {
    root: WeakEntity<Root>,
    shown: u64,
    column: Option<u64>,
    reveal_active: bool,
    #[cfg(test)]
    pub(super) renders: usize,
}

impl Strip {
    /// A strip not drawn yet: its digest differs from `shown`, so the first
    /// sync notifies it.
    fn unsynced(
        root: WeakEntity<Root>,
        shown: u64,
        column: Option<u64>,
        reveal_active: bool,
    ) -> Self {
        Self {
            root,
            shown: !shown,
            column,
            reveal_active,
            #[cfg(test)]
            renders: 0,
        }
    }
}

impl Render for Strip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        self.root
            .update(cx, |root, cx| {
                if let Some(id) = self.column {
                    if let Some(column) = root
                        .workbench
                        .columns
                        .iter()
                        .find(|column| column.id == id)
                        .cloned()
                    {
                        return root.peer_tabs(
                            &column,
                            std::mem::take(&mut self.reveal_active),
                            cx,
                        );
                    }
                    return div().into_any_element();
                }
                root.tab_strip(cx).into_any_element()
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl Root {
    #[cfg(test)]
    pub(super) fn test_tab_strip_state(
        &self,
        window: &Window,
        cx: &gpui::App,
    ) -> (u64, u64, usize) {
        let strip = self.tab_view.as_ref().unwrap().read(cx);
        (self.tabs_shown(window), strip.shown, strip.renders)
    }

    pub(super) fn tab_strip_view(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyView {
        let shown = self.tabs_shown(window);
        let view = self
            .tab_view
            .get_or_insert_with(|| {
                let root = cx.entity().downgrade();
                cx.new(|_| Strip::unsynced(root, shown, None, false))
            })
            .clone();
        Self::sync_strip(view, shown, cx)
    }

    /// Redraws `view` only when the digest of what it shows changed.
    fn sync_strip(view: gpui::Entity<Strip>, shown: u64, cx: &mut Context<Self>) -> AnyView {
        if view.read(cx).shown != shown {
            view.update(cx, |strip, cx| {
                strip.shown = shown;
                cx.notify();
            });
        }
        AnyView::from(view)
    }

    pub(super) fn peer_strip_view(
        &mut self,
        column: &super::workbench::Column,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyView {
        self.peer_tab_scroll.entry(column.id).or_default();
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        (window.appearance() as u8).hash(&mut hash);
        column.active.hash(&mut hash);
        // explicit navigation must prepaint even when this column stays active.
        self.tab_reveal
            .as_ref()
            .filter(|key| column.tabs.contains(key))
            .hash(&mut hash);
        for key in &column.tabs {
            self.hash_tab(key, &mut hash);
        }
        let shown = hash.finish();
        let view = self
            .peer_tab_views
            .entry(column.id)
            .or_insert_with(|| {
                let root = cx.weak_entity();
                cx.new(|_| Strip::unsynced(root, shown, Some(column.id), true))
            })
            .clone();
        Self::sync_strip(view, shown, cx)
    }

    /// A digest of everything the strip draws, so that other root frames
    /// leave it cached without keeping a copy.
    fn tabs_shown(&self, window: &Window) -> u64 {
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        (window.appearance() as u8).hash(&mut hash);
        self.selected.hash(&mut hash);
        for key in self.workbench.local_tabs() {
            self.hash_tab(key, &mut hash);
        }
        hash.finish()
    }

    /// Adds what one tab draws to a strip's digest. a borrowed file tab
    /// hashes as an owned one, so nothing is cloned to hash it.
    fn hash_tab(&self, key: &Key, hash: &mut std::collections::hash_map::DefaultHasher) {
        key.hash(hash);
        self.tab_title(key).hash(hash);
        self.tab_mark(key).hash(hash);
        self.file_tabs.get(key).hash(hash);
    }

    pub(super) fn tab_title<'a>(&'a self, key: &'a Key) -> &'a str {
        match self.listed(key).map(ev_client::SessionInfo::display_title) {
            Some(title) if !title.trim().is_empty() => title,
            _ => crate::session::short(&key.1),
        }
    }

    pub(super) fn tab_mark(&self, key: &Key) -> crate::attention::Mark {
        self.listed(key)
            .map_or(crate::attention::Mark::Quiet, |session| {
                crate::attention::mark(&key.0, session, Some(&self.seen))
            })
    }

    pub(super) fn tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let root = cx.entity().downgrade();
        crate::cards::drag_region("conversation-tabs")
            .debug_selector(|| "conversation-tabs".into())
            .flex()
            .items_center()
            .h(px(theme::TABS))
            .w_full()
            .flex_shrink_0()
            .min_w_0()
            .bg(theme::ground())
            .px_2()
            .child(
                div()
                    .on_children_prepainted(move |_, _, cx| {
                        // wait for the viewport, then invalidate outside this draw.
                        let _ = root.update(cx, Root::reveal_tab);
                    })
                    .id("conversation-tabs-scroll")
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_x_scroll()
                    .track_scroll(&self.tab_scroll)
                    .children(self.workbench.local_tabs().iter().enumerate().map(
                        |(index, key)| {
                            self.conversation_tab(
                                index,
                                key,
                                self.selected.as_ref() == Some(key),
                                false,
                                cx,
                            )
                        },
                    )),
            )
    }

    pub(super) fn conversation_tab(
        &self,
        index: usize,
        key: &Key,
        selected: bool,
        peer: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let select = key.clone();
        let title = self.tab_title(key).to_owned();
        let file = self.tab_file(key);
        let hint = file.as_ref().map_or_else(
            || format!("{} ({})", title, key.0),
            |file| {
                format!(
                    "{}\non {} / {}",
                    file.absolute_path.as_deref().unwrap_or(&file.path),
                    file.machine,
                    file.session
                )
            },
        );
        let close_hint = if file.is_some() {
            "Close file"
        } else {
            "Close tab (keeps the conversation)"
        };
        let mark = self.tab_mark(key);
        let menu = key.clone();
        let debug_key = key.1.clone();
        div()
            .id(crate::cards::hashed("conversation-tab", key))
            .debug_selector(move || {
                if peer {
                    format!("peer-tab-{debug_key}")
                } else {
                    format!("conversation-tab-{index}")
                }
            })
            .group("conversation-tab")
            .flex()
            .flex_shrink_0()
            .items_center()
            .h_full()
            // a fixed width: text measured before flexing would lose its ellipsis.
            .w(px(TAB))
            .px_2()
            .gap_1()
            .border_b_1()
            .border_color(if selected {
                theme::muted()
            } else {
                gpui::transparent_black().into()
            })
            .text_size(px(12.))
            .text_color(if selected {
                theme::text()
            } else {
                theme::muted()
            })
            .hover(|tab| tab.bg(theme::hover()))
            .cursor_pointer()
            .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |root, event: &gpui::ClickEvent, _, cx| {
                if !event.standard_click() {
                    return;
                }
                root.select_tab(&select, cx);
                root.focus_composer(cx);
            }))
            .on_drag(
                super::workbench_ui::PaneTab(key.clone()),
                |tab, _, _, cx| cx.new(|_| tab.clone()),
            )
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |root, e: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if let Some(file) = root.tab_file(&menu) {
                        root.open_file_path_menu(menu.clone(), file, e.position, window, cx);
                    } else {
                        root.open_menu(menu.clone(), e.position, cx);
                    }
                }),
            )
            .tooltip(move |_, cx| cx.new(|_| TabHint(hint.clone())).into())
            .when(mark != crate::attention::Mark::Quiet, |tab| {
                tab.child(crate::attention::dot(mark, None))
            })
            .child(tab_label(title, file))
            .child(Self::tab_close(index, key, peer, close_hint, cx))
            .into_any_element()
    }

    fn tab_close(
        index: usize,
        key: &Key,
        peer: bool,
        close_hint: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let close = key.clone();
        let close_debug = key.1.clone();
        div()
            .id(crate::cards::hashed("close-conversation-tab", key))
            .debug_selector(move || {
                if peer {
                    format!("peer-close-{close_debug}")
                } else {
                    format!("close-conversation-tab-{index}")
                }
            })
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .ml_1()
            .size(px(20.))
            .rounded_sm()
            .opacity(0.)
            .group_hover("conversation-tab", |button| button.opacity(1.))
            .hover(|button| button.opacity(1.).bg(theme::hover()))
            .tooltip(move |_, cx| cx.new(|_| crate::cards::Tip(close_hint)).into())
            .on_mouse_down(gpui::MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |root, _, _, cx| {
                cx.stop_propagation();
                if let Some(view) = root.retained.get(&close).cloned()
                    && view.update(cx, crate::session::SessionView::close_file_view)
                {
                    if view.read(cx).file_tab(cx).is_some() {
                        root.select_tab(&close, cx);
                        root.focus_composer(cx);
                    }
                    return;
                }
                root.close_tab_by_reader(&close, cx);
            }))
            .child(icons::icon(Icon::X, 12., theme::muted()))
            .into_any_element()
    }

    pub(crate) fn move_beside(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.selected.clone() {
            self.workbench.beside(&key);
            self.reveal_focused_column();
            self.focus_composer(cx);
        }
    }

    pub(super) fn select_tab(&mut self, key: &Key, cx: &mut Context<Self>) {
        if let Some(client) = self.client_for(&key.0) {
            self.navigate_session(key.0.clone(), key.1.clone(), &client, cx);
        }
    }

    /// The client of `machine`, listed or only known, as a machine that
    /// has not listed yet is.
    pub(super) fn client_for(&self, machine: &str) -> Option<ev_client::Client> {
        self.client(machine)
            .or_else(|| self.clients.borrow().get(machine).cloned())
    }

    /// Notes `key` as used now and reveals its tab.
    pub(super) fn show_tab(&mut self, key: &Key) {
        self.tab_used.retain(|used| used != key);
        self.tab_used.push(key.clone());
        self.tab_reveal = Some(key.clone());
    }

    fn reveal_tab(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.tab_reveal.take() else {
            return;
        };
        if self.selected.as_ref() == Some(&key)
            && let Some(index) = self
                .workbench
                .local_tabs()
                .iter()
                .position(|tab| tab == &key)
            && let Some(strip) = self.tab_view.as_ref().map(gpui::Entity::downgrade)
        {
            self.tab_scroll.scroll_to_item(index);
            // notifying during prepaint cannot schedule the next display frame.
            cx.defer(move |cx| {
                let _ = strip.update(cx, |_, cx| cx.notify());
            });
        }
    }

    pub(super) fn reveal_peer_tab(&mut self, id: u64, reveal_active: bool, cx: &mut Context<Self>) {
        let Some(column) = self.workbench.columns.iter().find(|column| column.id == id) else {
            return;
        };
        let requested = self
            .tab_reveal
            .as_ref()
            .filter(|key| column.tabs.contains(key));
        // a new peer viewport has no offset from the former single-column strip.
        let Some(key) = requested.or(if reveal_active {
            column.active.as_ref()
        } else {
            None
        }) else {
            return;
        };
        let Some(index) = column.tabs.iter().position(|tab| tab == key) else {
            return;
        };
        if let Some(scroll) = self.peer_tab_scroll.get(&id) {
            scroll.scroll_to_item(index);
        }
        if requested.is_some() {
            self.tab_reveal = None;
        }
        if let Some(view) = self.peer_tab_views.get(&id).cloned() {
            cx.defer(move |cx| view.update(cx, |_, cx| cx.notify()));
        }
    }

    /// Closes the tab used longest ago, other than `keep`, without local
    /// work, while more than [`MAX_TABS`] are open.
    pub(super) fn trim_tabs(&mut self, keep: &Key, cx: &mut Context<Self>) {
        while self.tabs.len() > MAX_TABS {
            let references = self.workbench.references();
            let idle = |key: &Key| {
                self.retained.get(key).is_none_or(|view| {
                    let view = view.read(cx);
                    !view.has_local_work(cx) && !view.has_fork_work()
                })
            };
            let unused = self.tabs.iter().filter(|tab| !self.tab_used.contains(tab));
            let Some(oldest) =
                unused
                    .chain(&self.tab_used)
                    .find(|tab| {
                        *tab != keep
                            && Some(*tab) != self.selected.as_ref()
                            && !self.workbench.visible(tab)
                            && !self.workbench.groups.iter().any(|g| {
                                references.contains(&g.owner) && g.dock.as_ref() == Some(tab)
                            })
                            && idle(tab)
                    })
                    .cloned()
            else {
                return;
            };
            self.close_tab(&oldest, cx);
        }
    }

    pub(super) fn cycle_tab(&mut self, direction: Direction, cx: &mut Context<Self>) {
        let tabs: Vec<_> = self
            .workbench
            .columns
            .iter()
            .flat_map(|column| column.tabs.iter().cloned())
            .collect();
        if tabs.is_empty() {
            return;
        }
        let current = self
            .selected
            .as_ref()
            .and_then(|key| tabs.iter().position(|tab| tab == key));
        let index = match (current, direction) {
            (Some(index), _) => direction.wrapped(index, tabs.len()),
            (None, Direction::Previous) => tabs.len() - 1,
            (None, Direction::Next) => 0,
        };
        let key = tabs[index].clone();
        self.select_tab(&key, cx);
        self.focus_selected_composer();
    }

    /// Asks the box of the session now selected to take the keys.
    pub(super) fn focus_selected_composer(&mut self) {
        self.composer_focus = self.session.as_ref().map(gpui::Entity::entity_id);
    }

    pub(super) fn close_tab(&mut self, key: &Key, cx: &mut Context<Self>) {
        self.workbench.clear_dock(key);
        self.bind_context_docks(cx);
        self.remove_tab(key, cx);
    }

    /// Closes the tab `key` once its docks are cleared and bound.
    pub(super) fn remove_tab(&mut self, key: &Key, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|tab| tab == key) else {
            return;
        };
        let neighbour = self
            .workbench
            .columns
            .iter()
            .find(|column| column.tabs.contains(key))
            .and_then(|column| {
                let position = column.tabs.iter().position(|tab| tab == key)?;
                column
                    .tabs
                    .get(position + 1)
                    .or_else(|| position.checked_sub(1).and_then(|i| column.tabs.get(i)))
                    .cloned()
            });
        let closes_selection = self.selected.as_ref() == Some(key);
        self.tabs.remove(index);
        self.workbench.remove(key);
        self.tab_used.retain(|used| used != key);
        if closes_selection {
            self.selected = None;
            self.session = None;
            self.composer_focus = None;
            self.without_visits(|root| {
                if let Some(neighbour) = neighbour {
                    root.select_tab(&neighbour, cx);
                } else if let Some(visible) =
                    root.workbench.columns.iter().find_map(|c| c.active.clone())
                {
                    root.select_tab(&visible, cx);
                } else {
                    root.select_neighbour(index, cx);
                }
                root.focus_composer(cx);
            });
        }
        // hidden local work still participates in quit and deletion safeguards.
        self.drop_hidden(None, cx);
        cx.notify();
    }

    /// Closes a tab the reader asked to close, remembering it for Reopen
    /// Closed Tab; tabs closed for them, such as deleted sessions, are not.
    pub(super) fn close_tab_by_reader(&mut self, key: &Key, cx: &mut Context<Self>) {
        if !self.tabs.contains(key) || !self.leave_archive_review(cx) {
            return;
        }
        self.closed_tabs.retain(|closed| closed != key);
        if self.closed_tabs.len() == MAX_TABS {
            self.closed_tabs.remove(0);
        }
        self.closed_tabs.push(key.clone());
        self.close_tab(key, cx);
    }

    /// Closes the open conversation's tab.
    pub(super) fn close_selected_tab(&mut self, cx: &mut Context<Self>) {
        if !self.leave_archive_review(cx) {
            return;
        }
        if !self.settings.visible && (self.close_session_file(cx) || self.close_composer_draft(cx))
        {
            return;
        }
        if let Some(key) = self.selected.clone() {
            self.close_tab_by_reader(&key, cx);
            // the tab that takes its place takes the keys too.
            self.focus_composer(cx);
        }
    }

    fn close_session_file(&mut self, cx: &mut Context<Self>) -> bool {
        self.page.is_none()
            && self
                .session
                .as_ref()
                .is_some_and(|view| view.update(cx, crate::session::SessionView::close_file_view))
    }

    fn close_composer_draft(&mut self, cx: &mut Context<Self>) -> bool {
        match &self.page {
            Some(super::Page::Starting(view)) => {
                view.update(cx, super::starting::Starting::close_draft)
            }
            Some(super::Page::NewSession(view)) => {
                view.update(cx, crate::new_session::NewSession::close_draft)
            }
            None => self
                .session
                .as_ref()
                .is_some_and(|view| view.update(cx, crate::session::SessionView::close_draft)),
            _ => false,
        }
    }

    /// Opens the tab the reader closed last that is not open again.
    pub(super) fn reopen_closed_tab(&mut self, cx: &mut Context<Self>) {
        while let Some(key) = self.closed_tabs.pop() {
            if self.tabs.contains(&key) {
                continue;
            }
            if self.client_for(&key.0).is_some() {
                self.select_tab(&key, cx);
                self.focus_selected_composer();
                return;
            }
        }
    }

    /// Selects the tab at `index`; past the end, nothing. `None` is the
    /// last tab, as Cmd-9 is in browsers.
    pub(super) fn select_tab_at(&mut self, index: Option<usize>, cx: &mut Context<Self>) {
        let tabs = self.workbench.local_tabs();
        let Some(key) = index.map_or_else(|| tabs.last(), |i| tabs.get(i)).cloned() else {
            return;
        };
        self.select_tab(&key, cx);
        self.focus_selected_composer();
    }

    /// Closes the top page or overlay: Settings, a page such as the
    /// directory form or a machine, then the session's timeline, Changes or
    /// file pane; the box takes the keys.
    pub(super) fn dismiss_page(&mut self, cx: &mut Context<Self>) {
        if !self.leave_archive_review(cx) {
            return;
        }
        if self.settings.visible {
            self.dismiss_settings(cx);
        } else if self.page.is_some() {
            self.page = None;
            self.page_events = std::rc::Rc::default();
            // a page replaced the conversation used last: it comes back.
            if let Some(key) = self.tab_used.last().cloned() {
                self.without_visits(|root| root.select_tab(&key, cx));
            }
        } else if let Some(session) = &self.session {
            session.update(cx, crate::session::SessionView::close_overlay);
        }
        self.focus_composer(cx);
    }

    pub(super) fn back(&mut self, cx: &mut Context<Self>) {
        self.traverse_history(Direction::Previous, cx);
    }

    /// Puts the cursor in the open session's message box.
    pub(super) fn focus_composer(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = &self.session {
            session.update(cx, crate::session::SessionView::leave_feed_search);
        }
        self.focus_selected_composer();
        cx.notify();
    }

    /// Selects the tab now at `index`, or the last one, after the
    /// selected tab went away.
    pub(super) fn select_neighbour(&mut self, index: usize, cx: &mut Context<Self>) {
        let next = self
            .tabs
            .get(index.min(self.tabs.len().saturating_sub(1)))
            .cloned();
        match next {
            Some(next) => self.select_tab(&next, cx),
            None => self.sync_focus(cx),
        }
    }
}

/// The File, Window and tab keys act on the window wherever the focus is,
/// even in a view that is not drawn, so they listen app-wide.
pub(super) fn window_keys(
    root: &WeakEntity<Root>,
    window: gpui::AnyWindowHandle,
    cx: &mut gpui::App,
) {
    fn on<A: gpui::Action>(
        root: &WeakEntity<Root>,
        cx: &mut gpui::App,
        run: fn(&mut Root, &mut Context<Root>),
    ) {
        let root = root.clone();
        cx.on_action(move |_: &A, cx| {
            let _ = root.update(cx, |root, cx| {
                if !root.recovery_open() {
                    run(root, cx);
                }
            });
        });
    }
    use super::{
        CloseTab, NewDirectorySession, NewSession, ReopenClosedTab, SelectLastTab, SelectTab1,
        SelectTab2, SelectTab3, SelectTab4, SelectTab5, SelectTab6, SelectTab7, SelectTab8,
    };
    on::<super::MoveTabToNextColumn>(root, cx, |r, cx| {
        r.workbench.move_to_column(Direction::Next);
        r.reveal_focused_column();
        r.focus_composer(cx);
    });
    on::<super::MoveTabToPreviousColumn>(root, cx, |r, cx| {
        r.workbench.move_to_column(Direction::Previous);
        r.reveal_focused_column();
        r.focus_composer(cx);
    });
    on::<super::MoveTabLeft>(root, cx, |r, cx| {
        r.workbench.reorder(Direction::Previous);
        cx.notify();
    });
    on::<super::MoveTabRight>(root, cx, |r, cx| {
        r.workbench.reorder(Direction::Next);
        cx.notify();
    });
    let recovery_root = root.clone();
    cx.on_action(move |_: &super::RecoveryDrafts, cx| {
        let _ = recovery_root.update(cx, Root::show_recovery_drafts);
    });
    on::<super::CloseColumn>(root, cx, |r, cx| {
        r.workbench.close_column();
        cx.notify();
    });
    on::<super::CollapseAuxiliary>(root, cx, Root::collapse_auxiliary);
    on::<super::SwapCompanion>(root, cx, Root::swap_companion);
    on::<super::PromoteSurface>(root, cx, Root::promote_surface);
    on::<super::WidenPane>(root, cx, |r, cx| r.resize_focused(40., cx));
    on::<super::NarrowPane>(root, cx, |r, cx| r.resize_focused(-40., cx));
    on::<super::MoveBeside>(root, cx, Root::move_beside);
    on::<super::FocusNextPane>(root, cx, |r, cx| {
        if let Some(key) = r.workbench.adjacent(Direction::Next) {
            r.without_visits(|root| root.select_tab(&key, cx));
            r.focus_composer(cx);
        }
    });
    on::<super::FocusPreviousPane>(root, cx, |r, cx| {
        if let Some(key) = r.workbench.adjacent(Direction::Previous) {
            r.without_visits(|root| root.select_tab(&key, cx));
            r.focus_composer(cx);
        }
    });
    on::<NewSession>(root, cx, Root::show_new_session);
    on::<NewDirectorySession>(root, cx, Root::show_directory);
    on::<CloseTab>(root, cx, Root::close_selected_tab);
    on::<ReopenClosedTab>(root, cx, Root::reopen_closed_tab);
    on::<SelectTab1>(root, cx, |r, cx| r.select_tab_at(Some(0), cx));
    on::<SelectTab2>(root, cx, |r, cx| r.select_tab_at(Some(1), cx));
    on::<SelectTab3>(root, cx, |r, cx| r.select_tab_at(Some(2), cx));
    on::<SelectTab4>(root, cx, |r, cx| r.select_tab_at(Some(3), cx));
    on::<SelectTab5>(root, cx, |r, cx| r.select_tab_at(Some(4), cx));
    on::<SelectTab6>(root, cx, |r, cx| r.select_tab_at(Some(5), cx));
    on::<SelectTab7>(root, cx, |r, cx| r.select_tab_at(Some(6), cx));
    on::<SelectTab8>(root, cx, |r, cx| r.select_tab_at(Some(7), cx));
    on::<SelectLastTab>(root, cx, |r, cx| r.select_tab_at(None, cx));
    on::<super::Back>(root, cx, Root::back);
    on::<super::Forward>(root, cx, |root, cx| {
        root.traverse_history(Direction::Next, cx);
    });
    on::<super::Home>(root, cx, Root::show_new_session);
    on::<super::FocusComposer>(root, cx, Root::focus_composer);
    on::<super::TogglePalette>(root, cx, Root::toggle_palette);
    on::<super::OpenFilePicker>(root, cx, Root::toggle_file_picker);
    on::<super::NextNeedingYou>(root, cx, Root::next_needing_you);
    cx.on_action(move |_: &super::Minimize, cx| {
        let _ = window.update(cx, |_, window, _| window.minimize_window());
    });
}

struct TabHint(String);

impl Render for TabHint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_sm()
            .bg(theme::raised())
            .text_xs()
            .text_color(theme::text())
            .child(self.0.clone())
    }
}

fn tab_label(title: String, file: Option<crate::session::FileTab>) -> gpui::Div {
    if let Some(file) = file {
        let ground: gpui::Hsla = theme::ground().into();
        let fade = gpui::linear_gradient(
            90.,
            gpui::linear_color_stop(ground.opacity(0.), 0.),
            gpui::linear_color_stop(ground, 1.),
        );
        let hovered: gpui::Hsla = theme::hover().into();
        let hover_fade = gpui::linear_gradient(
            90.,
            gpui::linear_color_stop(hovered.opacity(0.), 0.),
            gpui::linear_color_stop(hovered, 1.),
        );
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .child(
                div()
                    .debug_selector(|| "file-session-prefix".into())
                    .relative()
                    .w(px(38.))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(theme::faint())
                    .child(title)
                    .child(
                        div()
                            .absolute()
                            .right_0()
                            .top_0()
                            .h_full()
                            .w(px(18.))
                            .bg(fade)
                            .group_hover("conversation-tab", move |fade| fade.bg(hover_fade)),
                    ),
            )
            .child(icons::icon(Icon::FileText, 12., theme::muted()))
            .child(
                div()
                    .debug_selector(|| "file-name".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::text())
                    .child(
                        file.path
                            .rsplit('/')
                            .next()
                            .unwrap_or(&file.path)
                            .to_owned(),
                    ),
            )
            .when(file.dirty, |row| {
                row.child(
                    div()
                        .debug_selector(|| "file-modified".into())
                        .flex_none()
                        .size(px(5.))
                        .rounded_full()
                        .bg(theme::accent()),
                )
            })
    } else {
        div().flex_1().min_w_0().truncate().child(title)
    }
}

/// Retains the clicked file, not whichever session later receives selection.
pub(super) struct FilePathMenu {
    key: Key,
    file: crate::session::FileTab,
    at: gpui::Point<gpui::Pixels>,
    focus: gpui::FocusHandle,
    return_focus: Option<gpui::FocusHandle>,
}

impl Root {
    fn tab_file(&self, key: &Key) -> Option<crate::session::FileTab> {
        self.file_tabs.get(key).cloned()
    }

    /// Notes the file the tab `key` shows; whether that changed.
    pub(super) fn keep_file_tab(
        tabs: &mut std::collections::HashMap<Key, crate::session::FileTab>,
        key: &Key,
        file: Option<crate::session::FileTab>,
    ) -> bool {
        if tabs.get(key) == file.as_ref() {
            return false;
        }
        match file {
            Some(file) => tabs.insert(key.clone(), file),
            None => tabs.remove(key),
        };
        true
    }

    fn open_file_path_menu(
        &mut self,
        key: Key,
        file: crate::session::FileTab,
        at: gpui::Point<gpui::Pixels>,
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
        });
        cx.notify();
    }

    fn valid_file_path_menu(&self) -> bool {
        self.file_path_menu.as_ref().is_some_and(|menu| {
            self.tabs.contains(&menu.key)
                && self
                    .file_tabs
                    .get(&menu.key)
                    .is_some_and(|file| file.same_file(&menu.file))
        })
    }

    pub(super) fn dismiss_file_path_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(path));
        }
        self.dismiss_file_path_menu(window, cx);
    }

    pub(super) fn file_path_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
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
            .on_key_down(cx.listener(|root, event: &gpui::KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "enter" => root.copy_file_path(window, cx),
                    "escape" => root.dismiss_file_path_menu(window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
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
                    .when(available, |row| {
                        row.child(div().ml_2().text_color(theme::faint()).child("Enter"))
                    }),
            );
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(at)
                    .snap_to_window_with_margin(px(8.))
                    .child(panel),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{attention::Seen, root::fixture};
    use gpui::TestAppContext;

    #[gpui::test]
    fn file_tab_long_session_prefix_stays_on_one_line(cx: &mut TestAppContext) {
        let key: Key = ("mac".into(), format!("{:032x}", 5));
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            let mut session = fixture::session(5);
            session.title = "Distinguish secondary viewer ownership".into();
            root.machines = Ok(fixture::listing(std::iter::once(session)));
            root.select_tab(&key, cx);
            root.session.as_ref().unwrap().update(cx, |view, cx| {
                view.show_file("CONTRIBUTING.md", "contribution guide".into(), cx);
            });
            root
        });
        cx.run_until_parked();
        for dirty in [false, true] {
            if dirty {
                root.read_with(cx, |root, _| root.session.clone().unwrap())
                    .update(cx, |view, cx| {
                        view.file_editor()
                            .unwrap()
                            .update(cx, |editor, cx| editor.saved("original guide".into(), cx));
                    });
                cx.run_until_parked();
            }
            // cached strips reuse scene commands; measure a fresh paint.
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear();
            });
            let tab = cx.debug_bounds("conversation-tab-0").unwrap();
            let prefix = cx.debug_bounds("file-session-prefix").unwrap();
            let name = cx.debug_bounds("file-name").unwrap();
            let close = cx.debug_bounds("close-conversation-tab-0").unwrap();
            assert_eq!(tab.size, gpui::size(px(TAB), px(theme::TABS)));
            assert_eq!(prefix.size.width, px(38.));
            assert_eq!(prefix.size.height, name.size.height, "single text line");
            assert!(
                prefix.top() >= tab.top(),
                "prefix must fit above: {prefix:?}"
            );
            assert!(
                prefix.bottom() <= tab.bottom(),
                "prefix must fit below: {prefix:?}"
            );
            assert_eq!(prefix.center().y, name.center().y);
            assert!(name.left() > prefix.right(), "leave room for the file icon");
            assert!(name.size.width > px(0.));
            assert!(name.right() <= close.left());
            assert!(close.right() <= tab.right());
            assert_eq!(close.size, gpui::size(px(20.), px(20.)));
            let modified = cx.debug_bounds("file-modified");
            assert_eq!(modified.is_some(), dirty);
            if let Some(modified) = modified {
                assert!(modified.left() >= name.right());
                assert!(modified.right() <= close.left());
                assert_eq!(modified.center().y, prefix.center().y);
            }
        }
    }

    fn delayed_fork_server() -> (
        ev_client::Client,
        std::sync::mpsc::Sender<()>,
        std::thread::JoinHandle<Vec<Vec<u8>>>,
    ) {
        use std::io::{BufRead as _, BufReader, Read as _, Write as _};
        use std::time::Duration;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let client = ev_client::Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "viewer",
        );
        let (release, wait) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for index in 0..2 {
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(_) if std::time::Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(err) => panic!("accept: {err}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                bodies.push(body);
                wait.recv_timeout(Duration::from_secs(5)).unwrap();
                // the first fork loses its answer.
                if index == 0 {
                    continue;
                }
                let body = r#"{"id":"forked","cwd":"/w","status":"idle","updated":"2026-10-18T10:00:00Z"}"#;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            bodies
        });
        (client, release, worker)
    }

    #[test]
    fn closed_source_keeps_delayed_fork_completion_and_retry_identity() {
        let (client, release, worker) = delayed_fork_server();
        let mut cx = TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root.persistence.status = super::super::persistence::Status::Unavailable;
            root
        });
        let source_key = ("mac".into(), format!("{:032x}", 5));
        let other = ("mac".into(), format!("{:032x}", 6));
        release.send(()).unwrap();
        root.update(&mut cx, |root, cx| {
            root.ensure_tab(source_key.clone(), &crate::bench_client(), cx);
            root.select_tab(&source_key, cx);
            root.session.as_ref().unwrap().update(cx, |view, cx| {
                view.set_fork_client(client);
                view.fork_from(123, cx);
            });
            root.select_tab(&other, cx);
            root.close_tab(&source_key, cx);
            assert!(root.retained.contains_key(&source_key));
            assert!(root.session_events.contains_key(&source_key));
        });
        cx.run_until_parked();
        release.send(()).unwrap();
        root.update(&mut cx, |root, cx| {
            assert_eq!(root.selected.as_ref(), Some(&other));
            assert!(
                root.inbox
                    .read(cx)
                    .all()
                    .next()
                    .unwrap()
                    .1
                    .detail
                    .contains("again to retry")
            );
            assert!(
                root.tabs.contains(&source_key),
                "failed source must be reachable"
            );
            let source = root.retained[&source_key].clone();
            source.update(cx, |view, cx| view.fork_from(123, cx));
            root.close_tab(&source_key, cx);
        });
        cx.run_until_parked();
        let bodies = worker.join().unwrap();
        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0], bodies[1]);
        root.update(&mut cx, |root, _| {
            assert_eq!(root.selected.as_ref(), Some(&other));
            assert!(root.tabs.contains(&("mac".into(), "forked".into())));
            assert!(!root.retained.contains_key(&source_key));
            assert!(!root.session_events.contains_key(&source_key));
            assert!(root.composer_focus.is_none());
        });
    }

    #[test]
    fn keyboard_closes_reopens_and_numbers_tabs() {
        let mut cx = TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root
        });
        root.update(&mut cx, |root, cx| {
            let keys: Vec<Key> = (5..8)
                .map(|id| ("mac".into(), format!("{id:032x}")))
                .collect();
            for key in &keys {
                root.select_tab(key, cx);
            }
            root.select_tab_at(Some(0), cx);
            assert_eq!(root.selected.as_ref(), Some(&keys[0]));
            root.select_tab_at(None, cx);
            assert_eq!(root.selected.as_ref(), Some(&keys[2]));
            root.select_tab_at(Some(7), cx);
            assert_eq!(
                root.selected.as_ref(),
                Some(&keys[2]),
                "past the end, nothing"
            );
            root.close_selected_tab(cx);
            root.close_tab_by_reader(&keys[0], cx);
            assert_eq!(root.tabs, [keys[1].clone()]);
            root.reopen_closed_tab(cx);
            assert_eq!(root.selected.as_ref(), Some(&keys[0]));
            root.reopen_closed_tab(cx);
            assert_eq!(root.selected.as_ref(), Some(&keys[2]));
            assert_eq!(root.tabs.len(), 3);
            // closed for the reader, such as by a deletion: not reopened.
            root.close_tab(&keys[1], cx);
            root.reopen_closed_tab(cx);
            assert_eq!(root.tabs.len(), 2);
        });
    }

    #[test]
    fn dismissal_closes_the_page_and_hands_the_keys_to_the_box() {
        let mut cx = TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..6).map(fixture::session)));
            root
        });
        root.update(&mut cx, |root, cx| {
            let key: Key = ("mac".into(), format!("{:032x}", 5));
            root.select_tab(&key, cx);
            root.show_directory(cx);
            assert!(root.page.is_some());
            root.composer_focus = None;
            // escape dismisses the page; back revisits history instead.
            root.dismiss_page(cx);
            assert!(root.page.is_none());
            assert_eq!(root.selected.as_ref(), Some(&key));
            assert_eq!(
                root.composer_focus,
                root.session.as_ref().map(gpui::Entity::entity_id)
            );
        });
    }

    #[test]
    fn new_session_opens_prompt_without_reusing_the_open_sessions_directory() {
        let mut cx = TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root
        });
        root.update(&mut cx, |root, cx| {
            let key: Key = ("mac".into(), format!("{:032x}", 6));
            root.select_tab(&key, cx);
            root.show_new_session(cx);
            assert!(root.setups.is_empty());
            assert!(matches!(root.page, Some(super::super::Page::NewSession(_))));
            assert!(root.new_session.is_some());
        });
    }

    #[test]
    fn closing_tabs_only_hides_conversations_and_releases_listeners() {
        let mut cx = TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..8).map(fixture::session)));
            root
        });
        root.update(&mut cx, |root, cx| {
            let keys: Vec<Key> = (5..8)
                .map(|id| ("mac".into(), format!("{id:032x}")))
                .collect();
            for key in &keys {
                root.select_tab(key, cx);
            }
            root.select_tab(&keys[1], cx);
            assert_eq!(root.tabs, keys);
            root.close_tab(&keys[1], cx);
            assert_eq!(root.selected.as_ref(), Some(&keys[2]));
            assert!(root.listed(&keys[1]).is_some());
            assert!(!root.session_events.contains_key(&keys[1]));
            assert!(!root.retained.contains_key(&keys[1]));
            root.close_tab(&keys[0], cx);
            assert_eq!(root.selected.as_ref(), Some(&keys[2]));
            root.close_tab(&keys[2], cx);
            assert!(root.selected.is_none());
            assert_eq!(root.tabs, Vec::<Key>::new());
            assert!(root.session_events.is_empty());
        });
    }

    #[test]
    fn inactive_creation_is_subscribed_without_taking_selection() {
        let mut cx = TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            root
        });
        root.update(&mut cx, |root, cx| {
            let first = ("mac".into(), format!("{:032x}", 5));
            let second = ("mac".into(), format!("{:032x}", 6));
            root.select_tab(&first, cx);
            let source = root.session.clone().unwrap();
            root.select_tab(&second, cx);
            let request = crate::session::OpenSession {
                machine: "mac".into(),
                session: "new".into(),
            };
            source.update(cx, |_, cx| cx.emit(crate::session::NewSession(request)));
        });
        cx.run_until_parked();
        root.update(&mut cx, |root, cx| {
            assert_eq!(root.selected, Some(("mac".into(), format!("{:032x}", 6))));
            let key = ("mac".into(), "new".into());
            assert!(root.tabs.contains(&key));
            assert!(root.session_events.contains_key(&key));
            assert!(root.composer_focus.is_none());
            // the same id on another machine is a different conversation.
            let client = root.client("mac").unwrap();
            root.ensure_tab(("peer".into(), "new".into()), &client, cx);
            assert_eq!(root.tabs.len(), 4);
        });
    }
    #[gpui::test]
    fn closing_a_file_draft_keeps_quit_protection_and_reopening_reuses_it(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            root
        });
        root.update(cx, |root, cx| {
            let key = ("mac".into(), format!("{:032x}", 5));
            root.select_tab(&key, cx);
            let view = root.session.clone().unwrap();
            view.update(cx, crate::session::SessionView::stage_file_draft);
            root.close_tab(&key, cx);
            assert_eq!(root.tabs, Vec::<Key>::new());
            assert!(root.has_dirty_files(cx));
            assert!(root.keep_drafts(cx));
            assert!(root.session_events.is_empty());
            root.select_tab(&key, cx);
            assert_eq!(root.session.as_ref(), Some(&view));
            assert_eq!(root.session_events.len(), 1);
        });
    }

    #[gpui::test]
    fn close_tab_intercepts_visible_file_before_closing_session(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            root
        });
        root.update(cx, |root, cx| {
            let key = ("mac".into(), format!("{:032x}", 5));
            root.select_tab(&key, cx);
            let view = root.session.clone().unwrap();
            view.update(cx, |view, cx| view.open_workspace_file("a.rs", cx));
            root.close_selected_tab(cx);
            assert_eq!(root.tabs.as_slice(), std::slice::from_ref(&key));
            assert_eq!(root.closed_tabs, Vec::<Key>::new());
            assert!(!view.read(cx).composer_hidden());
            root.close_selected_tab(cx);
            assert_eq!(root.tabs, Vec::<Key>::new());
            assert_eq!(root.closed_tabs, [key]);
        });
    }

    #[gpui::test]
    fn close_tab_keeps_dirty_visible_file_and_session(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            root
        });
        root.update(cx, |root, cx| {
            let key = ("mac".into(), format!("{:032x}", 5));
            root.select_tab(&key, cx);
            let view = root.session.clone().unwrap();
            view.update(cx, |view, cx| {
                view.open_workspace_file("a.rs", cx);
                view.stage_file_draft(cx);
            });
            root.close_selected_tab(cx);
            assert_eq!(root.tabs, [key]);
            assert_eq!(root.closed_tabs, Vec::<Key>::new());
            assert!(view.read(cx).composer_hidden());
            assert!(view.read(cx).dirty_file(cx));
        });
    }

    #[gpui::test]
    fn native_close_tab_action_closes_the_visible_draft_first(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|window, cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            root.watch_window(window, cx);
            root
        });
        let view = root.update(cx, |root, cx| {
            root.select_tab(&("mac".into(), format!("{:032x}", 5)), cx);
            let view = root.session.clone().unwrap();
            view.update(cx, |view, cx| view.prefill("original", cx));
            view
        });
        cx.update(|window, cx| {
            cx.bind_keys(crate::editor::bindings());
            cx.bind_keys(crate::file_editor::bindings());
            cx.bind_keys(crate::draft_editor::bindings());
            cx.bind_keys([gpui::KeyBinding::new(
                "ctrl-g",
                crate::editor::EditDraft,
                Some("Editor && Composer"),
            )]);
            view.read(cx).focus_box(window, cx);
        });
        cx.simulate_keystrokes("ctrl-g i");
        cx.simulate_input("retained ");
        // macOS menu accelerators dispatch the menu action, not the local binding.
        cx.dispatch_action(super::super::CloseTab);
        cx.run_until_parked();
        root.read_with(cx, |root, _| assert_eq!(root.tabs.len(), 1));
        assert!(cx.debug_bounds("draft-close-confirmation").is_some());
        view.read_with(cx, |view, cx| {
            assert!(view.dirty_draft(cx));
            assert_eq!(view.box_text(cx), "original");
        });
    }

    #[gpui::test]
    fn selected_creation_opens_once_and_requests_composer_focus(cx: &mut TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let root = cx.new(|cx| {
            let mut root = Root::with_feed(None, rx, Seen::new(fixture::at(150)), cx);
            root.take_listing(
                Ok(fixture::listing(std::iter::once(fixture::session(5)))),
                cx,
            );
            root
        });
        root.update(cx, |root, cx| {
            root.select_tab(&("mac".into(), format!("{:032x}", 5)), cx);
            root.session.clone().unwrap().update(cx, |_, cx| {
                cx.emit(crate::session::NewSession(crate::session::OpenSession {
                    machine: "mac".into(),
                    session: "created".into(),
                }));
            });
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            assert_eq!(root.selected, Some(("mac".into(), "created".into())));
            assert_eq!(
                root.composer_focus,
                root.session.as_ref().map(gpui::Entity::entity_id)
            );
            let current = root.session.clone();
            root.open_new(
                &crate::session::OpenSession {
                    machine: "mac".into(),
                    session: "created".into(),
                },
                cx,
            );
            assert_eq!(root.session, current);
            assert_eq!(root.tabs.len(), 2);
            root.cycle_tab(Direction::Previous, cx);
            assert_eq!(root.selected, Some(("mac".into(), format!("{:032x}", 5))));
            root.cycle_tab(Direction::Next, cx);
            assert_eq!(root.session, current);
        });
    }
}
