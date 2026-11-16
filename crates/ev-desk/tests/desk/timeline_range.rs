//! A new turn can rescale folded idle gaps without moving the reader.

use crate::common::{Bus, Rig};
use crate::timeline_view::laid_out;
use ev_draw::geom::Rect;
use ev_host::{Button, Event, Key, Modifiers, Pointer, PointerKind, code};
use ev_ui::Role;
use serde_json::json;

const BASE: i64 = 1_800_000_000_000;

fn time(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(BASE + ms)
        .expect("time")
        .to_rfc3339()
}

pub fn turn(n: u32) -> String {
    let start = i64::from(n) * 100_000;
    let id = format!("t{n}");
    let events = [
        json!({"type":"turn.start", "time":time(start), "turn_start":{"id":id}}),
        json!({"type":"message", "time":time(start), "message":{"role":"user", "text":id}}),
        json!({"type":"message", "time":time(start+10_000), "message":{"role":"assistant", "text":"done", "call":{"start":time(start), "duration_ms":10_000}}}),
        json!({"type":"turn.end", "time":time(start+10_000), "turn_end":{"id":id, "status":"done"}}),
    ];
    events
        .into_iter()
        .enumerate()
        .map(|(i, mut event)| {
            event["seq"] = (n * 4 + u32::try_from(i).expect("small") + 2).into();
            event.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn rig() -> (Rig, Bus) {
    let head = json!({"seq":1, "type":"session", "time":time(0), "session":{"id":"fixture", "cwd":"/w", "settings":{"model":"m"}}});
    let (mut rig, bus) = Rig::with_bus(&format!("{head}\n{}\n{}", turn(0), turn(1)));
    rig.firehose.pause_live();
    rig.desk().open_timeline_view();
    rig.nudge();
    laid_out(&mut rig);
    (rig, bus)
}

fn real_range(rig: &mut Rig) -> (i64, i64) {
    let view = rig.desk().shown_timeline_mut().expect("timeline");
    let (from, to) = view.window();
    (
        view.snapshot().axis.time_at(from),
        view.snapshot().axis.time_at(to),
    )
}

fn append(rig: &mut Rig, bus: &Bus) {
    bus.append(&turn(2));
    rig.settle("the third turn rescaled the axis", |desk| {
        desk.shown_timeline_mut()
            .is_some_and(|view| view.snapshot().rows[0].len() == 3)
    });
}

fn chart(rig: &Rig) -> Rect {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|node| node.role() == Role::List && node.rect().x > 100.0)
        .expect("chart")
        .rect()
}

fn pointer(rig: &mut Rig, kind: PointerKind, x: f32, y: f32) {
    rig.send(Event::Pointer(Pointer {
        kind,
        position: (x, y),
        button: Some(Button::Left),
        clicks: 1,
        modifiers: Modifiers::NONE,
        time: ev_host::Time::default(),
    }));
    rig.pump();
}

#[test]
fn a_zoom_stays_on_the_same_real_times_when_idle_gaps_rescale() {
    let (mut rig, bus) = rig();
    rig.key(Key::Right, Modifiers::NONE, code::ARROW_RIGHT);
    rig.key(Key::Right, Modifiers::NONE, code::ARROW_RIGHT);
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert!(rig.desk().shown_timeline_mut().expect("timeline").zoomed());
    let before = real_range(&mut rig);
    append(&mut rig, &bus);
    assert_eq!(real_range(&mut rig), before);
}

#[test]
fn a_drag_keeps_its_initiating_mapping_when_a_publish_rescales_the_axis() {
    let (mut rig, bus) = rig();
    let rect = chart(&rig);
    let (start, end, y) = (
        rect.x + rect.w * 0.2,
        rect.x + rect.w * 0.7,
        rect.y + rect.h / 2.0,
    );
    let view = rig.desk().shown_timeline_mut().expect("timeline");
    let (from, to) = view.window();
    let expected = (
        view.snapshot().axis.time_at(from + (to - from) * 0.2),
        view.snapshot().axis.time_at(from + (to - from) * 0.7),
    );
    pointer(&mut rig, PointerKind::Moved, start, y);
    pointer(&mut rig, PointerKind::Down, start, y);
    pointer(&mut rig, PointerKind::Moved, end, y);
    append(&mut rig, &bus);
    pointer(&mut rig, PointerKind::Up, end, y);
    let after = real_range(&mut rig);
    assert!(
        (after.0 - expected.0).abs() <= 1 && (after.1 - expected.1).abs() <= 1,
        "{after:?} != {expected:?}"
    );
}
