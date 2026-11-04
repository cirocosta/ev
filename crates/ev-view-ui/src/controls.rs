//! Reusable controls without application navigation or session ownership.

use crate::{
    icons::{self, Icon},
    theme,
};
use ev_gui::{
    AnyElement, App, Bounds, Div, Element, ElementId, GlobalElementId, IntoElement, LayoutId,
    MouseButton, Pixels, Stateful, Window, div, prelude::*, px,
};

/// A row that clicks: it takes the press, so that a click never starts a
/// window drag in the bar above.
pub fn clickable(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// Moves focus on tab or shift-tab, and keeps the key from anything behind.
pub fn tab_navigation(
    event: &ev_gui::KeyDownEvent,
    window: &mut ev_gui::Window,
    cx: &mut ev_gui::App,
) {
    if event.keystroke.key == "tab" {
        if event.keystroke.modifiers.shift {
            window.focus_prev();
        } else {
            window.focus_next();
        }
        cx.stop_propagation();
    }
}

/// [`tab_navigation`], unless another modifier makes it a different shortcut.
pub fn plain_tab_navigation(
    event: &ev_gui::KeyDownEvent,
    window: &mut ev_gui::Window,
    cx: &mut ev_gui::App,
) {
    let modifiers = event.keystroke.modifiers;
    if !modifiers.platform && !modifiers.control && !modifiers.alt {
        tab_navigation(event, window, cx);
    }
}

/// matching controls for the window's left and right panels.
pub fn panel_toggle(id: &'static str, icon: Icon, open: bool) -> Stateful<Div> {
    let color = if open { theme::text() } else { theme::muted() };
    icon_button(id, icon, color).when(open, |button| button.bg(theme::selected()))
}

/// A quiet icon button, as the panel toggles draw it.
pub fn icon_button(id: &'static str, icon: Icon, color: ev_gui::Rgba) -> Stateful<Div> {
    clickable(id)
        .flex()
        .items_center()
        .justify_center()
        .px_2()
        .py_1()
        .rounded_md()
        .hover(|button| button.bg(theme::hover()))
        .child(icons::icon(icon, 13., color))
}

/// A small label that names a control on hover.
pub struct Tip(pub &'static str);

impl ev_gui::Render for Tip {
    fn render(
        &mut self,
        _: &mut ev_gui::Window,
        _: &mut ev_gui::Context<Self>,
    ) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_sm()
            .bg(theme::raised())
            .text_xs()
            .text_color(theme::text())
            .child(self.0)
    }
}

/// A strip that moves the window when dragged and zooms it on a double
/// click, as a title bar does.
pub fn drag_region(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .on_mouse_down(MouseButton::Left, |e, window, _| {
            if e.click_count == 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        })
}

/// A button of a page: dark and filled when `primary`, else outlined.
pub fn button(id: impl Into<ElementId>, primary: bool) -> Stateful<Div> {
    clickable(id)
        .h(px(30.))
        .px_3p5()
        .flex()
        .items_center()
        .gap_1p5()
        .rounded(px(8.))
        .text_size(px(13.))
        .font_weight(ev_gui::FontWeight::MEDIUM)
        .when(primary, |b| {
            b.bg(theme::text())
                .text_color(theme::ground())
                .hover(|b| b.opacity(0.9))
        })
        .when(!primary, |b| {
            b.border_1()
                .border_color(theme::border())
                .bg(theme::raised())
                .text_color(theme::text())
                .hover(|b| b.bg(theme::hover()))
        })
}

/// A link-colored text that acts in place, such as "Show all", with a
/// soft fill under the pointer.
pub fn link_button(id: impl Into<ElementId>) -> Stateful<Div> {
    clickable(id)
        .px_1()
        .rounded_sm()
        .text_color(theme::link())
        .hover(|b| b.bg(theme::hover()))
}

/// A row of a pane that clicks, `height` tall; its hover fill reaches
/// past the column on both sides, so its text lines up with the rows
/// around it.
pub fn row_button(id: impl Into<ElementId>, height: f32) -> Stateful<Div> {
    clickable(id)
        .flex()
        .items_center()
        .h(px(height))
        .px_2()
        .mx(px(-8.))
        .rounded_md()
        .hover(|b| b.bg(theme::hover()))
}

/// `child` as it is, with `hook` told its bounds before each prepaint.
pub fn on_prepaint<F: FnMut(Bounds<Pixels>, &mut Window, &mut App) + 'static>(
    child: AnyElement,
    hook: F,
) -> OnPrepaint<F> {
    OnPrepaint { child, hook }
}

/// What [`on_prepaint`] returns.
pub struct OnPrepaint<F> {
    child: AnyElement,
    hook: F,
}

impl<F: FnMut(Bounds<Pixels>, &mut Window, &mut App) + 'static> IntoElement for OnPrepaint<F> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<F: FnMut(Bounds<Pixels>, &mut Window, &mut App) + 'static> Element for OnPrepaint<F> {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        (self.hook)(bounds, window, cx);
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}
