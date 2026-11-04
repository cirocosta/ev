use super::DispatchEventResult;
use crate::{
    AnyView, Context, DispatchPhase, Entity, ExternalPaths, FileDropEvent, FocusHandle, InputEvent,
    IntoElement, MouseButton, MouseDownEvent, MouseEvent, MouseExitEvent, MouseMoveEvent,
    MouseUpEvent, Render, ScrollWheelEvent, StyleRefinement, TestAppContext, VisualTestContext,
    Window, canvas, deferred, div, point, prelude::*, px,
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(Clone, Copy)]
enum Kind {
    Down,
    Up,
    Move,
    Wheel,
    Exit,
    FileDrop,
}

#[derive(Debug)]
struct Call {
    id: usize,
    phase: DispatchPhase,
    local_calls: usize,
    default_prevented: bool,
}

#[derive(Default)]
struct Probe {
    calls: RefCell<Vec<Call>>,
    renders: Cell<usize>,
    stop: Cell<Option<(usize, DispatchPhase)>>,
    prevent: Cell<Option<(usize, DispatchPhase)>>,
}

impl Probe {
    fn trace(&self) -> Vec<(usize, DispatchPhase)> {
        self.calls
            .borrow()
            .iter()
            .map(|call| (call.id, call.phase))
            .collect()
    }
}

fn register<Event: MouseEvent>(window: &mut Window, id: usize, probe: Rc<Probe>) {
    let mut local_calls = 0;
    window.on_mouse_event(move |_: &Event, phase, window, cx| {
        local_calls += 1;
        probe.calls.borrow_mut().push(Call {
            id,
            phase,
            local_calls,
            default_prevented: window.default_prevented(),
        });
        if probe.prevent.get() == Some((id, phase)) {
            window.prevent_default();
        }
        if probe.stop.get() == Some((id, phase)) {
            cx.stop_propagation();
        }
    });
}

fn listener_canvas(entries: Vec<(Kind, usize)>, probe: Rc<Probe>) -> impl IntoElement + Styled {
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            for (kind, id) in entries {
                match kind {
                    Kind::Down => register::<MouseDownEvent>(window, id, probe.clone()),
                    Kind::Up => register::<MouseUpEvent>(window, id, probe.clone()),
                    Kind::Move => register::<MouseMoveEvent>(window, id, probe.clone()),
                    Kind::Wheel => register::<ScrollWheelEvent>(window, id, probe.clone()),
                    Kind::Exit => register::<MouseExitEvent>(window, id, probe.clone()),
                    Kind::FileDrop => register::<FileDropEvent>(window, id, probe.clone()),
                }
            }
        },
    )
}

struct ListenerView {
    entries: Vec<(Kind, usize)>,
    deferred_entries: Vec<(Kind, usize)>,
    probe: Rc<Probe>,
}

impl Render for ListenerView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.probe.renders.set(self.probe.renders.get() + 1);
        div()
            .size_full()
            .child(listener_canvas(self.entries.clone(), self.probe.clone()).size_full())
            .child(deferred(
                listener_canvas(self.deferred_entries.clone(), self.probe.clone()).size_full(),
            ))
    }
}

fn dispatch<Event: InputEvent>(cx: &mut VisualTestContext, event: Event) -> DispatchEventResult {
    cx.update(|window, cx| window.dispatch_event(event.to_platform_input(), cx))
}

#[ev_gui::test]
fn mouse_types_preserve_capture_then_reverse_bubble_order(cx: &mut TestAppContext) {
    use DispatchPhase::{Bubble, Capture};
    let probe = Rc::new(Probe::default());
    let (_, cx) = cx.add_window_view(|_, _| ListenerView {
        entries: vec![
            (Kind::Move, 0),
            (Kind::Down, 1),
            (Kind::Up, 2),
            (Kind::Wheel, 3),
            (Kind::Exit, 4),
            (Kind::FileDrop, 5),
            (Kind::Move, 6),
            (Kind::Down, 7),
        ],
        deferred_entries: Vec::new(),
        probe: probe.clone(),
    });

    for (event, expected) in [
        (MouseMoveEvent::default().to_platform_input(), vec![0, 6]),
        (MouseDownEvent::default().to_platform_input(), vec![1, 7]),
        (MouseUpEvent::default().to_platform_input(), vec![2]),
        (ScrollWheelEvent::default().to_platform_input(), vec![3]),
        (MouseExitEvent::default().to_platform_input(), vec![4]),
        (FileDropEvent::Exited.to_platform_input(), vec![5]),
    ] {
        probe.calls.borrow_mut().clear();
        cx.update(|window, cx| window.dispatch_event(event, cx));
        let expected = expected
            .iter()
            .map(|id| (*id, Capture))
            .chain(expected.iter().rev().map(|id| (*id, Bubble)))
            .collect::<Vec<_>>();
        assert_eq!(probe.trace(), expected);
    }
}

#[ev_gui::test]
fn mouse_propagation_and_default_state_follow_matching_registration_order(cx: &mut TestAppContext) {
    use DispatchPhase::{Bubble, Capture};
    let probe = Rc::new(Probe::default());
    let (_, cx) = cx.add_window_view(|_, _| ListenerView {
        entries: vec![(Kind::Down, 0), (Kind::Move, 1), (Kind::Down, 2)],
        deferred_entries: Vec::new(),
        probe: probe.clone(),
    });
    let complete = [(0, Capture), (2, Capture), (2, Bubble), (0, Bubble)];
    for stop in complete {
        probe.calls.borrow_mut().clear();
        probe.stop.set(Some(stop));
        let result = dispatch(
            cx,
            MouseDownEvent {
                position: point(px(-1000.), px(-1000.)),
                ..Default::default()
            },
        );
        let last = complete.iter().position(|call| *call == stop).unwrap();
        assert_eq!(probe.trace(), complete[..=last]);
        assert!(!result.propagate);
    }

    probe.stop.set(None);
    probe.calls.borrow_mut().clear();
    probe.prevent.set(Some((2, Capture)));
    let result = dispatch(cx, MouseDownEvent::default());
    assert_eq!(probe.trace(), complete);
    assert!(result.propagate);
    assert!(result.default_prevented);
    assert_eq!(
        probe
            .calls
            .borrow()
            .iter()
            .map(|call| call.default_prevented)
            .collect::<Vec<_>>(),
        [false, false, true, true]
    );

    probe.calls.borrow_mut().clear();
    probe.prevent.set(None);
    let result = dispatch(cx, MouseDownEvent::default());
    assert!(!result.default_prevented);
    assert!(
        probe
            .calls
            .borrow()
            .iter()
            .all(|call| !call.default_prevented)
    );
}

struct CachedParent {
    child: Entity<ListenerView>,
    probe: Rc<Probe>,
    show: bool,
    prefix: bool,
}

impl Render for CachedParent {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .when(self.prefix, |parent| {
                parent.child(
                    listener_canvas(
                        vec![(Kind::Down, 90), (Kind::Wheel, 91)],
                        self.probe.clone(),
                    )
                    .absolute()
                    .size_full(),
                )
            })
            .when(self.show, |parent| {
                parent.child(
                    AnyView::from(self.child.clone())
                        .cached(StyleRefinement::default().w(px(100.)).h(px(100.))),
                )
            })
            .child(
                listener_canvas(vec![(Kind::Move, 6)], self.probe.clone())
                    .absolute()
                    .size_full(),
            )
    }
}

#[ev_gui::test]
fn cached_and_deferred_mouse_callbacks_move_across_both_frame_buffers(cx: &mut TestAppContext) {
    use DispatchPhase::{Bubble, Capture};
    let probe = Rc::new(Probe::default());
    let (parent, cx) = cx.add_window_view(|_, cx| CachedParent {
        child: cx.new(|_| ListenerView {
            entries: vec![(Kind::Move, 1), (Kind::Down, 2), (Kind::Move, 3)],
            deferred_entries: vec![(Kind::Move, 4), (Kind::Down, 5)],
            probe: probe.clone(),
        }),
        probe: probe.clone(),
        show: true,
        prefix: false,
    });
    let initial_renders = probe.renders.get();
    for frame in 0..6 {
        if frame > 0 {
            parent.update(cx, |parent, cx| {
                parent.prefix = frame % 2 == 1;
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear());
        }
        probe.calls.borrow_mut().clear();
        dispatch(cx, MouseMoveEvent::default());
        assert_eq!(
            probe.trace(),
            [
                (1, Capture),
                (3, Capture),
                (6, Capture),
                (4, Capture),
                (4, Bubble),
                (6, Bubble),
                (3, Bubble),
                (1, Bubble),
            ]
        );
        assert_eq!(probe.renders.get(), initial_renders, "cached frame {frame}");
        for id in [1, 3, 4] {
            assert_eq!(
                probe
                    .calls
                    .borrow()
                    .iter()
                    .find(|call| call.id == id && call.phase == Capture)
                    .unwrap()
                    .local_calls,
                frame * 2 + 1,
                "callback {id} retained captured state at frame {frame}"
            );
        }
    }

    parent.update(cx, |parent, cx| {
        parent.show = false;
        cx.notify();
    });
    for _ in 0..2 {
        cx.update(|window, cx| window.draw(cx).clear());
        probe.calls.borrow_mut().clear();
        dispatch(cx, MouseMoveEvent::default());
        assert_eq!(probe.trace(), [(6, Capture), (6, Bubble)]);
    }
    parent.update(cx, |parent, cx| {
        parent.show = true;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear());
    probe.calls.borrow_mut().clear();
    dispatch(cx, MouseMoveEvent::default());
    assert_eq!(probe.renders.get(), initial_renders + 1);
    assert_eq!(
        probe
            .calls
            .borrow()
            .iter()
            .find(|call| call.id == 1 && call.phase == Capture)
            .unwrap()
            .local_calls,
        1,
        "a restored view creates a fresh callback"
    );
}

#[ev_gui::test]
fn file_drop_translation_uses_move_up_and_exit_listeners(cx: &mut TestAppContext) {
    use DispatchPhase::{Bubble, Capture};
    let probe = Rc::new(Probe::default());
    let (_, cx) = cx.add_window_view(|_, _| ListenerView {
        entries: vec![(Kind::Move, 0), (Kind::Up, 1), (Kind::FileDrop, 2)],
        deferred_entries: Vec::new(),
        probe: probe.clone(),
    });
    for (event, expected, dragging) in [
        (
            FileDropEvent::Entered {
                position: point(px(20.), px(20.)),
                paths: ExternalPaths::default(),
            },
            0,
            true,
        ),
        (
            FileDropEvent::Pending {
                position: point(px(30.), px(30.)),
            },
            0,
            true,
        ),
        (
            FileDropEvent::Submit {
                position: point(px(30.), px(30.)),
            },
            1,
            false,
        ),
        (FileDropEvent::Exited, 2, false),
    ] {
        probe.calls.borrow_mut().clear();
        dispatch(cx, event);
        assert_eq!(probe.trace(), [(expected, Capture), (expected, Bubble)]);
        assert_eq!(cx.update(|_, cx| cx.has_active_drag()), dragging);
    }
}

#[ev_gui::test]
fn a_missing_mouse_up_bucket_still_finishes_an_active_drag(cx: &mut TestAppContext) {
    let probe = Rc::new(Probe::default());
    let (_, cx) = cx.add_window_view(|_, _| ListenerView {
        entries: vec![(Kind::Down, 0)],
        deferred_entries: Vec::new(),
        probe: probe.clone(),
    });
    dispatch(
        cx,
        FileDropEvent::Entered {
            position: point(px(20.), px(20.)),
            paths: ExternalPaths::default(),
        },
    );
    assert!(cx.update(|_, cx| cx.has_active_drag()));
    dispatch(
        cx,
        FileDropEvent::Submit {
            position: point(px(20.), px(20.)),
        },
    );
    assert!(!cx.update(|_, cx| cx.has_active_drag()));
    assert!(probe.calls.borrow().is_empty());
}

struct FocusView {
    focus: FocusHandle,
    prevent: Rc<Cell<bool>>,
}

impl Render for FocusView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let prevent = self.prevent.clone();
        div().size_full().track_focus(&self.focus).on_mouse_down(
            MouseButton::Left,
            move |_, window, _| {
                if prevent.get() {
                    window.prevent_default();
                }
            },
        )
    }
}

#[ev_gui::test]
fn preventing_default_still_suppresses_automatic_focus(cx: &mut TestAppContext) {
    let prevent = Rc::new(Cell::new(true));
    let (view, cx) = cx.add_window_view(|_, cx| FocusView {
        focus: cx.focus_handle(),
        prevent: prevent.clone(),
    });
    let focus = view.read_with(cx, |view, _| view.focus.clone());
    assert!(!cx.update(|window, _| focus.is_focused(window)));
    let event = MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(20.), px(20.)),
        ..Default::default()
    };
    dispatch(cx, event.clone());
    assert!(!cx.update(|window, _| focus.is_focused(window)));
    prevent.set(false);
    dispatch(cx, event);
    assert!(cx.update(|window, _| focus.is_focused(window)));
}

struct DragSource;

impl Render for DragSource {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("drag-source")
            .size_full()
            .on_drag((), |_, _, _, cx| cx.new(|_| DragPreview))
    }
}

struct DragPreview;

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size(px(10.))
    }
}

#[derive(Default)]
struct GrabProbe {
    offset: Cell<Option<crate::Point<crate::Pixels>>>,
    bounds: Cell<Option<crate::Bounds<crate::Pixels>>>,
    clicks: Cell<usize>,
    source_x: Cell<f32>,
}

struct GrabSource(Rc<GrabProbe>);

impl Render for GrabSource {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let drag_probe = self.0.clone();
        let click_probe = self.0.clone();
        div().size_full().child(
            div()
                .id("grab-source")
                .absolute()
                .left(px(self.0.source_x.get()))
                .top(px(30.))
                .w(px(100.))
                .h(px(30.))
                .on_click(move |_, _, _| click_probe.clicks.set(click_probe.clicks.get() + 1))
                .on_drag((), move |_, offset, _, cx| {
                    drag_probe.offset.set(Some(offset));
                    cx.new(|_| GrabPreview(drag_probe.clone()))
                }),
        )
    }
}

struct GrabPreview(Rc<GrabProbe>);

impl Render for GrabPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let probe = self.0.clone();
        canvas(
            move |bounds, _, _| probe.bounds.set(Some(bounds)),
            |_, _, _, _| (),
        )
        .w(px(100.))
        .h(px(30.))
    }
}

fn assert_drag_grab(cx: &mut TestAppContext, grab_x: f32, movement: f32, shift: f32) {
    let probe = Rc::new(GrabProbe::default());
    probe.source_x.set(40.);
    let (view, cx) = cx.add_window_view(|_, _| GrabSource(probe.clone()));
    cx.update(|window, cx| window.draw(cx).clear());
    let down = point(px(40. + grab_x), px(45.));
    dispatch(
        cx,
        MouseDownEvent {
            position: down,
            button: MouseButton::Left,
            ..Default::default()
        },
    );
    probe.source_x.set(40. + shift);
    view.update(cx, |_, cx| cx.notify());
    cx.update(|window, cx| window.draw(cx).clear());
    let cursor = down + point(px(movement), px(0.));
    dispatch(
        cx,
        MouseMoveEvent {
            position: cursor,
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        },
    );
    assert!(cx.update(|_, cx| cx.has_active_drag()));
    cx.update(|window, cx| window.draw(cx).clear());
    let expected_offset = point(px(grab_x), px(15.));
    assert_eq!(probe.offset.get(), Some(expected_offset));
    cx.update(|_, cx| {
        assert_eq!(
            cx.active_drag.as_ref().unwrap().cursor_offset,
            expected_offset
        );
    });
    let bounds = probe.bounds.get().expect("preview was laid out");
    assert_eq!(bounds.origin, cursor - expected_offset);
    assert_eq!(bounds.size, crate::size(px(100.), px(30.)));
    assert!(
        bounds.contains(&cursor),
        "the grab stays within the preview"
    );
    dispatch(
        cx,
        MouseUpEvent {
            position: cursor,
            button: MouseButton::Left,
            ..Default::default()
        },
    );
    assert!(!cx.update(|_, cx| cx.has_active_drag()));
    assert_eq!(probe.clicks.get(), 0, "drag release must not click");
    // a later release over the source must not resurrect its consumed press.
    dispatch(
        cx,
        MouseUpEvent {
            position: down + point(px(shift), px(0.)),
            button: MouseButton::Left,
            ..Default::default()
        },
    );
    assert_eq!(probe.clicks.get(), 0);
}

#[ev_gui::test]
fn drag_grab_at_left_end_stays_under_cursor(cx: &mut TestAppContext) {
    assert_drag_grab(cx, 2., -8., 0.);
}

#[ev_gui::test]
fn drag_grab_at_right_end_stays_under_cursor(cx: &mut TestAppContext) {
    assert_drag_grab(cx, 98., 8., 0.);
}

#[ev_gui::test]
fn drag_grab_survives_fast_first_motion_left(cx: &mut TestAppContext) {
    assert_drag_grab(cx, 2., -200., 0.);
}

#[ev_gui::test]
fn drag_grab_survives_fast_first_motion_right(cx: &mut TestAppContext) {
    assert_drag_grab(cx, 98., 200., 0.);
}

#[ev_gui::test]
fn drag_grab_survives_source_layout_shift(cx: &mut TestAppContext) {
    assert_drag_grab(cx, 98., 8., 50.);
}

struct DragSibling(Rc<Cell<usize>>);

impl Render for DragSibling {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.set(self.0.get() + 1);
        div().size_full()
    }
}

struct DragRoot {
    source: Entity<DragSource>,
    sibling: Entity<DragSibling>,
}

impl Render for DragRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let cached = || StyleRefinement::default().w(px(100.)).h(px(100.));
        div()
            .flex()
            .size_full()
            .child(AnyView::from(self.source.clone()).cached(cached()))
            .child(AnyView::from(self.sibling.clone()).cached(cached()))
    }
}

#[ev_gui::test]
fn active_drag_movement_reuses_unrelated_cached_view(cx: &mut TestAppContext) {
    let renders = Rc::new(Cell::new(0));
    let (_, cx) = cx.add_window_view(|_, cx| DragRoot {
        source: cx.new(|_| DragSource),
        sibling: cx.new(|_| DragSibling(renders.clone())),
    });
    cx.update(|window, cx| window.draw(cx).clear());
    dispatch(
        cx,
        MouseDownEvent {
            position: point(px(20.), px(20.)),
            button: MouseButton::Left,
            ..Default::default()
        },
    );
    cx.update(|window, cx| window.draw(cx).clear());
    let before_start = renders.get();
    dispatch(
        cx,
        MouseMoveEvent {
            position: point(px(40.), px(20.)),
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        },
    );
    assert!(cx.update(|_, cx| cx.has_active_drag()));
    cx.update(|window, cx| window.draw(cx).clear());
    let before = renders.get();
    assert!(before > before_start, "drag start refreshes cached views");
    cx.update(|window, cx| {
        window.dispatch_event(
            MouseMoveEvent {
                position: point(px(50.), px(20.)),
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
        assert!(window.invalidator.is_dirty());
    });
    cx.update(|window, cx| window.draw(cx).clear());
    assert_eq!(
        renders.get(),
        before,
        "movement reuses the unrelated cached sibling"
    );
    dispatch(
        cx,
        MouseUpEvent {
            position: point(px(50.), px(20.)),
            button: MouseButton::Left,
            ..Default::default()
        },
    );
    cx.update(|window, cx| window.draw(cx).clear());
    assert!(renders.get() > before, "drag end refreshes cached views");
}

struct DropTarget {
    renders: Rc<Cell<usize>>,
    over: Rc<Cell<usize>>,
    position: Rc<Cell<bool>>,
    drops: Rc<Cell<usize>>,
}

impl Render for DropTarget {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let over = self.over.clone();
        let position = self.position.clone();
        let drops = self.drops.clone();
        div()
            .size_full()
            .drag_over::<()>(move |style, _, window, _| {
                over.set(over.get() + 1);
                let right = window.mouse_position().x > px(160.);
                position.set(right);
                if right {
                    style.opacity(0.5)
                } else {
                    style.opacity(1.)
                }
            })
            .on_drop(move |_: &(), _, _| drops.set(drops.get() + 1))
    }
}

struct DropRoot {
    source: Entity<DragSource>,
    target: Entity<DropTarget>,
}

impl Render for DropRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let cached = || StyleRefinement::default().w(px(100.)).h(px(100.));
        div()
            .flex()
            .size_full()
            .child(AnyView::from(self.source.clone()).cached(cached()))
            .child(AnyView::from(self.target.clone()).cached(cached()))
    }
}

#[ev_gui::test]
fn drag_over_entry_exit_and_accepted_drop_update_cached_target(cx: &mut TestAppContext) {
    let renders = Rc::new(Cell::new(0));
    let over = Rc::new(Cell::new(0));
    let position = Rc::new(Cell::new(false));
    let drops = Rc::new(Cell::new(0));
    let (_, cx) = cx.add_window_view(|_, cx| DropRoot {
        source: cx.new(|_| DragSource),
        target: cx.new(|_| DropTarget {
            renders: renders.clone(),
            over: over.clone(),
            position: position.clone(),
            drops: drops.clone(),
        }),
    });
    cx.update(|window, cx| window.draw(cx).clear());
    dispatch(
        cx,
        MouseDownEvent {
            position: point(px(20.), px(20.)),
            button: MouseButton::Left,
            ..Default::default()
        },
    );
    cx.update(|window, cx| window.draw(cx).clear());
    let move_to = |cx: &mut VisualTestContext, x| {
        dispatch(
            cx,
            MouseMoveEvent {
                position: point(px(x), px(20.)),
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            },
        );
        cx.update(|window, cx| window.draw(cx).clear());
    };
    move_to(cx, 40.);
    assert!(cx.update(|_, cx| cx.has_active_drag()));
    let initial_renders = renders.get();
    move_to(cx, 150.);
    assert!(
        renders.get() > initial_renders,
        "entering repaints the target"
    );
    assert!(over.get() > 0, "entering applies drag-over style");
    assert!(!position.get());
    move_to(cx, 170.);
    assert!(
        position.get(),
        "movement within the target updates position-dependent style"
    );
    let entered_over = over.get();
    let entered_renders = renders.get();
    move_to(cx, 50.);
    assert!(
        renders.get() > entered_renders,
        "leaving repaints the target"
    );
    assert_eq!(over.get(), entered_over, "leaving removes drag-over style");
    move_to(cx, 150.);
    assert!(
        over.get() > entered_over,
        "re-entering reapplies drag-over style"
    );
    dispatch(
        cx,
        MouseUpEvent {
            position: point(px(150.), px(20.)),
            button: MouseButton::Left,
            ..Default::default()
        },
    );
    assert_eq!(drops.get(), 1);
    assert!(!cx.update(|_, cx| cx.has_active_drag()));
}

struct CancelDragRoot {
    focus: FocusHandle,
    keys: Rc<RefCell<Vec<String>>>,
    drops: Rc<Cell<usize>>,
    states: Rc<RefCell<Vec<bool>>>,
}

impl Render for CancelDragRoot {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.states.borrow_mut().push(cx.has_active_drag());
        let keys = self.keys.clone();
        let drops = self.drops.clone();
        div()
            .id("cancel-drag")
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(move |event, _, _| keys.borrow_mut().push(event.keystroke.key.clone()))
            .on_drag((), |_, _, _, cx| cx.new(|_| DragPreview))
            .on_drop(move |_: &(), _, _| drops.set(drops.get() + 1))
    }
}

#[ev_gui::test]
fn escape_cancels_drag_before_focused_keys_and_prevents_drop(cx: &mut TestAppContext) {
    let keys = Rc::new(RefCell::new(Vec::new()));
    let drops = Rc::new(Cell::new(0));
    let states = Rc::new(RefCell::new(Vec::new()));
    let (view, cx) = cx.add_window_view(|_, cx| CancelDragRoot {
        focus: cx.focus_handle(),
        keys: keys.clone(),
        drops: drops.clone(),
        states: states.clone(),
    });
    let focus = view.read_with(cx, |view, _| view.focus.clone());
    cx.update(|window, cx| {
        window.focus(&focus);
        window.draw(cx).clear();
    });
    cx.simulate_keystrokes("escape");
    assert_eq!(&*keys.borrow(), &["escape"]);
    dispatch(
        cx,
        MouseDownEvent {
            position: point(px(20.), px(20.)),
            button: MouseButton::Left,
            ..Default::default()
        },
    );
    dispatch(
        cx,
        MouseMoveEvent {
            position: point(px(40.), px(20.)),
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        },
    );
    assert!(cx.update(|_, cx| cx.has_active_drag()));
    cx.update(|_, cx| {
        assert_eq!(cx.active_drag::<()>(), Some(&()));
        assert!(cx.active_drag::<String>().is_none());
    });
    cx.update(|window, cx| window.draw(cx).clear());
    assert_eq!(states.borrow().last(), Some(&true));
    cx.simulate_keystrokes("a");
    assert_eq!(&*keys.borrow(), &["escape", "a"]);
    cx.simulate_keystrokes("escape");
    assert!(!cx.update(|_, cx| cx.has_active_drag()));
    assert_eq!(&*keys.borrow(), &["escape", "a"]);
    cx.update(|window, cx| window.draw(cx).clear());
    assert_eq!(states.borrow().last(), Some(&false));
    dispatch(
        cx,
        MouseUpEvent {
            position: point(px(40.), px(20.)),
            button: MouseButton::Left,
            ..Default::default()
        },
    );
    assert_eq!(drops.get(), 0);
}
