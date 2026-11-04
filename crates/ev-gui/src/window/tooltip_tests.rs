use crate::{
    self as ev_gui, AppContext as _, Context, InteractiveElement as _, IntoElement, MouseExitEvent,
    ParentElement as _, PlatformWindow as _, Render, StatefulInteractiveElement as _, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, px,
};
use std::{cell::Cell, rc::Rc, time::Duration};

struct Owner {
    left: f32,
    shown: bool,
    hoverable: bool,
    hidden: bool,
    clip_width: f32,
    wrap_on_resize: bool,
    renders: Rc<Cell<usize>>,
    builds: Rc<Cell<usize>>,
}

impl Default for Owner {
    fn default() -> Self {
        Self {
            left: 20.,
            shown: true,
            hoverable: false,
            hidden: false,
            clip_width: 500.,
            wrap_on_resize: false,
            renders: Default::default(),
            builds: Default::default(),
        }
    }
}

struct Tooltip;

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(px(80.))
            .h(px(30.))
            .occlude()
            .on_mouse_move(|_, _, _| {})
    }
}

impl Render for Owner {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        let builds = self.builds.clone();
        let left = if self.wrap_on_resize && window.viewport_size().width < px(600.) {
            200.
        } else {
            self.left
        };
        div()
            .w(px(self.clip_width))
            .h_full()
            .overflow_hidden()
            .children(self.shown.then(|| {
                let mut owner = div()
                    .id("owner")
                    .absolute()
                    .left(px(left))
                    .top(px(20.))
                    .w(px(100.))
                    .h(px(40.));
                if self.hidden {
                    owner = owner.invisible();
                }
                if self.hoverable {
                    owner.hoverable_tooltip(move |_, cx| {
                        builds.set(builds.get() + 1);
                        cx.new(|_| Tooltip).into()
                    })
                } else {
                    owner.tooltip(move |_, cx| {
                        builds.set(builds.get() + 1);
                        cx.new(|_| Tooltip).into()
                    })
                }
            }))
    }
}

fn visible(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| window.tooltip_bounds.is_some())
}

fn show(cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(point(px(40.), px(40.)), None, Default::default());
    cx.executor().advance_clock(Duration::from_millis(499));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(!visible(cx), "tooltip waits for its show delay");
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(visible(cx), "tooltip appeared after 500 ms");
}

#[ev_gui::test]
fn tooltip_follows_current_owner_bounds_without_mouse_input(cx: &mut TestAppContext) {
    let (owner, cx) = cx.add_window_view(|_, _| Owner::default());
    show(cx);
    owner.update(cx, |owner, cx| {
        owner.left = 25.;
        cx.notify();
    });
    cx.simulate_vsync();
    assert!(visible(cx), "current owner still contains the pointer");
    owner.update(cx, |owner, cx| {
        owner.left = 200.;
        cx.notify();
    });
    cx.simulate_vsync();
    assert!(
        !visible(cx),
        "relocated owner no longer contains the pointer"
    );
}

#[ev_gui::test]
fn tooltip_disappears_with_owner(cx: &mut TestAppContext) {
    let (owner, cx) = cx.add_window_view(|_, _| Owner::default());
    show(cx);
    owner.update(cx, |owner, cx| {
        owner.shown = false;
        cx.notify();
    });
    cx.simulate_vsync();
    assert!(!visible(cx));
}

#[ev_gui::test]
fn tooltip_disappears_when_owner_is_hidden(cx: &mut TestAppContext) {
    let (owner, cx) = cx.add_window_view(|_, _| Owner::default());
    show(cx);
    owner.update(cx, |owner, cx| {
        owner.hidden = true;
        cx.notify();
    });
    cx.simulate_vsync();
    assert!(!visible(cx));
}

#[ev_gui::test]
fn tooltip_disappears_when_owner_is_clipped(cx: &mut TestAppContext) {
    let (owner, cx) = cx.add_window_view(|_, _| Owner::default());
    show(cx);
    owner.update(cx, |owner, cx| {
        owner.clip_width = 10.;
        cx.notify();
    });
    cx.simulate_vsync();
    assert!(!visible(cx));
}

#[ev_gui::test]
fn hoverable_tooltip_keeps_body_hover_and_hide_delay(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Owner {
        hoverable: true,
        ..Default::default()
    });
    show(cx);
    let body = cx.update(|window, _| {
        let bounds = window.tooltip_bounds.as_ref().unwrap().bounds;
        point(bounds.center().x, bounds.bottom() - px(1.))
    });
    assert!(body.y > px(60.), "body hover is outside the owner");
    cx.simulate_mouse_move(body, None, Default::default());
    cx.update(|window, _| window.refresh());
    cx.simulate_vsync();
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(visible(cx), "hovering the tooltip body keeps it visible");
    cx.simulate_mouse_move(point(px(400.), px(400.)), None, Default::default());
    cx.update(|window, _| window.refresh());
    cx.simulate_vsync();
    assert!(visible(cx), "hoverable tooltip gets time to return");
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(!visible(cx), "hoverable tooltip hides after its delay");
}

#[ev_gui::test]
fn tooltip_rechecks_stationary_screen_pointer_after_window_move(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Owner::default());
    show(cx);
    let handle = cx.update(|window, _| window.window_handle());
    let platform_window = cx.test_window(handle);
    let original = platform_window.bounds().origin;
    platform_window.simulate_move(original + point(px(5.), px(0.)));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(visible(cx), "small move keeps the pointer within the owner");
    platform_window.simulate_move(original + point(px(500.), px(0.)));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert_eq!(platform_window.mouse_position(), point(px(-460.), px(40.)));
    assert!(
        !visible(cx),
        "moving away from the screen pointer hides the tooltip"
    );
}

#[ev_gui::test]
fn tooltip_mouse_exit_updates_position_and_draws_dismissal(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Owner::default());
    show(cx);
    let outside = point(px(-10.), px(40.));
    cx.simulate_event(MouseExitEvent {
        position: outside,
        ..Default::default()
    });
    assert_eq!(cx.update(|window, _| window.mouse_position()), outside);
    cx.simulate_vsync();
    assert!(
        !visible(cx),
        "exit dismisses the tooltip without a mouse move"
    );
}

#[ev_gui::test]
fn tooltip_resize_keeps_current_hover_but_dismisses_reflowed_owner(cx: &mut TestAppContext) {
    let (_, cx) = cx.add_window_view(|_, _| Owner {
        wrap_on_resize: true,
        ..Default::default()
    });
    cx.simulate_resize(crate::size(px(1120.), px(850.)));
    cx.run_until_parked();
    cx.simulate_vsync();
    show(cx);
    cx.simulate_resize(crate::size(px(1122.), px(850.)));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(
        visible(cx),
        "resize alone does not invalidate legitimate hover"
    );
    cx.simulate_resize(crate::size(px(420.), px(850.)));
    cx.run_until_parked();
    cx.simulate_vsync();
    assert!(
        !visible(cx),
        "reflow moved the same owner away from the pointer"
    );
}

struct OcclusionScene {
    owner: crate::Entity<Owner>,
    overlay: Option<crate::HitboxBehavior>,
    away: bool,
    query: usize,
}

impl Render for OcclusionScene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        use crate::prelude::*;
        let overlay = self.overlay.map(|behavior| {
            let overlay = div()
                .id(("overlay", self.query))
                .absolute()
                .left(px(if self.away { 300. } else { 0. }))
                .top_0()
                .w(px(150.))
                .h(px(100.))
                .on_mouse_move(|_, _, _| {});
            let overlay = match behavior {
                crate::HitboxBehavior::Normal => overlay,
                crate::HitboxBehavior::BlockMouse => overlay.occlude(),
                crate::HitboxBehavior::BlockMouseExceptScroll => {
                    overlay.block_mouse_except_scroll()
                }
            };
            crate::deferred(overlay).with_priority(5)
        });
        div()
            .size_full()
            .child(
                crate::AnyView::from(self.owner.clone())
                    .cached(crate::StyleRefinement::default().size_full()),
            )
            .children(overlay)
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear());
}

fn overlay(
    scene: &crate::Entity<OcclusionScene>,
    cx: &mut VisualTestContext,
    behavior: Option<crate::HitboxBehavior>,
) {
    scene.update(cx, |scene, cx| {
        scene.overlay = behavior;
        cx.notify();
    });
    draw(cx);
}

#[ev_gui::test]
fn tooltip_cached_owner_deferred_occlusion(cx: &mut TestAppContext) {
    let (scene, cx) = cx.add_window_view(|_, cx| OcclusionScene {
        owner: cx.new(|_| Owner::default()),
        overlay: None,
        away: false,
        query: 0,
    });
    show(cx);
    let renders = scene.read_with(cx, |scene, cx| scene.owner.read(cx).renders.clone());
    let count = renders.get();
    overlay(&scene, cx, Some(crate::HitboxBehavior::BlockMouse));
    assert_eq!(
        renders.get(),
        count,
        "occlusion must exercise cached owner replay"
    );
    assert!(
        !visible(cx),
        "stationary visible tooltip must not cover deferred overlay"
    );
    scene.update(cx, |scene, cx| {
        scene.query += 1;
        cx.notify();
    });
    draw(cx);
    assert_eq!(renders.get(), count);
    assert!(!visible(cx), "query edit must not resurrect tooltip");
}

#[ev_gui::test]
fn tooltip_cached_owner_rehover_waits_for_new_show_delay(cx: &mut TestAppContext) {
    let (scene, cx) = cx.add_window_view(|_, cx| OcclusionScene {
        owner: cx.new(|_| Owner::default()),
        overlay: None,
        away: false,
        query: 0,
    });
    show(cx);
    let owner = scene.read_with(cx, |scene, _| scene.owner.clone());
    let builds = owner.read_with(cx, |owner, _| owner.builds.clone());
    let renders = owner.read_with(cx, |owner, _| owner.renders.clone());
    assert_eq!(builds.get(), 1);

    cx.simulate_mouse_move(point(px(400.), px(400.)), None, Default::default());
    draw(cx);
    assert!(
        !visible(cx),
        "non-hoverable tooltip hides immediately on leave"
    );
    let count = renders.get();
    cx.simulate_mouse_move(point(px(40.), px(40.)), None, Default::default());
    cx.executor().advance_clock(Duration::from_millis(499));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(renders.get(), count, "re-hover replays the cached owner");
    assert_eq!(builds.get(), 1, "new builder still waits for 500 ms");
    assert!(
        !visible(cx),
        "cached old tooltip must not paint during the new show delay"
    );
    draw(cx);
    assert!(
        !visible(cx),
        "repeated cached draw must not resurrect the old tooltip"
    );

    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(builds.get(), 2, "new show delay builds a new tooltip");
    assert!(visible(cx), "new tooltip appears at exactly 500 ms");
}

#[ev_gui::test]
fn tooltip_pending_transient_occlusion_cancels_timer(cx: &mut TestAppContext) {
    let (scene, cx) = cx.add_window_view(|_, cx| OcclusionScene {
        owner: cx.new(|_| Owner::default()),
        overlay: None,
        away: false,
        query: 0,
    });
    let builds = scene.read_with(cx, |scene, cx| scene.owner.read(cx).builds.clone());
    let renders = scene.read_with(cx, |scene, cx| scene.owner.read(cx).renders.clone());
    cx.simulate_mouse_move(point(px(40.), px(40.)), None, Default::default());
    cx.executor().advance_clock(Duration::from_millis(499));
    cx.run_until_parked();
    let count = renders.get();
    overlay(&scene, cx, Some(crate::HitboxBehavior::BlockMouse));
    overlay(&scene, cx, None);
    assert_eq!(
        renders.get(),
        count,
        "pending cancellation exercises cached replay"
    );
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    draw(cx);
    assert_eq!(
        builds.get(),
        0,
        "discard transiently occluded pending show before builder"
    );
    assert!(!visible(cx));
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    draw(cx);
    assert!(
        !visible(cx),
        "stationary owner cannot restart canceled hover"
    );
    cx.simulate_mouse_move(point(px(400.), px(400.)), None, Default::default());
    show(cx);
    assert_eq!(builds.get(), 1);
}

#[ev_gui::test]
fn tooltip_scroll_eligible_owner_is_not_hovered(cx: &mut TestAppContext) {
    let (scene, cx) = cx.add_window_view(|_, cx| OcclusionScene {
        owner: cx.new(|_| Owner::default()),
        overlay: None,
        away: false,
        query: 0,
    });
    show(cx);
    let id = cx.update(|window, _| {
        window
            .rendered_frame
            .hitboxes
            .iter()
            .find(|hitbox| hitbox.bounds.origin == point(px(20.), px(20.)))
            .expect("owner hitbox")
            .id
    });
    overlay(
        &scene,
        cx,
        Some(crate::HitboxBehavior::BlockMouseExceptScroll),
    );
    cx.update(|window, _| {
        assert!(
            id.should_handle_scroll(window),
            "owner remains scroll eligible"
        );
        assert!(!id.is_hovered(window), "hover cutoff excludes owner");
    });
    assert!(!visible(cx), "scroll eligibility is not tooltip hover");
}

#[ev_gui::test]
fn tooltip_nonblocking_and_away_overlays_preserve_hover(cx: &mut TestAppContext) {
    let (scene, cx) = cx.add_window_view(|_, cx| OcclusionScene {
        owner: cx.new(|_| Owner::default()),
        overlay: None,
        away: false,
        query: 0,
    });
    cx.simulate_mouse_move(point(px(40.), px(40.)), None, Default::default());
    cx.executor().advance_clock(Duration::from_millis(499));
    cx.run_until_parked();
    overlay(&scene, cx, Some(crate::HitboxBehavior::Normal));
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    draw(cx);
    assert!(visible(cx), "nonblocking overlay preserves pending hover");
    draw(cx);
    assert!(visible(cx), "nonblocking overlay preserves visible hover");
    scene.update(cx, |scene, cx| {
        scene.away = true;
        cx.notify();
    });
    overlay(&scene, cx, Some(crate::HitboxBehavior::BlockMouse));
    assert!(
        visible(cx),
        "spatially away blocking overlay preserves visible hover"
    );
}

#[ev_gui::test]
fn tooltip_pending_removed_hidden_clipped_owner_cancels(cx: &mut TestAppContext) {
    let (owner, cx) = cx.add_window_view(|_, _| Owner::default());
    let builds = owner.read_with(cx, |owner, _| owner.builds.clone());
    for mode in 0..3 {
        cx.simulate_mouse_move(point(px(400.), px(400.)), None, Default::default());
        cx.simulate_mouse_move(point(px(40.), px(40.)), None, Default::default());
        cx.executor().advance_clock(Duration::from_millis(499));
        cx.run_until_parked();
        owner.update(cx, |owner, cx| {
            match mode {
                0 => owner.shown = false,
                1 => owner.hidden = true,
                _ => owner.clip_width = 10.,
            }
            cx.notify();
        });
        draw(cx);
        owner.update(cx, |owner, cx| {
            owner.shown = true;
            owner.hidden = false;
            owner.clip_width = 500.;
            cx.notify();
        });
        draw(cx);
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        draw(cx);
        assert_eq!(
            builds.get(),
            0,
            "mode {mode}: absent owner cancels pending timer"
        );
        assert!(!visible(cx));
    }
}

#[ev_gui::test]
fn tooltip_interactive_body_survives_cached_and_fresh_owner_frames(cx: &mut TestAppContext) {
    let (scene, cx) = cx.add_window_view(|_, cx| OcclusionScene {
        owner: cx.new(|_| Owner {
            hoverable: true,
            ..Default::default()
        }),
        overlay: None,
        away: false,
        query: 0,
    });
    show(cx);
    let owner = scene.read_with(cx, |scene, _| scene.owner.clone());
    let builds = owner.read_with(cx, |owner, _| owner.builds.clone());
    // the body starts at (41, 41), overlapping the owner's bottom-right area.
    cx.simulate_mouse_move(point(px(45.), px(45.)), None, Default::default());
    cx.update(|window, _| {
        let owner = window
            .rendered_frame
            .hitboxes
            .iter()
            .find(|hitbox| hitbox.bounds.origin == point(px(20.), px(20.)))
            .expect("owner hitbox");
        assert!(
            !owner.is_hovered(window),
            "body actually occludes overlapping owner"
        );
        assert!(
            window.rendered_frame.hitboxes.iter().any(|hitbox| {
                hitbox.behavior == crate::HitboxBehavior::BlockMouse && hitbox.is_hovered(window)
            }),
            "interactive body is the hovered blocker"
        );
    });
    for fresh in [false, true, false, true] {
        if fresh {
            owner.update(cx, |_, cx| cx.notify());
        }
        draw(cx);
        cx.executor().advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
        draw(cx);
        assert!(visible(cx), "interactive body stays visible, fresh={fresh}");
        assert_eq!(builds.get(), 1, "body hover must not recreate tooltip");
    }
    cx.simulate_mouse_move(point(px(400.), px(400.)), None, Default::default());
    draw(cx);
    cx.executor().advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    draw(cx);
    assert!(visible(cx), "leave retains hide delay");
    cx.simulate_mouse_move(point(px(45.), px(45.)), None, Default::default());
    draw(cx);
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    draw(cx);
    assert!(visible(cx), "return cancels hide timer");
    cx.simulate_mouse_move(point(px(400.), px(400.)), None, Default::default());
    draw(cx);
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    draw(cx);
    assert!(!visible(cx));
}

type RetryRanges = (
    std::ops::Range<super::PrepaintStateIndex>,
    std::ops::Range<super::PaintIndex>,
);

#[derive(Default)]
struct RetryScene {
    retry: bool,
    cached: bool,
    ranges: Rc<std::cell::RefCell<Option<RetryRanges>>>,
    builds: Rc<Cell<usize>>,
}

fn retry_owner(left: f32, builds: Rc<Cell<usize>>) -> crate::AnyElement {
    div()
        .size_full()
        .child(
            div()
                .id("retry-owner")
                .absolute()
                .left(px(left))
                .top(px(20.))
                .w(px(100.))
                .h(px(40.))
                .tooltip(move |_, cx| {
                    builds.set(builds.get() + 1);
                    cx.new(|_| Tooltip).into()
                }),
        )
        .into_any_element()
}

impl Render for RetryScene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let builds = self.builds.clone();
        let retry = self.retry;
        let cached = self.cached;
        let ranges = self.ranges.clone();
        let paint_ranges = ranges.clone();
        crate::canvas(
            move |_, window, cx| {
                if retry {
                    let committed = window
                        .rendered_frame
                        .hitboxes
                        .iter()
                        .find(|hitbox| hitbox.bounds.origin == point(px(20.), px(20.)))
                        .expect("previous committed owner")
                        .id;
                    let result: Result<(), ()> = window.transact(|window| {
                        let mut discarded = retry_owner(200., builds.clone());
                        discarded.prepaint_as_root(
                            point(px(0.), px(0.)),
                            window.viewport_size().into(),
                            window,
                            cx,
                        );
                        let failed = window.next_frame.hitboxes.last().unwrap();
                        assert_ne!(
                            failed.id, committed,
                            "failed fresh attempt has different identity"
                        );
                        assert_eq!(failed.bounds.origin, point(px(200.), px(20.)));
                        Err(())
                    });
                    assert!(result.is_err());
                }
                let start = window.prepaint_index();
                let element = if cached {
                    window.reuse_prepaint(ranges.borrow().as_ref().unwrap().0.clone());
                    None
                } else {
                    let mut element = retry_owner(20., builds.clone());
                    element.prepaint_as_root(
                        point(px(0.), px(0.)),
                        window.viewport_size().into(),
                        window,
                        cx,
                    );
                    Some(element)
                };
                (element, start..window.prepaint_index())
            },
            move |_, (element, prepaint_range), window, cx| {
                let start = window.paint_index();
                if let Some(mut element) = element {
                    element.paint(window, cx);
                } else {
                    window.reuse_paint(paint_ranges.borrow().as_ref().unwrap().1.clone());
                }
                *paint_ranges.borrow_mut() = Some((prepaint_range, start..window.paint_index()));
            },
        )
        .size_full()
    }
}

#[ev_gui::test]
fn tooltip_failed_fresh_prepaint_then_cached_owner_uses_committed_snapshot(
    cx: &mut TestAppContext,
) {
    let (scene, cx) = cx.add_window_view(|_, _| RetryScene::default());
    show(cx);
    scene.update(cx, |scene, cx| {
        scene.retry = true;
        scene.cached = true;
        cx.notify();
    });
    draw(cx);
    assert!(
        visible(cx),
        "discarded fresh geometry must not poison successful cached owner"
    );
    draw(cx);
    assert!(visible(cx));
}

#[ev_gui::test]
fn tooltip_failed_fresh_prepaint_then_fresh_owner_uses_committed_snapshot(cx: &mut TestAppContext) {
    let (scene, cx) = cx.add_window_view(|_, _| RetryScene::default());
    show(cx);
    scene.update(cx, |scene, cx| {
        scene.retry = true;
        cx.notify();
    });
    draw(cx);
    assert!(
        visible(cx),
        "successful fresh owner supersedes discarded identity"
    );
}

#[ev_gui::test]
fn tooltip_away_overlay_preserves_pending_hover(cx: &mut TestAppContext) {
    let (scene, cx) = cx.add_window_view(|_, cx| OcclusionScene {
        owner: cx.new(|_| Owner::default()),
        overlay: None,
        away: true,
        query: 0,
    });
    cx.simulate_mouse_move(point(px(40.), px(40.)), None, Default::default());
    cx.executor().advance_clock(Duration::from_millis(499));
    cx.run_until_parked();
    overlay(&scene, cx, Some(crate::HitboxBehavior::BlockMouse));
    assert!(!visible(cx));
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    draw(cx);
    assert!(
        visible(cx),
        "spatially away blocker preserves pending hover"
    );
}

#[ev_gui::test]
fn tooltip_failed_fresh_prepaint_does_not_cancel_cached_pending_owner(cx: &mut TestAppContext) {
    let (scene, cx) = cx.add_window_view(|_, _| RetryScene::default());
    let builds = scene.read_with(cx, |scene, _| scene.builds.clone());
    cx.simulate_mouse_move(point(px(40.), px(40.)), None, Default::default());
    cx.executor().advance_clock(Duration::from_millis(499));
    cx.run_until_parked();
    scene.update(cx, |scene, cx| {
        scene.retry = true;
        scene.cached = true;
        cx.notify();
    });
    draw(cx);
    assert!(!visible(cx));
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    draw(cx);
    // this fixture explicitly replays the pending-only range; the builder proves task survival
    // without requiring that range to materialize a new visible request.
    assert_eq!(
        builds.get(),
        1,
        "discarded fresh owner cannot cancel committed pending hover"
    );
}
