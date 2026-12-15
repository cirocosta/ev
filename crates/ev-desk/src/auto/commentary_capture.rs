//! The same transcript with its activity disclosure collapsed and expanded.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_host::{Button, Event, Modifiers, Pointer, PointerKind};
use ev_live::row::RowBody;
use serde_json::json;

use super::offscreen::Window;
use crate::{app::Setup, feed::hit::Hit, staged, staged_feed::Journal};

#[test]
#[ignore = "offscreen appearance capture; EV_COMMENTARY_CAPTURE names the output directory"]
fn commentary_group_captures() {
    let directory = std::path::PathBuf::from(
        std::env::var_os("EV_COMMENTARY_CAPTURE").expect("capture directory"),
    );
    capture(&directory, false);
    capture(&directory.join("mixed"), true);
    let journal =
        include_str!("../../../ev-protocol/tests/fixtures/grouping/work-group-parity.jsonl");
    capture_journal(&directory.join("contract"), journal, None, 4, 2);
}

fn capture(directory: &std::path::Path, mixed: bool) {
    let mut log = Journal::new(json!({}));
    let note = "I'll verify the macOS permission APIs and Ev's existing hooks.";
    log.push(1, "turn.start", json!({"id":"t1"}))
        .push(2, "message", json!({"role":"user","text":"How does agent-device request access? Could we build that ourselves?"}))
        .push(3, "message", json!({"role":"assistant","phase":"commentary","text":note,"tool_calls":[
            {"id":"search","name":"grep_files","arguments":{"query":"CGRequestScreenCaptureAccess"}},
            {"id":"status","name":"shell","arguments":{"command":"git status --short"}}
        ]}))
        .push(4, "message", json!({"role":"tool","tool_call_id":"search","text":"Found the macOS permission checks."}))
        .push(5, "message", json!({"role":"tool","tool_call_id":"status","text":""}));
    if mixed {
        log.push(6, "message", json!({"role":"assistant","phase":"commentary","text":"I'll check the capture and ask a reviewer."}))
            .push(6, "thinking", json!({"op":"delta","turn":"t1","segment":"brief","delta":" "}))
            .push(6, "thinking", json!({"op":"end","turn":"t1","segment":"brief","duration_ms":13,"truncated":false,"interrupted":false}))
            .push(6, "message", json!({"role":"assistant","tool_calls":[
                {"id":"capture","name":"view_artifact","arguments":{"path":"capture.png"}},
                {"id":"review","name":"subagent","arguments":{"task":"Review the permission flow"}}
            ]}))
            .push(7, "message", json!({"role":"tool","tool_call_id":"capture","text":""}))
            .push(7, "message", json!({"role":"tool","tool_call_id":"review","text":"Review completed."}));
    }
    log.push(8, "message", json!({"role":"assistant","phase":"final_answer","text":"Yes. We can build the macOS permission flow with Apple's public APIs."}))
        .push(9, "turn.end", json!({"id":"t1","status":"done"}));
    capture_journal(
        directory,
        &log.text(),
        (!mixed).then_some(note),
        if mixed { 4 } else { 2 },
        if mixed { 4 } else { 2 },
    );
}

fn capture_journal(
    directory: &std::path::Path,
    journal: &str,
    intent: Option<&str>,
    call_count: u32,
    visible_calls: usize,
) {
    std::fs::create_dir_all(directory).expect("capture directory");
    let (source, key) = staged::single(
        staged::read(journal),
        "Work grouping",
        ev_live::SessionStatus::Idle,
    );
    let mut setup = Setup::new(Arc::new(source));
    setup.open = vec![key];
    setup.clock = crate::showcase::clock();
    let mut window = Window::new(setup, 760, 540, false);
    window.desk().set_compact(true);
    let deadline = Instant::now() + Duration::from_secs(20);
    let (point, group, calls) = loop {
        window.draw();
        if let Some(found) = window.desk().feed().and_then(|feed| {
            let snapshot = feed.snapshot();
            let mut groups = snapshot.rows.iter().filter_map(|row| match &*row.body {
                RowBody::Group(head) => Some((row.id.0, head)),
                _ => None,
            });
            let (group, head) = groups.next()?;
            assert!(groups.next().is_none());
            assert_eq!(head.intent.as_deref(), intent);
            assert_eq!((head.calls, head.thoughts), (call_count, 0));
            let calls: Vec<_> = snapshot
                .rows
                .iter()
                .filter(|row| row.depth == 2 && matches!(&*row.body, RowBody::Tool(_)))
                .map(|row| row.id.0)
                .collect();
            let mut shown = feed.view().surface().shown_rows();
            let row = shown.find(|row| row.id == group)?;
            let area = row.chunk?.hit_rect(Hit::Fold.id())?;
            let point = (
                row.rect.x + area.x + area.w / 2.0,
                row.rect.y + area.y + area.h / 2.0,
            );
            Some((point, group, calls))
        }) {
            break found;
        }
        assert!(
            Instant::now() < deadline,
            "collapsed activity disclosure did not render"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(calls.len(), visible_calls);
    let visible = |window: &mut Window| {
        window
            .desk()
            .feed()
            .unwrap()
            .view()
            .surface()
            .shown_rows()
            .map(|row| row.id)
            .collect::<Vec<_>>()
    };
    assert!(
        calls
            .iter()
            .all(|call| !visible(&mut window).contains(call))
    );
    window.save(directory, "collapsed");
    for kind in [PointerKind::Down, PointerKind::Up] {
        window.send(Event::Pointer(Pointer {
            kind,
            position: point,
            button: Some(Button::Left),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        }));
        window.draw();
    }
    let expanded = visible(&mut window);
    assert!(expanded.contains(&group));
    assert!(calls.iter().all(|call| expanded.contains(call)));
    window.save(directory, "expanded");
}
