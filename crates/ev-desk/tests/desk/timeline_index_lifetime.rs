//! Index accounting follows actual slot, UI, brush and retirement owners.

use crate::common::Rig;
use crate::timeline_range::turn;
use crate::timeline_view::laid_out;
use ev_host::{Button, Event, Modifiers, Pointer, PointerKind};
use ev_ui::Role;

fn pointer(rig: &mut Rig, kind: PointerKind, position: (f32, f32)) {
    rig.send(Event::Pointer(Pointer {
        kind,
        position,
        button: Some(Button::Left),
        clicks: 1,
        modifiers: Modifiers::NONE,
        time: ev_host::Time::default(),
    }));
    rig.pump();
}

#[test]
fn shared_indexes_count_once_through_a_frozen_drag_and_runtime_retirement() {
    let head = r#"{"seq":1,"type":"session","time":"2027-01-15T08:00:00Z","session":{"id":"fixture","cwd":"/w","settings":{"model":"m"}}}"#;
    let (mut rig, bus) = Rig::with_bus(&format!("{head}\n{}\n{}", turn(0), turn(1)));
    rig.firehose.pause_live();
    let tasks = rig.desk().hub().tasks();
    rig.desk().open_timeline_view();
    rig.nudge();
    laid_out(&mut rig);
    let serial = rig.desk().views().shown.expect("timeline");
    let view = rig.desk().shown_timeline_mut().expect("timeline");
    let probe = view.snapshot().index_probe.clone();
    let initial_arrays = view.snapshot().endpoints.len();
    let initial_bytes: usize = view
        .snapshot()
        .endpoints
        .iter()
        .map(|row| row.bytes())
        .sum();
    rig.settle("initial replay indexes retired", |_| {
        probe.memory().arrays == initial_arrays
    });
    probe.reset_peak();
    let geometry = rig.script.handler().geometry();
    let rect = (0..geometry.len())
        .filter_map(|n| geometry.node(n))
        .find(|node| node.role() == Role::List && node.rect().x > 100.0)
        .expect("chart")
        .rect();
    let start = (rect.x + rect.w * 0.2, rect.y + rect.h / 2.0);
    let end = (rect.x + rect.w * 0.7, start.1);
    pointer(&mut rig, PointerKind::Moved, start);
    pointer(&mut rig, PointerKind::Down, start);
    pointer(&mut rig, PointerKind::Moved, end);
    let stall = rig.desk().hub().stall_retirement();
    let (mut all_arrays, mut all_bytes) = (initial_arrays, initial_bytes);
    let (mut latest_arrays, mut latest_bytes) = (initial_arrays, initial_bytes);
    for n in 2..5 {
        bus.append(&turn(n));
        rig.settle("the next layout is on screen", |desk| {
            desk.shown_timeline_mut().is_some_and(|view| {
                view.snapshot().rows[0].len() == usize::try_from(n).expect("small") + 1
            })
        });
        let snap = rig
            .desk()
            .shown_timeline_mut()
            .expect("timeline")
            .snapshot();
        latest_arrays = snap.endpoints.len();
        latest_bytes = snap.endpoints.iter().map(|row| row.bytes()).sum();
        all_arrays += latest_arrays;
        all_bytes += latest_bytes;
    }
    let retained = probe.memory();
    eprintln!("index owners while retirement is held: {retained:?}");
    assert_eq!((retained.arrays, retained.bytes), (all_arrays, all_bytes));
    assert!(retained.peak_arrays >= all_arrays && retained.peak_bytes >= all_bytes);
    assert_eq!(rig.desk().hub().retire_stats().caller_frees, 0);
    drop(stall);
    rig.settle("only the UI/slot and frozen brush indexes remain", |_| {
        probe.memory().arrays == initial_arrays + latest_arrays
    });
    eprintln!(
        "index owners after retirement, with frozen brush: {:?}",
        probe.memory()
    );
    assert_eq!(probe.memory().bytes, initial_bytes + latest_bytes);
    assert!(
        rig.desk()
            .shown_timeline_mut()
            .expect("timeline")
            .brush
            .is_some()
    );
    rig.desk().close_view(serial);
    rig.nudge();
    rig.settle("the watch ended and its indexes retired", |desk| {
        desk.hub().tasks() == tasks && probe.memory().arrays == 0
    });
    eprintln!("index owners after close: {:?}", probe.memory());
    assert_eq!(probe.memory().bytes, 0);
    assert_eq!(rig.desk().hub().retire_stats().caller_frees, 0);
    assert!(rig.desk().hub().retire_stats().runtime_frees > 0);
}
