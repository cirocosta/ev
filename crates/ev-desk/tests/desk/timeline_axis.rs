//! The actual axis painter submits distinct, complete clock labels.

use crate::common::Rig;
use crate::timeline_range::turn;
use crate::timeline_view::laid_out;
use ev_desk::app::Desk;
use ev_draw::geom::Rect;
use ev_ui::Role;

fn rig() -> Rig {
    let head = r#"{"seq":1,"type":"session","time":"2027-01-15T08:00:00Z","session":{"id":"fixture","cwd":"/w","settings":{"model":"m"}}}"#;
    let first = turn(0);
    let last = turn(500)
        .lines()
        .enumerate()
        .map(|(n, line)| {
            let mut event: serde_json::Value = serde_json::from_str(line).expect("event");
            event["seq"] = (n + 6).into();
            event.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let (mut rig, _) = Rig::with_bus(&format!("{head}\n{first}\n{last}"));
    rig.firehose.pause_live();
    rig.desk().open_timeline_view();
    rig.nudge();
    laid_out(&mut rig);
    words(&mut rig);
    rig
}

fn words(rig: &mut Rig) {
    rig.settle("the axis labels were shaped", Desk::timeline_drawn);
    rig.nudge();
}

fn chart(rig: &Rig) -> Rect {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|n| geometry.node(n))
        .find(|node| node.role() == Role::List && node.rect().x > 100.0)
        .expect("chart")
        .rect()
}

#[test]
fn a_subsecond_slice_shows_distinct_tick_times_late_in_a_session() {
    let mut rig = rig();
    rig.desk()
        .shown_timeline_mut()
        .expect("timeline")
        .zoom_about(100.0, 1.0);
    rig.nudge();
    words(&mut rig);
    let labels = rig
        .desk()
        .shown_timeline_mut()
        .expect("timeline")
        .axis_labels();
    assert!(labels.len() >= 2, "several ticks are visible in the slice");
    for pair in labels.windows(2) {
        assert_ne!(
            pair[0].text(),
            pair[1].text(),
            "adjacent subsecond ticks must be distinguishable"
        );
    }
}

#[test]
fn axis_labels_fit_whole_without_overlapping_at_multiple_viewport_widths() {
    let mut rig = rig();
    for width in [600.0, 1000.0, 1400.0] {
        if rig.desk().shown_timeline_mut().expect("timeline").zoomed() {
            rig.click_label("Reset");
        }
        rig.resize(width, 700.0);
        for zoomed in [false, true] {
            if zoomed {
                rig.desk()
                    .shown_timeline_mut()
                    .expect("timeline")
                    .zoom_about(100.0, 1.0);
                rig.nudge();
            }
            words(&mut rig);
            let bounds = chart(&rig);
            let labels = rig
                .desk()
                .shown_timeline_mut()
                .expect("timeline")
                .axis_labels();
            assert!(
                labels.len() >= 2,
                "axis labels remain visible at {width}, zoomed={zoomed}"
            );
            for label in labels {
                assert!(
                    label.rect.x >= bounds.x && label.rect.x + label.rect.w <= bounds.x + bounds.w,
                    "label {:?} at {:?} clips outside {bounds:?}",
                    label.text(),
                    label.rect
                );
            }
            for pair in labels.windows(2) {
                assert!(
                    pair[0].rect.x + pair[0].rect.w + 4.0 <= pair[1].rect.x,
                    "axis labels overlap at {width}: {pair:?}"
                );
            }
            let grid = rig
                .script
                .handler()
                .presenter()
                .0
                .resolved()
                .filter(|(instance, slot)| {
                    let rect = instance.rect();
                    (rect.w - 1.0).abs() < 0.01
                        && (rect.h - bounds.h).abs() < 0.01
                        && (rect.y + slot.offset[1] - bounds.y).abs() < 0.01
                        && rect.x + slot.offset[0] >= bounds.x
                        && rect.x + slot.offset[0] <= bounds.x + bounds.w
                })
                .count();
            assert!(grid >= 2, "grid ticks remain at {width}, zoomed={zoomed}");
        }
    }
}
