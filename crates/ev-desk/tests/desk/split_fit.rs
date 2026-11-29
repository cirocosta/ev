//! Two sessions side by side plus Details in a 1400 point window with
//! the sidebar open: the columns are at their least width and scroll,
//! and nothing in a column runs past that column's right edge.

use crate::common;

use common::{Rig, journal_titled};

/// The labelled nodes that run past the right edge of the window or of
/// the clip they are drawn in, with their rects.
fn outside(rig: &Rig, width: f32) -> Vec<String> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .filter(|n| !n.label().is_empty())
        .filter(|n| {
            let (r, clip) = (n.rect(), n.clip());
            let end = r.x + r.w;
            r.w > 0.0 && (end > width + 0.5 || end > clip.x + clip.w + 0.5)
        })
        .map(|n| {
            let r = n.rect();
            format!("{:?} x={:.0} w={:.0}", n.label(), r.x, r.w)
        })
        .collect()
}

#[test]
fn two_sessions_and_details_fit_a_1400_point_window() {
    let journal = journal_titled("Left session", &[("hi", "hello")]);
    let neighbor = ev_live::SessionKey::new("alpha", "neighbor");
    let (mut rig, _) = Rig::with_children(&journal, "", &[("neighbor", &journal)]);
    rig.resize(1400.0, 900.0);
    rig.desk().set_sidebar_open(true);
    let left = rig.desk().panes().command();
    rig.desk().open_session_beside(left, &neighbor);
    rig.nudge();
    rig.settle("the neighbor is live", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.snapshot().status == ev_live::Status::Live)
    });
    rig.desk().open_details_view();
    for _ in 0..4 {
        rig.nudge();
    }
    assert!(
        rig.center_of("Copy the session directory").is_some(),
        "Details shows"
    );
    // an empty section's line wraps its words before its button leaves
    // the column
    let out = outside(&rig, 1400.0);
    assert!(out.is_empty(), "outside the column: {out:#?}");
}
