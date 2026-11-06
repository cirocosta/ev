use crate::{
    AnyView, Context, Entity, InteractiveText, IntoElement, Modifiers, MouseButton, Render,
    StyleRefinement, StyledText, TestAppContext, VisualTestContext, Window, div, point, prelude::*,
    px,
};

struct Button;

impl Render for Button {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().id("button").size_full().on_click(|_, _, _| {})
    }
}

struct Link;

impl Render for Link {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            InteractiveText::new("link", StyledText::new("a link"))
                .on_click(vec![0..6], |_, _, _| {}),
        )
    }
}

struct Sibling;

impl Render for Sibling {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full()
    }
}

struct Root {
    button: Entity<Button>,
    link: Entity<Link>,
    sibling: Entity<Sibling>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let cached = || StyleRefinement::default().w(px(100.)).h(px(50.));
        div()
            .flex()
            .size_full()
            .child(AnyView::from(self.button.clone()).cached(cached()))
            .child(AnyView::from(self.link.clone()).cached(cached()))
            .child(AnyView::from(self.sibling.clone()).cached(cached()))
    }
}

/// A press on a clickable element or link draws its own view again, and
/// reuses the cached views beside it.
#[ev_gui::test]
fn a_press_redraws_only_the_pressed_view(cx: &mut TestAppContext) {
    let (root, cx) = cx.add_window_view(|_, cx| Root {
        button: cx.new(|_| Button),
        link: cx.new(|_| Link),
        sibling: cx.new(|_| Sibling),
    });
    let (views, sibling) = root.read_with(cx, |root, _| {
        (
            [root.button.entity_id(), root.link.entity_id()],
            root.sibling.entity_id(),
        )
    });
    let renders = |view, cx: &mut VisualTestContext| cx.update(|_, cx| cx.view_renders(view));
    cx.update(|window, cx| window.draw(cx).clear());
    for (pressed, at) in [(0, point(px(50.), px(25.))), (1, point(px(102.), px(5.)))] {
        let (pressed_before, sibling_before) = (renders(views[pressed], cx), renders(sibling, cx));
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(
            renders(views[pressed], cx) > pressed_before,
            "the pressed view draws"
        );
        assert_eq!(
            renders(sibling, cx),
            sibling_before,
            "a press on {pressed} reuses the sibling"
        );
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(
            renders(sibling, cx),
            sibling_before,
            "a release on {pressed} reuses the sibling"
        );
    }
}
