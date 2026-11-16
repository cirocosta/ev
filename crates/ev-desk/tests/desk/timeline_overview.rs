//! Many folded gaps do not make an overview or a zoom scan the history.

use crate::common::Rig;
use crate::timeline_range::turn;
use crate::timeline_view::laid_out;
use ev_desk::app::Desk;

#[test]
fn a_full_overview_and_a_zoom_visit_only_screen_bounded_spans_and_axis_pieces() {
    let mut journal = r#"{"seq":1,"type":"session","time":"2027-01-15T08:00:00Z","session":{"id":"fixture","cwd":"/w","settings":{"model":"m"}}}"#.to_owned();
    for n in 0..10_000 {
        journal.push('\n');
        journal.push_str(&turn(n));
    }
    let (mut rig, _) = Rig::with_bus(&journal);
    rig.firehose.pause_live();
    rig.desk().open_timeline_view();
    rig.nudge();
    laid_out(&mut rig);
    rig.settle("the overview's words", Desk::timeline_drawn);
    rig.nudge();
    let view = rig.desk().shown_timeline_mut().expect("timeline");
    assert_eq!(view.snapshot().axis.breaks.len(), 9_999);
    let full = view.traversal();
    eprintln!("timeline full overview: {full:?}");
    assert!(full.spans < 4_000, "{full:?}");
    assert!(full.busy_pieces < 20 && full.breaks < 1_400, "{full:?}");
    assert!(
        full.span_predicates < 100_000 && full.axis_predicates < 250_000,
        "{full:?}"
    );
    assert!(view.hit(500.0, 10.0, 1000.0).is_some());
    assert!(view.traversal().hit_predicates < 80);
    view.zoom_about(1000.0, 0.75);
    rig.nudge();
    rig.settle("the zoom's words", Desk::timeline_drawn);
    rig.nudge();
    let zoom = rig
        .desk()
        .shown_timeline_mut()
        .expect("timeline")
        .traversal();
    eprintln!("timeline zoom: {zoom:?}");
    assert!(
        zoom.spans < 100 && zoom.busy_pieces < 20 && zoom.breaks < 20,
        "{zoom:?}"
    );
    assert!(
        zoom.span_predicates < 3_000 && zoom.axis_predicates < 10_000,
        "{zoom:?}"
    );
}
