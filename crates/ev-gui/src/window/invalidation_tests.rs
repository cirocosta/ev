use std::{cell::Cell, rc::Rc};

use crate::{
    AnyView, Context, CursorStyle, Entity, ExternalPaths, FileDropEvent, FocusHandle, IntoElement,
    MouseButton, PlatformWindow as _, Render, StyleRefinement, TestAppContext, VisualTestContext,
    Window, div, point, prelude::*, px, rgb,
};

/// A view drawn by a closure.
struct Body<F: Fn(&mut Window) -> ev_gui::Div + 'static>(F);

impl<F: Fn(&mut Window) -> ev_gui::Div + 'static> Render for Body<F> {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        (self.0)(window)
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

fn body<F: Fn(&mut Window) -> ev_gui::Div + 'static>(body: F, cx: &mut Context<Root>) -> AnyView {
    cx.new(|_| Body(body)).into()
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear());
}

fn counts(root: &Entity<Root>, cx: &mut VisualTestContext) -> Vec<usize> {
    cx.update(|_, cx| {
        let views = &root.read(cx).0;
        views
            .iter()
            .map(|view| cx.view_renders(view.entity_id()))
            .collect()
    })
}

/// Moving a window draws again only the views whose hover the move
/// changed, not every view.
#[ev_gui::test]
fn a_window_move_redraws_only_changed_hover(cx: &mut TestAppContext) {
    let (root, cx) = cx.add_window_view(|_, cx| {
        Root(
            (0..2)
                .map(|_| body(|_| div().size_full().hover(|s| s.bg(rgb(0xff0000))), cx))
                .collect(),
        )
    });
    cx.simulate_mouse_move(point(px(50.), px(25.)), None, Default::default());
    draw(cx);
    let handle = cx.update(|window, _| window.window_handle());
    let platform_window = cx.test_window(handle);
    let origin = platform_window.bounds().origin;

    let before = counts(&root, cx);
    platform_window.simulate_move(origin + point(px(0.), px(5.)));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        counts(&root, cx),
        before,
        "the pointer stays over the same view"
    );

    // the pointer now lies over the second view.
    platform_window.simulate_move(origin - point(px(100.), px(0.)));
    cx.run_until_parked();
    draw(cx);
    let after = counts(&root, cx);
    assert!(
        after[0] > before[0] && after[1] > before[1],
        "both hovers changed"
    );
}

/// Focusing draws again the focused element's view and the views that
/// read focus, and reuses the others.
#[ev_gui::test]
fn focus_redraws_its_views_and_readers(cx: &mut TestAppContext) {
    let mut handle = None;
    let (root, cx) = cx.add_window_view(|_, cx| {
        let focus: FocusHandle = cx.focus_handle();
        handle = Some(focus.clone());
        let track = focus.clone();
        let input = body(
            move |_| {
                div()
                    .size_full()
                    .track_focus(&track)
                    .focus(|s| s.bg(rgb(0x00ff00)))
            },
            cx,
        );
        let read = focus.clone();
        let reader = body(
            move |window| {
                let focused = read.is_focused(window);
                div().size_full().when(focused, |d| d.bg(rgb(0x0000ff)))
            },
            cx,
        );
        let other = body(|_| div().size_full(), cx);
        Root(vec![input, reader, other])
    });
    let handle = handle.unwrap();
    draw(cx);
    for focus in [true, false] {
        let before = counts(&root, cx);
        cx.update(|window, _| {
            if focus {
                window.focus(&handle);
            } else {
                window.blur();
            }
        });
        draw(cx);
        let after = counts(&root, cx);
        assert!(after[0] > before[0], "the focused element's view draws");
        assert!(after[1] > before[1], "the view that read focus draws");
        assert_eq!(after[2], before[2], "an unrelated view is reused");
    }
}

/// A move during a press tells hover listeners the button is still down:
/// a move without it would end a drag, as a selection's does.
#[ev_gui::test]
fn a_window_move_during_a_press_keeps_the_button(cx: &mut TestAppContext) {
    let seen = Rc::new(Cell::new(None));
    let (_, cx) = cx.add_window_view(|_, cx| {
        let seen = seen.clone();
        let view = body(
            move |_| {
                let seen = seen.clone();
                div()
                    .size_full()
                    .on_mouse_move(move |event: &ev_gui::MouseMoveEvent, _, _| {
                        seen.set(Some(event.pressed_button));
                    })
            },
            cx,
        );
        Root(vec![view])
    });
    draw(cx);
    let at = point(px(50.), px(25.));
    cx.simulate_mouse_down(at, ev_gui::MouseButton::Left, Default::default());
    let handle = cx.update(|window, _| window.window_handle());
    let platform_window = cx.test_window(handle);
    let origin = platform_window.bounds().origin;
    platform_window.simulate_move(origin - point(px(5.), px(0.)));
    cx.run_until_parked();
    assert_eq!(seen.get(), Some(Some(ev_gui::MouseButton::Left)));
}

struct Mover {
    handle: FocusHandle,
    move_now: Rc<Cell<bool>>,
    reader: AnyView,
}

impl Render for Mover {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        if self.move_now.take() {
            // as a modal that takes or gives back focus while it renders.
            window.focus(&self.handle);
        }
        let cached = StyleRefinement::default().w(px(100.)).h(px(50.));
        div()
            .size_full()
            .track_focus(&self.handle)
            .child(self.reader.clone().cached(cached))
    }
}

/// Focus moved while a frame draws reaches the views that read it in the
/// next frame, rather than whenever another change draws them.
#[ev_gui::test]
fn focus_moved_while_drawing_redraws_its_readers_next(cx: &mut TestAppContext) {
    let move_now = Rc::new(Cell::new(false));
    let seen = Rc::new(Cell::new(false));
    let (mover, cx) = cx.add_window_view(|_, cx| {
        let handle = cx.focus_handle();
        let (read, seen) = (handle.clone(), seen.clone());
        let reader = cx.new(|_| {
            Body(move |window: &mut Window| {
                seen.set(read.is_focused(window));
                div().size_full()
            })
        });
        Mover {
            handle,
            move_now: move_now.clone(),
            reader: reader.into(),
        }
    });
    draw(cx);
    assert!(!seen.get());
    move_now.set(true);
    mover.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    draw(cx);
    assert!(seen.get(), "the reader draws with the focus that moved");
}

struct ModelReader(Option<Entity<u8>>);

impl Render for ModelReader {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(model) = &self.0 {
            model.read(cx);
        }
        div()
    }
}

/// A long session creates entities without end: those released and those
/// of closed windows must leave the map from entity to windows.
#[ev_gui::test]
fn released_entities_and_closed_windows_are_forgotten(cx: &mut TestAppContext) {
    let model = cx.update(|cx| cx.new(|_| 0_u8));
    let id = model.entity_id();
    let (view, cx) = cx.add_window_view(|_, _| ModelReader(Some(model.clone())));
    let known = |cx: &VisualTestContext, id| {
        cx.cx
            .update(|cx| cx.window_invalidators_by_entity.contains_key(&id))
    };
    let read = |model: Option<Entity<u8>>, cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| {
            view.0 = model;
            cx.notify();
        });
        cx.run_until_parked();
    };
    assert!(known(cx, id), "the window read it");

    read(None, cx);
    assert!(!known(cx, id), "no window reads it now");
    model.update(cx, |_, cx| cx.notify());
    assert!(!known(cx, id), "a notification is not a read");
    read(Some(model.clone()), cx);
    assert!(known(cx, id), "the window reads it again");

    // no draw follows: this is what a cached view that named it would see.
    view.update(cx, |view, _| view.0 = None);
    drop(model);
    cx.cx.update(|_| ());
    assert!(!known(cx, id), "released");

    let root = view.entity_id();
    let window = cx.update(|window, _| window.window_handle()).id;
    assert!(known(cx, root));
    cx.update(|window, _| window.remove_window());
    assert!(!known(cx, root), "a closed window reads nothing");
    cx.cx
        .update(|cx| assert!(!cx.tracked_entities.contains_key(&window)));
}

struct CursorOnly;

impl Render for CursorOnly {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(100.)).h(px(50.)).cursor_pointer()
    }
}

struct Holder(Entity<CursorOnly>);

impl Render for Holder {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

/// The cursor follows the last frame's hit test, so crossing an element
/// whose hover changes only the cursor draws nothing.
#[ev_gui::test]
fn crossing_a_cursor_only_element_draws_nothing(cx: &mut TestAppContext) {
    let (root, cx) = cx.add_window_view(|_, cx| Holder(cx.new(|_| CursorOnly)));
    let view = root.read_with(cx, |root, _| root.0.entity_id());
    // only the active window sets the cursor.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let renders = cx.update(|_, cx| cx.view_renders(view));
    for (x, cursor) in [(50., CursorStyle::PointingHand), (300., CursorStyle::Arrow)] {
        cx.simulate_mouse_move(point(px(x), px(25.)), None, Default::default());
        assert_eq!(*cx.test_platform.active_cursor.lock(), cursor);
        assert_eq!(cx.update(|_, cx| cx.view_renders(view)), renders);
    }
}

#[derive(Clone)]
struct Dragged;

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A drag move draws the preview at the pointer and reuses cached views: only
/// a view whose drag-over style flips draws again.
#[ev_gui::test]
fn a_drag_move_reuses_cached_views(cx: &mut TestAppContext) {
    let (root, cx) = cx.add_window_view(|_, cx| {
        let source = body(
            |_| {
                div().size_full().child(
                    div()
                        .id("source")
                        .size_full()
                        .on_drag(Dragged, |drag, _, _, cx| cx.new(|_| drag.clone())),
                )
            },
            cx,
        );
        let target = body(
            |_| {
                div()
                    .size_full()
                    .drag_over::<Dragged>(|s, _, _, _| s.bg(rgb(0xff0000)))
                    .on_drop(|_: &Dragged, _, _| {})
            },
            cx,
        );
        let unrelated = body(
            |_| {
                div()
                    .size_full()
                    .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(rgb(0x0000ff)))
            },
            cx,
        );
        Root(vec![source, target, unrelated])
    });
    let left = Some(MouseButton::Left);
    cx.simulate_mouse_down(
        point(px(50.), px(25.)),
        MouseButton::Left,
        Default::default(),
    );
    cx.simulate_mouse_move(point(px(60.), px(25.)), left, Default::default());
    let preview = cx.update(|_, cx| cx.active_drag.as_ref().unwrap().view.entity_id());
    let drawn = cx.update(|_, cx| cx.view_renders(preview));

    let before = counts(&root, cx);
    cx.simulate_mouse_move(point(px(70.), px(25.)), left, Default::default());
    assert_eq!(counts(&root, cx), before, "cached views are reused");
    assert!(
        cx.update(|_, cx| cx.view_renders(preview)) > drawn,
        "the preview follows"
    );

    cx.simulate_mouse_move(point(px(150.), px(25.)), left, Default::default());
    let after = counts(&root, cx);
    assert!(after[1] > before[1], "the drag-over style flips");
    assert_eq!(after[2], before[2], "the view beside it is reused");
    for x in [250., 260.] {
        cx.simulate_mouse_move(point(px(x), px(25.)), left, Default::default());
        assert_eq!(
            counts(&root, cx)[2],
            before[2],
            "unrelated drag types reuse the view"
        );
    }
    cx.simulate_mouse_up(
        point(px(150.), px(25.)),
        MouseButton::Left,
        Default::default(),
    );

    // files dragged in start a drag no element armed: its listeners need a paint.
    let before = counts(&root, cx);
    cx.simulate_event(FileDropEvent::Entered {
        position: point(px(10.), px(25.)),
        paths: ExternalPaths::default(),
    });
    let after = counts(&root, cx);
    assert!(after[2] > before[2], "every view paints for the new drag");
}

/// Activating or leaving a window draws the views that read focus or
/// activation, and reuses the others: it is the frame a user switching
/// windows watches.
#[ev_gui::test]
fn activation_redraws_only_its_readers(cx: &mut TestAppContext) {
    let mut handle = None;
    let (root, cx) = cx.add_window_view(|_, cx| {
        let focus = cx.focus_handle();
        handle = Some(focus.clone());
        let input = body(move |_| div().size_full().track_focus(&focus), cx);
        let reader = body(
            |window| {
                let active = window.is_window_active();
                div().size_full().when(active, |d| d.bg(rgb(0x0000ff)))
            },
            cx,
        );
        Root(vec![input, reader, body(|_| div().size_full(), cx)])
    });
    let handle = handle.unwrap();
    cx.update(|window, _| window.focus(&handle));
    cx.run_until_parked();
    for active in [true, false] {
        let before = counts(&root, cx);
        if active {
            cx.update(|window, _| window.activate_window());
        } else {
            cx.deactivate_window();
        }
        cx.run_until_parked();
        let after = counts(&root, cx);
        assert!(after[0] > before[0], "the focused element's view draws");
        assert!(after[1] > before[1], "the view that read activation draws");
        assert_eq!(after[2], before[2], "an unrelated view is reused");
    }
}

fn drag_files_in_and_out(cx: &mut VisualTestContext) {
    cx.simulate_event(FileDropEvent::Entered {
        position: point(px(50.), px(25.)),
        paths: ExternalPaths::default(),
    });
    cx.simulate_event(FileDropEvent::Exited);
}

/// What a drag paints holds no cursor requests, and crossing an element
/// draws nothing: the frames must not outlive the drag.
#[ev_gui::test]
fn a_file_drag_leaving_restores_cursors_on_hover(cx: &mut TestAppContext) {
    let (_, cx) =
        cx.add_window_view(|_, cx| Root(vec![body(|_| div().size_full().cursor_pointer(), cx)]));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    drag_files_in_and_out(cx);
    cx.simulate_mouse_move(point(px(300.), px(25.)), None, Default::default());
    cx.simulate_mouse_move(point(px(50.), px(25.)), None, Default::default());
    assert_eq!(
        *cx.test_platform.active_cursor.lock(),
        CursorStyle::PointingHand
    );
}

/// Activation draws only its readers, so it repairs nothing either: as when
/// a drag goes back out to the Finder and a click returns to the window.
#[ev_gui::test]
fn a_file_drag_leaving_restores_cursors_on_activation(cx: &mut TestAppContext) {
    let (_, cx) =
        cx.add_window_view(|_, cx| Root(vec![body(|_| div().size_full().cursor_pointer(), cx)]));
    drag_files_in_and_out(cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    assert_eq!(
        *cx.test_platform.active_cursor.lock(),
        CursorStyle::PointingHand
    );
}

/// A drag is the app's, so a window it never touched can draw during it: a
/// source's cursor then covers that window until the view draws again.
#[ev_gui::test]
fn a_drag_ending_restores_cursors_in_every_window(cx: &mut TestAppContext) {
    let other = cx.add_window(|_, cx| Root(vec![body(|_| div().size_full().cursor_pointer(), cx)]));
    let mut other_cx = VisualTestContext::from_window(*other, cx);
    let view = other
        .update(&mut other_cx, |root, _, _| root.0[0].entity_id())
        .unwrap();
    let (_, cx) = cx.add_window_view(|_, cx| {
        let source = body(
            |_| {
                div().size_full().child(
                    div()
                        .id("source")
                        .size_full()
                        .cursor_col_resize()
                        .on_drag(Dragged, |drag, _, _, cx| cx.new(|_| drag.clone())),
                )
            },
            cx,
        );
        let target = body(
            |_| {
                div()
                    .size_full()
                    .cursor_pointer()
                    .on_drop(|_: &Dragged, _, _| {})
            },
            cx,
        );
        Root(vec![source, target])
    });
    // released over the source the drag just ends, over the target it drops.
    for release in [point(px(50.), px(25.)), point(px(150.), px(25.))] {
        let left = Some(MouseButton::Left);
        cx.update(|window, _| window.activate_window());
        cx.simulate_mouse_move(point(px(50.), px(25.)), None, Default::default());
        cx.simulate_mouse_down(
            point(px(50.), px(25.)),
            MouseButton::Left,
            Default::default(),
        );
        cx.simulate_mouse_move(point(px(60.), px(25.)), left, Default::default());
        assert!(cx.update(|_, cx| cx.has_active_drag()));
        cx.update(|_, cx| cx.notify(view));
        cx.simulate_mouse_up(release, MouseButton::Left, Default::default());
        assert!(!cx.update(|_, cx| cx.has_active_drag()));

        cx.simulate_mouse_move(point(px(150.), px(25.)), None, Default::default());
        assert_eq!(
            *cx.test_platform.active_cursor.lock(),
            CursorStyle::PointingHand,
            "the window with the drag"
        );
        other_cx.update(|window, _| window.activate_window());
        other_cx.run_until_parked();
        other_cx.simulate_mouse_move(point(px(300.), px(25.)), None, Default::default());
        other_cx.simulate_mouse_move(point(px(50.), px(25.)), None, Default::default());
        assert_eq!(
            *other_cx.test_platform.active_cursor.lock(),
            CursorStyle::PointingHand,
            "the window that drew during it"
        );
    }
}

fn quads(cx: &mut VisualTestContext) -> usize {
    cx.update(|window, _| window.rendered_frame.scene.quads.len())
}

/// A target's highlight goes when the files leave, though its view is cached.
#[ev_gui::test]
fn a_file_drag_leaving_clears_the_highlight(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, cx| {
        let target = body(
            |_| {
                div()
                    .size_full()
                    .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(rgb(0xff0000)))
                    .on_drop(|_: &ExternalPaths, _, _| {})
            },
            cx,
        );
        Root(vec![target])
    });
    cx.simulate_event(FileDropEvent::Entered {
        position: point(px(50.), px(25.)),
        paths: ExternalPaths::default(),
    });
    assert_eq!(quads(cx), 1);
    cx.simulate_event(FileDropEvent::Exited);
    draw(cx);
    assert_eq!(quads(cx), 0);
}

/// A drag-over style needs no listener of its own: the drop can be a parent's.
#[ev_gui::test]
fn drag_over_alone_highlights_and_follows_the_pointer(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, cx| {
        let pane = body(
            |_| {
                div()
                    .size_full()
                    .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(rgb(0xff0000)))
            },
            cx,
        );
        Root(vec![pane])
    });
    cx.simulate_event(FileDropEvent::Entered {
        position: point(px(50.), px(25.)),
        paths: ExternalPaths::default(),
    });
    assert_eq!(quads(cx), 1, "over the pane");
    cx.simulate_event(FileDropEvent::Pending {
        position: point(px(300.), px(25.)),
    });
    assert_eq!(quads(cx), 0, "past the pane");
}

/// The hitbox a drag-over style brings blocks nothing: clicks, cursors and
/// drops still reach what lies beneath it.
#[ev_gui::test]
fn drag_over_blocks_nothing_beneath(cx: &mut TestAppContext) {
    let clicks = Rc::new(Cell::new(0));
    let drops = Rc::new(Cell::new(0));
    let (_, cx) = cx.add_window_view(|_, cx| {
        let (clicks, drops) = (clicks.clone(), drops.clone());
        let view = body(
            move |_| {
                let (clicks, drops) = (clicks.clone(), drops.clone());
                div()
                    .relative()
                    .size_full()
                    .child(
                        div()
                            .id("beneath")
                            .size_full()
                            .cursor_pointer()
                            .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
                            .on_drop(move |_: &ExternalPaths, _, _| drops.set(drops.get() + 1)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .drag_over::<ExternalPaths>(|s, _, _, _| s.bg(rgb(0xff0000))),
                    )
            },
            cx,
        );
        Root(vec![view])
    });
    let at = point(px(50.), px(25.));
    cx.update(|window, _| window.activate_window());
    cx.simulate_mouse_move(at, None, Default::default());
    assert_eq!(
        *cx.test_platform.active_cursor.lock(),
        CursorStyle::PointingHand
    );
    cx.simulate_click(at, Default::default());
    assert_eq!(clicks.get(), 1);
    cx.simulate_event(FileDropEvent::Entered {
        position: at,
        paths: ExternalPaths::default(),
    });
    assert_eq!(quads(cx), 1, "the drag-over style shows");
    cx.simulate_event(FileDropEvent::Submit { position: at });
    assert_eq!(drops.get(), 1);
}
