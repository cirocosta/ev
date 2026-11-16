//! Static logical-flow regressions with explicitly driven host frames.

use crate::common::events;
use crate::logical_flow_support::*;
use ev_draw::geom::Rect;
use ev_ui::Id;

#[test]
fn exact_global_prefixes_place_bounded_chrome_without_giant_nodes() {
    for extent in [10_000_032.0, 16_777_216.5] {
        let w = Window::new(extent, 2.0);
        let app = w.script.handler().app();
        assert_eq!(app.layouts, 1, "measurement hook must precede paint");
        assert_eq!(app.flow.block_top(MIDDLE), Some(extent + 32.0));
        assert_eq!(
            app.flow.extent(),
            extent + 32.0 + 96.0 + 16_777_216.5 + 64.0
        );
        assert_eq!(app.flow.offset(), extent + 32.0 - 40.0);
        assert_eq!(w.rect(MIDDLE).y, 40.0);
        let first = app.spans[0].expect("final first span");
        assert_eq!(first.clip, w.rect(FIRST));
        assert_eq!(first.clip, Rect::new(0.0, 0.0, 320.0, 40.0));
        assert_eq!(first.content_offset, extent - 40.0);
        let long = Id::within(
            Id::within(Id::within(PAGE, MIDDLE), DETAILS),
            Id::new("long"),
        );
        assert!(
            w.script
                .handler()
                .geometry()
                .iter()
                .all(|node| node.rect().h <= if node.id() == long { 400.0 } else { 240.0 })
        );
    }
}

#[test]
fn half_point_above_two_to_23_uses_local_pixel_snapping() {
    for scale in [1.0, 2.0] {
        let mut w = Window::new(8_388_608.0, scale);
        w.script.handler_mut().app_mut().first += 0.5;
        w.frame();
        assert_eq!(
            w.script.handler().app().flow.block_top(MIDDLE),
            Some(8_388_640.5)
        );
        assert_eq!(w.script.handler().app().flow.offset(), 8_388_600.0);
        assert_eq!(w.rect(MIDDLE).y, (40.5 * scale).round() / scale);
    }
}

#[test]
fn half_point_anchor_correction_above_two_to_23_keeps_immediate_content_still() {
    for scale in [1.0, 2.0] {
        let mut w = Window::new(8_388_608.0, scale);
        let old_rect = w.rect(MIDDLE);
        let old_offset = w.script.handler().app().flow.offset();
        let app = w.script.handler_mut().app_mut();
        app.first += 0.5;
        app.anchor = Some(ev_ui::FlowAnchor {
            block: MIDDLE,
            within: 0.0,
            viewport_y: 40.0,
        });
        w.frame();
        assert_eq!(w.script.handler().app().flow.offset(), old_offset + 0.5);
        assert_eq!(w.rect(MIDDLE), old_rect);
        assert_eq!(
            w.script.handler().app().spans[0].unwrap().clip,
            w.rect(FIRST)
        );
    }
}

#[test]
fn global_span_size_does_not_create_geometry_nodes() {
    let small = Window::new(32.0 * 1_000.0, 1.0);
    let large = Window::new(32.0 * 1_000_000.0, 1.0);
    assert_eq!(
        small.script.handler().stats().nodes,
        large.script.handler().stats().nodes
    );
    assert!(large.script.handler().stats().nodes < 25);
}

fn host_caret(w: &Window) -> Rect {
    let rect = w
        .script
        .window(w.id)
        .unwrap()
        .text_input()
        .expect("input description")
        .rect;
    Rect::new(rect.x, rect.y, rect.width, rect.height)
}

#[test]
fn host_caret_rebases_after_offset_only_movement_in_the_same_frame() {
    for scale in [1.0, 2.0] {
        let mut w = Window::new(16_777_216.5, scale);
        w.focus();
        for delta in [0.5, 1.0, 17.0] {
            let app = w.script.handler_mut().app_mut();
            app.flow.set_offset(app.flow.offset() - delta);
            w.frame();
            assert_eq!(
                host_caret(&w),
                w.script.handler().app().drawn_caret.expect("painted caret")
            );
        }
    }
}

#[test]
fn cached_keep_retains_composition_and_updates_final_host_geometry() {
    let mut w = Window::new(16_777_216.5, 2.0);
    w.focus();
    w.send(events::compose("marked", (6, 6), None));
    w.script.handler_mut().app_mut().cache = true;
    w.frame();
    let ends = w.script.window(w.id).unwrap().composition_ends();
    let selection = w.script.handler().app().input.selection();
    let app = w.script.handler_mut().app_mut();
    app.flow.set_offset(app.flow.offset() - 0.5);
    w.frame();
    assert!(w.script.handler().stats().nodes_cached > 0);
    assert_eq!(w.script.handler().app().input.composition(), Some((0, 6)));
    assert_eq!(w.script.handler().app().input.selection(), selection);
    assert_eq!(w.script.window(w.id).unwrap().composition_ends(), ends);
    assert_eq!(
        host_caret(&w),
        w.script
            .handler()
            .app()
            .drawn_caret
            .expect("cached painted caret")
    );
}

#[test]
fn clipped_cached_secret_keeps_actual_focus_and_secure_input_until_removed() {
    let mut w = Window::new(16_777_216.5, 2.0);
    w.script.handler_mut().app_mut().input.set_secret(true);
    w.focus();
    w.script.handler_mut().app_mut().cache = true;
    w.frame();
    let ends = w.script.window(w.id).unwrap().composition_ends();
    let app = w.script.handler_mut().app_mut();
    app.flow.set_offset(app.flow.offset() + 1_000.0);
    w.frame();
    assert!(w.script.host().secure_input().active());
    assert_eq!(
        w.script.handler().app().focused,
        Some(Id::within(Id::within(PAGE, MIDDLE), FIELD))
    );
    assert_eq!(w.script.window(w.id).unwrap().composition_ends(), ends);
    assert!(w.script.window(w.id).unwrap().text_input().is_some());
    let caret = host_caret(&w);
    assert!(caret.y >= 0.0 && caret.y + caret.h <= 240.0);
    let app = w.script.handler_mut().app_mut();
    app.field_visible = false;
    app.cache_key += 1;
    w.frame();
    assert!(w.script.window(w.id).unwrap().text_input().is_none());
    assert!(!w.script.host().secure_input().active());
}

#[test]
fn popup_follows_current_anchor_and_clipped_parent_has_no_stale_hit() {
    let mut w = Window::new(16_777_216.5, 2.0);
    w.script.handler_mut().app_mut().popup = true;
    w.frame();
    let popup = Id::within(Id::within(PAGE, MIDDLE), POPUP);
    let old = w.script.handler().geometry().rect(popup).unwrap();
    let app = w.script.handler_mut().app_mut();
    app.flow.set_offset(app.flow.offset() - 0.5);
    w.frame();
    assert_eq!(
        w.script.handler().geometry().rect(popup).unwrap().y,
        old.y + 0.5
    );
    let app = w.script.handler_mut().app_mut();
    app.flow.set_offset(app.flow.offset() + 1_000.0);
    w.frame();
    let hit = w
        .script
        .handler()
        .geometry()
        .hit(ev_draw::geom::Point::new(old.x + 4.0, old.y + 4.0))
        .unwrap();
    assert_ne!(hit.id(), Id::within(popup, Id::new("action")));
}

#[test]
fn page_wheel_is_consumed_once_and_inner_details_keep_their_wheel() {
    let mut w = Window::new(16_777_216.5, 2.0);
    let old = w.script.handler().app().flow.offset();
    w.send(events::scroll(20.0, 20.0, 0.0, 0.5));
    // match ordinary scroll: positive wheel moves content down
    assert_eq!(w.script.handler().app().flow.offset(), old - 0.5);
    let details = Id::within(Id::within(PAGE, MIDDLE), DETAILS);
    let rect = w.script.handler().geometry().rect(details).unwrap();
    let long = Id::within(details, Id::new("long"));
    let old_long = w.script.handler().geometry().rect(long).unwrap();
    w.send(events::scroll(rect.x + 3.0, rect.y + 35.0, 0.0, -10.0));
    assert_eq!(
        w.script.handler().geometry().rect(long).unwrap().y,
        old_long.y - 10.0
    );
    let wide = Id::within(Id::within(long, Id::new("horizontal")), Id::new("wide"));
    let old_wide = w.script.handler().geometry().rect(wide).unwrap();
    w.send(events::scroll(rect.x + 3.0, rect.y + 3.0, -12.0, 0.0));
    assert_eq!(
        w.script.handler().geometry().rect(wide).unwrap().x,
        old_wide.x - 12.0
    );
    assert_eq!(w.script.handler().app().flow.offset(), old - 0.5);
    assert_eq!(w.script.handler().app().delivered_scrolls, 0);
}

#[test]
fn same_frame_wheel_steps_clamp_in_arrival_order_against_presented_extent() {
    let mut w = Window::new(16_777_216.5, 2.0);
    let max = w.script.handler().app().flow.extent() - 240.0;
    w.script.handler_mut().app_mut().flow.set_offset(max - 1.0);
    w.frame();
    w.script.send(w.id, events::scroll(20.0, 20.0, 0.0, -100.0));
    w.script.send(w.id, events::scroll(20.0, 20.0, 0.0, 10.0));
    assert!(w.script.frame(w.id));
    assert_eq!(w.script.handler().app().flow.offset(), max - 10.0);
    assert_eq!(w.script.handler().app().delivered_scrolls, 0);
}

#[test]
fn cached_whole_and_fractional_moves_use_final_slots_and_keep_measurements() {
    for scale in [1.0, 2.0] {
        let mut w = Window::new(16_777_216.5, scale);
        w.focus();
        w.script.handler_mut().app_mut().cache = true;
        w.frame();
        for delta in [1.0, 0.25, 0.5, -0.25] {
            let app = w.script.handler_mut().app_mut();
            app.flow.set_offset(app.flow.offset() - delta);
            w.frame();
            let stats = w.script.handler().stats();
            assert!(stats.nodes_cached > 0);
            assert_eq!((stats.texts_shaped, stats.texts_wrapped), (0, 0));
            assert_eq!(
                host_caret(&w),
                w.script
                    .handler()
                    .app()
                    .drawn_caret
                    .expect("final cached slot")
            );
            assert_eq!(
                w.script.handler().app().spans[0].unwrap().clip,
                w.rect(FIRST)
            );
        }
    }
}

#[test]
fn a_real_focus_transfer_retires_composition_and_secure_owner_once() {
    let mut w = Window::new(16_777_216.5, 2.0);
    w.script.handler_mut().app_mut().input.set_secret(true);
    w.focus();
    w.send(events::compose("marked", (6, 6), None));
    w.script.handler_mut().app_mut().cache = true;
    w.frame();
    let ends = w.script.window(w.id).unwrap().composition_ends();
    let other = Id::within(Id::within(PAGE, MIDDLE), OTHER);
    let rect = w.script.handler().geometry().rect(other).unwrap();
    w.send(events::pointer_down(rect.x + 10.0, rect.y + 5.0));
    w.send(events::pointer_up(rect.x + 10.0, rect.y + 5.0));
    assert_eq!(w.script.handler().app().focused, Some(other));
    assert_eq!(w.script.window(w.id).unwrap().composition_ends(), ends + 1);
    assert!(!w.script.host().secure_input().active());
    assert_eq!(
        w.script.window(w.id).unwrap().text_input().unwrap().text,
        ""
    );
    assert_eq!(w.script.handler().app().input.text(), "marked");
    assert_eq!(w.script.handler().app().input.composition(), None);
    w.frame();
    assert_eq!(w.script.window(w.id).unwrap().composition_ends(), ends + 1);
}

#[test]
fn final_spans_and_chrome_share_fractional_parent_snapping_and_intersection() {
    for scale in [1.0, 2.0] {
        let mut w = Window::new(16_777_216.5, scale);
        let app = w.script.handler_mut().app_mut();
        app.outside_height = 0.25;
        app.anchor = Some(ev_ui::FlowAnchor {
            block: MIDDLE,
            within: 0.0,
            viewport_y: 40.0,
        });
        w.frame();
        assert_eq!(w.rect(MIDDLE).y, (40.25 * scale).round() / scale);
        assert_eq!(
            w.script.handler().app().spans[0].unwrap().clip,
            w.rect(FIRST)
        );
        assert_eq!(
            w.script.handler().app().spans[1].unwrap().clip,
            w.rect(SECOND)
        );
        assert!(w.rect(FIRST).y + w.rect(FIRST).h <= w.rect(MIDDLE).y);
    }
}

#[test]
fn ordinary_frames_do_not_call_the_optional_phase_or_lose_their_steady_fast_path() {
    let mut w = Window::new(32.0, 2.0);
    w.script.handler_mut().app_mut().logical = false;
    w.frame();
    let hooks = w.script.handler().app().layouts;
    w.frame();
    assert_eq!(w.script.handler().app().layouts, hooks);
    assert_eq!(
        (
            w.script.handler().stats().texts_wrapped,
            w.script.handler().stats().layers_rebuilt
        ),
        (0, 0)
    );
    assert!(!w.script.frame(w.id));
}

#[test]
#[should_panic(expected = "unsupported immediate flow dimension")]
fn gigantic_immediate_fixed_height_is_rejected_before_style_sanitization() {
    let mut w = Window::new(16_777_216.5, 2.0);
    w.script.handler_mut().app_mut().immediate_height = 16_777_216.0;
    w.frame();
}

#[test]
fn a_copied_focused_field_preserves_its_blink_timer_without_continuous_frames() {
    let mut w = Window::new(16_777_216.5, 2.0);
    w.focus();
    w.script.handler_mut().app_mut().cache = true;
    w.frame();
    assert!(w.script.handler().app().drawn_caret.is_some());
    w.script.advance(std::time::Duration::from_millis(500));
    assert!(w.script.frame(w.id));
    assert!(w.script.handler().stats().nodes_cached > 0);
    assert!(w.script.handler().app().drawn_caret.is_none());
    assert!(w.script.window(w.id).unwrap().text_input().is_some());
    assert!(!w.script.frame(w.id));
    w.script.advance(std::time::Duration::from_millis(500));
    assert!(w.script.frame(w.id));
    assert!(w.script.handler().app().drawn_caret.is_some());
    assert!(!w.script.frame(w.id));
}
