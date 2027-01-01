#[test]
fn planning_implementation_message_contains_bounded_snapshot_and_canonical_path() {
    let content = "\u{1}".repeat(ev_protocol::MAX_PLAN_BYTES);
    let input = crate::Input {
        id: "accepted".into(),
        text: ev_protocol::IMPLEMENT_PLAN_TEXT.into(),
        mode: "steer".into(),
        implementation: Some(ev_protocol::PlanImplementation {
            goal: false,
            version: "v1".into(),
            content: content.clone(),
        }),
        ..Default::default()
    };
    let message = super::input_message(&input, "session");
    let text = message["text"].as_str().unwrap();
    assert!(text.len() < 1 << 20);
    assert!(text.contains(&content));
    assert!(text.contains(".ev.local/plans/session.md"));
    assert!(text.contains("not new approved scope"));
    assert_eq!(message["input"], "accepted");
    // a person accepted the plan, but a model wrote it.
    assert_eq!(message["from"], "plan");
}

#[test]
fn an_input_message_says_who_wrote_its_text() {
    let plain = crate::Input {
        id: "typed".into(),
        text: "hello".into(),
        mode: "queue".into(),
        ..Default::default()
    };
    // a person's input records what servers recorded before the field.
    assert_eq!(
        super::input_message(&plain, "session"),
        serde_json::json!({"role":"user","text":"hello","input":"typed","attachments":[]})
    );
    let stop = crate::delegation::stop_request("child", "turn");
    assert_eq!(super::input_message(&stop, "session")["from"], "parent");
    let scheduled = crate::Input {
        from: ev_protocol::INPUT_FROM_SCHEDULE.into(),
        schedule: "nightly".into(),
        ..plain.clone()
    };
    let replayed: crate::Input =
        serde_json::from_value(serde_json::to_value(&scheduled).unwrap()).unwrap();
    for input in [&scheduled, &replayed] {
        let message = super::input_message(input, "session");
        assert_eq!(message["from"], ev_protocol::INPUT_FROM_SCHEDULE);
        assert_eq!(crate::peers::origin(&message), "schedule");
        // the model is told, and the stored instruction is untouched.
        let text = message["text"].as_str().unwrap();
        assert!(text.starts_with("[ev schedule nightly: "), "{text}");
        assert!(text.contains("not speaking now"), "{text}");
        assert!(text.ends_with(&format!("]\n\n{}", input.text)), "{text}");
    }
    let mut voice = plain.clone();
    voice.voice = Some(ev_protocol::VoiceInput {
        request: "r1".into(),
        ..Default::default()
    });
    assert_eq!(super::input_message(&voice, "session")["from"], "voice");
}
