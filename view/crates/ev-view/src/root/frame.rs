//! The window's frame: the sidebar and the main pane as cached views,
//! the sidebar's resizable edge, and the layers drawn over them.

use gpui::{
    AnyElement, AnyView, Context, DragMoveEvent, Entity, IntoElement, ParentElement, Render,
    StyleRefinement, Styled, Subscription, WeakEntity, Window, div, prelude::*, px,
};

use super::{NextNeedingYou, Root};
use crate::theme;

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::frame_start();
        let _trace = crate::perf::span("root");
        theme::set_appearance(window.appearance());
        self.focus_pending_composer(window, cx);
        // the main view redraws only when it changes, not on each frame of
        // the sidebar's dots.
        let cached = |view: AnyView| {
            let mut style = StyleRefinement::default();
            style.size.width = Some(gpui::relative(1.).into());
            style.size.height = Some(gpui::relative(1.).into());
            view.cached(style)
        };
        let view = match (&self.page, &self.session) {
            (Some(page), _) => Some(page.view()),
            (None, Some(session)) => Some(session.clone().into()),
            (None, None) => None,
        };
        #[cfg(test)]
        let view = view.or_else(|| self.probe.clone());
        let view = view.unwrap_or_else(|| self.empty_view.clone().into());
        let main = div().flex_1().min_w_0().h_full().child(cached(view));
        let width = crate::layout::Panes::sidebar_width(cx);
        let mut style = StyleRefinement::default();
        style.size.width = Some(px(width).into());
        style.size.height = Some(gpui::relative(1.).into());
        style.flex_shrink = Some(0.);
        let sidebar = AnyView::from(self.sidebar_view.clone()).cached(style);
        let menu = self.menu(cx);
        let placing = self.placing_menu(cx);
        let deletion = self.delete_dialog(cx);
        let bell = crate::notify::center::bell_bounds(width);
        self.show_meter(cx);
        div()
            .track_focus(&self.focus)
            .on_action(cx.listener(|root, _: &crate::Quit, _, cx| {
                if !root.keep_drafts(cx) {
                    // the settings window may hold unsaved edits too.
                    crate::settings::quit(cx);
                }
            }))
            .on_action(cx.listener(|root, _: &NextNeedingYou, _, cx| {
                root.next_needing_you(cx);
            }))
            // the session view takes it while it holds the focus.
            .on_action(
                cx.listener(|root, _: &crate::session::ToggleChanges, window, cx| {
                    if let Some(session) = &root.session {
                        session.update(cx, |v, cx| v.toggle_changes(window, cx));
                    }
                }),
            )
            .on_action(cx.listener(|root, _: &crate::voice::ToggleVoice, _, cx| {
                if let Some(session) = root.session.as_ref().filter(|_| root.page.is_none()) {
                    session.update(cx, crate::session::SessionView::toggle_voice);
                }
            }))
            .on_drag_move(|e: &DragMoveEvent<SidebarEdge>, _, cx| {
                let width = f32::from(e.event.position.x - e.bounds.left());
                crate::layout::Panes::drag_sidebar_to(width, cx);
            })
            .on_drop(|_: &SidebarEdge, _, cx| crate::layout::Panes::save(cx))
            .size_full()
            .flex()
            .bg(theme::ground())
            .text_color(theme::text())
            .font_family(theme::SANS)
            .text_base()
            .child(sidebar)
            .child(main)
            .child(crate::cards::resize_edge(
                "sidebar-edge",
                width - 3.,
                SidebarEdge,
                crate::layout::Panes::reset_sidebar,
            ))
            .child(self.halos.clone())
            .children(self.voice.as_ref().map(|hub| hub.read(cx).meter.clone()))
            .child(
                div()
                    .absolute()
                    .left(bell.origin.x)
                    .top(bell.origin.y)
                    .child(overlay(self.bell.clone().into(), false)),
            )
            .child(overlay(self.toasts.clone().into(), true))
            .child(overlay(self.center.clone().into(), true))
            .children(self.editing.as_ref().map(|e| e.editor.clone()))
            .children(menu)
            .children(placing)
            .children(deletion)
            .when(crate::perf::tracing(), |root| {
                // painted after everything else, so it ends the frame.
                root.child(
                    gpui::canvas(|_, _, _| {}, |_, (), _, _| crate::perf::frame_end())
                        .absolute()
                        .size_0(),
                )
            })
    }
}

impl Root {
    /// Focuses the box a setup asked for, if its view still shows: a
    /// setup that finished out of sight takes no focus.
    pub(super) fn focus_pending_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    /// session the voice is on.
    fn show_meter(&self, cx: &Context<Self>) {
        let Some(hub) = &self.voice else { return };
        let voice = hub.read(cx);
        let shown = self.page.is_none()
            && voice.state.attached()
            && self
                .selected
                .as_ref()
                .is_some_and(|(_, id)| *id == voice.state.session);
        voice.meter.read(cx).visible.set(shown);
    }
}

/// What a drag of the sidebar's edge carries; it draws nothing under the
/// pointer.
#[derive(Clone)]
struct SidebarEdge;

impl Render for SidebarEdge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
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
