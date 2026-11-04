use std::{cell::Cell, rc::Rc};

use crate::{
    self as ev_gui, AnyView, Context, Entity, InteractiveText, IntoElement, Modifiers, MouseButton,
    Render, StyleRefinement, StyledText, TestAppContext, Window, div, point, prelude::*, px,
};

struct Button(Rc<Cell<usize>>);

impl Render for Button {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.set(self.0.get() + 1);
        div().id("button").size_full().on_click(|_, _, _| {})
    }
}

struct Link(Rc<Cell<usize>>);

impl Render for Link {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.set(self.0.get() + 1);
        div().size_full().child(
            InteractiveText::new("link", StyledText::new("a link"))
                .on_click(vec![0..6], |_, _, _| {}),
        )
    }
}

struct Sibling(Rc<Cell<usize>>);

impl Render for Sibling {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.set(self.0.get() + 1);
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
    let renders = [(); 3].map(|_| Rc::new(Cell::new(0)));
    let (_, cx) = cx.add_window_view(|_, cx| Root {
        button: cx.new(|_| Button(renders[0].clone())),
        link: cx.new(|_| Link(renders[1].clone())),
        sibling: cx.new(|_| Sibling(renders[2].clone())),
    });
    cx.update(|window, cx| window.draw(cx).clear());
    for (pressed, at) in [(0, point(px(50.), px(25.))), (1, point(px(102.), px(5.)))] {
        let before = renders.each_ref().map(|count| count.get());
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(
            renders[pressed].get() > before[pressed],
            "the pressed view draws"
        );
        assert_eq!(
            renders[2].get(),
            before[2],
            "a press on {pressed} reuses the sibling"
        );
        cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(
            renders[2].get(),
            before[2],
            "a release on {pressed} reuses the sibling"
        );
    }
}
