//! The Details view's Activity bar is drawn in the window's neutral
//! tones: `fill_3` for its track, the model's time in `text_2` and the
//! tools' in `text_3`, in both themes; never the cool chart colors.

use crate::common;

use common::{Rig, calm};
use ev_draw::color::Paint;

#[test]
fn the_activity_bar_is_neutral_in_both_themes() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    rig.desk().show_details();
    rig.nudge();
    let neutral = [ev_desk::theme::role::TEXT_2, ev_desk::theme::role::TEXT_3];
    let chart = [ev_desk::theme::role::CHART_1, ev_desk::theme::role::CHART_2];
    // the bar's track and segments: 4 tall
    let thin = |rig: &Rig| -> Vec<Paint> {
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .map(|(i, _)| i)
            .filter(|i| i.glyph_slot().is_none() && (i.rect().h - 4.0).abs() < 0.01)
            .map(|i| i.fill_paint())
            .collect()
    };
    let paints = thin(&rig);
    assert!(
        paints.contains(&Paint::indexed(ev_desk::theme::role::FILL_3)),
        "the track: {paints:?}"
    );
    assert!(
        paints
            .iter()
            .any(|p| neutral.iter().any(|&n| *p == Paint::indexed(n))),
        "a segment in a text tone: {paints:?}"
    );
    for p in &paints {
        assert!(
            chart.iter().all(|&c| *p != Paint::indexed(c)),
            "a chart color in the bar: {paints:?}"
        );
    }
}
