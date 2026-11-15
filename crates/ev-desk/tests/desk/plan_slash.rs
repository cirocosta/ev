//! `/plan`, `/plan on` and `/plan off` through the window
//! (`docs/ev-view/planning.md`, "Draft and review"): what each sends,
//! what the box keeps until the server answers, and the words of the
//! old viewer for the refusals.

use crate::common;

use common::Rig;
use ev_desk::chrome::composer::Composer;
use ev_live::{Command, RequestError};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

fn head(n: usize) -> String {
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    text.lines().take(n).collect::<Vec<_>>().join("\n")
}

fn composer(rig: &mut Rig) -> &mut Composer {
    &mut rig.desk().feed().expect("feed").composer
}

fn typed_and_entered(rig: &mut Rig, typed: &str) {
    rig.cmd('l', ev_host::code::L);
    rig.type_text(typed);
    rig.enter(false);
}

#[test]
fn plan_on_keeps_its_text_until_the_server_accepts_then_says_what_the_mode_does() {
    let (mut rig, bus) = Rig::with_bus(&head(10));
    bus.hold(true);
    typed_and_entered(&mut rig, "/plan");
    bus.await_entered(1);
    assert_eq!(composer(&mut rig).field.text(), "/plan");
    bus.hold(false);
    rig.settle("accepted", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
    assert_eq!(bus.sent(), [Command::Planning { enabled: true }]);
    assert_eq!(
        composer(&mut rig).notice(),
        Some(
            "Plan mode is on. Send a prompt to create or revise the draft; \
             entering mode does not create a file."
        )
    );
    typed_and_entered(&mut rig, "/plan off");
    rig.settle("off", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.notice() == Some("Plan mode is off."))
    });
    assert_eq!(bus.sent()[1], Command::Planning { enabled: false });
}

#[test]
fn a_running_turn_refuses_the_switch_in_the_servers_words_and_sends_nothing() {
    let (mut rig, bus) = Rig::with_bus(&head(4));
    typed_and_entered(&mut rig, "/plan on");
    assert_eq!(
        composer(&mut rig).notice(),
        Some("Plan mode requires an idle, open session; stop or finish pending work first")
    );
    assert_eq!(
        composer(&mut rig).field.text(),
        "/plan on",
        "the text stays"
    );
    assert_eq!(bus.sent(), []);
}

#[test]
fn a_refusal_keeps_the_text_and_says_what_failed() {
    let (mut rig, bus) = Rig::with_bus(&head(10));
    bus.refuse("Pause or clear the goal before changing Plan mode");
    typed_and_entered(&mut rig, "/plan on");
    rig.settle("the refusal", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    assert_eq!(
        composer(&mut rig).error(),
        Some("Could not change Plan mode: Pause or clear the goal before changing Plan mode")
    );
    assert_eq!(composer(&mut rig).field.text(), "/plan on");
}

#[test]
fn a_failure_after_the_request_left_is_not_told_as_a_refusal() {
    let (mut rig, bus) = Rig::with_bus(&head(10));
    bus.fail(RequestError::Uncertain("connection reset".into()));
    typed_and_entered(&mut rig, "/plan off");
    rig.settle("the failure", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    let error = composer(&mut rig).error().unwrap().to_owned();
    assert!(
        error.starts_with("Could not confirm the request to change Plan mode"),
        "{error}"
    );
    assert!(!error.contains("Could not change"), "{error}");
    assert_eq!(composer(&mut rig).field.text(), "/plan off");
}
