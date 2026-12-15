//! Clicking "Implement until complete" while another client controls the
//! session (`docs/ev-view/planning.md`, "Implement the plan"): the first
//! click asks and leaves the box alone, the second takes control and
//! sends. What the reader typed is never replaced.

use crate::common;

use common::Rig;
use common::plan::planning;
use ev_live::Command;

fn composer(rig: &mut Rig) -> &mut ev_desk::chrome::composer::Composer {
    &mut rig.desk().feed().expect("feed").composer
}

fn controlled_elsewhere(rig: &mut Rig) {
    rig.settle("the control frame", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
}

#[test]
fn a_click_with_text_in_the_box_keeps_the_text_and_sends_nothing() {
    let (mut rig, bus) = Rig::with_control(&planning(Some("v1")), "terminal-1");
    rig.plan_is_ready(&bus, "# Plan\nDo it.", "v1");
    controlled_elsewhere(&mut rig);
    rig.cmd('l', ev_host::code::L);
    rig.type_text("half a prompt");
    rig.click_label("Implement until complete");
    assert_eq!(composer(&mut rig).field.text(), "half a prompt");
    assert!(
        composer(&mut rig)
            .notice()
            .is_some_and(|n| n.contains("Your work is kept")),
        "{:?}",
        composer(&mut rig).notice()
    );
    // a second click must not implement either
    rig.click_label("Implement until complete");
    assert_eq!(composer(&mut rig).field.text(), "half a prompt");
    // the marker is the first command the source gets: the click sent
    // nothing, not even the claim
    composer(&mut rig).set_box("marker");
    rig.nudge();
    // another client has control: the first Enter asks, the second sends
    rig.enter(false);
    rig.enter(false);
    rig.settle("the marker reached the source", |_| !bus.sent().is_empty());
    assert!(
        !bus.sent()
            .iter()
            .any(|c| matches!(c, Command::ImplementPlan { .. })),
        "{:?}",
        bus.sent()
    );
    assert_eq!(bus.sent()[0], Command::Claim, "only the marker's claim");
}

#[test]
fn with_an_empty_box_the_first_click_asks_and_the_second_takes_control_and_implements() {
    let (mut rig, bus) = Rig::with_control(&planning(Some("v1")), "terminal-1");
    rig.plan_is_ready(&bus, "# Plan\nDo it.", "v1");
    controlled_elsewhere(&mut rig);
    rig.click_label("Implement until complete");
    let notice = composer(&mut rig).notice().map(str::to_owned);
    assert!(
        notice
            .as_deref()
            .is_some_and(|n| n.starts_with("A terminal has control.")
                && n.ends_with("to take control and implement the plan.")),
        "{notice:?}"
    );
    assert_eq!(composer(&mut rig).field.text(), "", "the box is untouched");
    rig.click_label("Implement until complete");
    rig.settle("claim and implementation sent", |_| bus.sent().len() >= 2);
    assert_eq!(bus.sent()[0], Command::Claim);
    assert!(matches!(bus.sent()[1], Command::ImplementPlan { .. }));
    assert_eq!(bus.sent().len(), 2);
}

#[test]
fn the_keyboard_stays_in_the_box_after_a_click_on_the_plan_line() {
    let (mut rig, bus) = Rig::with_bus(&planning(Some("v1")));
    rig.plan_is_ready(&bus, "# Plan", "v1");
    rig.cmd('l', ev_host::code::L);
    rig.click_label("Recheck plan");
    // before, the click took the keyboard and this text went nowhere
    rig.type_text("next");
    assert_eq!(composer(&mut rig).field.text(), "next");
    composer(&mut rig).set_box("");
    rig.settle("the recheck read", |_| bus.file_calls().len() == 2);
    bus.answer_read(1, Ok(("# Plan", "v1")));
    rig.until_shown("Implement until complete");
    rig.click_label("Implement until complete");
    rig.type_text("steer");
    assert_eq!(composer(&mut rig).field.text(), "steer");
}

#[test]
fn a_failed_claim_does_not_start_the_plan_handoff() {
    let (mut rig, bus) = Rig::with_control(&planning(Some("v1")), "terminal-1");
    rig.plan_is_ready(&bus, "# Plan", "v1");
    controlled_elsewhere(&mut rig);
    bus.refuse("claim unavailable");
    rig.click_label("Implement until complete");
    rig.click_label("Implement until complete");
    rig.until_shown("Retry implementation");
    assert_eq!(bus.sent(), [Command::Claim]);
}
