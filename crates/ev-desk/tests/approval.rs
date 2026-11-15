//! An approval says what it asks to allow: the command or the path of the
//! call, in the feed's card and in the strip at the composer, with the
//! buttons always in view.

mod common;

use common::Rig;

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
    Rig::with_journal(&journal.join("\n"))
}

#[test]
fn the_strip_shows_what_would_run_and_the_buttons_stay_in_view() {
    let command =
        "grep -rhoE 'host-[0-9]+' /var/log/deploy/*.log | sort | uniq -c | sort -rn | head -n 50";
    let rig = asking(command);
    let effect = format!("run {command} in /w");
    assert!(
        rig.center_of(&effect).is_some(),
        "the strip shows the effect, whole"
    );
    for button in ["Approve", "Deny"] {
        let at = rig.center_of(button).expect("a button");
        assert!(
            at.y > 0.0 && at.y < common::HEIGHT,
            "{button} is in the window: {at:?}"
        );
    }
}

#[test]
fn a_call_the_effect_does_not_name_shows_its_hint_too() {
    // the effect of this fixture is generic, as the firehose writes it
    let mut rig = asking_with(
        "shell",
        &serde_json::json!({"action":"run","command":"make release"}),
        "runs a command in the workspace",
    );
    let call = rig
        .desk()
        .feed()
        .expect("feed")
        .approval_call()
        .expect("the call");
    assert_eq!(&*call.text, "make release", "found among the rows, by tool");
    assert!(rig.center_of("runs a command in the workspace").is_some());
    assert!(
        rig.center_of("make release").is_some(),
        "and the command with it"
    );
}

#[test]
fn model_gap_a_long_one_line_command_reaches_the_rows_cut_at_96_characters() {
    let command = "x".repeat(300);
    let mut rig = asking_with(
        "shell",
        &serde_json::json!({"action":"run","command":command}),
        "runs a command in the workspace",
    );
    let call = rig
        .desk()
        .feed()
        .expect("feed")
        .approval_call()
        .expect("the call");
    // the Tool row's hint is cut, and the full command (an Output row of
    // kind Command) only exists for a command of several lines and once
    // the call has a result: the strip can show what the rows have
    assert!(
        call.text.ends_with('\u{2026}') && call.text.chars().count() <= 97,
        "{}",
        call.text
    );
}

#[test]
fn a_long_effect_shows_a_few_lines_and_the_rest_is_one_click_away() {
    let command = (1..=20)
        .map(|n| format!("echo step {n} of a long script that prints a line"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut rig = asking(&command);
    let effect = format!("run {command} in /w");
    let (_, _, hidden) = ev_desk::feed::paint::call::detail(&effect, None, false);
    assert_eq!(hidden, 14, "six lines show of twenty");
    let label = format!("Show all ({hidden} more lines)");
    let at = rig.center_of(&label).expect("the control");
    rig.click(at.x, at.y);
    assert!(rig.center_of(&effect).is_some(), "all of it shows now");
    assert!(rig.center_of("Show less").is_some());
    for name in ["Approve", "Deny"] {
        let at = rig.center_of(name).expect("a button");
        assert!(at.y < common::HEIGHT, "{name} is still in view: {at:?}");
    }
}

#[test]
fn an_edit_shows_the_path_it_would_change() {
    let path = "/Users/dev/workspace/platform/services/billing-gateway/internal/retry/backoff_policy_test_helpers.go";
    let mut rig = asking_with(
        "edit_file",
        &serde_json::json!({"path": path, "old_string": "a", "new_string": "b"}),
        &format!("edit {path}"),
    );
    assert!(
        rig.center_of(&format!("edit {path}")).is_some(),
        "the strip shows it"
    );
    let call = rig
        .desk()
        .feed()
        .expect("feed")
        .approval_call()
        .expect("the call");
    assert_eq!(&*call.text, path, "and the rows name it too");
}

#[test]
fn a_call_the_effect_names_is_not_shown_twice() {
    use ev_desk::feed::paint::call::Call;
    let relative = Call {
        tool: "edit_file".into(),
        text: "./services/gateway/retry.go".into(),
        command: false,
    };
    assert!(relative.is_in("edit /Users/dev/platform/services/gateway/retry.go"));
    let cut = Call {
        tool: "shell".into(),
        text: "cargo test -p ev-desk --al\u{2026}".into(),
        command: true,
    };
    assert!(cut.is_in("run cargo test -p ev-desk --all-features in /w"));
    assert!(!cut.is_in("runs a command in the workspace"));
}
