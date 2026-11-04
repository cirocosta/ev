use crate::{
    self as ev_gui, AnyView, Context, Entity, IntoElement, Render, TestAppContext,
    VisualTestContext, Window, div, prelude::*, px,
};

struct Child {
    renders: usize,
}

impl Render for Child {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        div().size_full().debug_selector(|| "cached-child".into())
    }
}

struct Parent {
    child: Option<Entity<Child>>,
    cached: bool,
    offset: f32,
    width: f32,
    sibling: bool,
    duplicate_first: bool,
    duplicate_last: bool,
}

impl Parent {
    fn new(child: Entity<Child>, cached: bool) -> Self {
        Self {
            child: Some(child),
            cached,
            offset: 0.,
            width: 100.,
            sibling: false,
            duplicate_first: false,
            duplicate_last: false,
        }
    }
}

impl Render for Parent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let duplicate = || {
            div()
                .w(px(20.))
                .h(px(10.))
                .debug_selector(|| "cached-child".into())
        };
        div()
            .size_full()
            .when(self.duplicate_first, |parent| parent.child(duplicate()))
            .children(self.child.clone().map(|child| {
                let view = AnyView::from(child);
                if self.cached {
                    view.cached(
                        ev_gui::StyleRefinement::default()
                            .ml(px(self.offset))
                            .w(px(self.width))
                            .h(px(50.)),
                    )
                } else {
                    view
                }
            }))
            .when(self.sibling, |parent| {
                parent.child(
                    div()
                        .w(px(15.))
                        .h(px(15.))
                        .debug_selector(|| "removed-sibling".into()),
                )
            })
            .when(self.duplicate_last, |parent| parent.child(duplicate()))
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear());
}

#[ev_gui::test]
fn cached_debug_selector_survives_ordinary_draws(cx: &mut TestAppContext) {
    let (parent, cx) =
        cx.add_window_view(|_, cx| Parent::new(cx.new(|_| Child { renders: 0 }), true));
    let expected = cx.debug_bounds("cached-child").expect("initial paint");
    let child = parent.read_with(cx, |parent, _| parent.child.clone().unwrap());
    let renders = child.read_with(cx, |child, _| child.renders);
    for frame in 0..4 {
        draw(cx);
        assert_eq!(child.read_with(cx, |child, _| child.renders), renders);
        assert_eq!(
            cx.debug_bounds("cached-child"),
            Some(expected),
            "cached frame {frame}"
        );
    }
}

fn removed_selector(cx: &mut TestAppContext, cached: bool) {
    let (parent, cx) =
        cx.add_window_view(|_, cx| Parent::new(cx.new(|_| Child { renders: 0 }), cached));
    assert!(cx.debug_bounds("cached-child").is_some(), "initial paint");
    parent.update(cx, |parent, cx| {
        parent.child = None;
        cx.notify();
    });
    for frame in 0..4 {
        draw(cx);
        assert!(
            cx.debug_bounds("cached-child").is_none(),
            "cached={cached}, removed frame {frame}"
        );
    }
}

#[ev_gui::test]
fn removed_fresh_debug_selector_is_absent_on_both_frame_buffers(cx: &mut TestAppContext) {
    removed_selector(cx, false);
}

#[ev_gui::test]
fn removed_cached_debug_selector_is_absent_on_both_frame_buffers(cx: &mut TestAppContext) {
    removed_selector(cx, true);
}

#[ev_gui::test]
fn cached_debug_selector_tracks_moved_and_resized_bounds(cx: &mut TestAppContext) {
    let (parent, cx) =
        cx.add_window_view(|_, cx| Parent::new(cx.new(|_| Child { renders: 0 }), true));
    let initial = cx.debug_bounds("cached-child").unwrap();
    parent.update(cx, |parent, cx| {
        parent.offset = 30.;
        parent.width = 140.;
        cx.notify();
    });
    draw(cx);
    let moved = cx.debug_bounds("cached-child").unwrap();
    assert_eq!(moved.origin.x, initial.origin.x + px(30.));
    assert_eq!(moved.size.width, px(140.));
    let child = parent.read_with(cx, |parent, _| parent.child.clone().unwrap());
    let renders = child.read_with(cx, |child, _| child.renders);
    for frame in 0..4 {
        draw(cx);
        assert_eq!(child.read_with(cx, |child, _| child.renders), renders);
        assert_eq!(
            cx.debug_bounds("cached-child"),
            Some(moved),
            "moved frame {frame}"
        );
    }
}

#[ev_gui::test]
fn reused_debug_selector_does_not_retain_removed_sibling(cx: &mut TestAppContext) {
    let (parent, cx) = cx.add_window_view(|_, cx| {
        let mut parent = Parent::new(cx.new(|_| Child { renders: 0 }), true);
        parent.sibling = true;
        parent
    });
    let child_bounds = cx.debug_bounds("cached-child").unwrap();
    assert!(cx.debug_bounds("removed-sibling").is_some());
    let child = parent.read_with(cx, |parent, _| parent.child.clone().unwrap());
    let renders = child.read_with(cx, |child, _| child.renders);
    parent.update(cx, |parent, cx| {
        parent.sibling = false;
        cx.notify();
    });
    for frame in 0..4 {
        draw(cx);
        assert_eq!(child.read_with(cx, |child, _| child.renders), renders);
        assert!(
            cx.debug_bounds("removed-sibling").is_none(),
            "removed sibling frame {frame}"
        );
        assert_eq!(cx.debug_bounds("cached-child"), Some(child_bounds));
    }
}

#[ev_gui::test]
fn duplicate_debug_selector_uses_last_paint_across_cache_replay(cx: &mut TestAppContext) {
    let (parent, cx) = cx.add_window_view(|_, cx| {
        let mut parent = Parent::new(cx.new(|_| Child { renders: 0 }), true);
        parent.duplicate_last = true;
        parent
    });
    let last = cx.debug_bounds("cached-child").unwrap();
    assert_eq!(last.size.width, px(20.));
    for _ in 0..4 {
        draw(cx);
        assert_eq!(cx.debug_bounds("cached-child"), Some(last));
    }
    parent.update(cx, |parent, cx| {
        parent.duplicate_last = false;
        parent.duplicate_first = true;
        cx.notify();
    });
    draw(cx);
    let last = cx.debug_bounds("cached-child").unwrap();
    assert_eq!(last.size.width, px(100.));
    let child = parent.read_with(cx, |parent, _| parent.child.clone().unwrap());
    let renders = child.read_with(cx, |child, _| child.renders);
    for frame in 0..4 {
        draw(cx);
        assert_eq!(child.read_with(cx, |child, _| child.renders), renders);
        assert_eq!(
            cx.debug_bounds("cached-child"),
            Some(last),
            "duplicate frame {frame}"
        );
    }
}
