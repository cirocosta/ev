//! The window's frame: the sidebar and the main pane as cached views (a
//! session view caches its own parts), the sidebar's resizable edge,
//! and the layers drawn over them.

use ev_gui::{
    AnyElement, AnyView, Context, DragMoveEvent, Entity, IntoElement, ParentElement, Render,
    StyleRefinement, Styled, Subscription, WeakEntity, Window, div, prelude::*, px,
};

use super::workbench::Direction;
use super::{NextTab, PreviousTab, Root};
use crate::theme;

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::frame_start();
        let _trace = crate::perf::span(c"root");
        theme::set_appearance(window.appearance());
        if self.settings.visible
            || self.page.is_some()
            || self.connection.is_some()
            || self.deletion.is_some()
            || self.archive_review_visible(cx)
            || !matches!(self.palette, super::palette::State::Closed)
        {
            self.dismiss_file_path_menu(window, cx);
        }
        self.prepare_overlays(window, cx);
        self.sync_session_focus(window, cx);
        let main = self.conversation_pane(window, cx);
        let recovery = self.recovery_panel(window, cx);
        let width = crate::layout::Panes::sidebar_width(cx);
        let mut style = StyleRefinement::default();
        style.size.width = Some(px(width).into());
        style.size.height = Some(ev_gui::relative(1.).into());
        style.flex_shrink = Some(0.);
        let sidebar = AnyView::from(self.sidebar_view.clone()).cached(style);
        let menu = self.menu(cx);
        let file_path_menu = self.file_path_menu(window, cx);
        let deletion = self.delete_dialog(cx);
        let context = self.question_context(cx).map(crate::question::ContextPanel);
        let bell = crate::notify::center::bell_bounds(width);
        self.show_meter(cx);
        // intercepted recorder strokes still enter raw dispatch with propagation stopped.
        let frame = div().capture_key_down(cx.listener(Self::settings_recorded_key));
        self.frame_actions(frame, cx)
            .track_focus(&self.focus)
            .when(self.deletion.is_some(), |frame| {
                frame.capture_key_down(cx.listener(Self::delete_key))
            })
            .on_action(cx.listener(|_, _: &crate::Quit, _, cx| {
                // the centralized guard updates Root, after this listener releases it.
                cx.defer(crate::settings::quit);
            }))
            .on_action(cx.listener(Self::find_feed))
            .on_key_down(cx.listener(Self::page_escape))
            .when(!self.workbench.columns.is_empty(), |frame| {
                frame
                    .on_action(
                        cx.listener(|root, _: &NextTab, _, cx| root.cycle_tab(Direction::Next, cx)),
                    )
                    .on_action(cx.listener(|root, _: &PreviousTab, _, cx| {
                        root.cycle_tab(Direction::Previous, cx);
                    }))
            })
            .on_drag_move(|e: &DragMoveEvent<SidebarEdge>, _, cx| {
                let width = f32::from(e.event.position.x - e.bounds.left());
                crate::layout::Panes::drag_sidebar_to(width, e.drag(cx).from, cx);
            })
            .on_drop(|_: &SidebarEdge, _, cx| crate::layout::Panes::save(cx))
            .size_full()
            .flex()
            .bg(theme::ground())
            .text_color(theme::text())
            .font_family(theme::SANS)
            .text_base()
            .when(crate::perf::tracing(), |root| root.child(phase_mark(true)))
            .when(width > 0., |frame| frame.child(sidebar))
            .child(main)
            .child(crate::cards::resize_edge(
                "sidebar-edge",
                width - 3.,
                SidebarEdge {
                    from: crate::layout::Panes::of(cx).sidebar,
                },
                crate::layout::Panes::reset_sidebar,
            ))
            .when(width > 0., |frame| frame.child(self.halos.clone()))
            .children(self.voice.as_ref().map(|hub| hub.read(cx).meter.clone()))
            .when(width > 0., |frame| {
                frame.child(
                    div()
                        .absolute()
                        .left(bell.origin.x)
                        .top(bell.origin.y)
                        .child(overlay(self.bell.clone().into(), false)),
                )
            })
            .child(sidebar_toggle(width))
            .child(overlay(self.toasts.clone().into(), true))
            .child(overlay(self.center.clone().into(), true))
            .children(context)
            .children(menu)
            .children(file_path_menu)
            .children(deletion)
            .children(recovery)
            .children(self.palette_overlay())
            .children(self.connection_overlay(cx))
            .when(crate::perf::tracing(), |root| root.child(phase_mark(false)))
    }
}

impl Root {
    fn frame_actions(&self, frame: ev_gui::Div, cx: &mut Context<Self>) -> ev_gui::Div {
        let frame = frame.when(!self.archive_review_visible(cx), |frame| {
            Self::session_actions(frame, cx)
        });
        let frame = self.connection_actions(frame, cx);
        self.recovery_actions(frame, cx)
    }

    fn recovery_actions(&self, frame: ev_gui::Div, cx: &mut Context<Self>) -> ev_gui::Div {
        if !self.recovery_open() {
            return frame;
        }
        macro_rules! capture {
            ($frame:expr; $($action:ty),+ $(,)?) => {
                $frame$(.capture_action(|_: &$action, _, cx| cx.stop_propagation()))+
            };
        }
        let frame = frame.capture_key_down(cx.listener(Self::recovery_key));
        capture!(frame;
            crate::editor::Send, crate::editor::Queue, crate::editor::Interrupt,
            crate::file_editor::Save, crate::settings::OpenSettings,
            crate::layout::ToggleInspector, crate::layout::ToggleSidebar,
            super::NewSession, super::NewDirectorySession, super::CloseTab,
            super::ReopenClosedTab, super::NextTab, super::PreviousTab,
            super::SelectTab1, super::SelectTab2, super::SelectTab3, super::SelectTab4,
            super::SelectTab5, super::SelectTab6, super::SelectTab7, super::SelectTab8,
            super::SelectLastTab, super::Back, super::Forward, super::Home, super::FocusComposer,
            super::TogglePalette, super::OpenFilePicker, super::NextNeedingYou,
            super::MoveBeside, super::MoveTabLeft, super::MoveTabRight,
            super::MoveTabToNextColumn, super::MoveTabToPreviousColumn,
            super::CloseColumn, super::CollapseAuxiliary, super::SwapCompanion,
            super::PromoteSurface, super::WidenPane, super::NarrowPane,
            super::FocusNextPane, super::FocusPreviousPane,
            crate::session::ToggleChanges, crate::session::OpenExplorer,
            crate::session::FindFeed, crate::voice::ToggleVoice,
            crate::session::ToggleFilePreview,
        )
    }

    fn session_actions(frame: ev_gui::Div, cx: &mut Context<Self>) -> ev_gui::Div {
        frame
            // the session view takes it while it holds the focus.
            .on_action(
                cx.listener(|root, _: &crate::session::ToggleChanges, window, cx| {
                    if root.settings.visible {
                        return;
                    }
                    if let Some(super::workbench::Surface::File { owner }) =
                        root.workbench.focused.clone()
                    {
                        root.activate_surface(&super::workbench::Surface::Session(owner), cx);
                    }
                    if let Some(session) = &root.session {
                        session.update(cx, |v, cx| v.toggle_changes(window, cx));
                    }
                }),
            )
            .on_action(
                cx.listener(|root, _: &crate::session::OpenExplorer, window, cx| {
                    if let Some(session) = root
                        .session
                        .as_ref()
                        .filter(|_| root.page.is_none() && !root.settings.visible)
                    {
                        session.update(cx, |v, cx| v.toggle_explorer(window, cx));
                    }
                }),
            )
            .on_action(
                cx.listener(|root, _: &crate::session::ToggleFilePreview, _, cx| {
                    if let Some(session) = root
                        .session
                        .as_ref()
                        .filter(|_| root.page.is_none() && !root.settings.visible)
                    {
                        session.update(cx, crate::session::SessionView::toggle_file_preview);
                    }
                }),
            )
            .on_action(cx.listener(|root, _: &crate::voice::ToggleVoice, _, cx| {
                if let Some(session) = root
                    .session
                    .as_ref()
                    .filter(|_| root.page.is_none() && !root.settings.visible)
                {
                    session.update(cx, crate::session::SessionView::toggle_voice);
                }
            }))
    }

    fn find_feed(
        &mut self,
        action: &crate::session::FindFeed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.page.is_some()
            || self.settings.visible
            || self.connection.is_some()
            || self.archive_review_visible(cx)
        {
            return;
        }
        if let Some(session) = &self.session {
            session.update(cx, |view, cx| view.find_feed(action, window, cx));
        }
    }

    fn connection_actions(&self, frame: ev_gui::Div, cx: &mut Context<Self>) -> ev_gui::Div {
        if self.connection.is_none() && self.connection_selection.is_none() {
            return frame;
        }
        let frame = frame.when(self.connection.is_none(), |frame| {
            frame
                .capture_key_down(cx.listener(|root, _, _, _| {
                    root.connection_selection = None;
                }))
                .capture_any_mouse_down(cx.listener(|root, _, _, _| {
                    root.connection_selection = None;
                }))
        });
        macro_rules! capture {
            ($frame:expr; $($action:ty),+ $(,)?) => {
                $frame$(.capture_action(cx.listener(|root, _: &$action, _, cx| {
                    if root.connection.is_none() {
                        root.connection_selection = None;
                        cx.propagate();
                    } else {
                        cx.stop_propagation();
                    }
                })))+
            };
        }
        capture!(frame;
            crate::settings::OpenSettings,
            super::NewSession, super::NewDirectorySession, super::CloseTab,
            super::ReopenClosedTab, super::NextTab, super::PreviousTab,
            super::SelectTab1, super::SelectTab2, super::SelectTab3, super::SelectTab4,
            super::SelectTab5, super::SelectTab6, super::SelectTab7, super::SelectTab8,
            super::SelectLastTab, super::Back, super::Forward, super::Home, super::FocusComposer,
            super::TogglePalette, super::OpenFilePicker, super::NextNeedingYou,
            crate::session::ToggleChanges, crate::session::OpenExplorer,
            crate::session::FindFeed, crate::voice::ToggleVoice,
            crate::session::ToggleFilePreview,
        )
    }

    fn prepare_overlays(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_settings(window, cx);
        if let Some(scan) = self.connection_wanted.take() {
            self.open_connection(scan, window, cx);
        }
        if let Some(focus) = self.connection_return.take() {
            window.focus(&focus);
        }
        // a modal keeps focus until its explicit action or dismissal.
        self.open_wanted_palette(window, cx);
        self.prepare_recovery(window, cx);
        if self.deletion.is_none()
            && !self.archive_review_visible(cx)
            && !self.palette.is_open()
            && self.connection.is_none()
        {
            self.focus_pending_composer(window, cx);
        }
    }

    fn conversation_pane(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.archive_review_visible(cx) {
            return main_pane(self.archive_review.clone().unwrap().into_any_element())
                // pass a definite width to the review before measuring wrapped text.
                .flex()
                .flex_col()
                .h_full()
                .into_any_element();
        }
        self.conversation_content(window, cx)
    }

    fn conversation_content(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if self.persistence.loading() {
            return div()
                .flex_1()
                .h_full()
                .p_6()
                .child("Restoring workbench...")
                .into_any_element();
        }
        if !self.settings.visible && self.page.is_none() && !self.workbench.columns.is_empty() {
            return self.workbench_pane(window, cx);
        }
        main_pane(self.main_view()).h_full().into_any_element()
    }

    fn main_view(&self) -> AnyElement {
        if self.settings.visible
            && let Some(view) = &self.settings.view
        {
            return cached(view.clone().into());
        }
        let view = match (&self.page, &self.session) {
            (Some(page), _) => Some(cached(page.view())),
            // ev-gui draws every view under a cached view that draws again,
            // so a session view cached here would draw its cached parts
            // on each key typed in its box.
            (None, Some(session)) => Some(AnyView::from(session.clone()).into_any_element()),
            (None, None) => None,
        };
        #[cfg(test)]
        let view = view.or_else(|| self.probe.clone().map(cached));
        view.unwrap_or_else(|| cached(self.empty_view.clone().into()))
    }

    /// Esc on a page that does not take it itself, such as a machine or
    /// the project catalog, closes it.
    fn page_escape(
        &mut self,
        event: &ev_gui::KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keys = &event.keystroke;
        if self.connection.is_some() {
            return;
        }
        let editing_draft = match &self.page {
            Some(super::Page::Starting(view)) => view.read(cx).editing_draft(cx),
            Some(super::Page::NewSession(view)) => view.read(cx).editing_draft(cx),
            _ => false,
        };
        if editing_draft {
            return;
        }
        if keys.key == "escape"
            && !keys.modifiers.modified()
            && self.page.is_some()
            && !self.settings.visible
        {
            self.dismiss_page(cx);
            cx.stop_propagation();
        }
    }

    /// Focuses the box a setup asked for, if its view still shows: a
    /// setup that finished out of sight takes no focus.
    pub(super) fn focus_pending_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.visible || self.persistence.loading() || self.recovery_open() {
            return;
        }
        let Some(target) = self.composer_focus.take() else {
            return;
        };
        match (&self.page, &self.session) {
            (Some(super::Page::Starting(view)), _) if view.entity_id() == target => {
                view.update(cx, |view, cx| view.focus(window, cx));
            }
            (None, Some(view)) if view.entity_id() == target => {
                view.read(cx).focus_box(window, cx);
            }
            _ => {}
        }
    }

    /// Lets the voice's meter draw only while the window shows the
    /// session the voice is on, or the session that dictates, which shows
    /// the microphone alone.
    fn show_meter(&self, cx: &Context<Self>) {
        let Some(hub) = &self.voice else { return };
        let voice = hub.read(cx);
        let dictating = !self.settings.visible
            && self.page.is_none()
            && self
                .session
                .as_ref()
                .is_some_and(|session| session.read(cx).dictating());
        let shown = !self.settings.visible
            && (dictating
                || self.page.is_none()
                    && voice.state.attached()
                    && self
                        .selected
                        .as_ref()
                        .is_some_and(|(_, id)| *id == voice.state.session));
        let meter = voice.meter.read(cx);
        meter.visible.set(shown);
        meter.single.set(dictating);
    }
}

/// An empty element that marks a traced frame's phases: drawn first,
/// it starts the prepaint and the paint; drawn last, it ends them and
/// the frame.
fn phase_mark(first: bool) -> impl IntoElement {
    let (prepaint, paint): (fn(), fn()) = if first {
        (crate::perf::prepaint_start, crate::perf::paint_start)
    } else {
        (crate::perf::prepaint_end, crate::perf::frame_end)
    };
    ev_gui::canvas(move |_, _, _| prepaint(), move |_, (), _, _| paint())
        .absolute()
        .size_0()
}

/// `view` cached at the size the main pane gives it: it redraws only
/// when it changes, not on each frame of the sidebar's dots.
fn cached(view: AnyView) -> AnyElement {
    let mut style = StyleRefinement::default();
    style.size.width = Some(ev_gui::relative(1.).into());
    style.size.height = Some(ev_gui::relative(1.).into());
    view.cached(style).into_any_element()
}

/// The pane beside the sidebar. Each page's top bar leaves room for the
/// window's controls itself while the sidebar is hidden.
pub(super) fn main_pane(view: AnyElement) -> ev_gui::Div {
    div()
        .debug_selector(|| "main-page".into())
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(view)
}

/// Stays reachable even when the sidebar takes no space.
fn sidebar_toggle(width: f32) -> impl IntoElement {
    let open = width > 0.;
    crate::cards::panel_toggle("sidebar-toggle", crate::icons::Icon::PanelLeft, open)
        .debug_selector(|| "sidebar-toggle".into())
        .absolute()
        // the native traffic lights start at x=16; leave their cluster
        // and its trailing gap clear even when no sidebar is drawn.
        .left(px(if open { width - 72. } else { 80. }))
        .top(px((theme::BAR - 21.) / 2.))
        .on_click(|_, _, cx| {
            crate::layout::Panes::toggle_sidebar(cx);
            crate::layout::Panes::save(cx);
        })
}

/// What a drag of the sidebar's edge carries; it draws nothing under the
/// pointer.
#[derive(Clone)]
struct SidebarEdge {
    from: f32,
}

impl Render for SidebarEdge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ev_gui::Empty
    }
}

/// A view drawn over the window that draws again only when it changes,
/// not on each frame of the root, such as the halos': the bell at its
/// own size, or a layer over the whole window.
fn overlay(view: AnyView, cover: bool) -> AnyElement {
    let mut layer = if cover {
        div().absolute().inset_0()
    } else {
        div().size(px(crate::notify::center::BELL))
    };
    let style = layer.style().clone();
    view.cached(style).into_any_element()
}

/// A part of the window as a view of its own, drawn by the root, such as
/// the sidebar: a frame of the halos or of the session reuses it, and it
/// draws again only when the root changes.
pub(super) struct Part {
    root: WeakEntity<Root>,
    draw: fn(&mut Root, &mut Context<Root>) -> AnyElement,
    /// How many times it drew, for tests.
    pub(super) renders: usize,
    _root: Subscription,
}

impl Part {
    pub(super) fn new(
        root: &Entity<Root>,
        draw: fn(&mut Root, &mut Context<Root>) -> AnyElement,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            root: root.downgrade(),
            draw,
            renders: 0,
            _root: cx.observe(root, |_, _, cx| cx.notify()),
        }
    }
}

impl Render for Part {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.root
            .update(cx, self.draw)
            .unwrap_or_else(|_| div().into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::root::workbench::Surface;

    #[ev_gui::test]
    fn readonly_paragraph_reserves_wrapped_height_before_notice(cx: &mut ev_gui::TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (_, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(super::super::fixture::at(1)),
                cx,
            );
            root.archive_review = Some(cx.new(|cx| {
                let approved = ev_client::ArchiveReview {
                    summary: "The terminal tool-row alignment fix uses shared disclosure and icon columns, keeps status and menu controls fixed, and adds regression coverage for narrow layouts and long commands. Tests and strict Clippy passed; PR #512 was merged with rebase into main, and a confirming screenshot was captured and shared.".into(),
                    ..Default::default()
                };
                let mut review = crate::archive_review::Review::new(
                    "Fix tool-row alignment", "Draft", Some(approved), 3, cx,
                );
                review.error = Some("Cleanup failed".into());
                review.completed = (0..2).map(|i| ("local".into(), format!("{i:032x}"))).collect();
                review
            }));
            root
        });
        cx.update(|_, cx| crate::layout::Panes::drag_sidebar_to(0., 0., cx));
        for width in [1100., 1600., 2400., 810., 500., 360.] {
            cx.simulate_resize(ev_gui::size(px(width), px(900.)));
            cx.update(|window, cx| window.draw(cx).clear());
            let summary = cx.debug_bounds("archive-summary").unwrap();
            let notice = cx.debug_bounds("archive-notice").unwrap();
            assert!(
                summary.size.height >= px(66.),
                "paragraph must reserve at least three wrapped lines at {width}: {summary:?}"
            );
            assert!(summary.bottom() <= notice.top());
        }
        // the normal frame also leaves a narrower review beside the sidebar.
        cx.update(|_, cx| crate::layout::Panes::drag_sidebar_to(280., 280., cx));
        cx.simulate_resize(ev_gui::size(px(1100.), px(900.)));
        cx.update(|window, cx| window.draw(cx).clear());
        let summary = cx.debug_bounds("archive-summary").unwrap();
        let notice = cx.debug_bounds("archive-notice").unwrap();
        assert!(summary.size.height >= px(66.));
        assert!(summary.bottom() <= notice.top());
    }

    #[ev_gui::test]
    fn archive_review_does_not_route_shortcuts_to_hidden_session(cx: &mut ev_gui::TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let key = ("mac".into(), format!("{:032x}", 5));
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(super::super::fixture::at(1)),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(std::iter::once(
                super::super::fixture::session(5),
            )));
            root.select_tab(&key, cx);
            root.begin_archive_review(&key, cx);
            root
        });
        cx.update(|_, cx| crate::shortcuts::init(cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                root.find_feed(&crate::session::FindFeed, window, cx);
            });
        });
        let inspector = cx.update(|_, cx| crate::layout::Panes::of(cx).inspector_open);
        for key in ["cmd-f", "cmd-shift-c", "cmd-e"] {
            cx.simulate_keystrokes(key);
            cx.update(|_, cx| {
                assert!(
                    !root
                        .read(cx)
                        .session
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .composer_hidden(),
                    "{key} must not open a hidden session surface"
                );
                assert_eq!(crate::layout::Panes::of(cx).inspector_open, inspector);
            });
        }
    }

    #[ev_gui::test]
    fn command_brackets_select_adjacent_tabs_and_wrap(cx: &mut ev_gui::TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let keys: Vec<super::super::Key> = (5..8)
            .map(|id| ("mac".into(), format!("{id:032x}")))
            .collect();
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(super::super::fixture::at(150)),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(
                (5..8).map(super::super::fixture::session),
            ));
            for key in &keys {
                root.select_tab(key, cx);
            }
            root.select_tab(&keys[1], cx);
            root
        });
        cx.update(|_, cx| crate::shortcuts::init(cx));
        cx.run_until_parked();
        for composer in [false, true] {
            for (key, index) in [
                ("cmd-shift-]", 2),
                ("cmd-shift-]", 0),
                ("cmd-shift-[", 2),
                ("cmd-shift-[", 1),
                // native macOS events carry the shifted punctuation.
                ("cmd-}", 2),
                ("cmd-}", 0),
                ("cmd-{", 2),
                ("cmd-{", 1),
                ("ctrl-tab", 1),
                ("ctrl-shift-tab", 1),
            ] {
                cx.update(|window, cx| {
                    let root = root.read(cx);
                    if composer {
                        root.session
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .focus_box(window, cx);
                    } else {
                        window.focus(&root.focus);
                    }
                });
                cx.simulate_keystrokes(key);
                root.read_with(cx, |root, _| {
                    assert_eq!(root.selected.as_ref(), Some(&keys[index]), "{key}");
                });
            }
        }
    }

    #[ev_gui::test]
    fn command_brackets_cross_panes_in_visual_tab_order(cx: &mut ev_gui::TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let keys: Vec<super::super::Key> = (5..9)
            .map(|id| ("mac".into(), format!("{id:032x}")))
            .collect();
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(super::super::fixture::at(150)),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(
                (5..9).map(super::super::fixture::session),
            ));
            for key in &keys {
                root.select_tab(key, cx);
            }
            root.workbench.beside(&keys[1]);
            let right = root.workbench.columns[1].id;
            root.workbench.place_in_column(&keys[3], right);
            root.select_tab(&keys[0], cx);
            root
        });
        cx.update(|_, cx| crate::shortcuts::init(cx));
        cx.run_until_parked();
        let membership = root.read_with(cx, |root, _| {
            root.workbench
                .columns
                .iter()
                .map(|column| column.tabs.clone())
                .collect::<Vec<_>>()
        });
        let tab = |index: usize| Surface::Session(keys[index].clone());
        assert_eq!(membership, [vec![tab(0), tab(2)], vec![tab(1), tab(3)]]);
        for composer in [false, true] {
            for (key, indices) in [
                ("cmd-shift-]", [2, 1, 3, 0]),
                ("cmd-shift-[", [3, 1, 2, 0]),
                ("cmd-}", [2, 1, 3, 0]),
                ("cmd-{", [3, 1, 2, 0]),
            ] {
                for index in indices {
                    cx.update(|window, cx| {
                        let root = root.read(cx);
                        if composer {
                            root.session
                                .as_ref()
                                .unwrap()
                                .read(cx)
                                .focus_box(window, cx);
                        } else {
                            window.focus(&root.focus);
                        }
                    });
                    cx.simulate_keystrokes(key);
                    cx.run_until_parked();
                    cx.update(|window, cx| {
                        window.draw(cx).clear();
                        let root = root.read(cx);
                        assert!(
                            root.session
                                .as_ref()
                                .unwrap()
                                .read(cx)
                                .box_focused(window, cx)
                        );
                    });
                    root.read_with(cx, |root, _| {
                        let surface = Surface::Session(keys[index].clone());
                        assert_eq!(root.selected.as_ref(), Some(&keys[index]), "{key}");
                        let column = root
                            .workbench
                            .columns
                            .iter()
                            .find(|column| column.tabs.contains(&surface))
                            .unwrap();
                        assert_eq!(
                            [root.workbench.focused.as_ref(), column.active.as_ref()],
                            [Some(&surface); 2]
                        );
                        assert_eq!(
                            root.workbench
                                .columns
                                .iter()
                                .map(|column| column.tabs.clone())
                                .collect::<Vec<_>>(),
                            membership
                        );
                    });
                }
            }
        }
    }

    #[ev_gui::test]
    fn independent_file_only_tabs_cycle_from_root_and_editor(cx: &mut ev_gui::TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let keys: Vec<super::super::Key> = (5..7)
            .map(|id| ("mac".into(), format!("{id:032x}")))
            .collect();
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(super::super::fixture::at(150)),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(
                (5..7).map(super::super::fixture::session),
            ));
            for key in &keys {
                root.select_tab(key, cx);
                root.session.as_ref().unwrap().update(cx, |view, cx| {
                    view.show_file("a.rs", "retained file".into(), cx);
                });
            }
            root
        });
        cx.update(|_, cx| crate::shortcuts::init(cx));
        cx.run_until_parked();
        let file = |index: usize| Surface::File {
            owner: keys[index].clone(),
        };
        root.update(cx, |root, cx| {
            for key in &keys {
                root.close_tab(key, cx);
            }
            root.activate_surface(&file(0), cx);
        });
        cx.run_until_parked();
        let membership = root.read_with(cx, |root, _| {
            assert_eq!(root.tabs, [] as [super::super::Key; 0]);
            root.workbench.columns.clone()
        });
        for editor in [false, true] {
            for (key, index) in [
                ("cmd-shift-]", 1),
                ("cmd-shift-]", 0),
                ("cmd-shift-[", 1),
                ("cmd-shift-[", 0),
                ("cmd-}", 1),
                ("cmd-{", 0),
                // control-tab is not a tab-cycling binding.
                ("ctrl-tab", 0),
                ("ctrl-shift-tab", 0),
            ] {
                cx.update(|window, cx| {
                    let root = root.read(cx);
                    if editor {
                        root.session
                            .as_ref()
                            .unwrap()
                            .read(cx)
                            .focus_box(window, cx);
                    } else {
                        window.focus(&root.focus);
                    }
                });
                cx.simulate_keystrokes(key);
                cx.run_until_parked();
                root.read_with(cx, |root, _| {
                    assert_eq!(root.tabs, [] as [super::super::Key; 0]);
                    assert_eq!(root.workbench.focused, Some(file(index)), "{key}");
                    assert_eq!(
                        root.workbench
                            .columns
                            .iter()
                            .map(|c| (&c.id, &c.tabs))
                            .collect::<Vec<_>>(),
                        membership
                            .iter()
                            .map(|c| (&c.id, &c.tabs))
                            .collect::<Vec<_>>()
                    );
                });
            }
        }
    }

    #[ev_gui::test]
    fn files_shortcut_dispatches_from_root_focus(cx: &mut ev_gui::TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(super::super::fixture::at(150)),
                cx,
            );
            root.machines = Ok(super::super::fixture::listing(std::iter::once(
                super::super::fixture::session(5),
            )));
            root.select_tab(&("mac".into(), format!("{:032x}", 5)), cx);
            root
        });
        cx.update(|_, cx| {
            crate::shortcuts::init(cx);
            crate::layout::Panes::toggle(cx);
        });
        cx.run_until_parked();
        for open in [true, false, true] {
            cx.update(|window, cx| window.focus(&root.read(cx).focus));
            cx.simulate_keystrokes("cmd-e");
            cx.update(|_, cx| assert_eq!(crate::layout::Panes::of(cx).inspector_open, open));
        }
    }

    #[ev_gui::test]
    fn pane_shortcuts_dispatch_with_real_root_focus(cx: &mut ev_gui::TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|window, cx| {
            let root = Root::with_feed(
                None,
                rx,
                crate::attention::Seen::new(super::super::fixture::at(150)),
                cx,
            );
            window.focus(&root.focus);
            root
        });
        cx.update(|_, cx| {
            crate::layout::init(cx);
            crate::shortcuts::init(cx);
            crate::layout::Panes::drag_sidebar_to(350., 272., cx);
            crate::layout::Panes::drag_to(410., 1000., 280., cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| assert!(root.read(cx).focus.is_focused(window)));
        for open in [false, true, false, true] {
            cx.simulate_keystrokes("cmd-b cmd-r");
            cx.update(|_, cx| {
                assert_eq!(
                    crate::layout::Panes::sidebar_width(cx),
                    if open { 350. } else { 0. }
                );
                assert_eq!(
                    crate::layout::Panes::inspector_width(cx),
                    if open { 410. } else { 0. }
                );
            });
        }
    }
}
