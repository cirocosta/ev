use crate::{
    self as gpui, AppContext as _, Context, InteractiveElement as _, IntoElement, MouseExitEvent,
    ParentElement as _, PlatformWindow as _, Render, StatefulInteractiveElement as _, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, px,
};
use std::time::Duration;

struct Owner {
    left: f32,
    shown: bool,
    hoverable: bool,
    hidden: bool,
    clip_width: f32,
    wrap_on_resize: bool,
}

impl Default for Owner {
    fn default() -> Self {
        Self {
            left: 20.,
            shown: true,
            hoverable: false,
            hidden: false,
            clip_width: 500.,
            wrap_on_resize: false,
        }
    }
}

struct Tooltip;

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(80.)).h(px(30.))
    }
}

impl Render for Owner {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let left = if self.wrap_on_resize && window.viewport_size().width < px(600.) {
            200.
        } else {
            self.left
        };
        div()
            .w(px(self.clip_width))
            .h_full()
            .overflow_hidden()
            .children(self.shown.then(|| {
                let mut owner = div()
                    .id("owner")
                    .absolute()
                    .left(px(left))
                    .top(px(20.))
                    .w(px(100.))
                    .h(px(40.));
                if self.hidden {
                    owner = owner.invisible();
                }
                if self.hoverable {
                    owner.hoverable_tooltip(|_, cx| cx.new(|_| Tooltip).into())
                } else {
                    owner.tooltip(|_, cx| cx.new(|_| Tooltip).into())
                }
            }))
    }
}

fn visible(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.tooltip_bounds.is_some())
}

fn show(cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(point(px(40.), px(40.)), None, Default::default());
    cx.executor().advance_clock(Duration::from_millis(499));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(!visible(cx), "tooltip waits for its show delay");
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(visible(cx), "tooltip appeared after 500 ms");
}

#[gpui::test]
fn tooltip_follows_current_owner_bounds_without_mouse_input(cx: &mut TestAppContext) {
    let (owner, cx) = cx.add_window_view(|_, _| Owner::default());
    show(cx);
    owner.update(cx, |owner, cx| {
        owner.left = 25.;
        cx.notify();
    });
    cx.simulate_vsync();
    assert!(visible(cx), "current owner still contains the pointer");
    owner.update(cx, |owner, cx| {
        owner.left = 200.;
        cx.notify();
    });
    cx.simulate_vsync();
    assert!(
        !visible(cx),
        "relocated owner no longer contains the pointer"
    );
}

#[gpui::test]
fn tooltip_disappears_with_owner(cx: &mut TestAppContext) {
    let (owner, cx) = cx.add_window_view(|_, _| Owner::default());
    show(cx);
    owner.update(cx, |owner, cx| {
        owner.shown = false;
        cx.notify();
    });
    cx.simulate_vsync();
    assert!(!visible(cx));
}

#[gpui::test]
fn tooltip_disappears_when_owner_is_hidden(cx: &mut TestAppContext) {
    let (owner, cx) = cx.add_window_view(|_, _| Owner::default());
    show(cx);
    owner.update(cx, |owner, cx| {
        owner.hidden = true;
        cx.notify();
    });
    cx.simulate_vsync();
    assert!(!visible(cx));
}

#[gpui::test]
fn tooltip_disappears_when_owner_is_clipped(cx: &mut TestAppContext) {
    let (owner, cx) = cx.add_window_view(|_, _| Owner::default());
    show(cx);
    owner.update(cx, |owner, cx| {
        owner.clip_width = 10.;
        cx.notify();
    });
    cx.simulate_vsync();
    assert!(!visible(cx));
}

#[gpui::test]
fn hoverable_tooltip_keeps_body_hover_and_hide_delay(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Owner {
        hoverable: true,
        ..Default::default()
    });
    show(cx);
    let body = cx.update(|window, _| {
        let bounds = window.tooltip_bounds.as_ref().unwrap().bounds;
        point(bounds.center().x, bounds.bottom() - px(1.))
    });
    assert!(body.y > px(60.), "body hover is outside the owner");
    cx.simulate_mouse_move(body, None, Default::default());
    cx.update(|window, _| window.refresh());
    cx.simulate_vsync();
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(visible(cx), "hovering the tooltip body keeps it visible");
    cx.simulate_mouse_move(point(px(400.), px(400.)), None, Default::default());
    cx.update(|window, _| window.refresh());
    cx.simulate_vsync();
    assert!(visible(cx), "hoverable tooltip gets time to return");
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(!visible(cx), "hoverable tooltip hides after its delay");
}

#[gpui::test]
fn tooltip_rechecks_stationary_screen_pointer_after_window_move(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Owner::default());
    show(cx);
    let handle = cx.update(|window, _| window.window_handle());
    let platform_window = cx.test_window(handle);
    let original = platform_window.bounds().origin;
    platform_window.simulate_move(original + point(px(5.), px(0.)));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(visible(cx), "small move keeps the pointer within the owner");
    platform_window.simulate_move(original + point(px(500.), px(0.)));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert_eq!(platform_window.mouse_position(), point(px(-460.), px(40.)));
    assert!(
        !visible(cx),
        "moving away from the screen pointer hides the tooltip"
    );
}

#[gpui::test]
fn tooltip_mouse_exit_updates_position_and_draws_dismissal(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Owner::default());
    show(cx);
    let outside = point(px(-10.), px(40.));
    cx.simulate_event(MouseExitEvent {
        position: outside,
        ..Default::default()
    });
    assert_eq!(cx.update(|window, _| window.mouse_position()), outside);
    cx.simulate_vsync();
    assert!(
        !visible(cx),
        "exit dismisses the tooltip without a mouse move"
    );
}

#[gpui::test]
fn tooltip_resize_keeps_current_hover_but_dismisses_reflowed_owner(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Owner {
        wrap_on_resize: true,
        ..Default::default()
    });
    cx.simulate_resize(crate::size(px(1120.), px(850.)));
    cx.run_until_parked();
    cx.simulate_vsync();
    show(cx);
    cx.simulate_resize(crate::size(px(1122.), px(850.)));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(
        visible(cx),
        "resize alone does not invalidate legitimate hover"
    );
    cx.simulate_resize(crate::size(px(420.), px(850.)));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(
        !visible(cx),
        "reflow moved the same owner away from the pointer"
    );
}
