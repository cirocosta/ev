//! A turn that ends folds its plan. The rows the reader is looking at
//! stay where they are: the plan may be above the window or inside it.

use crate::common;

use common::{Bus, Rig};
use ev_live::{Fold, RowBody};
use serde_json::json;

/// A turn still running: the prompt, a plan with its first step in
/// progress, and a long answer's worth of messages after it.
fn journal() -> String {
    let mut lines = Vec::new();
    let mut seq = 0;
    let mut push = |kind: &str, body: serde_json::Value| {
        seq += 1;
        let mut line = json!({"seq": seq, "time": "2026-10-18T10:00:00Z", "type": kind});
        line[kind.replace('.', "_")] = body;
        lines.push(line.to_string());
    };
    push(
        "session",
        json!({"id": "0123456789abcdef0123456789abcdef", "cwd": "/w",
            "settings": {"model": "m", "permissions": "ask"}}),
    );
    push("input", json!({"id": "i0", "text": "go", "mode": "queue"}));
    push("turn.start", json!({"id": "t0"}));
    push(
        "message",
        json!({"role": "user", "text": "go", "input": "i0"}),
    );
    let steps = json!([
        {"text": "write the module", "status": "in_progress"},
        {"text": "write its test", "status": "pending"},
        {"text": "run the test", "status": "pending"},
    ]);
    push(
        "message",
        json!({"role": "assistant", "tool_calls": [{"id": "p1", "name": "plan",
            "arguments": {"title": "Module", "steps": steps}}]}),
    );
    push(
        "message",
        json!({"role": "tool", "tool_call_id": "p1", "text": "Plan recorded",
            "facts": {"plan": {"title": "Module", "steps": steps}}}),
    );
    for n in 0..80 {
        push(
            "message",
            json!({"role": "assistant", "text": format!("Paragraph {n}. {}", "It goes on. ".repeat(12))}),
        );
    }
    lines.join("\n")
}

/// The first row the window shows and its y.
fn top_row(rig: &mut Rig) -> (u64, f32) {
    let feed = rig.desk().feed().expect("feed");
    let at = feed.view().layout().expect("laid out").rows_in_view.start;
    let id = feed.snapshot().rows.get(at).expect("row").id.0;
    (id, feed.view().surface().row_top(id).expect("its top"))
}

fn plan_fold(rig: &mut Rig) -> Fold {
    let feed = rig.desk().feed().expect("feed");
    feed.snapshot()
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Plan(_)))
        .expect("the plan row")
        .fold
}

/// The window with the turn running, scrolled `by` from where it opened.
fn running(by: f32) -> (Rig, Bus) {
    let (mut rig, bus) = Rig::with_bus(&journal());
    rig.settle("live and drawn", |desk| {
        desk.feed().is_some_and(|f| {
            matches!(f.snapshot().status, ev_live::Status::Live)
                && f.view().layout().is_some_and(|l| {
                    !l.rows_in_view.is_empty() && !l.needs_frame && l.placeholders == 0
                })
        })
    });
    assert_eq!(plan_fold(&mut rig), Fold::Open, "a running turn shows it");
    let feed = rig.desk().feed().expect("feed");
    feed.view().surface_mut().scroll_by(by);
    rig.nudge();
    (rig, bus)
}

/// The y of the row after the plan: it moves when the plan changes height.
fn below_plan(rig: &mut Rig) -> f32 {
    let feed = rig.desk().feed().expect("feed");
    let at = feed
        .snapshot()
        .rows
        .iter()
        .position(|r| matches!(&*r.body, RowBody::Plan(_)))
        .expect("plan");
    let id = feed.snapshot().rows.get(at + 1).expect("a row").id.0;
    feed.view().surface().row_top(id).expect("its top")
}

/// Ends the turn and waits until the plan has folded and was painted.
fn end_turn(rig: &mut Rig, bus: &Bus) {
    let last = rig.desk().feed().expect("feed").snapshot().events;
    bus.append(&format!(
        "{}",
        json!({"seq": last + 1, "time": "2026-10-18T10:01:00Z", "type": "turn.end",
            "turn_end": {"id": "t0", "status": "done", "usage": {"input_tokens": 1, "output_tokens": 1}}})
    ));
    rig.settle("the plan folded", |desk| {
        desk.feed().is_some_and(|f| {
            f.snapshot()
                .rows
                .iter()
                .any(|r| matches!(&*r.body, RowBody::Plan(_)) && r.fold == Fold::Closed)
        })
    });
    rig.nudge();
}

#[test]
fn a_plan_above_the_window_folds_without_moving_what_is_shown() {
    // the plan is a few rows below the prompt: scrolled past, it is above
    let (mut rig, bus) = running(1500.0);
    {
        let feed = rig.desk().feed().expect("feed");
        let id = feed
            .snapshot()
            .rows
            .iter()
            .find(|r| matches!(&*r.body, RowBody::Plan(_)))
            .expect("plan")
            .id
            .0;
        let top = feed.view().surface().row_top(id).expect("top");
        let rect = feed.view().surface().row_rect(id).expect("rect");
        assert!(top + rect.h < 0.0, "the plan is above the window");
    }
    let before = top_row(&mut rig);
    end_turn(&mut rig, &bus);
    assert_eq!(top_row(&mut rig), before, "the rows in view did not move");
}

#[test]
fn a_plan_inside_the_window_folds_without_moving_the_rows_above_it() {
    let (mut rig, bus) = running(0.0);
    let before = top_row(&mut rig);
    let below = below_plan(&mut rig);
    {
        let feed = rig.desk().feed().expect("feed");
        let plan = feed
            .snapshot()
            .rows
            .iter()
            .position(|r| matches!(&*r.body, RowBody::Plan(_)))
            .expect("plan");
        let layout = feed.view().layout().expect("laid out");
        assert!(layout.rows_in_view.contains(&plan), "the plan is in view");
    }
    end_turn(&mut rig, &bus);
    assert_eq!(top_row(&mut rig), before, "the top row did not move");
    assert!(
        (below_plan(&mut rig) - below).abs() > 1.0,
        "the fold changed the plan's height, so the test can fail"
    );
}
