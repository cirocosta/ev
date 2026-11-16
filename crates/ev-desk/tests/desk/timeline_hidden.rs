//! A hidden timeline can publish, but must not wake the window.

use crate::common::more_turns;
use crate::common::timeline::TimelineRig;
use crate::timeline_view::fixture;
use ev_desk::app::Desk;
use ev_desk::keys::Action;

type Destination = (&'static str, fn(&mut Desk));

#[test]
fn a_publish_to_a_timeline_under_settings_draws_no_frame() {
    let mut rig = TimelineRig::new(&fixture("timed"));
    rig.desk().open_timeline_view();
    rig.nudge();
    rig.laid_out();
    rig.wait("every timeline label is drawn", Desk::timeline_drawn);
    let serial = rig.desk().views().shown.expect("timeline");
    rig.desk().run(Action::Settings);
    rig.nudge();
    assert!(rig.desk().settings_open());
    assert!(
        !rig.desk()
            .views()
            .timeline(serial)
            .expect("timeline")
            .stale()
    );
    let published = rig
        .desk()
        .views()
        .timeline(serial)
        .expect("timeline")
        .snapshot()
        .generation;
    let before = rig.frames();
    let events = more_turns(1, &[("another turn", "finished")]);
    let events = events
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
    rig.append(&events);
    // publication includes the wake dispatch; generation alone rises
    // before the wake and cannot establish that nothing was requested
    let completion = rig
        .desk()
        .views()
        .timeline(serial)
        .expect("timeline")
        .watch_probe();
    crate::common::timeline::complete(
        "hidden publication and wake completion",
        completion.published_after(published),
    );
    let actual = rig
        .desk()
        .views()
        .timeline(serial)
        .expect("timeline")
        .watch_slot()
        .load();
    assert!(
        actual
            .rows
            .iter()
            .any(|row| row.iter().any(|span| &*span.label == "another turn")),
        "the appended turn was laid out"
    );
    let woken = rig.script.wake_pending();
    rig.pump();
    assert!(!woken, "the hidden timeline dispatched a wake");
    assert_eq!(rig.frames(), before, "the hidden timeline woke the window");
}

#[test]
fn every_navigation_away_unregisters_the_timeline_slot() {
    let mut rig = TimelineRig::new(&fixture("timed"));
    let owner = rig.desk().active_key().expect("session").clone();
    let destinations: [Destination; 5] = [
        ("conversation", |desk| desk.run(Action::ToggleTimeline)),
        ("Files", |desk| desk.show_files(&[])),
        ("Details", Desk::show_details),
        ("Settings", |desk| desk.run(Action::Settings)),
        ("Home", Desk::open_home),
    ];
    for (name, leave) in destinations {
        rig.desk().open_session(&owner);
        rig.desk().open_timeline_view();
        rig.nudge();
        rig.laid_out();
        let serial = rig.desk().views().shown.expect("timeline");
        assert!(
            rig.desk()
                .views()
                .timeline(serial)
                .expect("timeline")
                .is_watched()
        );
        leave(rig.desk());
        rig.nudge();
        assert!(
            !rig.desk()
                .views()
                .timeline(serial)
                .expect("timeline")
                .is_watched(),
            "{name}"
        );
    }
}
