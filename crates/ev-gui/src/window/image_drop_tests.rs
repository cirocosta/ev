use std::{cell::Cell, rc::Rc, sync::Arc};

use image::{Frame, RgbaImage};

use crate::{
    self as ev_gui, AnyView, Context, Entity, IntoElement, Render, RenderImage, StyleRefinement,
    TestAppContext, Window, canvas, div, prelude::*, px,
};

struct Pic {
    image: Arc<RenderImage>,
    renders: Rc<Cell<usize>>,
}

impl Render for Pic {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let image = self.image.clone();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                window
                    .paint_image(bounds, Default::default(), image, 0, false)
                    .unwrap();
            },
        )
        .size_full()
    }
}

struct Other(Rc<Cell<usize>>);

impl Render for Other {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.set(self.0.get() + 1);
        div().size_full()
    }
}

struct Root {
    pic: Entity<Pic>,
    other: Entity<Other>,
}

impl Render for Root {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let cached = || StyleRefinement::default().w(px(100.)).h(px(100.));
        div()
            .size_full()
            .child(AnyView::from(self.pic.clone()).cached(cached()))
            .child(AnyView::from(self.other.clone()).cached(cached()))
    }
}

/// Dropping an image removes it from the atlas the windows share once,
/// and draws again only the cached view that painted it, whose chunk
/// would otherwise still point at the space the image held.
#[ev_gui::test]
fn dropping_an_image_removes_it_once_and_redraws_its_views(cx: &mut TestAppContext) {
    let image = Arc::new(RenderImage::new([Frame::new(RgbaImage::new(4, 4))]));
    let (pic_renders, other_renders) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
    // two other windows: removing once per window would remove it twice.
    cx.add_empty_window();
    cx.add_empty_window();
    let (_, cx) = cx.add_window_view(|_, cx| Root {
        pic: cx.new(|_| Pic {
            image: image.clone(),
            renders: pic_renders.clone(),
        }),
        other: cx.new(|_| Other(other_renders.clone())),
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let (pic, other) = (pic_renders.get(), other_renders.get());
    let removals = cx.test_platform.sprite_atlas.removals();

    cx.update(|_, cx| cx.drop_image(image.clone()));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());

    assert_eq!(
        cx.test_platform.sprite_atlas.removals() - removals,
        1,
        "one removal for the image's one frame, not one per window"
    );
    assert!(
        pic_renders.get() > pic,
        "the view that painted it draws again"
    );
    assert_eq!(
        other_renders.get(),
        other,
        "the other cached view is reused"
    );
}

struct Dropping {
    pic: Entity<Pic>,
    image: Arc<RenderImage>,
    drop_now: Rc<Cell<bool>>,
}

impl Render for Dropping {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (image, drop_now) = (self.image.clone(), self.drop_now.clone());
        div()
            .size_full()
            .child(
                AnyView::from(self.pic.clone())
                    .cached(StyleRefinement::default().w(px(100.)).h(px(100.))),
            )
            // a cache that evicts as views paint, as diagram tiles do.
            .child(
                canvas(
                    |_, _, _| {},
                    move |_, _, _, cx| {
                        if drop_now.take() {
                            cx.drop_image(image.clone());
                        }
                    },
                )
                .size_full(),
            )
    }
}

/// An image dropped while a frame paints leaves its tile alone for that
/// frame, then has the view that painted it draw again in the next.
#[ev_gui::test]
fn an_image_dropped_while_painting_redraws_its_view_next(cx: &mut TestAppContext) {
    let image = Arc::new(RenderImage::new([Frame::new(RgbaImage::new(4, 4))]));
    let renders = Rc::new(Cell::new(0));
    let drop_now = Rc::new(Cell::new(false));
    let (root, cx) = cx.add_window_view(|_, cx| Dropping {
        pic: cx.new(|_| Pic {
            image: image.clone(),
            renders: renders.clone(),
        }),
        image: image.clone(),
        drop_now: drop_now.clone(),
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let removals = cx.test_platform.sprite_atlas.removals();
    let drawn = renders.get();
    // the window draws as soon as the root asks: that frame drops the
    // image, and the next draws its view again.
    drop_now.set(true);
    root.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert!(!drop_now.get(), "a frame painted and dropped the image");
    assert_eq!(cx.test_platform.sprite_atlas.removals() - removals, 1);
    assert!(
        renders.get() > drawn,
        "the view that painted it draws again"
    );
}
