//! A hidden timeline can publish, but must not wake the window.

use crate::common::{Rig, more_turns};
use crate::timeline_view::{fixture, laid_out};
use ev_desk::app::Desk;
use ev_desk::keys::Action;

type Destination = (&'static str, fn(&mut Desk));

#[test]
fn a_publish_to_a_timeline_under_settings_draws_no_frame() {
    let (mut rig, bus) = Rig::with_bus(&fixture("timed"));
    rig.firehose.pause_live();
    rig.desk().open_timeline_view();
    rig.nudge();
    laid_out(&mut rig);
    rig.settle("every timeline label is drawn", Desk::timeline_drawn);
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
        .published_generation();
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
    bus.append(&events);
    // publication includes the wake dispatch; generation alone rises
    // before the wake and cannot establish that nothing was requested
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while rig
        .desk()
        .views()
        .timeline(serial)
        .expect("timeline")
        .published_generation()
        <= published
    {
        assert!(
            std::time::Instant::now() < deadline,
            "no hidden publication"
        );
        std::thread::yield_now();
    }
    let woken = rig.script.wake_pending();
    rig.pump();
    assert!(!woken, "the hidden timeline dispatched a wake");
    assert_eq!(rig.frames(), before, "the hidden timeline woke the window");
}

#[test]
fn every_navigation_away_unregisters_the_timeline_slot() {
    let (mut rig, _) = Rig::with_bus(&fixture("timed"));
    rig.firehose.pause_live();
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
        laid_out(&mut rig);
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
