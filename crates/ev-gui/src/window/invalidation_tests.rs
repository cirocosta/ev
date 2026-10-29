use std::{cell::Cell, rc::Rc};

use crate::{
    self as gpui, AnyView, Context, Entity, IntoElement, PlatformWindow as _, Render,
    StyleRefinement, TestAppContext, VisualTestContext, Window, div, point, prelude::*, px, rgb,
};

/// A cached view that counts its renders.
struct Counted<F: Fn(&mut Window) -> gpui::Div + 'static> {
    renders: Rc<Cell<usize>>,
    body: F,
}

impl<F: Fn(&mut Window) -> gpui::Div + 'static> Render for Counted<F> {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        (self.body)(window)
    }
}

struct Root(Vec<AnyView>);

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let cached = || StyleRefinement::default().w(px(100.)).h(px(50.));
        div()
            .flex()
            .size_full()
            .children(self.0.iter().map(|view| view.clone().cached(cached())))
    }
}

fn counted<F: Fn(&mut Window) -> gpui::Div + 'static>(
    body: F,
    cx: &mut Context<Root>,
) -> (AnyView, Rc<Cell<usize>>) {
    let renders = Rc::new(Cell::new(0));
    let view: Entity<Counted<F>> = cx.new(|_| Counted {
        renders: renders.clone(),
        body,
    });
    (view.into(), renders)
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear());
}

fn counts(renders: &[Rc<Cell<usize>>]) -> Vec<usize> {
    renders.iter().map(|count| count.get()).collect()
}

/// Moving a window draws again only the views whose hover the move
/// changed, not every view.
#[gpui::test]
fn a_window_move_redraws_only_changed_hover(cx: &mut TestAppContext) {
    let mut renders = Vec::new();
    let (_, cx) = cx.add_window_view(|_, cx| {
        let views = (0..2)
            .map(|_| {
                let (view, count) =
                    counted(|_| div().size_full().hover(|s| s.bg(rgb(0xff0000))), cx);
                renders.push(count);
                view
            })
            .collect();
        Root(views)
    });
    cx.simulate_mouse_move(point(px(50.), px(25.)), None, Default::default());
    draw(cx);
    let handle = cx.update(|window, _| window.window_handle());
    let platform_window = cx.test_window(handle);
    let origin = platform_window.bounds().origin;

    let before = counts(&renders);
    platform_window.simulate_move(origin + point(px(0.), px(5.)));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        counts(&renders),
        before,
        "the pointer stays over the same view"
    );

    // the pointer now lies over the second view.
    platform_window.simulate_move(origin - point(px(100.), px(0.)));
    cx.run_until_parked();
    draw(cx);
    let after = counts(&renders);
    assert!(
        after[0] > before[0] && after[1] > before[1],
        "both hovers changed"
    );
}
