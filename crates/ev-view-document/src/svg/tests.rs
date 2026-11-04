use std::{collections::HashSet, rc::Rc, sync::Arc};

use ev_gui::{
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

    fn identity(&self) -> (Arc<str>, u64, Option<(f32, f32)>) {
        let Block::Svg { source, hash, size } = &self.blocks[0] else {
            panic!("closed SVG fence")
        };
        (source.clone(), *hash, *size)
    }
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (source, hash, size) = self.identity();
        let mut root = div().w(px(320.)).debug_selector(|| "svg-fixture".into());
        if !self.mounted {
            return root;
        }
        if !self.framed {
            return root.child(super::visual(source, hash, size));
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

fn status(panel: &ev_gui::Entity<Panel>, window: &mut Window, cx: &mut App) -> Status {
    let (_, hash, _) = panel.read(cx).identity();
    let _ = window;
    cache::tests::peek(hash, cx)
}

#[ev_gui::test]
fn markdown_completion_draws_image_and_reuses_it_across_frames(cx: &mut TestAppContext) {
    let (panel, cx) = cx.add_window_view(|_, _| Panel::new(SOURCE));
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(cx.debug_bounds("svg-fixture").unwrap().size.height > px(50.));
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

/// The height `source` takes in the 320 px fixture: while it is prepared,
/// then once drawn.
fn heights(cx: &mut TestAppContext, source: &str) -> (ev_gui::Pixels, ev_gui::Pixels) {
    let (panel, cx) = cx.add_window_view(|_, _| {
        let mut panel = Panel::new(source);
        panel.framed = false;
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
    });
    let pending = cx.debug_bounds("svg-fixture").unwrap().size;
    cx.run_until_parked();
    panel.update(cx, |_, cx| cx.notify());
    cx.update(|window, cx| window.draw(cx).clear());
    let drawn = cx.debug_bounds("svg-fixture").unwrap().size;
    assert_eq!((pending.width, drawn.width), (px(320.), px(320.)));
    (pending.height, drawn.height)
}

#[ev_gui::test]
fn visuals_hold_the_place_they_take_once_drawn(cx: &mut TestAppContext) {
    // sized: no wider than itself.
    assert_eq!(heights(cx, SOURCE), (px(50.), px(50.)));
    // a view box alone fills the column, as in a browser.
    let fills = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 100"><rect width="400" height="100"/></svg>"#;
    assert_eq!(heights(cx, fills), (px(80.), px(80.)));
    // one side: the other comes from the view box, as the renderer takes it.
    let wide = r#"<svg xmlns="http://www.w3.org/2000/svg" width="200" viewBox="0 0 400 100"><rect width="400" height="100"/></svg>"#;
    assert_eq!(heights(cx, wide), (px(100.), px(100.)));
    // never taller than 600 px.
    let tall = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="4000"><rect width="100" height="4000"/></svg>"#;
    assert_eq!(heights(cx, tall), (px(600.), px(600.)));
}

#[ev_gui::test]
fn unhinted_visual_holds_a_placeholder_until_drawn(cx: &mut TestAppContext) {
    let em = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10em" height="5em"><rect width="10" height="5"/></svg>"#;
    // other units give no hint, and fill the column like a view box.
    assert_eq!(heights(cx, em), (px(120.), px(160.)));
}

#[ev_gui::test]
fn invalid_svg_draws_actionable_error_and_source_toggle_keeps_failure(cx: &mut TestAppContext) {
    let source = "<svg>\n<style>.heading { fill: red }</style>\n<text class='heading' style='font-size:16px'>Title</text>\n</svg>";
    let (panel, cx) = cx.add_window_view(|_, _| Panel::new(source));
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear();
        let Status::Failed(reason) = status(&panel, window, cx) else {
            panic!("rejected content must retain its diagnostic")
        };
        assert!(reason.contains("line 2, column 1"));
        assert!(reason.contains("presentation attributes"));
        let Status::Failed(again) = status(&panel, window, cx) else {
            panic!("failure must stay cached")
        };
        assert!(Arc::ptr_eq(&reason, &again));
    });
    assert!(cx.debug_bounds("svg-error").unwrap().size.height > px(20.));
    assert!(
        crate::selection::drawn(&"text-selection".into())
            .unwrap()
            .is_empty()
    );
    panel.update(cx, |panel, cx| {
        panel.source = true;
        assert_eq!(panel.identity().0.as_ref(), source);
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert_eq!(super::revision(cx), 1, "Source must not launch another job");
        assert!(matches!(status(&panel, window, cx), Status::Failed(_)));
    });
    let drawn = crate::selection::drawn(&"text-selection".into()).unwrap();
    assert_eq!(drawn.len(), 1);
    assert_eq!(drawn[0].0.as_ref(), source);
}

#[ev_gui::test]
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

#[ev_gui::test]
fn whitespace_viewbox_reserves_the_rendered_height(cx: &mut TestAppContext) {
    let source = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='-20\t-10\n400\r100'><rect width='400' height='100'/></svg>";
    assert_eq!(heights(cx, source), (px(80.), px(80.)));
}

#[test]
fn viewbox_hints_accept_numbers_not_lengths_or_extra_values() {
    for value in ["-20\t-10\n400\r100", "0,0,400,100", "0 0 4e2 1e2"] {
        let source = format!("<svg viewBox='{value}'/>");
        assert_eq!(super::size_hint(&source), Some((800., 200.)), "{value}");
    }
    for value in [
        "x 0 400 100",
        "NaN 0 400 100",
        "0 inf 400 100",
        "0 0 400px 100",
        "0 0 400 100px",
        "0 0 400 100 5",
        "0 0 400",
        "0 0 -400 100",
        "0 0 400 0",
    ] {
        let source = format!("<svg viewBox='{value}'/>");
        assert_eq!(super::size_hint(&source), None, "{value}");
    }
}

#[test]
fn size_hints_follow_the_root_tag() {
    use super::size_hint;
    let hint = |tag: &str| size_hint(&format!("{tag}<rect/></svg>"));
    assert_eq!(
        hint(r#"<svg width="480" height="160">"#),
        Some((480., 160.))
    );
    assert_eq!(hint("<svg width='48px' height='16px'>"), Some((48., 16.)));
    // a stroke width is not the width.
    assert_eq!(
        hint(r#"<svg stroke-width="3" viewBox="0 0 400 100">"#),
        Some((800., 200.))
    );
    assert_eq!(
        hint(r#"<svg width="200" viewBox="0,0,400,100">"#),
        Some((200., 100.))
    );
    assert_eq!(
        hint(r#"<svg height="50" viewBox="0 0 400 100">"#),
        Some((400., 50.))
    );
    for tag in [
        r#"<svg width="100%" height="100%">"#,
        r#"<svg width="10em" height="5em">"#,
        r#"<svg width="0" height="10">"#,
        r#"<svg width="1e38" height="1e-38">"#,
        r#"<svg viewBox="0 0 400">"#,
        "<svg>",
    ] {
        assert_eq!(hint(tag), None, "{tag}");
    }
}
