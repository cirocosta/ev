use std::{cell::Cell, rc::Rc};

use crate::{
    AnyView, Context, Entity, FocusHandle, IntoElement, PlatformWindow as _, Render,
    StyleRefinement, TestAppContext, VisualTestContext, Window, div, point, prelude::*, px, rgb,
};

/// A cached view that counts its renders.
struct Counted<F: Fn(&mut Window) -> ev_gui::Div + 'static> {
    renders: Rc<Cell<usize>>,
    body: F,
}

impl<F: Fn(&mut Window) -> ev_gui::Div + 'static> Render for Counted<F> {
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

fn counted<F: Fn(&mut Window) -> ev_gui::Div + 'static>(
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
#[ev_gui::test]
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

/// Focusing draws again the focused element's view and the views that
/// read focus, and reuses the others.
#[ev_gui::test]
fn focus_redraws_its_views_and_readers(cx: &mut TestAppContext) {
    let mut renders = Vec::new();
    let mut handle = None;
    let (_, cx) = cx.add_window_view(|_, cx| {
        let focus: FocusHandle = cx.focus_handle();
        handle = Some(focus.clone());
        let track = focus.clone();
        let (input, a) = counted(
            move |_| {
                div()
                    .size_full()
                    .track_focus(&track)
                    .focus(|s| s.bg(rgb(0x00ff00)))
            },
            cx,
        );
        let read = focus.clone();
        let (reader, b) = counted(
            move |window| {
                let focused = read.is_focused(window);
                div().size_full().when(focused, |d| d.bg(rgb(0x0000ff)))
            },
            cx,
        );
        let (other, c) = counted(|_| div().size_full(), cx);
        renders.extend([a, b, c]);
        Root(vec![input, reader, other])
    });
    let handle = handle.unwrap();
    draw(cx);
    for focus in [true, false] {
        let before = counts(&renders);
        cx.update(|window, _| {
            if focus {
                window.focus(&handle);
            } else {
                window.blur();
            }
        });
        draw(cx);
        let after = counts(&renders);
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
        let (view, _) = counted(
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
        let renders = Rc::new(Cell::new(0));
        let reader: Entity<Counted<_>> = cx.new(|_| Counted {
            renders,
            body: move |window: &mut Window| {
                seen.set(read.is_focused(window));
                div().size_full()
            },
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
