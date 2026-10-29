use std::{cell::Cell, rc::Rc, sync::Arc};

use image::{Frame, RgbaImage};

use crate::{
    self as gpui, AnyView, Context, Entity, IntoElement, Render, RenderImage, StyleRefinement,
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
#[gpui::test]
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

    cx.update(|_, cx| cx.drop_image(image.clone(), None));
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
