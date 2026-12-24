//! The Plan line above the message box through the window
//! (`docs/desk.md`, "Draft and review" and "Implement the
//! plan"): its states, the path that opens the file, the note after the
//! file changed, "Recheck plan", and implementing a ready plan.

use crate::common;

use common::Rig;
use common::plan::{calm, planning};
use ev_live::{Command, FileReadError, RequestError};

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
    // a read of the draft would have reached the source before this one
    rig.desk().open_file("marker.txt", 0);
    rig.settle("the marker read arrived", |_| !bus.file_calls().is_empty());
    assert_eq!(bus.file_calls(), [("marker.txt".to_owned(), None)]);
}

#[test]
fn plan_mode_with_no_file_shows_no_line_and_still_reads_the_draft() {
    let (mut rig, bus) = Rig::with_bus(&planning(None));
    read_arrived(&mut rig, &bus, 1);
    let path = path_of(&mut rig);
    assert_eq!(bus.file_calls()[0], (path, None));
    bus.answer_read(0, Err(FileReadError::Missing("no such file".into())));
    rig.nudge();
    rig.pump();
    // the box's color says Plan mode; there is nothing to act on yet
    assert!(rig.rect_of("Plan mode").is_none());
    assert!(rig.rect_of("Plan draft not created yet").is_none());
    assert!(rig.rect_of("Recheck plan").is_none());
}

#[test]
fn a_failed_read_says_the_check_failed() {
    let (mut rig, bus) = Rig::with_bus(&planning(None));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Err(RequestError::new("connection lost").into()));
    rig.until_shown("Plan draft check failed");
}

#[test]
fn a_presented_plan_that_still_matches_is_ready_and_its_path_opens_the_file() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Ok(("# Plan\nDo it.", "v1")));
    rig.until_shown("Plan ready");
    rig.until_shown("Implement until complete");
    let path = path_of(&mut rig);
    rig.until_shown(&path);
    rig.click_label(&path);
    // the file tab asks for the same file
    rig.settle("the file tab read it", |_| bus.file_calls().len() >= 2);
    assert_eq!(bus.file_calls()[1], (path, None));
}

#[test]
fn a_long_path_in_a_narrow_pane_ends_before_the_implement_button() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Ok(("# Plan\nDo it.", "v1")));
    rig.until_shown("Implement until complete");
    // a narrow pane: the path ran under the button
    rig.resize(720.0, 800.0);
    rig.pump();
    let path = path_of(&mut rig);
    let (button, _, _, _) = rig.rect_of("Implement until complete").expect("button");
    let rects = rig.rects_of(&path);
    assert!(!rects.is_empty(), "the path shows");
    for (x, _, w, _) in rects {
        assert!(
            x + w <= button,
            "path {x}+{w} runs into the button at {button}"
        );
        // room to see and click it, not a node squeezed to nothing
        assert!(w >= 40.0, "the path keeps room: {w}");
    }
    // the cut path still opens the whole file
    rig.click_label(&path);
    rig.settle("the file tab read it", |_| bus.file_calls().len() >= 2);
    assert_eq!(bus.file_calls()[1], (path, None));
}

#[test]
fn a_file_that_moved_on_says_so_and_recheck_reads_it_again() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Ok(("# Plan\nChanged.", "v2")));
    rig.until_shown("Plan changed; review and present it again");
    assert!(rig.rect_of("Plan ready").is_none());
    assert!(rig.rect_of("Implement until complete").is_none());
    rig.click_label("Recheck plan");
    read_arrived(&mut rig, &bus, 2);
    bus.answer_read(1, Ok(("# Plan\nDo it.", "v1")));
    rig.until_shown("Plan ready");
    rig.until_gone("Plan changed; review and present it again");
}

#[test]
fn implementing_sends_the_exact_version_and_text_the_reader_saw() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Ok(("# Plan\nDo it.", "v1")));
    rig.until_shown("Implement until complete");
    bus.hold(true);
    rig.click_label("Implement until complete");
    bus.await_entered(1);
    rig.until_shown("Implementing\u{2026}");
    bus.hold(false);
    rig.settle("sent", |_| !bus.sent().is_empty());
    let Command::ImplementPlan { plan, .. } = bus.sent()[0].clone() else {
        panic!("an implementation, got {:?}", bus.sent());
    };
    assert_eq!(
        (plan.version.as_str(), plan.content.as_str()),
        ("v1", "# Plan\nDo it.")
    );
    common::plan::nothing_else_was_sent(&mut rig, &bus, 1);
}

#[test]
fn a_lost_answer_offers_the_same_request_again() {
    // hold the live follow after its initial publication so the request
    // outcome reaches the window before the local pending input does.
    let id = "late-plan-echo";
    let gate = ev_live::timeline::hold_replay(id);
    let fixture = common::Fixture::parse(&planning(Some("v1")));
    let bus = fixture.bus();
    let mut setup = ev_desk::app::Setup::new(std::sync::Arc::new(fixture));
    setup.open = vec![ev_live::SessionKey::new("alpha", id)];
    let firehose = std::sync::Arc::new(ev_live::Firehose::new(common::calm()));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.plan_is_ready(&bus, "# Plan", "v1");
    bus.fail(RequestError::Uncertain("connection reset".into()));
    rig.click_label("Implement until complete");
    rig.until_shown("Retry implementation");
    assert!(rig.rect_of("Unconfirmed").is_none());
    gate.release();
    // the pending row moves the composer up. sample the retry button
    // only after that row has been drawn, not just when retry appears.
    rig.until_shown("Unconfirmed");
    rig.click_label("Retry implementation");
    rig.settle("sent twice", |_| bus.sent().len() >= 2);
    assert_eq!(bus.sent()[0], bus.sent()[1], "the same input id and text");
}

#[test]
fn a_refusal_clears_the_retry_and_says_why() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Ok(("# Plan", "v1")));
    rig.until_shown("Implement until complete");
    bus.refuse("saved plan changed; reload, review and present it again");
    rig.click_label("Implement until complete");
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
    rig.until_shown("Implement until complete");
    rig.cmd('l', ev_host::code::L);
    rig.type_text("one more thing");
    rig.click_label("Implement until complete");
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
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn a_second_click_while_the_first_is_out_sends_nothing_more() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Ok(("# Plan", "v1")));
    rig.until_shown("Implement until complete");
    bus.hold(true);
    rig.click_label("Implement until complete");
    bus.await_entered(1);
    // the button now reads Implementing and is still under the pointer
    rig.until_shown("Implementing\u{2026}");
    rig.click_label("Implementing\u{2026}");
    rig.click_label("Implementing\u{2026}");
    bus.hold(false);
    rig.settle("sent", |_| !bus.sent().is_empty());
    rig.answers_consumed();
    common::plan::nothing_else_was_sent(&mut rig, &bus, 1);
}

#[test]
fn the_servers_unresolved_outcome_keeps_the_retry_and_is_not_told_as_a_refusal() {
    // what the data plane makes of the server's 503 `unavailable`
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    read_arrived(&mut rig, &bus, 1);
    bus.answer_read(0, Ok(("# Plan", "v1")));
    rig.until_shown("Implement until complete");
    bus.fail(RequestError::Uncertain(
        "implementation outcome is unresolved; retry the exact input after storage settles; \
         it may have been accepted"
            .into(),
    ));
    rig.click_label("Implement until complete");
    rig.until_shown("Retry implementation");
    let notice = rig
        .desk()
        .feed()
        .and_then(|f| f.composer.notice().map(str::to_owned))
        .unwrap_or_default();
    assert!(
        notice.starts_with("Could not confirm the plan was accepted"),
        "{notice}"
    );
    assert!(!notice.contains("Could not implement"), "{notice}");
    // the plan is not read again for a refusal that did not happen
    assert_eq!(bus.file_calls().len(), 1);
}
