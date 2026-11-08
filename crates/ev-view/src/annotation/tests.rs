use super::*;
use ev_gui::{
    Entity, EntityInputHandler, KeyUpEvent, Keystroke, Modifiers, TestAppContext, VisualTestContext,
};

fn image() -> Arc<RenderImage> {
    Arc::new(RenderImage::new(image::RgbaImage::new(1600, 1000)))
}

fn setup(cx: &mut TestAppContext) -> (Entity<Editor>, &mut VisualTestContext) {
    let (editor, cx) = cx.add_window_view(|window, cx| {
        cx.bind_keys(ev_view_ui::editor::bindings());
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

fn arrow(start: (f32, f32), end: (f32, f32), color: Color) -> Shape {
    Shape::stroke(
        Tool::Arrow,
        color,
        Stroke {
            start: Position {
                x: start.0,
                y: start.1,
            },
            end: Position { x: end.0, y: end.1 },
            width: 4.,
        },
    )
    .expect("arrow is a stroke tool")
}

fn rectangle(start: (f32, f32), end: (f32, f32), color: Color) -> Shape {
    Shape::stroke(
        Tool::Rectangle,
        color,
        Stroke {
            start: Position {
                x: start.0,
                y: start.1,
            },
            end: Position { x: end.0, y: end.1 },
            width: 4.,
        },
    )
    .expect("rectangle is a stroke tool")
}

/// The two ends of a two-point mark.
fn ends(shape: &Shape) -> (Position, Position) {
    match &shape.mark {
        Mark::Arrow(stroke)
        | Mark::Line(stroke)
        | Mark::Rectangle(stroke)
        | Mark::Ellipse(stroke) => (stroke.start, stroke.end),
        Mark::Freehand(..) | Mark::Text(_) => panic!("not a two-point mark"),
    }
}

fn stroke(editor: &Entity<Editor>, cx: &mut VisualTestContext) {
    let (start, end) = points(editor, cx);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
}

/// An editor that is not the window root, the way the preview nests it.
struct Nested(Entity<Editor>);

impl Render for Nested {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p(px(53.))
            .pt(px(127.))
            .child(self.0.clone())
    }
}

#[ev_gui::test]
fn a_label_lands_under_the_pointer_in_a_nested_editor(cx: &mut TestAppContext) {
    let (overlay, cx) = cx.add_window_view(|window, cx| {
        cx.bind_keys(ev_view_ui::editor::bindings());
        let editor = cx.new(|cx| {
            let image = Arc::new(RenderImage::new(image::RgbaImage::new(1600, 1000)));
            let editor = Editor::new(image, 1600, 1000, cx);
            editor.focus(window);
            editor
        });
        Nested(editor)
    });
    let editor = overlay.read_with(cx, |overlay, _| overlay.0.clone());
    cx.run_until_parked();
    let pressed = at(&editor, cx, 0.4, 0.4);
    cx.simulate_keystrokes("t");
    cx.simulate_click(pressed, Modifiers::default());
    cx.simulate_keystrokes("note");
    cx.simulate_keystrokes("enter");
    let sheet = editor.read_with(cx, |editor, _| editor.sheet());
    let drawn = cx.debug_bounds("annotation-text-0").expect("the label");
    assert!(
        (f32::from(drawn.origin.x) - f32::from(pressed.x)).abs() < 3.,
        "{drawn:?} pressed {pressed:?} sheet {sheet:?}"
    );
    assert!(
        (f32::from(drawn.origin.y) - f32::from(pressed.y)).abs() < 3.,
        "{drawn:?} pressed {pressed:?} sheet {sheet:?}"
    );
    cx.simulate_keystrokes("v");
    cx.simulate_click(pressed, Modifiers::default());
    let box_of = cx.debug_bounds("annotation-selection").expect("the box");
    assert!(
        (f32::from(box_of.origin.x) - f32::from(drawn.origin.x)).abs() < 3.,
        "{box_of:?} vs {drawn:?}"
    );
}

struct Overlay(Entity<Editor>);

impl Render for Overlay {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        ev_gui::deferred(
            ev_gui::anchored().position(point(px(0.), px(0.))).child(
                div()
                    .w(window.viewport_size().width)
                    .h(window.viewport_size().height)
                    .child(self.0.clone()),
            ),
        )
    }
}

#[ev_gui::test]
fn selection_reprojects_after_viewport_resize_without_another_input(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    editor.update(cx, |editor, cx| {
        editor
            .shapes
            .push(rectangle((200., 180.), (600., 400.), Color::Red));
        editor.selected = Some(0);
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_resize(size(px(700.), px(900.)));
    cx.run_until_parked();
    cx.simulate_vsync();
    cx.run_until_parked();
    let expected = editor.read_with(cx, |editor, _| {
        editor.origin() + point(px(200. * editor.scale()), px(180. * editor.scale()))
    });
    let selection = cx.debug_bounds("annotation-selection").unwrap();
    assert!(
        (f32::from(selection.origin.x - expected.x)).abs() < 3.,
        "{selection:?} vs {expected:?}"
    );
    assert!(
        (f32::from(selection.origin.y - expected.y)).abs() < 3.,
        "{selection:?} vs {expected:?}"
    );
}

#[ev_gui::test]
fn image_stays_inside_viewport_across_wide_and_narrow_resizes(cx: &mut TestAppContext) {
    let (overlay, cx) = cx.add_window_view(|window, cx| {
        cx.bind_keys(ev_view_ui::editor::bindings());
        let editor = cx.new(|cx| {
            let image = Arc::new(RenderImage::new(image::RgbaImage::new(1400, 900)));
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
        let (bounds, sheet, area) =
            editor.read_with(cx, |editor, _| (editor.bounds, editor.sheet(), editor.area));
        // the sheet is painted, not laid out, so the editor answers where it
        // lands: a press at the middle of the drawing element lands on the
        // middle of the image, which a double-counted origin would miss.
        let middle = editor.read_with(cx, |editor, _| editor.position(area.center()));
        assert!(
            (middle.x - 700.).abs() < 3. && (middle.y - 450.).abs() < 3.,
            "{middle:?} {area:?}"
        );
        assert!(
            (f32::from(sheet.size.width) - f32::from(bounds.size.width)).abs() < 0.01
                && (f32::from(sheet.size.height) - f32::from(bounds.size.height)).abs() < 0.01,
            "fit zoom shows the whole fitted sheet: {sheet:?} vs {bounds:?}"
        );
        assert!(area.left() >= -px(0.01) && area.right() <= viewport.width + px(0.01));
        assert!(sheet.bottom() <= viewport.height + px(0.01), "{sheet:?}");
        assert!(sheet.origin.x >= -px(0.01), "{sheet:?}");
        assert!(sheet.right() <= viewport.width + px(0.01), "{sheet:?}");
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

#[ev_gui::test]
fn real_drag_tools_history_and_outside_release(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    stroke(&editor, cx);
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 1);
        let (start, end) = ends(&editor.shapes[0]);
        assert!((start.x - 320.).abs() < 1.);
        assert!((end.y - 800.).abs() < 1.);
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
        assert!(matches!(editor.shapes[1].mark, Mark::Rectangle(_)));
        assert_eq!(ends(&editor.shapes[1]).1, Position { x: 0., y: 0. });
    });
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes.len(), 1));
    cx.simulate_keystrokes("cmd-shift-z");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes.len(), 2));
    cx.simulate_keystrokes("ctrl-z");
    stroke(&editor, cx);
    editor.read_with(cx, |editor, _| assert_eq!(editor.undone.len(), 0));
}

#[ev_gui::test]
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

#[ev_gui::test]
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

#[ev_gui::test]
fn resize_cancels_live_stroke_and_the_shape_cap_holds(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    let (start, _) = points(&editor, cx);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_resize(size(px(700.), px(500.)));
    cx.run_until_parked();
    // the press that the resize interrupted is over.
    cx.simulate_mouse_up(
        at(&editor, cx, 0.2, 0.2),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| assert!(editor.live.is_none()));
    cx.update(|_, cx| {
        editor.update(cx, |editor, cx| {
            editor.shapes = vec![arrow((10., 10.), (40., 40.), Color::Red); MAX_SHAPES - 1];
            cx.notify();
        });
    });
    // one mark still fits; the next is refused, and records nothing.
    stroke(&editor, cx);
    stroke(&editor, cx);
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), MAX_SHAPES);
        assert_eq!(editor.history.len(), 1, "only drawn marks are recorded");
    });
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), MAX_SHAPES - 1);
        assert_eq!(editor.undone.len(), 1);
    });
    cx.simulate_keystrokes("cmd-shift-z");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), MAX_SHAPES);
        assert_eq!(editor.undone.len(), 0);
    });
    cx.simulate_keystrokes("cmd-z");
    stroke(&editor, cx);
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), MAX_SHAPES);
        assert_eq!(editor.undone.len(), 0, "drawing clears what redo held");
        assert_eq!(editor.history.len(), 1, "the dropped steps stay dropped");
    });
}

/// The screen point of a fraction of the sheet, for presses and drags.
fn at(editor: &Entity<Editor>, cx: &VisualTestContext, x: f32, y: f32) -> Point<Pixels> {
    editor.read_with(cx, |editor, _| {
        editor.bounds.origin + point(editor.bounds.size.width * x, editor.bounds.size.height * y)
    })
}

fn drag_from(start: Point<Pixels>, end: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
}

#[ev_gui::test]
fn select_moves_a_mark_and_undo_puts_it_back(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    stroke(&editor, cx);
    cx.simulate_keystrokes("v");
    let edge = at(&editor, cx, 0.2, 0.2);
    cx.simulate_click(edge, Modifiers::default());
    editor.read_with(cx, |editor, _| assert_eq!(editor.selected, Some(0)));
    assert!(
        cx.debug_bounds("annotation-selection").is_some(),
        "the selected mark shows its box"
    );
    assert!(
        cx.debug_bounds("annotation-handle-0").is_some(),
        "the selected mark shows its handles"
    );
    let moved = at(&editor, cx, 0.3, 0.3);
    drag_from(edge, moved, cx);
    editor.read_with(cx, |editor, _| {
        let (low, _) = editor.shapes[0].bounds();
        assert!((low.x - 1600. * 0.3).abs() < 8., "{low:?}");
        assert!((low.y - 1000. * 0.3).abs() < 8., "{low:?}");
        assert_eq!(editor.history.len(), 2, "the move is one step");
    });
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| {
        let (low, _) = editor.shapes[0].bounds();
        assert!((low.x - 1600. * 0.2).abs() < 8., "{low:?}");
    });
}

#[ev_gui::test]
fn undo_while_a_label_is_open_takes_the_step_before_it(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("r");
    drag_from(at(&editor, cx, 0.1, 0.1), at(&editor, cx, 0.3, 0.3), cx);
    cx.simulate_keystrokes("t");
    cx.simulate_click(at(&editor, cx, 0.5, 0.5), Modifiers::default());
    cx.simulate_keystrokes("hi");
    // the label is not a step until it is finished, so undo must finish it
    // and then take that step: no step may describe another mark, and redo
    // must bring the label back once, not a copy beside it.
    click(cx, "annotation-Undo");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.editing, None, "the label is finished, not stranded");
        assert_eq!(editor.shapes.len(), 1);
        assert!(editor.shapes[0].label().is_none(), "the rectangle is left");
    });
    click(cx, "annotation-Redo");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 2, "redo brings the label back once");
        let labels = editor
            .shapes
            .iter()
            .filter_map(Shape::label)
            .map(|text| text.body.to_string())
            .collect::<Vec<_>>();
        assert_eq!(labels, ["hi"]);
    });
}

#[ev_gui::test]
fn delete_during_a_drag_does_not_move_the_mark_that_takes_its_place(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("r");
    drag_from(at(&editor, cx, 0.1, 0.1), at(&editor, cx, 0.3, 0.3), cx);
    drag_from(at(&editor, cx, 0.6, 0.6), at(&editor, cx, 0.8, 0.8), cx);
    let second = editor.read_with(cx, |editor, _| editor.shapes[1].bounds());
    cx.simulate_keystrokes("v");
    let grabbed = at(&editor, cx, 0.1, 0.1);
    cx.simulate_mouse_down(grabbed, MouseButton::Left, Modifiers::default());
    cx.simulate_keystrokes("delete");
    cx.simulate_mouse_move(
        at(&editor, cx, 0.35, 0.35),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        at(&editor, cx, 0.35, 0.35),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 1);
        assert_eq!(editor.shapes[0].bounds(), second, "the survivor stays put");
    });
}

#[ev_gui::test]
fn moving_a_label_wider_than_the_sheet_does_not_panic(cx: &mut TestAppContext) {
    let (editor, cx) = cx.add_window_view(|window, cx| {
        cx.bind_keys(ev_view_ui::editor::bindings());
        let image = Arc::new(RenderImage::new(image::RgbaImage::new(100, 150)));
        let editor = Editor::new(image, 100, 150, cx);
        editor.focus(window);
        editor
    });
    cx.run_until_parked();
    editor.update(cx, |editor, cx| {
        editor.shapes = vec![Shape::text(
            Color::Black,
            Position { x: 2., y: 20. },
            32.,
            "hello world".into(),
            crate::annotation::text::width("hello world", 32.),
        )];
        editor.selected = Some(0);
        editor.tool = Tool::Select;
        cx.notify();
    });
    cx.run_until_parked();
    let start = at(&editor, cx, 0.3, 0.4);
    let moved = at(&editor, cx, 0.35, 0.45);
    drag_from(start, moved, cx);
    editor.read_with(cx, |editor, _| {
        let (low, high) = editor.shapes[0].bounds();
        assert!(high.x > 100., "the label is wider than the sheet");
        assert!(low.x.is_finite() && low.y.is_finite());
    });
}

#[ev_gui::test]
fn resizing_an_ellipse_keeps_the_segment_budget_and_drag_history(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    editor.update(cx, |editor, cx| {
        let ellipse = |start, end| {
            Shape::stroke(
                Tool::Ellipse,
                Color::Red,
                Stroke {
                    start,
                    end,
                    width: 4.,
                },
            )
            .unwrap()
        };
        editor.shapes =
            vec![ellipse(Position { x: 0., y: 0. }, Position { x: 1000., y: 1000. }); 46];
        editor.shapes.push(ellipse(
            Position { x: 800., y: 100. },
            Position { x: 820., y: 120. },
        ));
        editor.selected = Some(46);
        editor.tool = Tool::Select;
        cx.notify();
    });
    cx.run_until_parked();
    let original = editor.read_with(cx, |editor, _| editor.shapes[46].clone());
    let start = at(&editor, cx, 0.5125, 0.12);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        at(&editor, cx, 0.51875, 0.13),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    let valid = editor.read_with(cx, |editor, _| editor.shapes[46].clone());
    cx.simulate_mouse_move(
        at(&editor, cx, 0.9375, 0.9),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    editor.read_with(cx, |editor, _| {
        assert!(editor.segments() <= MAX_SEGMENTS, "{}", editor.segments());
        assert_eq!(editor.shapes[46], valid);
        assert!(editor.error.is_some());
    });
    let end = at(&editor, cx, 0.525, 0.14);
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.history.len(), 1);
        assert!(editor.error.is_none());
        assert!(
            geometry::Source::blank(1600, 1000)
                .export(&editor.shapes)
                .is_ok()
        );
    });
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes[46], original));
    editor.update(cx, |editor, cx| {
        editor.selected = Some(46);
        cx.notify();
    });
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        at(&editor, cx, 0.9375, 0.9),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes[46], original));
}

#[ev_gui::test]
fn a_stroke_that_would_pass_the_segment_budget_is_not_kept(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    editor.update(cx, |editor, cx| {
        // one point short of the budget leaves no room for another stroke.
        let points: Arc<Vec<Position>> = Arc::new(vec![
            Position { x: 10., y: 10. };
            crate::annotation::geometry::MAX_SEGMENTS
                - 1
        ]);
        editor.shapes = vec![Shape {
            color: Color::Red,
            mark: Mark::Freehand(
                Stroke {
                    start: Position { x: 10., y: 10. },
                    end: Position { x: 10., y: 10. },
                    width: 2.,
                },
                points,
            ),
        }];
        editor.seed_ids();
        editor.history = vec![Step::Add {
            shape: editor.shapes[0].clone(),
            id: editor.ids[0].clone(),
        }];
        cx.notify();
    });
    cx.simulate_keystrokes("r");
    drag_from(at(&editor, cx, 0.2, 0.2), at(&editor, cx, 0.6, 0.6), cx);
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 1, "the budget refuses the box");
        assert!(editor.error.is_some(), "and says why");
    });
}

#[ev_gui::test]
fn the_selection_box_sits_on_the_mark_inside_the_drawing_element(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("r");
    drag_from(at(&editor, cx, 0.2, 0.2), at(&editor, cx, 0.6, 0.5), cx);
    cx.simulate_keystrokes("v");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    let (box_of, sheet, scale) = editor.read_with(cx, |editor, _| {
        (editor.shapes[0].bounds(), editor.sheet(), editor.scale())
    });
    let drawn = cx.debug_bounds("annotation-selection").expect("the box");
    // the box wraps the mark, where the sheet puts it on screen.
    let expected_x = f32::from(sheet.origin.x) + box_of.0.x * scale;
    let expected_y = f32::from(sheet.origin.y) + box_of.0.y * scale;
    assert!(
        (f32::from(drawn.origin.x) - expected_x).abs() < 2.,
        "{drawn:?} {expected_x}"
    );
    assert!(
        (f32::from(drawn.origin.y) - expected_y).abs() < 2.,
        "{drawn:?} {expected_y}"
    );
}

#[ev_gui::test]
fn a_click_on_nothing_deselects_and_escape_drops_the_selection_first(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    stroke(&editor, cx);
    cx.simulate_keystrokes("v");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    editor.read_with(cx, |editor, _| assert_eq!(editor.selected, Some(0)));
    cx.simulate_click(at(&editor, cx, 0.6, 0.4), Modifiers::default());
    editor.read_with(cx, |editor, _| assert_eq!(editor.selected, None));
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    editor.read_with(cx, |editor, _| assert_eq!(editor.selected, Some(0)));
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.selected, None);
        assert_eq!(editor.shapes.len(), 1, "the mark stays");
    });
}

#[ev_gui::test]
fn a_corner_handle_resizes_the_mark_about_the_opposite_corner(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("r");
    drag_from(at(&editor, cx, 0.2, 0.2), at(&editor, cx, 0.5, 0.5), cx);
    cx.simulate_keystrokes("v");
    // take the handle first, then drag it out from the top-left anchor.
    cx.simulate_click(at(&editor, cx, 0.5, 0.5), Modifiers::default());
    drag_from(at(&editor, cx, 0.5, 0.5), at(&editor, cx, 0.75, 0.75), cx);
    editor.read_with(cx, |editor, _| {
        let (low, high) = editor.shapes[0].bounds();
        assert!(
            (low.x - 1600. * 0.2).abs() < 8.,
            "the anchor stays: {low:?}"
        );
        assert!(
            (low.y - 1000. * 0.2).abs() < 8.,
            "the anchor stays: {low:?}"
        );
        assert!((high.x - 1600. * 0.75).abs() < 8., "{high:?}");
        assert!((high.y - 1000. * 0.75).abs() < 8., "{high:?}");
    });
}

#[ev_gui::test]
fn toolbar_undo_restores_the_only_deleted_mark(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    stroke(&editor, cx);
    let before = editor.read_with(cx, |editor, _| editor.shapes.clone());
    cx.simulate_keystrokes("v");
    cx.simulate_click(at(&editor, cx, 0.5, 0.5), Modifiers::default());
    cx.simulate_keystrokes("backspace");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes, []));
    click(cx, "annotation-Undo");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes, before));
}

#[ev_gui::test]
fn delete_removes_the_selection_and_undo_restores_its_place(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("r");
    drag_from(at(&editor, cx, 0.1, 0.1), at(&editor, cx, 0.3, 0.3), cx);
    drag_from(at(&editor, cx, 0.5, 0.5), at(&editor, cx, 0.7, 0.7), cx);
    cx.simulate_keystrokes("v");
    cx.simulate_click(at(&editor, cx, 0.1, 0.1), Modifiers::default());
    editor.read_with(cx, |editor, _| assert_eq!(editor.selected, Some(0)));
    cx.simulate_keystrokes("delete");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 1);
        assert_eq!(editor.selected, None);
        let (low, _) = editor.shapes[0].bounds();
        assert!(low.x > 1600. * 0.4, "the second mark keeps its place");
    });
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 2);
        let (low, _) = editor.shapes[0].bounds();
        assert!(low.x < 1600. * 0.2, "undo restores the first mark's place");
    });
}

#[ev_gui::test]
fn enter_reedits_a_selected_label_and_escape_restores_it(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("t");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    cx.simulate_keystrokes("hi enter v enter");
    editor.read_with(cx, |editor, _| assert_eq!(editor.editing, Some(0)));
    cx.simulate_keystrokes("x escape");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes[0].label().unwrap().body.as_ref(), "hi");
        assert_eq!(editor.history.len(), 1);
    });
}

#[ev_gui::test]
fn the_text_tool_types_a_label_into_the_sheet(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("t");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 1);
        assert_eq!(editor.editing, Some(0));
    });
    assert!(
        cx.debug_bounds("annotation-text-0").is_some(),
        "the label layer draws the mark"
    );
    cx.simulate_keystrokes("hi");
    editor.read_with(cx, |editor, _| {
        let label = editor.shapes[0].label().expect("a label");
        assert_eq!(label.body.as_ref(), "hi");
        assert!(label.width > 0.);
        assert_eq!(label.size, text_size(Weight::Medium));
    });
    cx.simulate_keystrokes("backspace");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes[0].label().unwrap().body.as_ref(), "h");
    });
    cx.simulate_keystrokes("enter");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.editing, None);
        assert_eq!(editor.history.len(), 1, "the label is one step");
        assert_eq!(editor.selected, Some(0));
    });
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes.len(), 0));
}

#[ev_gui::test]
fn an_empty_label_leaves_no_mark_and_a_click_elsewhere_finishes_it(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("t");
    cx.simulate_click(at(&editor, cx, 0.3, 0.3), Modifiers::default());
    editor.read_with(cx, |editor, _| assert_eq!(editor.editing, Some(0)));
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 0, "an empty label is not a mark");
        assert_eq!(editor.editing, None);
        assert_eq!(editor.history.len(), 0);
    });
    cx.simulate_click(at(&editor, cx, 0.3, 0.3), Modifiers::default());
    cx.simulate_keystrokes("hello");
    cx.simulate_click(at(&editor, cx, 0.1, 0.1), Modifiers::default());
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 2, "the press starts the next label");
        assert_eq!(editor.shapes[0].label().unwrap().body.as_ref(), "hello");
        assert_eq!(editor.editing, Some(1), "a press elsewhere finishes it");
    });
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 1);
        assert_eq!(editor.history.len(), 1);
    });
}

#[ev_gui::test]
fn a_label_reaches_the_export_as_glyphs(_cx: &mut TestAppContext) {
    let shape = Shape::text(
        Color::Black,
        Position { x: 20., y: 30. },
        32.,
        "note".into(),
        crate::annotation::text::width("note", 32.),
    );
    let shapes = vec![shape];
    let source = geometry::Source::blank(400, 200);
    let bytes = source.export(&shapes).expect("an exported sheet");
    let pixels = image::load_from_memory(&bytes).unwrap().to_rgba8();
    assert_eq!(pixels.dimensions(), (400, 200));
    let ink = pixels
        .pixels()
        .filter(|pixel| pixel.0 != [255, 255, 255, 255])
        .count();
    assert!(ink > 40, "the label must be drawn, got {ink} inked pixels");
}

#[ev_gui::test]
fn a_label_lands_where_it_was_typed_and_at_its_weight_size(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    let typed = at(&editor, cx, 0.25, 0.4);
    cx.simulate_keystrokes("t");
    cx.simulate_click(typed, Modifiers::default());
    cx.simulate_keystrokes("note");
    cx.simulate_keystrokes("enter");
    let (label, sheet, bounds) = editor.read_with(cx, |editor, _| {
        (
            editor.shapes[0].label().expect("a label").clone(),
            editor.sheet(),
            editor.bounds,
        )
    });
    assert_eq!(label.size, text_size(Weight::Medium));
    // the image point is the click mapped through the fitted sheet.
    let expected_x = (f32::from(typed.x - bounds.origin.x) / f32::from(bounds.size.width)) * 1600.;
    let expected_y = (f32::from(typed.y - bounds.origin.y) / f32::from(bounds.size.height)) * 1000.;
    assert!(
        (label.at.x - expected_x).abs() < 2.,
        "{label:?} {expected_x}"
    );
    assert!(
        (label.at.y - expected_y).abs() < 2.,
        "{label:?} {expected_y}"
    );
    // and the window draws it there, at the fitted scale.
    let scale = f32::from(sheet.size.width) / 1600.;
    let drawn = cx.debug_bounds("annotation-text-0").expect("the label");
    assert!(
        (f32::from(drawn.origin.x) - f32::from(sheet.origin.x) - label.at.x * scale).abs() < 2.,
        "{drawn:?} {sheet:?}"
    );
    assert!(
        (f32::from(drawn.origin.y) - f32::from(sheet.origin.y) - label.at.y * scale).abs() < 2.,
        "{drawn:?} {sheet:?}"
    );
}

#[ev_gui::test]
fn applying_a_label_being_typed_commits_it_first(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    cx.update(|_, cx| {
        let events = events.clone();
        cx.subscribe(&editor, move |_, event, _| {
            if let EditorEvent::Save(shapes) = event {
                events.borrow_mut().push(shapes.len());
            }
        })
        .detach();
    });
    cx.simulate_keystrokes("t");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    cx.simulate_keystrokes("hi");
    // a label that is still being typed is a mark, so Apply takes it.
    click(cx, "annotation-Apply");
    assert_eq!(*events.borrow(), [1]);
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.editing, None);
        assert!(editor.saving);
        let label = editor.shapes[0].label().expect("the label is applied");
        assert_eq!(label.body.as_ref(), "hi");
    });
}

#[ev_gui::test]
fn an_empty_label_being_typed_leaves_nothing_to_apply(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("t");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    click(cx, "annotation-Apply");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 0);
        assert!(!editor.saving);
        assert_eq!(editor.history.len(), 0);
    });
}

#[ev_gui::test]
fn the_wheel_zooms_about_the_pointer_and_zero_fits_the_sheet(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    let pointer = at(&editor, cx, 0.3, 0.4);
    let before = editor.read_with(cx, |editor, _| editor.untouched(pointer));
    cx.simulate_event(ev_gui::ScrollWheelEvent {
        position: pointer,
        delta: ev_gui::ScrollDelta::Lines(point(0., 2.)),
        modifiers: Modifiers::default(),
        touch_phase: ev_gui::TouchPhase::Moved,
    });
    editor.read_with(cx, |editor, _| {
        assert!(editor.zoom > 1., "the wheel zooms in: {}", editor.zoom);
        let after = editor.untouched(pointer);
        assert!(
            (after.x - before.x).abs() < 1.5 && (after.y - before.y).abs() < 1.5,
            "the pixel under the pointer stays put: {before:?} -> {after:?}"
        );
        assert!(
            editor.pan.x.abs() > 0.1 || editor.pan.y.abs() > 0.1,
            "zooming moves the window into the sheet"
        );
        assert!(editor.sheet().size.width > editor.bounds.size.width);
    });
    cx.simulate_keystrokes("0");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.zoom, 1.);
        assert_eq!(editor.pan, Position { x: 0., y: 0. });
    });
}

#[ev_gui::test]
fn space_drag_pans_a_zoomed_sheet_and_draws_nothing(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    editor.update(cx, |editor, cx| {
        editor.zoom = 4.;
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("space");
    drag_from(at(&editor, cx, 0.5, 0.5), at(&editor, cx, 0.4, 0.4), cx);
    editor.read_with(cx, |editor, _| {
        assert!(
            editor.pan.x > 0.1 || editor.pan.y > 0.1,
            "the drag moved the window: {:?}",
            editor.pan
        );
        assert_eq!(editor.shapes.len(), 0, "panning draws nothing");
    });
    cx.simulate_event(ev_gui::KeyUpEvent {
        keystroke: ev_gui::Keystroke::parse("space").unwrap(),
    });
    let (start, end) = points(&editor, cx);
    drag_from(start, end, cx);
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes.len(), 1));
}

#[ev_gui::test]
fn the_toolbar_restyles_the_selected_mark(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    stroke(&editor, cx);
    cx.simulate_keystrokes("v");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    click(cx, "annotation-Blue");
    click(cx, "annotation-Thick");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes[0].color, Color::Blue);
        assert_eq!(editor.shapes[0].weight(), Some(Weight::Thick));
    });
    cx.simulate_keystrokes("cmd-z");
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes[0].color, Color::Red);
        assert_eq!(editor.shapes[0].weight(), Some(Weight::Medium));
    });
}

#[ev_gui::test]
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

#[ev_gui::test]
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
            assert_eq!(ends(shape).1, Position { x: 1600., y: 1000. });
        }
    });
}

#[ev_gui::test]
fn toolbar_swatches_tools_and_disabled_history(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    click(cx, "annotation-Undo");
    click(cx, "annotation-Redo");
    click(cx, "annotation-Rectangle");
    click(cx, "annotation-Blue");
    stroke(&editor, cx);
    editor.read_with(cx, |editor, _| {
        assert!(matches!(editor.shapes[0].mark, Mark::Rectangle(_)));
        assert_eq!(editor.shapes[0].color, Color::Blue);
    });
    click(cx, "annotation-Undo");
    click(cx, "annotation-Redo");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes.len(), 1));
}

#[ev_gui::test]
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

/// Overlapping shapes draw their paths in a batch or two: the GPU ends
/// its main pass for each batch of paths, so a frame of many shapes must
/// not alternate paths with other primitives.
#[ev_gui::test]
fn many_shapes_draw_in_few_path_batches(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    editor.update(cx, |editor, cx| {
        editor.shapes = (0..64)
            .map(|i| {
                let start = ((i % 8) as f32 * 110., (i / 8) as f32 * 65.);
                let end = (start.0 + 180., start.1 + 100.);
                let color = [Color::Red, Color::Blue, Color::Yellow][i % 3];
                if i % 2 == 0 {
                    arrow(start, end, color)
                } else {
                    rectangle(start, end, color)
                }
            })
            .collect();
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    let batches = cx.update(|window, _| window.path_batches());
    assert!(batches <= 2, "{batches} path batches for 64 shapes");
}

#[ev_gui::test]
fn moving_tracks_the_whole_drag_and_escape_restores_it(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("r");
    drag_from(at(&editor, cx, 0.2, 0.2), at(&editor, cx, 0.5, 0.5), cx);
    let original = editor.read_with(cx, |editor, _| editor.shapes[0].clone());
    cx.simulate_keystrokes("v");
    let start = at(&editor, cx, 0.35, 0.2);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    for delta in [10., 30.] {
        cx.simulate_mouse_move(
            start + point(px(delta), px(delta)),
            Some(MouseButton::Left),
            Modifiers::default(),
        );
    }
    editor.read_with(cx, |editor, _| {
        let distance = (editor.shapes[0].bounds().0.x - original.bounds().0.x) * editor.scale();
        assert!((distance - 30.).abs() < 1., "moved {distance} points");
    });
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes[0], original));
}

#[ev_gui::test]
fn selection_handles_center_on_the_selection_corners(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("r");
    drag_from(at(&editor, cx, 0.2, 0.2), at(&editor, cx, 0.5, 0.5), cx);
    cx.simulate_keystrokes("v");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    cx.run_until_parked();
    let selected = cx.debug_bounds("annotation-selection").unwrap();
    let handle = cx.debug_bounds("annotation-handle-0").unwrap();
    assert!((f32::from(handle.center().x - selected.origin.x)).abs() < 2.);
    assert!((f32::from(handle.center().y - selected.origin.y)).abs() < 2.);
}

#[ev_gui::test]
fn axis_aligned_lines_resize_without_moving_the_fixed_endpoint(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    for tool in [Tool::Line, Tool::Arrow] {
        for vertical in [false, true] {
            for reversed in [false, true] {
                for moved in [Position { x: 800., y: 800. }, Position { x: 100., y: 100. }] {
                    let fixed = Position { x: 320., y: 200. };
                    let old = if vertical {
                        Position { x: 320., y: 600. }
                    } else {
                        Position { x: 640., y: 200. }
                    };
                    let (start, end) = if reversed { (old, fixed) } else { (fixed, old) };
                    let original = Shape::stroke(
                        tool,
                        Color::Red,
                        Stroke {
                            start,
                            end,
                            width: 4.,
                        },
                    )
                    .unwrap();
                    editor.update(cx, |editor, cx| {
                        editor.shapes = vec![original.clone()];
                        editor.selected = Some(0);
                        editor.tool = Tool::Select;
                        editor.history.clear();
                        cx.notify();
                    });
                    cx.run_until_parked();
                    drag_from(
                        at(&editor, cx, old.x / 1600., old.y / 1000.),
                        at(&editor, cx, moved.x / 1600., moved.y / 1000.),
                        cx,
                    );
                    editor.read_with(cx, |editor, _| {
                        let expected = if reversed { (moved, fixed) } else { (fixed, moved) };
                        let actual = ends(&editor.shapes[0]);
                        assert!(actual.0.distance(expected.0) < 0.1 && actual.1.distance(expected.1) < 0.1,
                            "{tool:?}, vertical={vertical}, reversed={reversed}: {actual:?} != {expected:?}");
                    });
                    cx.simulate_keystrokes("cmd-z");
                    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes, vec![original]));
                }
            }
        }
    }
}

#[ev_gui::test]
fn zoomed_labels_stay_clipped_to_the_drawing_viewport(cx: &mut TestAppContext) {
    let (overlay, cx) = cx.add_window_view(|window, cx| {
        Nested(cx.new(|cx| {
            let mut editor = Editor::new(image(), 1600, 1000, cx);
            editor.inline = true;
            editor.focus(window);
            editor
        }))
    });
    let editor = overlay.read_with(cx, |overlay, _| overlay.0.clone());
    cx.run_until_parked();
    editor.update(cx, |editor, cx| {
        editor.zoom = 4.;
        editor.pan = Position { x: 0., y: 250. };
        editor.shapes = vec![Shape::text(
            Color::Red,
            Position { x: 200., y: 235. },
            32.,
            "Clip".into(),
            text::width("Clip", 32.),
        )];
        cx.notify();
    });
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.start_label(0, true, window, cx);
            editor.set_selection(Vec::new());
        });
        window.draw(cx).clear();
    });
    let area = editor.read_with(cx, |editor, _| editor.area);
    assert!(area.size.height > px(0.));
    cx.update(|window, _| {
        let area = area.scale(window.scale_factor());
        // headless glyph rasters are empty; probe the focused native caret clip.
        let carets = window.quad_paints();
        assert!(
            !carets.is_empty(),
            "partially visible label caret must paint"
        );
        for (_, mask) in carets {
            assert!(
                mask.origin.x >= area.origin.x
                    && mask.origin.y >= area.origin.y
                    && mask.right() <= area.right()
                    && mask.bottom() <= area.bottom(),
                "glyph clip {mask:?} escapes drawing viewport {area:?}"
            );
        }
    });
}

#[ev_gui::test]
fn native_label_input_paints_above_completed_strokes(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    editor.update(cx, |editor, cx| {
        editor.inline = true;
        let line = |color| {
            Shape::stroke(
                Tool::Line,
                color,
                Stroke {
                    start: Position { x: 100., y: 250. },
                    end: Position { x: 800., y: 250. },
                    width: 8.,
                },
            )
            .unwrap()
        };
        editor.shapes = vec![
            line(Color::Red),
            Shape::text(
                Color::Black,
                Position { x: 300., y: 200. },
                64.,
                "I".into(),
                text::width("I", 64.),
            ),
            line(Color::Blue),
        ];
        cx.notify();
    });
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.start_label(1, true, window, cx);
            editor.set_selection(Vec::new());
        });
        window.draw(cx).clear();
    });
    cx.update(|window, _| {
        let strokes = window.path_draw_orders();
        let labels = window.quad_paints();
        assert_eq!(strokes.len(), 2);
        assert_eq!(labels.len(), 1);
        assert!(
            strokes[0] < strokes[1] && strokes[1] < labels[0].0,
            "stroke orders {strokes:?}, label layer {labels:?}"
        );
    });
}

#[ev_gui::test]
fn preview_does_not_change_scene_selection_export_or_history(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    let original = rectangle((320., 200.), (640., 400.), Color::Red);
    let ghost = rectangle((320., 200.), (640., 400.), Color::Blue);
    let source = geometry::Source::blank(1600, 1000);
    editor.update(cx, |editor, cx| {
        editor
            .load_scene(vec![("original".into(), original.clone())], cx)
            .unwrap();
        editor
            .append_additions(
                vec![("added".into(), arrow((10., 20.), (80., 90.), Color::Green))],
                cx,
            )
            .unwrap();
        editor.preview_additions(vec![ghost.clone()], cx).unwrap();
        let before = source.export(editor.shapes()).unwrap();
        assert_eq!(
            editor.scene().map(|(id, _)| id).collect::<Vec<_>>(),
            vec!["original", "added"]
        );
        assert!(
            editor
                .preview_additions(vec![arrow((-1., 0.), (1., 1.), Color::Red)], cx)
                .is_err()
        );
        assert_eq!(editor.preview, vec![ghost.clone()]);
        assert_eq!(source.export(editor.shapes()).unwrap(), before);
    });
    cx.simulate_keystrokes("v");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    editor.update(cx, |editor, cx| {
        assert_eq!(editor.selected_ids(), vec!["original"]);
        editor.undo();
        assert_eq!(editor.shapes(), &[original]);
        editor.redo();
        assert_eq!(editor.shapes().len(), 2);
        editor.preview_additions(vec![], cx).unwrap();
        assert_eq!(editor.preview, Vec::<Shape>::new());
    });
}

#[ev_gui::test]
fn loading_another_scene_clears_the_previous_proposal_preview(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    editor.update(cx, |editor, cx| {
        editor
            .preview_additions(vec![arrow((10., 20.), (80., 90.), Color::Green)], cx)
            .unwrap();
        editor.load_scene(vec![], cx).unwrap();
        assert_eq!(editor.preview, Vec::<Shape>::new());
    });
}

#[ev_gui::test]
fn scene_additions_are_one_undo_step_and_invalid_batches_are_atomic(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    let initial = arrow((10., 20.), (80., 90.), Color::Red);
    let added = [
        rectangle((100., 100.), (150., 150.), Color::Blue),
        arrow((200., 200.), (250., 250.), Color::Green),
    ];
    editor.update(cx, |editor, cx| {
        editor
            .load_scene(vec![("original".into(), initial.clone())], cx)
            .unwrap();
        editor
            .append_additions(
                vec![
                    ("a".into(), added[0].clone()),
                    ("b".into(), added[1].clone()),
                ],
                cx,
            )
            .unwrap();
        assert_eq!(
            editor.shapes(),
            &[initial.clone(), added[0].clone(), added[1].clone()]
        );
        editor.undo();
        assert_eq!(editor.shapes(), std::slice::from_ref(&initial));
        editor.redo();
        assert_eq!(editor.shapes().len(), 3);
        let invalid = arrow((-1., 0.), (1., 1.), Color::Red);
        assert!(
            editor
                .append_additions(
                    vec![("c".into(), added[0].clone()), ("bad".into(), invalid)],
                    cx
                )
                .is_err()
        );
        assert_eq!(editor.shapes().len(), 3);
        editor.undo();
        assert_eq!(editor.shapes(), &[initial]);
    });
}

#[ev_gui::test]
fn scene_ids_survive_delete_undo_redo_and_reject_duplicates(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    let first = arrow((10., 20.), (80., 90.), Color::Red);
    let second = rectangle((100., 100.), (150., 150.), Color::Blue);
    editor.update(cx, |editor, cx| {
        editor
            .load_scene(
                vec![("one".into(), first), ("two".into(), second.clone())],
                cx,
            )
            .unwrap();
        editor.selected = Some(0);
        assert_eq!(editor.selected_ids(), vec!["one"]);
        editor.delete();
        assert_eq!(
            editor.scene().map(|(id, _)| id).collect::<Vec<_>>(),
            vec!["two"]
        );
        editor.undo();
        assert_eq!(
            editor.scene().map(|(id, _)| id).collect::<Vec<_>>(),
            vec!["one", "two"]
        );
        editor.redo();
        assert_eq!(
            editor.scene().map(|(id, _)| id).collect::<Vec<_>>(),
            vec!["two"]
        );
        assert!(
            editor
                .append_additions(vec![("two".into(), second)], cx)
                .is_err()
        );
        assert_eq!(
            editor.scene().map(|(id, _)| id).collect::<Vec<_>>(),
            vec!["two"]
        );
    });
}

#[ev_gui::test]
fn shift_selects_multiple_marks_and_delete_undo_is_atomic(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    editor.update(cx, |editor, cx| {
        editor
            .load_scene(
                vec![
                    (
                        "one".into(),
                        rectangle((320., 200.), (640., 400.), Color::Red),
                    ),
                    (
                        "two".into(),
                        rectangle((960., 600.), (1280., 800.), Color::Blue),
                    ),
                ],
                cx,
            )
            .unwrap();
    });
    cx.simulate_keystrokes("v");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    cx.simulate_click(
        at(&editor, cx, 0.6, 0.6),
        Modifiers {
            shift: true,
            ..Default::default()
        },
    );
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.selected_ids(), vec!["one", "two"]);
    });
    cx.simulate_keystrokes("backspace");
    editor.read_with(cx, |editor, _| assert_eq!(editor.shapes().len(), 0));
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| {
        assert_eq!(
            editor.scene().map(|(id, _)| id).collect::<Vec<_>>(),
            vec!["one", "two"]
        );
    });
}

#[ev_gui::test]
fn marquee_group_move_style_and_duplicate_are_atomic(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    let first = rectangle((320., 200.), (640., 400.), Color::Red);
    let second = rectangle((960., 600.), (1280., 800.), Color::Blue);
    editor.update(cx, |editor, cx| {
        editor
            .load_scene(
                vec![
                    ("one".into(), first.clone()),
                    ("two".into(), second.clone()),
                ],
                cx,
            )
            .unwrap();
    });
    cx.simulate_keystrokes("v");
    drag_from(at(&editor, cx, 0.1, 0.1), at(&editor, cx, 0.9, 0.9), cx);
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.selected_ids(), vec!["one", "two"]);
    });
    let start = at(&editor, cx, 0.3, 0.2);
    let end = at(&editor, cx, 0.35, 0.25);
    drag_from(start, end, cx);
    editor.read_with(cx, |editor, _| {
        assert_ne!(editor.shapes()[0], first);
        assert_ne!(editor.shapes()[1], second);
    });
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes(), &[first.clone(), second.clone()]);
    });
    drag_from(at(&editor, cx, 0.1, 0.1), at(&editor, cx, 0.9, 0.9), cx);
    editor.update(cx, |editor, _| {
        editor.restyle(|shape| shape.color = Color::Green);
    });
    editor.read_with(cx, |editor, _| {
        assert!(editor.shapes().iter().all(|s| s.color == Color::Green));
    });
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes(), &[first.clone(), second.clone()]);
    });
    drag_from(at(&editor, cx, 0.1, 0.1), at(&editor, cx, 0.9, 0.9), cx);
    cx.simulate_keystrokes("cmd-d");
    let ids = editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes().len(), 4);
        editor
            .scene()
            .map(|(id, _)| id.to_string())
            .collect::<Vec<_>>()
    });
    assert_ne!(ids[2], ids[3]);
    assert_eq!(ids[2].len(), 32);
    assert_eq!(ids[3].len(), 32);
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes(), &[first, second]);
    });
    cx.simulate_keystrokes("cmd-shift-z");
    editor.read_with(cx, |editor, _| {
        assert_eq!(
            editor.scene().map(|(id, _)| id).collect::<Vec<_>>(),
            ids.iter().map(String::as_str).collect::<Vec<_>>()
        );
    });
}

#[ev_gui::test]
fn escape_restores_all_group_origins_during_drag(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    let first = rectangle((320., 200.), (640., 400.), Color::Red);
    let second = rectangle((960., 600.), (1280., 800.), Color::Blue);
    editor.update(cx, |editor, cx| {
        editor
            .load_scene(
                vec![
                    ("one".into(), first.clone()),
                    ("two".into(), second.clone()),
                ],
                cx,
            )
            .unwrap();
    });
    cx.simulate_keystrokes("v");
    drag_from(at(&editor, cx, 0.1, 0.1), at(&editor, cx, 0.9, 0.9), cx);
    let start = at(&editor, cx, 0.3, 0.2);
    let end = at(&editor, cx, 0.35, 0.25);
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    editor.read_with(cx, |editor, _| assert_ne!(editor.shapes()[0], first));
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes(), &[first, second]);
    });
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
}

#[ev_gui::test]
fn native_label_selection_paste_and_graphemes_form_one_stable_edit(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("t");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    cx.simulate_input("a👩‍💻e\u{301}");
    cx.simulate_keystrokes("backspace left shift-left");
    cx.update(|_, cx| cx.write_to_clipboard(ev_gui::ClipboardItem::new_string("界".into())));
    cx.simulate_keystrokes("cmd-v enter");
    let id = editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes[0].label().unwrap().body.as_ref(), "界👩‍💻");
        assert_eq!(editor.history.len(), 1);
        editor.ids[0].clone()
    });
    cx.simulate_keystrokes("v enter cmd-a");
    cx.simulate_input("replacement");
    cx.simulate_keystrokes("enter");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 1);
        assert_eq!(editor.ids[0], id);
        assert_eq!(editor.history.len(), 2);
        assert!(matches!(&editor.history[1], Step::Replace { .. }));
        assert_eq!(
            editor.shapes[0].label().unwrap().body.as_ref(),
            "replacement"
        );
    });
    cx.simulate_keystrokes("cmd-z");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.ids[0], id);
        assert_eq!(editor.shapes[0].label().unwrap().body.as_ref(), "界👩‍💻");
    });
    cx.simulate_keystrokes("cmd-shift-z");
    editor.read_with(cx, |editor, _| {
        assert_eq!(
            editor.shapes[0].label().unwrap().body.as_ref(),
            "replacement"
        );
    });
}

#[ev_gui::test]
fn double_click_reedits_and_escape_discards_a_new_label(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("t");
    let position = at(&editor, cx, 0.2, 0.2);
    cx.simulate_click(position, Modifiers::default());
    cx.simulate_input("original");
    cx.simulate_keystrokes("enter v");
    cx.simulate_event(MouseDownEvent {
        position,
        button: MouseButton::Left,
        click_count: 2,
        ..Default::default()
    });
    editor.read_with(cx, |editor, _| assert_eq!(editor.editing, Some(0)));
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("discard");
    cx.simulate_keystrokes("escape t");
    cx.simulate_click(at(&editor, cx, 0.6, 0.6), Modifiers::default());
    cx.simulate_input("new draft");
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes.len(), 1);
        assert_eq!(editor.history.len(), 1);
        assert_eq!(editor.shapes[0].label().unwrap().body.as_ref(), "original");
    });
}

#[ev_gui::test]
fn composition_blocks_label_boundaries_and_native_unmark_updates_the_scene(
    cx: &mut TestAppContext,
) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("t");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    let input = editor.read_with(cx, |editor, _| editor.label_input.clone());
    cx.update(|window, cx| {
        input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(None, "語", Some(0..1), window, cx);
        });
    });
    cx.simulate_keystrokes("enter escape");
    editor.read_with(cx, |editor, cx| {
        assert_eq!(editor.editing, Some(0));
        assert!(editor.history.is_empty());
        assert!(editor.label_input.read(cx).is_composing());
        assert_eq!(editor.shapes[0].label().unwrap().body.as_ref(), "");
    });
    editor.update(cx, Editor::done);
    click(cx, "annotation-Select");
    cx.simulate_click(at(&editor, cx, 0.7, 0.7), Modifiers::default());
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.editing, Some(0));
        assert_eq!(editor.tool, Tool::Text);
        assert!(!editor.saving);
        assert_eq!(editor.shapes.len(), 1);
        assert!(editor.error.as_ref().unwrap().contains("composition"));
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("annotation-error").is_some(),
        "composition feedback is laid out above the sheet"
    );
    cx.update(|window, cx| input.update(cx, |input, cx| input.unmark_text(window, cx)));
    cx.run_until_parked();
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes[0].label().unwrap().body.as_ref(), "語");
    });
    cx.simulate_keystrokes("enter");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.editing, None);
        assert_eq!(editor.history.len(), 1);
        assert!(editor.error.is_none());
    });
}

#[ev_gui::test]
fn a_label_rejects_controls_and_committed_text_beyond_512_utf8_bytes(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("t");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    let body = "界".repeat(170) + "ab";
    cx.simulate_input(&body);
    cx.simulate_input("c");
    cx.update(|_, cx| cx.write_to_clipboard(ev_gui::ClipboardItem::new_string("bad\nline".into())));
    cx.simulate_keystrokes("cmd-a cmd-v enter");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes[0].label().unwrap().body.as_ref(), body);
        assert_eq!(editor.history.len(), 1);
    });
}

#[ev_gui::test]
fn native_label_overlay_tracks_zoom_in_a_nested_editor(cx: &mut TestAppContext) {
    let (overlay, cx) = cx.add_window_view(|window, cx| {
        cx.bind_keys(ev_view_ui::editor::bindings());
        let editor = cx.new(|cx| {
            let editor = Editor::new(image(), 1600, 1000, cx);
            editor.focus(window);
            editor
        });
        Nested(editor)
    });
    let editor = overlay.read_with(cx, |overlay, _| overlay.0.clone());
    cx.run_until_parked();
    let pressed = at(&editor, cx, 0.4, 0.4);
    cx.simulate_keystrokes("t");
    cx.simulate_click(pressed, Modifiers::default());
    cx.simulate_input("zoomed label");
    for zoom in [1., 2., 0.75] {
        editor.update(cx, |editor, cx| {
            editor.zoom_to(zoom, pressed);
            cx.notify();
        });
        cx.run_until_parked();
        let drawn = cx.debug_bounds("annotation-text-0").unwrap();
        editor.read_with(cx, |editor, cx| {
            let label = editor.shapes[0].label().unwrap();
            assert!(
                editor.scale() > 0.,
                "the nested fixture must lay out a sheet"
            );
            let expected = editor.origin()
                + point(
                    px(label.at.x * editor.scale()),
                    px(label.at.y * editor.scale()),
                );
            assert!(
                (f32::from(drawn.origin.x - expected.x)).abs() < 1.,
                "{drawn:?} expected {expected:?}"
            );
            assert!(
                (f32::from(drawn.origin.y - expected.y)).abs() < 1.,
                "{drawn:?} expected {expected:?}"
            );
            assert!(
                (f32::from(drawn.size.height) - label.size * editor.scale() * geometry::LABEL_LINE)
                    .abs()
                    < 1.,
                "{drawn:?}, expected height {} at zoom {zoom}",
                label.size * editor.scale() * geometry::LABEL_LINE
            );
            assert_eq!(
                editor.label_input.read(cx).last_painted_text().unwrap().1,
                "zoomed label"
            );
        });
    }
}

#[ev_gui::test]
fn unchanged_label_has_no_step_and_empty_existing_label_cannot_be_saved(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("t");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    cx.simulate_input("keep");
    cx.simulate_keystrokes("enter v enter enter");
    editor.read_with(cx, |editor, _| assert_eq!(editor.history.len(), 1));
    cx.simulate_keystrokes("enter cmd-a backspace enter");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.editing, Some(0));
        assert_eq!(editor.history.len(), 1);
        assert!(editor.error.as_ref().unwrap().contains("cannot be empty"));
    });
    editor.update(cx, |editor, cx| assert!(!editor.finish_label_edit(cx)));
    cx.simulate_keystrokes("escape");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.shapes[0].label().unwrap().body.as_ref(), "keep");
        assert_eq!(editor.history.len(), 1);
    });
}

#[ev_gui::test]
fn native_label_space_key_is_text_not_a_canvas_pan(cx: &mut TestAppContext) {
    let (editor, cx) = setup(cx);
    cx.simulate_keystrokes("t");
    cx.simulate_click(at(&editor, cx, 0.2, 0.2), Modifiers::default());
    assert!(editor.read_with(cx, |editor, _| editor.is_editing_label()));
    cx.simulate_keystrokes("hi space there enter");
    editor.read_with(cx, |editor, _| {
        assert!(!editor.is_editing_label());
        assert!(!editor.pan_pending);
        assert_eq!(editor.shapes[0].label().unwrap().body.as_ref(), "hi there");
        assert_eq!(editor.history.len(), 1);
    });
}

#[ev_gui::test]
fn document_toolbar_does_not_offer_image_apply_or_cancel(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, cx| {
        let editor = cx.new(|cx| Editor::new(image(), 1600, 1000, cx));
        Toolbar::tools(editor, cx)
    });
    cx.run_until_parked();
    for control in [
        "annotation-Select",
        "annotation-Text",
        "annotation-Undo",
        "annotation-Blue",
    ] {
        assert!(cx.debug_bounds(control).is_some(), "missing {control}");
    }
    assert!(cx.debug_bounds("annotation-Apply").is_none());
    assert!(cx.debug_bounds("annotation-Cancel").is_none());
}
