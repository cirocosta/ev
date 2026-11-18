//! Hidden timelines release runtime demand and preserve passive UI state.

use crate::common::more_turns;
use crate::common::timeline::TimelineRig;
use crate::timeline_view::fixture;
use ev_desk::app::Desk;
use ev_desk::keys::Action;

type Destination = (&'static str, fn(&mut Desk), bool);

#[test]
fn an_append_while_suspended_costs_no_timeline_work_or_frame() {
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
    let key = rig.desk().active_key().expect("session").clone();
    let view = rig.desk().views().timeline(serial).expect("timeline");
    let completion = view.watch_probe();
    let revision = view.watch_revision();
    crate::common::timeline::complete("hidden suspension", completion.suspended(revision));
    let before_work = completion.work();
    assert_eq!(before_work.owned, 0);
    let owner_before =
        crate::common::timeline::complete("hidden owner", rig.desk().hub().timeline_owner(&key))
            .expect("owner");
    assert!(!owner_before.watching);
    let ordinary = rig.desk().hub().open(key.clone());
    let generation = rig
        .desk()
        .views()
        .timeline(serial)
        .expect("timeline")
        .watch_slot()
        .generation();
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
    crate::common::timeline::complete("ordinary conversation consumed append", async {
        loop {
            let seen = ordinary.generation();
            if ordinary.load().seq >= 19 {
                break;
            }
            ordinary.changed(seen).await;
        }
    });
    let owner_after = crate::common::timeline::complete(
        "owner after append",
        rig.desk().hub().timeline_owner(&key),
    )
    .expect("owner");
    assert_eq!(owner_after.derivations, owner_before.derivations);
    assert_eq!(completion.work(), before_work);
    assert_eq!(
        rig.desk()
            .views()
            .timeline(serial)
            .expect("timeline")
            .watch_slot()
            .generation(),
        generation
    );
    rig.desk().hub().close(&key);
    let woken = rig.script.wake_pending();
    rig.pump();
    assert!(!woken, "the hidden timeline dispatched a wake");
    assert_eq!(rig.frames(), before, "the hidden timeline woke the window");
}

#[test]
fn only_hiding_the_timeline_unregisters_its_slot() {
    let mut rig = TimelineRig::new(&fixture("timed"));
    let owner = rig.desk().active_key().expect("session").clone();
    let destinations: [Destination; 5] = [
        (
            "conversation",
            |desk| desk.run(Action::ToggleTimeline),
            false,
        ),
        ("Files", |desk| desk.show_files(&[]), true),
        ("Details", Desk::show_details, true),
        ("Settings", |desk| desk.run(Action::Settings), false),
        ("Home", Desk::open_home, false),
    ];
    for (name, leave, beside) in destinations {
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
        if beside {
            let view = rig.desk().views().timeline(serial).expect("timeline");
            assert!(view.is_watched(), "{name} leaves the timeline visible");
            rig.desk().open_timeline_view();
            rig.desk().run(Action::ToggleTimeline);
            rig.nudge();
        }
        let view = rig.desk().views().timeline(serial).expect("timeline");
        let probe = view.watch_probe();
        let revision = view.watch_revision();
        crate::common::timeline::complete("navigation released demand", probe.suspended(revision));
        assert_eq!(probe.work().owned, 0);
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

#[test]
fn settings_release_the_hidden_timelines_owner_demand() {
    let mut rig = TimelineRig::new(&fixture("timed"));
    let key = rig.desk().active_key().expect("session").clone();
    rig.desk().open_timeline_view();
    rig.nudge();
    rig.laid_out();
    rig.desk().run(Action::Settings);
    rig.nudge();
    let serial = rig
        .desk()
        .views()
        .iter()
        .find(|view| matches!(view.body, ev_desk::views::Body::Timeline(_)))
        .expect("timeline view")
        .serial;
    let view = rig.desk().views().timeline(serial).expect("timeline");
    let probe = view.watch_probe();
    crate::common::timeline::complete(
        "Settings suspension",
        probe.suspended(view.watch_revision()),
    );
    let state = crate::common::timeline::complete(
        "hidden owner state",
        rig.desk().hub().timeline_owner(&key),
    )
    .expect("owner");
    assert!(
        !state.watching,
        "hidden timeline demand remains with the owner"
    );
}

#[test]
fn a_restored_hidden_timeline_starts_with_no_owned_runtime_work() {
    let mut rig = TimelineRig::restored_timeline(&fixture("timed"));
    assert!(rig.desk().conversation_shown());
    let key = rig.desk().active_key().expect("conversation").clone();
    let serial = rig
        .desk()
        .views()
        .find_timeline(&key)
        .expect("restored timeline");
    let view = rig.desk().views().timeline(serial).expect("timeline");
    let probe = view.watch_probe();
    crate::common::timeline::complete("initial paused state", probe.suspended(0));
    let work = probe.work();
    assert_eq!((work.owned, work.builds, work.indexed_spans), (0, 0, 0));
    assert_eq!(
        rig.desk()
            .views()
            .timeline(serial)
            .expect("timeline")
            .watch_slot()
            .generation(),
        0
    );
    let owner =
        crate::common::timeline::complete("initial owner", rig.desk().hub().timeline_owner(&key))
            .expect("owner");
    assert!(!owner.watching);
    assert_eq!(owner.derivations, 0);
    rig.desk().open_timeline_view();
    rig.nudge();
    rig.laid_out();
    assert_eq!(rig.desk().views().shown, Some(serial));
    assert_eq!(probe.work().owned, 1);
}

#[test]
fn hiding_cancels_the_brush_and_resume_preserves_real_zoom_and_pick() {
    use ev_host::{Button, Event, Key, Modifiers, Pointer, PointerKind, code};
    let mut rig = TimelineRig::new(&fixture("timed"));
    rig.desk().open_timeline_view();
    rig.nudge();
    rig.laid_out();
    rig.key(Key::Right, Modifiers::NONE, code::ARROW_RIGHT);
    rig.key(Key::Right, Modifiers::NONE, code::ARROW_RIGHT);
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    let view = rig.desk().shown_timeline_mut().expect("timeline");
    let (from, to) = view.window();
    let times = (
        view.snapshot().axis.time_at(from),
        view.snapshot().axis.time_at(to),
    );
    let target = view.picked().expect("pick").target;
    let generation = view.snapshot().generation;
    let geometry = rig.script.handler().geometry();
    let rect = (0..geometry.len())
        .filter_map(|n| geometry.node(n))
        .find(|node| node.role() == ev_ui::Role::List && node.rect().x > 100.0)
        .expect("chart")
        .rect();
    for (kind, fraction) in [
        (PointerKind::Moved, 0.2),
        (PointerKind::Down, 0.2),
        (PointerKind::Moved, 0.7),
    ] {
        rig.send(Event::Pointer(Pointer {
            kind,
            position: (rect.x + rect.w * fraction, rect.y + rect.h / 2.0),
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        }));
        rig.pump();
    }
    assert!(
        rig.desk()
            .shown_timeline_mut()
            .expect("timeline")
            .brush
            .is_some()
    );
    let serial = rig.desk().views().shown.expect("timeline");
    rig.desk().run(Action::Settings);
    rig.nudge();
    let view = rig.desk().views().timeline(serial).expect("timeline");
    assert!(view.brush.is_none());
    let probe = view.watch_probe();
    crate::common::timeline::complete(
        "brush interval released",
        probe.suspended(view.watch_revision()),
    );
    rig.desk().open_timeline_view();
    rig.nudge();
    rig.wait("fresh resumed layout", |desk| {
        desk.shown_timeline_mut()
            .is_some_and(|view| view.snapshot().ready && view.snapshot().generation > generation)
    });
    let view = rig.desk().shown_timeline_mut().expect("timeline");
    let (from, to) = view.window();
    assert_eq!(
        (
            view.snapshot().axis.time_at(from),
            view.snapshot().axis.time_at(to)
        ),
        times
    );
    assert_eq!(view.picked().expect("same pick").target, target);
    assert!(view.brush.is_none());
}
