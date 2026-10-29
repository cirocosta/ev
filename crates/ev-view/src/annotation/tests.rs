use super::*;
use gpui::{Entity, KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext};

fn image() -> Arc<RenderImage> {
    Arc::new(RenderImage::new([image::Frame::new(
        image::RgbaImage::new(1600, 1000),
    )]))
}

fn setup(cx: &mut TestAppContext) -> (Entity<Editor>, &mut VisualTestContext) {
    let (editor, cx) = cx.add_window_view(|window, cx| {
        let editor = Editor::new(image(), 1600, 1000, cx);
        editor.focus(window);
        editor
    });
    cx.run_until_parked();
    (editor, cx)
}

fn points(editor: &Entity<Editor>, cx: &VisualTestContext) -> (Point<Pixels>, Point<Pixels>) {
    editor.read_with(cx, |editor, _| {
        let bounds = editor.bounds;
        assert!(bounds.size.width > px(0.), "image must have nonzero width");
        assert!(
            bounds.size.height > px(0.),
            "image must have nonzero height"
        );
        (
            bounds.origin + point(bounds.size.width * 0.2, bounds.size.height * 0.2),
            bounds.origin + point(bounds.size.width * 0.8, bounds.size.height * 0.8),
        )
    })
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    cx.run_until_parked();
    let bounds = cx
        .debug_bounds(selector)
        .expect("visible annotation control");
    cx.simulate_click(bounds.center(), Modifiers::default());
}

fn stroke(editor: &Entity<Editor>, cx: &mut VisualTestContext) {
    let (start, end) = points(editor, cx);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
}

struct Overlay(Entity<Editor>);

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        gpui::deferred(
            gpui::anchored().position(point(px(0.), px(0.))).child(
                div()
                    .w(window.viewport_size().width)
                    .h(window.viewport_size().height)
                    .child(self.0.clone()),
            ),
        )
    }
}

#[gpui::test]
fn image_stays_inside_viewport_across_wide_and_narrow_resizes(cx: &mut TestAppContext) {
    let (overlay, cx) = cx.add_window_view(|window, cx| {
        let editor = cx.new(|cx| {
            let image = Arc::new(RenderImage::new([image::Frame::new(
                image::RgbaImage::new(1400, 900),
            )]));
            let editor = Editor::new(image, 1400, 900, cx);
            editor.focus(window);
            editor
        });
        Overlay(editor)
    });
    let editor = overlay.read_with(cx, |overlay, _| overlay.0.clone());
    for (width, height) in [(1440., 900.), (700., 500.), (400., 900.), (1440., 900.)] {
        let viewport = size(px(width), px(height));
        cx.simulate_resize(viewport);
        cx.run_until_parked();
        let bounds = editor.read_with(cx, |editor, _| editor.bounds);
        let texture = cx
            .debug_bounds("annotation-texture")
            .expect("image texture");
        assert!(
            texture.bottom() <= viewport.height + px(0.01),
            "{texture:?}"
        );
        assert!(texture.origin.x >= -px(0.01), "{texture:?}");
        assert!(texture.right() <= viewport.width + px(0.01), "{texture:?}");
        assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
        let tolerance = px(0.01);
        assert!(bounds.origin.x >= -tolerance, "{bounds:?}");
        assert!(bounds.origin.y >= -tolerance, "{bounds:?}");
        assert!(bounds.right() <= viewport.width + tolerance, "{bounds:?}");
        assert!(bounds.bottom() <= viewport.height + tolerance, "{bounds:?}");
        assert!(
            (f32::from(bounds.size.width) / f32::from(bounds.size.height) - 1400. / 900.).abs()
                < 0.001,
            "{bounds:?}"
        );
    }
}

#[gpui::test]
fn real_drag_tools_history_and_outside_release(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    stroke(&editor, cx);
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 1);
        assert!((editor.shapes[0].start.x - 320.).abs() < 1.);
        assert!((editor.shapes[0].end.y - 800.).abs() < 1.);
    });
    cx.simulate_keystrokes("r");
    let (start, _) = points(&editor, cx);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(
        point(px(-50.), px(-50.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 2);
        assert!(editor.live.is_none());
        assert_eq!(editor.shapes[1].tool, Tool::Rectangle);
        assert_eq!(editor.shapes[1].end, Position { x: 0., y: 0. });
    });
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes.len(), 1));
    cx.simulate_keystrokes("cmd-shift-z");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes.len(), 2));
    cx.simulate_keystrokes("ctrl-z");
    stroke(&editor, cx);
    editor.read_with(cx, |editor, _| assert_eq!(editor.redo, vec![]));
}

#[gpui::test]
fn escape_space_and_key_up_never_accidentally_save(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let events = events.clone();
        cx.subscribe(&editor, move |_, event, _| {
            events
                .borrow_mut()
                .push(matches!(event, EditorEvent::Save(_)));
        })
        .detach();
    });
    let (start, end) = points(&editor, cx);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    cx.simulate_keystrokes("escape");
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    assert!(events.borrow().is_empty());
    for key in ["space", "enter"] {
        cx.simulate_keystrokes(key);
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse(key).unwrap(),
        });
    }
    assert!(events.borrow().is_empty());
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes, vec![]));
    cx.simulate_keystrokes("escape");
    assert_eq!(*events.borrow(), [false]);
}

#[gpui::test]
fn save_freezes_duplicate_done_failure_keeps_marks_and_cancel_works(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    stroke(&editor, cx);
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let events = events.clone();
        cx.subscribe(&editor, move |_, event, _| {
            events.borrow_mut().push(match event {
                EditorEvent::Cancel => 0,
                EditorEvent::Save(shapes) => shapes.len(),
            });
        })
        .detach();
    });
    click(cx, "annotation-Apply");
    click(cx, "annotation-Apply");
    stroke(&editor, cx);
    assert_eq!(*events.borrow(), [1]);
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes.len(), 1));
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.fail("Try again".into(), cx)));
    editor.read_with(cx, |editor, _| {
        assert!(!editor.saving);
        assert_eq!(editor.shapes.len(), 1);
        assert_eq!(editor.error.as_deref(), Some("Try again"));
    });
    click(cx, "annotation-Apply");
    click(cx, "annotation-Cancel");
    assert_eq!(*events.borrow(), [1, 1, 0]);
}

#[gpui::test]
fn resize_cancels_live_stroke_and_history_is_bounded(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    let (start, _) = points(&editor, cx);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_resize(size(px(700.), px(500.)));
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| assert!(editor.live.is_none()));
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor.shapes = vec![
                Shape {
                    tool: Tool::Arrow,
                    color: Color::Red,
                    start: Position { x: 10., y: 10. },
                    end: Position { x: 40., y: 40. },
                    width: 4.,
                };
                MAX_SHAPES - 1
            ];
            cx.notify();
        });
    });
    for _ in 0..3 {
        stroke(&editor, cx);
    }
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes.len(), MAX_SHAPES));
    cx.update(|_, cx| {
        editor.update(cx, |editor, _| {
            for _ in 0..MAX_SHAPES {
                editor.undo();
            }
        });
    });
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes, vec![]);
        assert_eq!(editor.redo.len(), MAX_SHAPES);
    });
    stroke(&editor, cx);
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 1);
        assert_eq!(editor.redo, vec![]);
    });
}

#[gpui::test]
fn focus_loss_discards_live_stroke_and_clicks_make_no_marks(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    let (start, end) = points(&editor, cx);
    cx.simulate_click(start, Modifiers::default());
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes, vec![]));
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    let _other_focus = cx.update(|window, cx| {
        let focus = cx.focus_handle();
        window.focus(&focus);
        focus
    });
    cx.run_until_parked();
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    editor.read_with(cx, |editor, _| {
        assert!(editor.live.is_none());
        assert_eq!(editor.shapes, vec![]);
    });
}

#[gpui::test]
fn letterbox_rejects_starts_and_edge_strokes_clamp_to_image(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_resize(size(px(700.), px(700.)));
    cx.run_until_parked();
    let bounds = editor.read_with(cx, |editor, _| editor.bounds);
    assert!(bounds.size.width > px(0.));
    assert!(bounds.size.height > px(0.));
    let outside = point(bounds.center().x, bounds.bottom() + px(20.));
    cx.simulate_mouse_down(outside, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(bounds.center(), MouseButton::Left, Modifiers::default());
    editor.read_with(cx, |editor, _| {
        assert!(editor.live.is_none());
        assert_eq!(editor.shapes, vec![]);
    });
    for key in ["a", "r"] {
        cx.simulate_keystrokes(key);
        cx.simulate_mouse_down(bounds.center(), MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(
            bounds.bottom_right() + point(px(20.), px(20.)),
            MouseButton::Left,
            Modifiers::default(),
        );
    }
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 2);
        for shape in &editor.shapes {
            assert_eq!(shape.end, Position { x: 1600., y: 1000. });
        }
    });
}

#[gpui::test]
fn toolbar_swatches_tools_and_disabled_history(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    click(cx, "annotation-Undo");
    click(cx, "annotation-Redo");
    click(cx, "annotation-Rectangle");
    click(cx, "annotation-Blue");
    stroke(&editor, cx);
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes[0].tool, Tool::Rectangle);
        assert_eq!(editor.shapes[0].color, Color::Blue);
    });
    click(cx, "annotation-Undo");
    click(cx, "annotation-Redo");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes.len(), 1));
}

#[gpui::test]
fn empty_apply_stays_idle_including_after_undo(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    editor.update(cx, |editor, cx| {
        assert!(!editor.enabled(Control::Done));
        editor.done(cx);
        assert!(!editor.saving);
    });
    stroke(&editor, cx);
    editor.read_with(cx, |editor, _| assert!(editor.enabled(Control::Done)));
    click(cx, "annotation-Undo");
    editor.update(cx, |editor, cx| {
        assert!(!editor.enabled(Control::Done));
        editor.done(cx);
        assert!(!editor.saving);
    });
}

#[gpui::test]
fn apply_disabled_has_a_coherent_muted_fill(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    editor.update(cx, |editor, cx| {
        let mut button = editor.button(Control::Done, cx);
        assert_eq!(
            button.interactivity().base_style.background,
            Some(theme::hover().into())
        );
    });
}

#[gpui::test]
fn apply_hover_keeps_contrast_and_only_apply_omits_tooltip(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    assert_eq!(Control::Done.tip(), None);
    assert_eq!(Control::Tool(Tool::Arrow).tip(), Some("Arrow (A)"));
    assert_eq!(Control::Undo.tip(), Some("Undo (Cmd/Ctrl Z)"));
    assert_eq!(Control::Cancel.tip(), Some("Cancel (Esc)"));
    assert_eq!(
        Control::Done.hover_colors(),
        (theme::muted(), theme::ground())
    );
    assert_eq!(
        Control::Cancel.hover_colors(),
        (theme::hover(), theme::text())
    );
    let bounds = cx.debug_bounds("annotation-Apply").unwrap();
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::default());
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    click(cx, "annotation-Apply");
    editor.read_with(cx, |editor, _| assert!(!editor.saving));
    stroke(&editor, cx);
    click(cx, "annotation-Apply");
    editor.read_with(cx, |editor, _| assert!(editor.saving));
    click(cx, "annotation-Apply");
    editor.read_with(cx, |editor, _| assert!(editor.saving));
}

/// Overlapping shapes draw their paths in a batch or two: the GPU ends
/// its main pass for each batch of paths, so a frame of many shapes must
/// not alternate paths with other primitives.
#[gpui::test]
fn many_shapes_draw_in_few_path_batches(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    editor.update(cx, |editor, cx| {
        editor.shapes = (0..64)
            .map(|i| Shape {
                tool: if i % 2 == 0 {
                    Tool::Arrow
                } else {
                    Tool::Rectangle
                },
                color: [Color::Red, Color::Blue, Color::Yellow][i % 3],
                start: Position {
                    x: (i % 8) as f32 * 110.,
                    y: (i / 8) as f32 * 65.,
                },
                end: Position {
                    x: (i % 8) as f32 * 110. + 180.,
                    y: (i / 8) as f32 * 65. + 100.,
                },
                width: 4.,
            })
            .collect();
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let batches = cx.update(|window, _| window.path_batches());
    assert!(batches <= 2, "{batches} path batches for 64 shapes");
}
