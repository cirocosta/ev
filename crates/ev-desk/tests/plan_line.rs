//! The Plan line above the message box through the window
//! (`docs/ev-view/planning.md`, "Draft and review" and "Implement the
//! plan"): its states, the path that opens the file, the note after the
//! file changed, "Recheck plan", and implementing a ready plan.

mod common;

use std::time::{Duration, Instant};

use common::Rig;
use ev_live::{Command, FileReadError, RequestError};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

/// A finished conversation.
fn calm() -> String {
    std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl"))
        .expect("fixture")
        .trim_end()
        .to_owned()
}

/// Plan mode turned on, with the model's turn that presented version
/// `version` of the draft (none: Plan mode only).
fn planning(version: Option<&str>) -> String {
    let mut lines = vec![
        r#"{"seq":18,"time":"2026-10-18T10:07:00Z","type":"planning","planning":{"enabled":true}}"#
            .to_owned(),
    ];
    if let Some(version) = version {
        lines.extend([
            r#"{"seq":19,"time":"2026-10-18T10:07:01Z","type":"input","input":{"id":"p1","text":"plan it","mode":"queue"}}"#.to_owned(),
            r#"{"seq":20,"time":"2026-10-18T10:07:02Z","type":"turn.start","turn_start":{"id":"t3"}}"#.to_owned(),
            r#"{"seq":21,"time":"2026-10-18T10:07:03Z","type":"message","message":{"role":"user","text":"plan it","input":"p1"}}"#.to_owned(),
            r#"{"seq":22,"time":"2026-10-18T10:07:04Z","type":"message","message":{"role":"assistant","tool_calls":[{"id":"pp","name":"present_plan","arguments":{}}]}}"#.to_owned(),
            format!(
                r#"{{"seq":23,"time":"2026-10-18T10:07:05Z","type":"message","message":{{"role":"tool","tool_call_id":"pp","facts":{{"proposal":{{"version":"{version}"}}}}}}}}"#
            ),
            r#"{"seq":24,"time":"2026-10-18T10:07:06Z","type":"turn.end","turn_end":{"id":"t3","status":"done"}}"#.to_owned(),
        ]);
    }
    format!("{}\n{}", calm(), lines.join("\n"))
}

/// Pumps until the node `label` is on screen.
fn until_shown(rig: &mut Rig, label: &str) {
    let started = Instant::now();
    loop {
        rig.pump();
        if rig.rect_of(label).is_some() {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "never shown: {label}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn until_gone(rig: &mut Rig, label: &str) {
    let started = Instant::now();
    loop {
        rig.pump();
        if rig.rect_of(label).is_none() {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "still shown: {label}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits for the `n`th read of the draft to reach the source.
fn read_arrived(rig: &mut Rig, bus: &common::Bus, n: usize) {
    rig.settle("the draft was asked for", |_| bus.file_calls().len() >= n);
}

fn path_of(rig: &mut Rig) -> String {
    rig.desk()
        .feed()
        .and_then(|f| f.snapshot().facts.planning.clone())
        .expect("plan state")
        .path
        .clone()
}

#[test]
fn a_session_without_plan_state_shows_no_line_and_reads_nothing() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    rig.settle("live", |d| {
        d.feed()
            .is_some_and(|f| matches!(f.snapshot().status, ev_live::Status::Live))
    });
    assert!(rig.rect_of("Recheck plan").is_none());
    assert!(rig.rect_of("Plan mode").is_none());
    assert_eq!(bus.file_calls(), []);
}

#[test]
fn plan_mode_with_no_file_says_it_is_not_created_yet() {
    let (mut rig, bus) = Rig::with_bus(&planning(None));
    until_shown(&mut rig, "Plan mode");
    read_arrived(&mut rig, &bus, 1);
    let path = path_of(&mut rig);
    assert_eq!(bus.file_calls()[0], (path, None));
    until_shown(&mut rig, "Checking Plan draft\u{2026}");
    bus.answer_read(0, Err(FileReadError::Missing("no such file".into())));
    until_shown(&mut rig, "Plan draft not created yet");
    assert!(rig.rect_of("Implement until verified").is_none());
}

#[test]
fn a_failed_read_says_the_check_failed() {
    let (mut rig, bus) = Rig::with_bus(&planning(None));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Err(RequestError::new("connection lost").into()));
    until_shown(&mut rig, "Plan draft check failed");
}

#[test]
fn a_presented_plan_that_still_matches_is_ready_and_its_path_opens_the_file() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Ok(("# Plan\nDo it.", "v1")));
    until_shown(&mut rig, "Plan ready");
    until_shown(&mut rig, "Implement until verified");
    let path = path_of(&mut rig);
    until_shown(&mut rig, &path);
    rig.click_label(&path);
    // the file tab asks for the same file
    rig.settle("the file tab read it", |_| bus.file_calls().len() >= 2);
    assert_eq!(bus.file_calls()[1], (path, None));
}

#[test]
fn a_file_that_moved_on_says_so_and_recheck_reads_it_again() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Ok(("# Plan\nChanged.", "v2")));
    until_shown(&mut rig, "Plan changed; review and present it again");
    assert!(rig.rect_of("Plan ready").is_none());
    assert!(rig.rect_of("Implement until verified").is_none());
    rig.click_label("Recheck plan");
    read_arrived(&mut rig, &bus, 2);
    bus.answer_read(1, Ok(("# Plan\nDo it.", "v1")));
    until_shown(&mut rig, "Plan ready");
    until_gone(&mut rig, "Plan changed; review and present it again");
}

#[test]
fn implementing_sends_the_exact_version_and_text_the_reader_saw() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Ok(("# Plan\nDo it.", "v1")));
    until_shown(&mut rig, "Implement until verified");
    bus.hold(true);
    rig.click_label("Implement until verified");
    bus.await_entered(1);
    until_shown(&mut rig, "Implementing\u{2026}");
    bus.hold(false);
    rig.settle("sent", |_| !bus.sent().is_empty());
    let Command::ImplementPlan { plan, .. } = bus.sent()[0].clone() else {
        panic!("an implementation, got {:?}", bus.sent());
    };
    assert_eq!(
        (plan.version.as_str(), plan.content.as_str()),
        ("v1", "# Plan\nDo it.")
    );
    assert_eq!(bus.sent().len(), 1);
}

#[test]
fn a_lost_answer_offers_the_same_request_again() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Ok(("# Plan", "v1")));
    until_shown(&mut rig, "Implement until verified");
    bus.fail(RequestError::Uncertain("connection reset".into()));
    rig.click_label("Implement until verified");
    until_shown(&mut rig, "Retry implementation");
    rig.click_label("Retry implementation");
    rig.settle("sent twice", |_| bus.sent().len() >= 2);
    assert_eq!(bus.sent()[0], bus.sent()[1], "the same input id and text");
}

#[test]
fn a_refusal_clears_the_retry_and_says_why() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Ok(("# Plan", "v1")));
    until_shown(&mut rig, "Implement until verified");
    bus.refuse("saved plan changed; reload, review and present it again");
    rig.click_label("Implement until verified");
    rig.settle("the refusal", |desk| {
        desk.feed()
            .and_then(|f| f.composer.notice())
            .is_some_and(|n| n.starts_with("Could not implement the plan"))
    });
    // the plan is read again, as the old viewer does
    read_arrived(&mut rig, &bus, 2);
    assert!(rig.rect_of("Retry implementation").is_none());
}

#[test]
fn text_in_the_box_keeps_the_plan_from_being_implemented() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Ok(("# Plan", "v1")));
    until_shown(&mut rig, "Implement until verified");
    rig.cmd('l', ev_host::code::L);
    rig.type_text("one more thing");
    rig.click_label("Implement until verified");
    let notice = rig
        .desk()
        .feed()
        .and_then(|f| f.composer.notice().map(str::to_owned));
    assert!(
        notice
            .as_deref()
            .is_some_and(|n| n.contains("Your work is kept")),
        "{notice:?}"
    );
    assert_eq!(bus.sent(), []);
}
