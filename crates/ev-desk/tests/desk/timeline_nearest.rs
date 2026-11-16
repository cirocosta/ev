//! Vertical keys choose the nearest interval across a real gap in a row.

use crate::common::timeline::TimelineRig;
use ev_desk::timeline::At;
use ev_host::{Key, Modifiers, code};
use serde_json::json;

const BASE: i64 = 1_800_000_000_000;

fn time(seconds: i64) -> String {
    chrono::DateTime::from_timestamp_millis(BASE + seconds * 1000)
        .expect("fixture timestamp")
        .to_rfc3339()
}

fn rig(middle: i64) -> TimelineRig {
    // the turn and independent process share the test's midpoint. two
    // measured model calls leave a gap in the intervening operations row.
    let mut events = vec![
        json!({"type":"session","time":time(-200),"session":{"id":"fixture","cwd":"/w","settings":{"model":"m"}}}),
        json!({"type":"turn.start","time":time(-200),"turn_start":{"id":"turn"}}),
        json!({"type":"message","time":time(-200),"message":{"role":"user","text":"two measured calls"}}),
    ];
    for start in [0, 100] {
        events.push(json!({"type":"message","time":time(start+10),"message":{"role":"assistant","text":"done","call":{"start":time(start),"duration_ms":10_000}}}));
    }
    events.extend([
        json!({"type":"shell.lifecycle","time":time(112),"shell_lifecycle":{"id":"sh1","time":time(middle-1),"phase":"started","call_id":"background-call","command":"background","cwd":"/w","pid":1}}),
        json!({"type":"shell.lifecycle","time":time(113),"shell_lifecycle":{"id":"sh1","time":time(middle+1),"phase":"exited","duration_ms":2000,"exit_code":0}}),
        json!({"type":"turn.end","time":time(2*middle+200),"turn_end":{"id":"turn","status":"done"}}),
    ]);
    let journal = events
        .into_iter()
        .enumerate()
        .map(|(n, mut event)| {
            event["seq"] = (n + 1).into();
            event.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut rig = TimelineRig::new(&journal);
    rig.desk().open_timeline_view();
    rig.laid_out();
    let snapshot = rig
        .desk()
        .shown_timeline_mut()
        .expect("timeline")
        .snapshot();
    assert_eq!(snapshot.rows.len(), 2);
    let intervals: Vec<_> = snapshot.rows[1]
        .iter()
        .map(|span| ((span.start - BASE) / 1000, (span.end - BASE) / 1000))
        .collect();
    assert_eq!(intervals, [(0, 10), (100, 110)]);
    assert_eq!(snapshot.processes.len(), 1);
    rig
}

fn nearest_in_window(up: bool) {
    // gaps near either neighbor, containment, outer bounds, an equal
    // distance tie (earlier wins), and closed interval boundaries.
    for (middle, expected) in [
        (12, 0),
        (98, 1),
        (5, 0),
        (105, 1),
        (-5, 0),
        (115, 1),
        (55, 0),
        (10, 0),
        (100, 1),
    ] {
        let mut rig = rig(middle);
        rig.desk().shown_timeline_mut().expect("timeline").selected = Some(At {
            row: if up { 2 } else { 0 },
            index: 0,
        });
        rig.nudge();
        let (key, hardware) = if up {
            (Key::Up, code::ARROW_UP)
        } else {
            (Key::Down, code::ARROW_DOWN)
        };
        rig.key(key, Modifiers::NONE, hardware);
        assert_eq!(
            rig.desk().shown_timeline_mut().expect("timeline").selected,
            Some(At {
                row: 1,
                index: expected
            }),
            "{key:?} at {middle}s"
        );
    }
}

#[test]
fn down_selects_the_nearest_operation_on_both_sides_of_a_gap() {
    nearest_in_window(false);
}

#[test]
fn up_selects_the_nearest_operation_on_both_sides_of_a_gap() {
    nearest_in_window(true);
}
