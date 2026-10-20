use std::{collections::HashSet, rc::Rc, sync::Arc};

use gpui::{
    App, Context, InteractiveElement, IntoElement, ParentElement, Render, Styled, TestAppContext,
    Window, div, px,
};

use super::cache::{self, Status};
use crate::markdown::{self, Block, Diagrams};

const SOURCE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><rect width="100" height="50" fill="red"/></svg>"#;

struct Panel {
    blocks: Vec<Block>,
    source: bool,
    mounted: bool,
    framed: bool,
}

impl Panel {
    fn new(source: &str) -> Self {
        Self {
            blocks: markdown::parse(&format!("```svg\n{source}\n```")),
            source: false,
            mounted: true,
            framed: true,
        }
    }

    fn identity(&self) -> (Arc<str>, u64) {
        let Block::Svg { source, hash } = &self.blocks[0] else {
            panic!("closed SVG fence")
        };
        (source.clone(), *hash)
    }
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (source, hash) = self.identity();
        let mut root = div().w(px(320.)).debug_selector(|| "svg-fixture".into());
        if !self.mounted {
            return root;
        }
        if !self.framed {
            return root.child(super::visual(source, hash));
        }
        let sources = if self.source {
            HashSet::from([hash])
        } else {
            HashSet::new()
        };
        root = root.child(markdown::render(
            &self.blocks,
            &Diagrams::new(Rc::new(sources), None),
        ));
        root
    }
}

fn status(panel: &gpui::Entity<Panel>, window: &mut Window, cx: &mut App) -> Status {
    let (_, hash) = panel.read(cx).identity();
    let _ = window;
    cache::tests::peek(hash, cx)
}

#[gpui::test]
fn markdown_completion_draws_image_and_reuses_it_across_frames(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, _| Panel::new(SOURCE));
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(cx.debug_bounds("svg-fixture").unwrap().size.height > px(120.));
    let first = cx.update(|window, cx| {
        let Status::Ready(raster) = status(&panel, window, cx) else {
            panic!("worker must complete before the next drawn frame")
        };
        assert_eq!((raster.width, raster.height), (100., 50.));
        assert!(
            raster
                .image
                .as_bytes(0)
                .unwrap()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[3] > 0)
        );
        raster.image.id
    });
    for _ in 0..4 {
        panel.update(cx, |_, cx| cx.notify());
        cx.update(|window, cx| {
            window.draw(cx).clear();
            let Status::Ready(raster) = status(&panel, window, cx) else {
                panic!("cached frame must not return to Preparing SVG")
            };
            assert_eq!(raster.image.id, first);
        });
    }
}

#[gpui::test]
fn completed_visual_preserves_intrinsic_aspect_in_layout(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, _| {
        let mut panel = Panel::new(SOURCE);
        panel.framed = false;
        panel
    });
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    panel.update(cx, |_, cx| cx.notify());
    cx.update(|window, cx| window.draw(cx).clear());
    let bounds = cx.debug_bounds("svg-fixture").unwrap();
    assert_eq!(bounds.size.width, px(320.));
    assert_eq!(bounds.size.height, px(160.));
}

#[gpui::test]
fn invalid_svg_draws_source_fallback_and_keeps_failure(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, _| Panel::new("<svg><script/></svg>"));
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear();
        let Status::Failed(reason) = status(&panel, window, cx) else {
            panic!("unsafe content must produce a source fallback")
        };
        assert!(reason.contains("script"));
        let Status::Failed(again) = status(&panel, window, cx) else {
            panic!("failure must stay cached")
        };
        assert!(Arc::ptr_eq(&reason, &again));
    });
    assert!(cx.debug_bounds("svg-fixture").unwrap().size.height > px(20.));
}

#[gpui::test]
fn preparing_placeholder_becomes_correct_aspect_image(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, _| {
        let mut panel = Panel::new(SOURCE);
        panel.mounted = false;
        panel.framed = false;
        panel
    });
    panel.update(cx, |panel, cx| {
        panel.mounted = true;
        cx.notify();
    });
    cx.update(|window, cx| {
        window.draw(cx).clear();
        assert!(matches!(status(&panel, window, cx), Status::Pending));
    });
    assert_eq!(
        cx.debug_bounds("svg-fixture").unwrap().size.height,
        px(120.)
    );
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    assert_eq!(
        cx.debug_bounds("svg-fixture").unwrap().size.height,
        px(160.)
    );
}

#[gpui::test]
fn closing_window_during_preparation_is_safe(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, _| {
        let mut panel = Panel::new(SOURCE);
        panel.mounted = false;
        panel
    });
    panel.update(cx, |panel, cx| {
        panel.mounted = true;
        cx.notify();
    });
    cx.update(|window, cx| {
        window.draw(cx).clear();
        assert!(matches!(status(&panel, window, cx), Status::Pending));
        window.remove_window();
    });
    cx.run_until_parked();
}
