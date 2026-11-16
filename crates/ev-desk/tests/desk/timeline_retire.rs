//! Replaced and closed timeline layouts leave the UI through retirement.

use crate::common::timeline::TimelineRig;
use std::sync::Arc;

use crate::common::more_turns;
use crate::timeline_view::fixture;

#[test]
fn replacement_and_close_keep_layouts_until_the_runtime_retires_them() {
    let mut rig = TimelineRig::new(&fixture("timed"));
    rig.desk().open_timeline_view();
    rig.nudge();
    rig.laid_out();
    let serial = rig.desk().views().shown.expect("timeline");
    let first = rig
        .desk()
        .views()
        .timeline(serial)
        .expect("timeline")
        .snapshot();
    let generation = first.generation;
    let first = Arc::downgrade(first);
    let stall =
        crate::common::timeline::complete("retirement gate", rig.desk().hub().hold_retirement());
    let extra = more_turns(1, &[("another turn", "finished")]);
    let extra = extra
        .lines()
        .enumerate()
        .map(|(n, line)| {
            let mut event: serde_json::Value = serde_json::from_str(line).expect("event");
            event["seq"] = (n + 15).into();
            event["time"] = "2026-10-18T22:10:00+02:00".into();
            event.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    rig.append(&extra);
    rig.wait("the new layout was shown", |desk| {
        desk.views()
            .timeline(serial)
            .expect("timeline")
            .snapshot()
            .generation
            > generation
    });
    assert!(
        first.strong_count() > 0,
        "the UI released the replaced layout"
    );
    let last = Arc::downgrade(
        rig.desk()
            .views()
            .timeline(serial)
            .expect("timeline")
            .snapshot(),
    );
    let completion = rig
        .desk()
        .views()
        .timeline(serial)
        .expect("timeline")
        .watch_probe();
    rig.desk().close_view(serial);
    rig.nudge();
    // the watch and its waiter have ended; only retirement can retain
    // either layout after this barrier
    crate::common::timeline::complete("the timeline owner and waiters ended", completion.stopped());
    assert!(last.strong_count() > 0, "the UI released the closed layout");
    assert_eq!(rig.desk().hub().retire_stats().caller_frees, 0);
    drop(stall);
    rig.retired("the runtime freed both layouts", |_| {
        first.strong_count() == 0 && last.strong_count() == 0
    });
    assert!(rig.desk().hub().retire_stats().runtime_frees >= 2);
}
