//! An approval is answered on the feed's row, as in the old viewer: the
//! row says what the call would do once, and Approve and then Deny decide
//! it. The composer holds no buttons and stays usable while it waits.

use crate::common;

use common::Rig;
use ev_live::Command;

/// A rig whose session waits for the approval of `command`, whose effect
/// the server wrote as `run COMMAND in /w`.
fn asking(command: &str) -> Rig {
    asking_with(
        "shell",
        &serde_json::json!({"action":"run","command":command}),
        &format!("run {command} in /w"),
    )
}

/// A rig whose session waits for the approval of the `tool` call with
/// `arguments`, which the server describes as `effect`.
fn asking_with(tool: &str, arguments: &serde_json::Value, effect: &str) -> Rig {
    Rig::with_journal(&journal_of(tool, arguments, effect))
}

/// The journal of a session that waits for that approval.
fn journal_of(tool: &str, arguments: &serde_json::Value, effect: &str) -> String {
    let journal: Vec<String> = [
        serde_json::json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{
            "id":"0123456789abcdef0123456789abcdef","cwd":"/w","settings":{"model":"m","permissions":"ask"}}}),
        serde_json::json!({"seq":2,"time":"2026-10-18T10:00:00Z","type":"input","input":{"id":"i0","text":"go","mode":"queue"}}),
        serde_json::json!({"seq":3,"time":"2026-10-18T10:00:00Z","type":"turn.start","turn_start":{"id":"t0"}}),
        serde_json::json!({"seq":4,"time":"2026-10-18T10:00:00Z","type":"message","message":{"role":"user","text":"go","input":"i0"}}),
        serde_json::json!({"seq":5,"time":"2026-10-18T10:00:05Z","type":"message","message":{"role":"assistant","tool_calls":[
            {"id":"c1","name":tool,"arguments":arguments}]}}),
        serde_json::json!({"seq":6,"time":"2026-10-18T10:00:06Z","type":"approval","approval":{
            "id":"a0","call_id":"c1","tool":tool,"effect":effect}}),
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    journal.join("\n")
}

#[test]
fn the_buttons_are_on_the_row_and_the_composer_has_none() {
    let mut rig = asking("make test");
    assert!(rig.center_of("Approve").is_none() && rig.center_of("Deny").is_none());
    let approve = rig.decide_point(true);
    let deny = rig.decide_point(false);
    assert!(
        approve.x < deny.x,
        "Approve comes first: {approve:?} {deny:?}"
    );
    assert!(approve.y > 0.0 && approve.y < common::HEIGHT, "in view");
    // the composer's field still takes a message while the approval waits
    rig.cmd('l', ev_host::code::L);
    rig.type_text("one more thing");
    assert_eq!(
        rig.desk().feed().expect("feed").composer.field.text(),
        "one more thing"
    );
}

#[test]
fn a_click_on_deny_sends_a_denial_once() {
    let journal = journal_of(
        "shell",
        &serde_json::json!({"action":"run","command":"rm -rf build"}),
        "run rm -rf build in /w",
    );
    let (mut rig, bus) = Rig::with_bus(&journal);
    rig.decide(false);
    rig.settle("the decision arrived", |_| !bus.sent().is_empty());
    assert!(
        matches!(
            bus.sent().as_slice(),
            [Command::Decide { approval, approved: false, .. }] if approval == "a0"
        ),
        "{:?}",
        bus.sent()
    );
}
