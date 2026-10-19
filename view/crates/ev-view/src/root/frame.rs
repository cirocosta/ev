//! The window's frame: the sidebar and the main pane as cached views,
//! the sidebar's resizable edge, and the layers drawn over them.

use gpui::{
    AnyElement, AnyView, Context, DragMoveEvent, Entity, IntoElement, MouseButton, ParentElement,
    Render, StyleRefinement, Styled, Subscription, WeakEntity, Window, div, prelude::*, px,
};

use super::{NextNeedingYou, Root};
use crate::theme;

impl Render for Root {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::perf::frame_start();
        let _trace = crate::perf::span("root");
        theme::set_appearance(window.appearance());
        // the main view redraws only when it changes, not on each frame of
        // the sidebar's dots.
        let cached = |view: AnyView| {
            let mut style = StyleRefinement::default();
            style.size.width = Some(gpui::relative(1.).into());
            style.size.height = Some(gpui::relative(1.).into());
            view.cached(style)
        };
        let view: Option<AnyView> = match (&self.memory_page, &self.machine_page, &self.session) {
            (Some(page), _, _) => Some(page.clone().into()),
            (None, Some(page), _) => Some(page.clone().into()),
            (None, None, Some(session)) => Some(session.clone().into()),
            (None, None, None) => None,
        };
        #[cfg(test)]
        let view = view.or_else(|| self.probe.clone());
        let main = match view {
            Some(view) => div()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(cached(view))
                .into_any_element(),
            None => div()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(cached(AnyView::from(self.empty_view.clone())))
                .into_any_element(),
        };
        let width = crate::layout::Panes::sidebar_width(cx);
        let mut style = StyleRefinement::default();
        style.size.width = Some(px(width).into());
        style.size.height = Some(gpui::relative(1.).into());
        style.flex_shrink = Some(0.);
        let sidebar = AnyView::from(self.sidebar_view.clone()).cached(style);
        let menu = self.menu(cx);
        let placing = self.placing_menu(cx);
        let bell = crate::notify::center::bell_bounds(width);
        div()
            .track_focus(&self.focus)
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
            .child(sidebar_edge(width))
            .child(self.halos.clone())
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

/// What a drag of the sidebar's edge carries; it draws nothing under the
/// pointer.
struct SidebarEdge;

impl Render for SidebarEdge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// The strip along the sidebar's right edge, at `width`: dragged, it
/// resizes the sidebar, and a double click sets it back.
fn sidebar_edge(width: f32) -> impl IntoElement {
    div()
        .id("sidebar-edge")
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(width - 3.))
        .w(px(6.))
        .flex()
        .justify_center()
        .cursor_col_resize()
        .group("sidebar-edge")
        .on_mouse_down(MouseButton::Left, |e, _, cx| {
            cx.stop_propagation();
            if e.click_count == 2 {
                crate::layout::Panes::reset_sidebar(cx);
                crate::layout::Panes::save(cx);
            }
        })
        .on_drag(SidebarEdge, |_, _, _, cx| cx.new(|_| SidebarEdge))
        .child(
            div()
                .w(px(2.))
                .h_full()
                .group_hover("sidebar-edge", |b| b.bg(theme::border())),
        )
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
