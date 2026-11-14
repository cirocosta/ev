//! Open conversations belong to the window, not to their sidebar groups.

mod file_path_menu;

use std::hash::{Hash, Hasher};

use super::workbench::{Direction, Surface};
use super::{Key, Root};
use crate::{
    icons::{self, Icon},
    theme,
};
use ev_gui::{
    AnyView, App, Context, IntoElement, ParentElement, Render, Styled, WeakEntity, Window, div,
    prelude::*, px,
};

/// How many conversations stay open: opening another closes the one used
/// longest ago that holds no local work, so hidden views and their
/// streams stay bounded.
pub(super) const MAX_TABS: usize = 12;

/// The width of a tab.
const TAB: f32 = 200.;

pub(super) use file_path_menu::FilePathMenu;

/// The strip of open conversations, drawn again only when what it shows
/// changes; the root owns every tab.
pub(super) struct Strip {
    root: WeakEntity<Root>,
    shown: u64,
    column: Option<u64>,
    reveal_active: bool,
    pub(super) scroll: ev_gui::ScrollHandle,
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
            scroll: ev_gui::ScrollHandle::new(),
        }
    }
}

impl Render for Strip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.root
            .update(cx, |root, cx| {
                if let Some(id) = self.column {
                    let root = &*root;
                    return match root.workbench.columns.iter().find(|c| c.id == id) {
                        Some(column) => root.peer_tabs(
                            column,
                            &self.scroll,
                            std::mem::take(&mut self.reveal_active),
                            cx,
                        ),
                        None => div().into_any_element(),
                    };
                }
                root.tab_strip(&self.scroll, cx).into_any_element()
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl Root {
    pub(super) fn tab_strip_view(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyView {
        let shown = self.tabs_shown(window, cx);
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
    fn sync_strip(view: ev_gui::Entity<Strip>, shown: u64, cx: &mut Context<Self>) -> AnyView {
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
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        (window.appearance() as u8).hash(&mut hash);
        column.active.hash(&mut hash);
        // what the strip draws: its append cue shows for a move, not a split.
        (self.tab_destination == Some(super::TabDestination::Column(column.id))).hash(&mut hash);
        // explicit navigation must prepaint even when this column stays active.
        self.tab_reveal
            .as_ref()
            .filter(|key| column.tabs.contains(key))
            .hash(&mut hash);
        for key in &column.tabs {
            self.hash_tab(key, &mut hash, cx);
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
    fn tabs_shown(&self, window: &Window, cx: &App) -> u64 {
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        (window.appearance() as u8).hash(&mut hash);
        self.selected.hash(&mut hash);
        self.tab_destination.hash(&mut hash);
        for key in self.workbench.local_tabs() {
            self.hash_tab(key, &mut hash, cx);
        }
        hash.finish()
    }

    /// Adds what one tab draws to a strip's digest. a borrowed file tab
    /// hashes as an owned one, so nothing is cloned to hash it.
    fn hash_tab(
        &self,
        surface: &Surface,
        hash: &mut std::collections::hash_map::DefaultHasher,
        cx: &App,
    ) {
        surface.hash(hash);
        self.terminal_title(surface, cx).hash(hash);
        let key = surface.owner();
        self.tab_title(key).hash(hash);
        self.tab_mark(key).hash(hash);
        if matches!(surface, Surface::File { .. }) {
            self.file_tabs.get(key).hash(hash);
        }
    }

    /// what the close button promises to do to this tab.
    fn close_hint(surface: &Surface, file: bool) -> &'static str {
        if matches!(surface, Surface::Terminal { .. }) {
            "Close terminal"
        } else if file {
            "Close file"
        } else if matches!(surface, Surface::Changes { .. }) {
            "Close changes"
        } else {
            "Close tab (keeps the conversation)"
        }
    }

    /// What a surface's tab says: a terminal names itself, a file names its
    /// path, and everything else borrows the session's title.
    pub(super) fn surface_title(&self, surface: &Surface, cx: &App) -> String {
        if let Some(title) = self.terminal_title(surface, cx) {
            return title;
        }
        if let Surface::File { owner } = surface
            && let Some(file) = self.file_tabs.get(owner)
        {
            return file_name(&file.path).to_owned();
        }
        if matches!(surface, Surface::Changes { .. }) {
            return changes_title(self.tab_title(surface.owner()));
        }
        self.tab_title(surface.owner()).to_owned()
    }

    /// a terminal names its own tab; every other surface borrows the session's.
    fn terminal_title(&self, surface: &Surface, cx: &App) -> Option<String> {
        let Surface::Terminal { id, .. } = surface else {
            return None;
        };
        self.terminals
            .get(id)
            .map(|terminal| terminal.read(cx).title())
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

    pub(super) fn tab_strip(
        &self,
        scroll: &ev_gui::ScrollHandle,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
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
            .relative()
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
                    .track_scroll(scroll)
                    .children(self.workbench.local_tabs().iter().enumerate().map(
                        |(index, key)| {
                            self.conversation_tab(
                                index,
                                key,
                                self.workbench.focused.as_ref() == Some(key),
                                false,
                                cx,
                            )
                        },
                    )),
            )
            .when(
                matches!(self.tab_destination, Some(super::TabDestination::Column(_))),
                |strip| strip.child(Self::tab_append_cue()),
            )
    }

    // outside the scrolling tabs: the label means append even with hidden tabs.
    pub(super) fn tab_append_cue() -> impl IntoElement {
        div()
            .debug_selector(|| "tab-append-cue".into())
            .absolute()
            .right(px(4.))
            .top(px(4.))
            .bottom(px(4.))
            .px_2()
            .flex()
            .items_center()
            .rounded_sm()
            .bg(theme::raised())
            .text_color(theme::accent())
            .text_size(px(12.))
            .child("Append tab")
    }

    pub(super) fn conversation_tab(
        &self,
        index: usize,
        surface: &Surface,
        selected: bool,
        peer: bool,
        cx: &mut Context<Self>,
    ) -> ev_gui::AnyElement {
        let key = surface.owner();
        let select = surface.clone();
        let terminal = self.terminal_title(surface, cx);
        let title = match (&terminal, surface) {
            (Some(title), _) => title.clone(),
            (None, Surface::Changes { .. }) => changes_title(self.tab_title(key)),
            (None, _) => self.tab_title(key).to_owned(),
        };
        let file = matches!(surface, Surface::File { .. })
            .then(|| self.file_tabs.get(key).cloned())
            .flatten();
        let hint = tab_hint(&title, key, file.as_ref());
        let close_hint = Self::close_hint(surface, file.is_some());
        let mark = self.tab_mark(key);
        let preview = TabPreview {
            title: title.clone(),
            file: file.clone(),
            mark,
        };
        let menu = surface.clone();
        let selector = tab_selector(surface, index, peer);
        let dragging = cx
            .active_drag::<super::workbench_ui::PaneTab>()
            .is_some_and(|tab| tab.0 == *surface);
        div()
            .id(crate::cards::hashed("conversation-tab", surface))
            .debug_selector(move || selector)
            .group("conversation-tab")
            .when(dragging, |tab| tab.opacity(0.5))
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
                ev_gui::transparent_black().into()
            })
            .text_size(px(12.))
            .text_color(if selected {
                theme::text()
            } else {
                theme::muted()
            })
            .hover(|tab| tab.bg(theme::hover()))
            .cursor_pointer()
            .on_mouse_down(ev_gui::MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |root, event: &ev_gui::ClickEvent, _, cx| {
                if !event.standard_click() {
                    return;
                }
                root.activate_surface(&select, cx);
                root.focus_composer(cx);
            }))
            .on_drag(
                super::workbench_ui::PaneTab(surface.clone()),
                move |_, _, _, cx| cx.new(|_| preview.clone()),
            )
            .on_mouse_down(
                ev_gui::MouseButton::Right,
                cx.listener(move |root, e: &ev_gui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if let Some(file) = matches!(menu, Surface::File { .. })
                        .then(|| root.file_tabs.get(menu.owner()).cloned())
                        .flatten()
                    {
                        let owner = menu.owner().clone();
                        root.open_file_path_menu(owner, file, e.position, window, cx);
                    } else {
                        root.open_menu(menu.owner().clone(), e.position, cx);
                    }
                }),
            )
            .tooltip(move |_, cx| cx.new(|_| TabHint(hint.clone())).into())
            .when(mark != crate::attention::Mark::Quiet, |tab| {
                tab.child(crate::attention::dot(mark))
            })
            .child(tab_label(title, file))
            .child(Self::tab_close(index, surface, peer, close_hint, cx))
            .into_any_element()
    }

    fn tab_close(
        index: usize,
        key: &Surface,
        peer: bool,
        close_hint: &'static str,
        cx: &mut Context<Self>,
    ) -> ev_gui::AnyElement {
        let close = key.clone();
        let close_debug = key.owner().1.clone();
        let is_file = matches!(key, Surface::File { .. });
        let is_changes = matches!(key, Surface::Changes { .. });
        div()
            .id(crate::cards::hashed("close-conversation-tab", key))
            .debug_selector(move || {
                if is_file {
                    format!("file-close-{close_debug}")
                } else if is_changes {
                    format!("changes-close-{close_debug}")
                } else if peer {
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
            .on_mouse_down(ev_gui::MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |root, _, _, cx| {
                cx.stop_propagation();
                root.close_surface(&close, cx);
            }))
            .child(icons::icon(Icon::X, 12., theme::muted()))
            .into_any_element()
    }

    pub(crate) fn move_beside(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.workbench.focused.clone() {
            self.workbench.beside(&key);
            self.reveal_focused_column();
            self.focus_composer(cx);
        }
    }

    pub(super) fn select_tab(&mut self, key: &Key, cx: &mut Context<Self>) {
        if let Some(client) = self.client_for(&key.0) {
            self.navigate_session(key, &client, cx);
        }
    }

    pub(super) fn activate_surface(&mut self, surface: &Surface, cx: &mut Context<Self>) {
        match surface {
            Surface::Session(key) => self.select_tab(key, cx),
            Surface::Terminal { owner, id } => {
                if !self.reveal_surface(surface, owner, cx) {
                    return;
                }
                // the terminal takes the keys as soon as it is shown.
                if let Some(terminal) = self.terminals.get(id) {
                    terminal.update(cx, |terminal, _| terminal.request_focus());
                }
            }
            Surface::File { owner } => {
                if !self.reveal_surface(surface, owner, cx) {
                    return;
                }
            }
            Surface::Changes { owner } => {
                if !self.reveal_surface(surface, owner, cx) {
                    return;
                }
                // a restored tab opens its view the first time it is shown.
                if let Some(view) = self.retained.get(owner) {
                    view.update(cx, |view, cx| {
                        view.open_changes(cx);
                    });
                }
            }
        }
        self.sync_surface_focus(cx);
        // only the terminal on screen redraws the window when its shell talks.
        let showing = match surface {
            Surface::Terminal { id, .. } => Some(id.as_str()),
            _ => None,
        };
        for (id, terminal) in &self.terminals {
            terminal.update(cx, |terminal, _| {
                terminal.watch(showing == Some(id.as_str()));
            });
        }
        cx.notify();
    }

    /// Show a surface that borrows a session's services, keeping that session
    /// selected. False when a review is open and nothing may be shown yet.
    fn reveal_surface(&mut self, surface: &Surface, owner: &Key, cx: &mut Context<Self>) -> bool {
        if !self.leave_archive_review(cx) {
            return false;
        }
        self.hide_settings(cx);
        self.clear_page();
        self.open = None;
        self.selected = Some(owner.clone());
        self.session = self.retained.get(owner).cloned();
        self.workbench.focus(surface);
        self.tab_reveal = Some(surface.clone());
        self.reveal_focused_column();
        self.sync_focus(cx);
        self.sync_label(cx);
        true
    }

    pub(super) fn sync_surface_focus(&self, cx: &mut Context<Self>) {
        for (key, view) in &self.retained {
            let session = self.workbench.focused_session() == Some(key);
            let focused = self.workbench.focused.as_ref();
            let owned =
                |surface: &Surface| !session && focused.is_some_and(|focused| focused == surface);
            let file = owned(&Surface::File { owner: key.clone() });
            let changes = owned(&Surface::Changes { owner: key.clone() });
            view.update(cx, |view, cx| {
                view.workbench_mode(session, cx);
                view.set_file_focused(file, cx);
                view.set_changes_focused(changes, cx);
            });
        }
    }

    pub(super) fn close_surface(&mut self, surface: &Surface, cx: &mut Context<Self>) {
        match surface {
            Surface::Session(key) => self.close_tab_by_reader(key, cx),
            Surface::Terminal { owner, id } => self.close_remote_terminal(owner, id, cx),
            Surface::File { owner } => {
                if let Some(view) = self.retained.get(owner).cloned() {
                    view.update(cx, crate::session::SessionView::close_file_view);
                    if view.read(cx).file_tab(cx).is_some() {
                        self.activate_surface(surface, cx);
                        self.focus_composer(cx);
                    } else {
                        self.remove_file_surface(owner, cx);
                    }
                }
            }
            Surface::Changes { owner } => self.close_changes(owner, cx),
        }
    }

    /// Opens a session's Changes tab in the focused column, or focuses it.
    pub(super) fn open_changes(&mut self, owner: &Key, cx: &mut Context<Self>) {
        if !self.retained.contains_key(owner) {
            return;
        }
        let changes = self.workbench.open_changes(owner);
        self.activate_surface(&changes, cx);
    }

    /// Shows and focuses the conversation whose box holds a comment begun
    /// in its Changes tab. Sharing that tab's column, the conversation gets
    /// a column of its own to the left, so the diff and the box both show.
    pub(super) fn reveal_comment_box(&mut self, owner: &Key, cx: &mut Context<Self>) {
        let conversation = Surface::Session(owner.clone());
        let changes = Surface::Changes {
            owner: owner.clone(),
        };
        if !self.workbench.visible(owner)
            && let Some(column) = self
                .workbench
                .columns
                .iter()
                .find(|c| c.tabs.contains(&conversation) && c.tabs.contains(&changes))
                .map(|c| c.id)
        {
            self.workbench
                .split_with(&conversation, column, super::workbench::Side::Left);
        }
        self.activate_surface(&conversation, cx);
        self.focus_composer(cx);
    }

    /// Closes a session's Changes tab; the conversation takes its place
    /// when the tab was focused.
    pub(super) fn close_changes(&mut self, owner: &Key, cx: &mut Context<Self>) {
        if let Some(view) = self.retained.get(owner) {
            view.update(cx, crate::session::SessionView::close_changes);
        }
        let surface = Surface::Changes {
            owner: owner.clone(),
        };
        if !self.workbench.contains(&surface) {
            return;
        }
        let focused = self.workbench.focused.as_ref() == Some(&surface);
        self.workbench.remove(&surface);
        if focused {
            let conversation = Surface::Session(owner.clone());
            if self.workbench.contains(&conversation) {
                self.workbench.focus(&conversation);
            }
            self.selected = None;
            self.session = None;
            if let Some(next) = self.workbench.focused.clone() {
                self.activate_surface(&next, cx);
                self.focus_composer(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn finish_terminal_close(&mut self, surface: &Surface, cx: &mut Context<Self>) {
        let Surface::Terminal { id, .. } = surface else {
            return;
        };
        let focused = self.workbench.focused.as_ref() == Some(surface);
        // the close request is separate from dropping the presentation.
        self.terminals.remove(id);
        self.workbench.remove(surface);
        let next = self.workbench.focused.clone();
        if focused {
            self.selected = None;
            self.session = None;
            if let Some(next) = next {
                self.activate_surface(&next, cx);
                self.focus_composer(cx);
            }
        }
        self.prune_terminals();
        self.drop_hidden(cx);
        cx.notify();
    }

    pub(super) fn remove_file_surface(&mut self, owner: &Key, cx: &mut Context<Self>) {
        let surface = Surface::File {
            owner: owner.clone(),
        };
        let focused = self.workbench.focused.as_ref() == Some(&surface);
        self.workbench.remove(&surface);
        if focused {
            let conversation = Surface::Session(owner.clone());
            if self
                .workbench
                .columns
                .iter()
                .any(|c| c.tabs.contains(&conversation))
            {
                self.workbench.focus(&conversation);
            }
            self.selected = None;
            self.session = None;
            if let Some(next) = self.workbench.focused.clone() {
                self.activate_surface(&next, cx);
                self.focus_composer(cx);
            }
        }
        self.drop_hidden(cx);
        cx.notify();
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
        self.tab_reveal = Some(Surface::Session(key.clone()));
    }

    fn reveal_tab(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.tab_reveal.take() else {
            return;
        };
        if self.workbench.focused.as_ref() == Some(&key)
            && let Some(index) = self
                .workbench
                .local_tabs()
                .iter()
                .position(|tab| tab == &key)
            && let Some(strip) = self.tab_view.clone()
        {
            strip.read(cx).scroll.scroll_to_item(index);
            // notifying during prepaint cannot schedule the next display frame.
            cx.defer(move |cx| strip.update(cx, |_, cx| cx.notify()));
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
        if requested.is_some() {
            self.tab_reveal = None;
        }
        if let Some(view) = self.peer_tab_views.get(&id).cloned() {
            view.read(cx).scroll.scroll_to_item(index);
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
            .workbench
            .focused
            .as_ref()
            .and_then(|key| tabs.iter().position(|tab| tab == key));
        let index = match (current, direction) {
            (Some(index), _) => direction.wrapped(index, tabs.len()),
            (None, Direction::Previous) => tabs.len() - 1,
            (None, Direction::Next) => 0,
        };
        let key = tabs[index].clone();
        self.activate_surface(&key, cx);
        self.focus_selected_composer();
    }

    /// Asks the box of the session now selected to take the keys.
    pub(super) fn focus_selected_composer(&mut self) {
        self.composer_focus = self.session.as_ref().map(ev_gui::Entity::entity_id);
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
        let changes = Surface::Changes { owner: key.clone() };
        let closes_selection = self.workbench.focused_session() == Some(key)
            || self.workbench.focused.as_ref() == Some(&changes);
        // a session's Changes tab closes with it, before it can be picked
        // as the neighbour that takes the focus.
        if let Some(view) = self.retained.get(key) {
            view.update(cx, crate::session::SessionView::close_changes);
        }
        self.workbench.remove(&changes);
        let surface = Surface::from(key);
        let neighbour = self.workbench.columns.iter().find_map(|column| {
            let position = column.tabs.iter().position(|tab| *tab == surface)?;
            column
                .tabs
                .get(position + 1)
                .or_else(|| position.checked_sub(1).and_then(|i| column.tabs.get(i)))
                .cloned()
        });
        self.tabs.remove(index);
        self.workbench.remove(key);
        self.tab_used.retain(|used| used != key);
        if closes_selection {
            self.selected = None;
            self.session = None;
            self.composer_focus = None;
            self.without_visits(|root| {
                if let Some(neighbour) = neighbour {
                    root.activate_surface(&neighbour, cx);
                } else if let Some(visible) =
                    root.workbench.columns.iter().find_map(|c| c.active.clone())
                {
                    root.activate_surface(&visible, cx);
                } else {
                    root.select_neighbour(index, cx);
                }
                root.focus_composer(cx);
            });
        }
        // hidden local work still participates in quit and deletion safeguards.
        self.drop_hidden(cx);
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
        if !self.settings.visible
            && (self.close_focused_surface(cx) || self.close_composer_draft(cx))
        {
            return;
        }
        if let Some(key) = self.selected.clone() {
            self.close_tab_by_reader(&key, cx);
            // the tab that takes its place takes the keys too.
            self.focus_composer(cx);
        }
    }

    fn close_focused_surface(&mut self, cx: &mut Context<Self>) -> bool {
        if self.page.is_none()
            && let Some(surface) = self.workbench.focused.clone()
            && !matches!(surface, Surface::Session(_))
        {
            self.close_surface(&surface, cx);
            return true;
        }
        false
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
        self.activate_surface(&key, cx);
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
            self.clear_page();
            // a page replaced the conversation used last: it comes back.
            if let Some(key) = self.tab_used.last().cloned() {
                self.without_visits(|root| root.select_tab(&key, cx));
            }
        } else if let Some(session) = &self.session {
            session.update(cx, crate::session::SessionView::close_overlay);
        }
        self.focus_composer(cx);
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

/// The name tests find a tab by.
fn tab_selector(surface: &Surface, index: usize, peer: bool) -> String {
    let key = &surface.owner().1;
    match surface {
        Surface::File { .. } => format!("file-tab-{key}"),
        Surface::Terminal { .. } => format!("terminal-tab-{key}"),
        Surface::Changes { .. } => format!("changes-tab-{key}"),
        Surface::Session(_) if peer => format!("peer-tab-{key}"),
        Surface::Session(_) => format!("conversation-tab-{index}"),
    }
}

/// A Changes tab names its session, so two sessions' tabs differ.
fn changes_title(session: &str) -> String {
    format!("Changes: {session}")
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

#[derive(Clone)]
struct TabPreview {
    title: String,
    file: Option<crate::session::FileTab>,
    mark: crate::attention::Mark,
}

impl Render for TabPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .debug_selector(|| "pane-tab-preview".into())
            .flex()
            .items_center()
            .w(px(TAB))
            .h(px(theme::TABS))
            .px_2()
            .gap_1()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::ground())
            .shadow_md()
            .text_size(px(12.))
            .text_color(theme::text())
            .when(self.mark != crate::attention::Mark::Quiet, |tab| {
                tab.child(crate::attention::dot(self.mark))
            })
            .child(tab_label(self.title.clone(), self.file.clone()))
    }
}

fn tab_hint(title: &str, key: &Key, file: Option<&crate::session::FileTab>) -> String {
    file.map_or_else(
        || format!("{} ({})", title, key.0),
        |file| {
            format!(
                "{}\non {} / {}",
                file.absolute_path.as_deref().unwrap_or(&file.path),
                file.machine,
                file.session
            )
        },
    )
}

/// The last part of a path, which is what a file's tab is called.
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn tab_label(title: String, file: Option<crate::session::FileTab>) -> ev_gui::Div {
    if let Some(file) = file {
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap_1()
            .child(icons::icon(Icon::FileText, 12., theme::muted()))
            .child(
                div()
                    .debug_selector(|| "file-name".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(theme::text())
                    .child(file_name(&file.path).to_owned()),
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

impl Root {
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
}

#[cfg(test)]
mod changes_tests;
#[cfg(test)]
mod tests;
