use super::*;
use ev_gui::{Modifiers, TestAppContext, VisualTestContext, point};
use std::cell::RefCell;

struct LinkDocument {
    blocks: Vec<Block>,
    diagrams: Diagrams,
}

impl Render for LinkDocument {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p(px(20.))
            .text_size(px(16.))
            .line_height(px(24.))
            .child(render(&self.blocks, &self.diagrams))
    }
}

fn document<'a>(
    cx: &'a mut TestAppContext,
    source: &str,
    diagrams: Diagrams,
) -> &'a mut VisualTestContext {
    let blocks = parse(source);
    let (_, cx) = cx.add_window_view(move |_, _| LinkDocument { blocks, diagrams });
    cx.update(|window, cx| window.draw(cx).clear());
    cx
}

fn click(cx: &mut VisualTestContext, x: f32, y: f32) {
    cx.simulate_click(point(px(x), px(y)), Modifiers::default());
    cx.run_until_parked();
}

#[ev_gui::test]
fn ordinary_markdown_link_opens_browser(cx: &mut TestAppContext) {
    let cx = document(
        cx,
        "[documentation](https://example.com/docs)",
        Diagrams::default(),
    );
    assert_eq!(cx.opened_url(), None);
    click(cx, 25., 32.);
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/docs"));
}

#[ev_gui::test]
fn code_label_link_opens_browser(cx: &mut TestAppContext) {
    let cx = document(
        cx,
        "[`documentation`](https://example.com/code)",
        Diagrams::default(),
    );
    click(cx, 25., 32.);
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/code"));
}

#[ev_gui::test]
fn link_next_to_code_opens_but_code_does_not(cx: &mut TestAppContext) {
    let cx = document(
        cx,
        "`x` [documentation](https://example.com/adjacent)",
        Diagrams::default(),
    );
    click(cx, 25., 32.);
    assert_eq!(cx.opened_url(), None);
    click(cx, 65., 32.);
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://example.com/adjacent")
    );
}

#[ev_gui::test]
fn table_header_and_code_cell_links_open_browser(cx: &mut TestAppContext) {
    let cx = document(
        cx,
        "| [documentation](https://example.com/header) |\n|---|\n| [`documentation`](https://example.com/cell) |",
        Diagrams::default(),
    );
    click(cx, 25., 34.);
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://example.com/header")
    );
    click(cx, 25., 63.);
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/cell"));
}

#[ev_gui::test]
fn internal_ref_and_browser_link_keep_distinct_targets(cx: &mut TestAppContext) {
    let opened = Rc::new(RefCell::new(Vec::new()));
    let recorded = opened.clone();
    let diagrams = Diagrams {
        refs: Some(Rc::new(Refs {
            tips: HashMap::from([(
                0,
                RefTip {
                    command: "true".into(),
                    status: "exit 0".into(),
                    excerpt: Vec::new(),
                },
            )]),
            open: Rc::new(move |at, _, _| recorded.borrow_mut().push(at)),
        })),
        ..Diagrams::default()
    };
    let cx = document(
        cx,
        "[ref](ev:ref/sh1) [documentation](https://example.com/mixed)",
        diagrams,
    );
    click(cx, 25., 32.);
    assert_eq!(*opened.borrow(), vec![0]);
    assert_eq!(cx.opened_url(), None);
    click(cx, 100., 32.);
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://example.com/mixed")
    );
    assert_eq!(*opened.borrow(), vec![0]);
}

#[ev_gui::test]
fn repeated_labels_do_not_share_pending_clicks(cx: &mut TestAppContext) {
    let cx = document(
        cx,
        "[documentation](https://example.com/a)\n\n[documentation](https://example.com/b)",
        Diagrams::default(),
    );
    release_on_other_link(cx, (25., 32.), (25., 66.));
    assert_eq!(cx.opened_url(), None);
    click(cx, 25., 66.);
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/b"));
}

fn release_on_other_link(cx: &mut VisualTestContext, from: (f32, f32), to: (f32, f32)) {
    cx.simulate_event(ev_gui::MouseDownEvent {
        position: point(px(from.0), px(from.1)),
        button: ev_gui::MouseButton::Left,
        click_count: 1,
        ..Default::default()
    });
    cx.simulate_event(ev_gui::MouseUpEvent {
        position: point(px(to.0), px(to.1)),
        button: ev_gui::MouseButton::Left,
        click_count: 1,
        ..Default::default()
    });
    cx.run_until_parked();
}

#[ev_gui::test]
fn repeated_labels_in_table_cells_do_not_share_pending_clicks(cx: &mut TestAppContext) {
    let cx = document(
        cx,
        "| [documentation](https://example.com/a) | [documentation](https://example.com/b) |\n|---|---|",
        Diagrams::default(),
    );
    release_on_other_link(cx, (25., 34.), (200., 34.));
    assert_eq!(cx.opened_url(), None);
    click(cx, 200., 34.);
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/b"));
}

#[ev_gui::test]
fn repeated_labels_in_table_rows_do_not_share_pending_clicks(cx: &mut TestAppContext) {
    let cx = document(
        cx,
        "| [documentation](https://example.com/a) |\n|---|\n| [documentation](https://example.com/b) |",
        Diagrams::default(),
    );
    release_on_other_link(cx, (25., 34.), (25., 63.));
    assert_eq!(cx.opened_url(), None);
    click(cx, 25., 63.);
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/b"));
}

#[ev_gui::test]
fn repeated_labels_in_list_items_do_not_share_pending_clicks(cx: &mut TestAppContext) {
    let cx = document(
        cx,
        "- [documentation](https://example.com/a)\n- [documentation](https://example.com/b)",
        Diagrams::default(),
    );
    release_on_other_link(cx, (47., 32.), (47., 62.));
    assert_eq!(cx.opened_url(), None);
    click(cx, 47., 62.);
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/b"));
}

#[ev_gui::test]
fn unsupported_link_schemes_never_launch(cx: &mut TestAppContext) {
    for url in [
        "file:///tmp/private",
        "ssh://example.com",
        "javascript:alert(1)",
        "ev:unknown",
        "#heading",
        "relative.md#heading",
    ] {
        let cx = document(cx, &format!("[documentation]({url})"), Diagrams::default());
        click(cx, 25., 32.);
        assert_eq!(cx.opened_url(), None, "unsupported destination: {url}");
    }
}
