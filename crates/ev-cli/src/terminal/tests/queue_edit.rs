use super::*;

#[test]
fn editing_a_queued_message_waits_for_the_exact_journal_discard() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    let (reports, updates) = mpsc::sync_channel(4);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    let (client, worker) = one_command("200 OK", "{}", None);
    ui.client = client;
    let target = "a".repeat(32);
    ui.queued_here.insert(target.clone());
    accepted_input_with_id(&mut ui, &target, "/quit");
    // another terminal queued the same words after our target.
    ui.event(
        serde_json::from_value(serde_json::json!({
            "seq":3,"time":"2026-10-23T00:00:00Z","type":"input",
            "input":{"id":"foreign","text":"/quit","mode":"queue"}
        }))
        .unwrap(),
    )
    .unwrap();
    ui.draft.set("/queue edit");
    ui.send_line("/queue edit".into(), "queue").unwrap();
    assert_eq!(&*ui.draft, "");
    let sent = worker.join().unwrap();
    assert_eq!(
        sent,
        serde_json::json!({"type":"input.discard","input":target})
    );
    ui.receive(updates.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    assert_eq!(&*ui.draft, "", "the HTTP receipt cannot recover a message");
    assert_eq!(ui.state.queue().len(), 2);
    ui.event(
        serde_json::from_value(serde_json::json!({
            "seq":4,"time":"2026-10-23T00:00:00Z","type":"discard",
            "discard":{"input":target,"reason":"discarded by user"}
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(&*ui.draft, "//quit");
    assert_eq!(ui.state.queue().len(), 1);
    assert_eq!(ui.state.queue()[0].id, "foreign");
}

#[test]
fn a_held_queue_edit_is_cancelled_on_handoff_or_full_replay() {
    let app = test_app();
    for handoff in [false, true] {
        let mut ui = test_ui(&app);
        ui.live = true;
        let (reports, updates) = mpsc::sync_channel(4);
        ui.requests = Requests::new(reports, ui.current_generation.clone());
        let (release, held) = mpsc::channel();
        ui.action(Lane::Normal, move |_, _| {
            held.recv().unwrap();
            Ok(None)
        });
        accepted_input(&mut ui, "pending");
        ui.queued_here.insert("stable".into());
        ui.draft.set("/queue edit");
        ui.send_line("/queue edit".into(), "queue").unwrap();
        let ticket = Arc::downgrade(&ui.queue_edit.as_ref().unwrap().id);
        if handoff {
            ui.event(
                serde_json::from_value(serde_json::json!({
                    "time":"2026-10-23T00:00:00Z","type":"control","control":{"client":"other"}
                }))
                .unwrap(),
            )
            .unwrap();
        } else {
            ui.update(Update::Follow(Signal::Reset)).unwrap();
        }
        assert!(ui.queue_edit.is_none());
        // A worker touching the fixture's nonexistent socket would return an error.
        release.send(()).unwrap();
        for _ in 0..2 {
            let Update::Finished(result) =
                updates.recv_timeout(Duration::from_secs(5)).unwrap().update
            else {
                panic!("expected completed request");
            };
            assert!(result.result.unwrap().is_none());
        }
        ui.draft.set("new draft");
        let controller = ui.controller.clone();
        ui.update(Update::Finished(Completion {
            result: Err(Error::Client(ev_client::Error::Refused {
                status: 403,
                code: "not_controller".into(),
                text: "outdated refusal".into(),
                reason: None,
            })),
            failure: Failure::QueueEdit(ticket),
        }))
        .unwrap();
        assert_eq!(ui.controller, controller);
        assert_eq!(&*ui.draft, "new draft");
    }
}

#[test]
fn an_uncertain_withdrawal_retries_only_its_original_input() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    let (reports, updates) = mpsc::sync_channel(4);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    let (first, request) = one_command(
        "504 Gateway Timeout",
        r#"{"code":"not_controller","error":"gateway"}"#,
        None,
    );
    ui.client = first;
    accepted_input(&mut ui, "same words");
    ui.queued_here.insert("stable".into());
    ui.draft.set("/queue edit");
    ui.send_line("/queue edit".into(), "queue").unwrap();
    assert_eq!(request.join().unwrap()["input"], "stable");
    ui.receive(updates.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    assert!(ui.status(80).contains("withdrawal unconfirmed"));
    assert_eq!(ui.controller, ui.client.id());
    ui.event(
        serde_json::from_value(serde_json::json!({
            "seq":3,"time":"2026-10-23T00:00:00Z","type":"input",
            "input":{"id":"newer","text":"same words","mode":"queue"}
        }))
        .unwrap(),
    )
    .unwrap();
    ui.queued_here.insert("newer".into());

    let (second, request) = one_command("200 OK", "{}", None);
    ui.client = second;
    ui.draft.set("/queue edit");
    ui.send_line("/queue edit".into(), "queue").unwrap();
    assert_eq!(&*ui.draft, "");
    ui.paste("/queue edit stable");
    let draft = ui.draft.to_string();
    ui.send_line(draft, "queue").unwrap();
    assert_eq!(request.join().unwrap()["input"], "stable");
    ui.receive(updates.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    ui.paste("keep my draft");
    ui.key(KeyCode::Left.into()).unwrap();
    ui.event(
        serde_json::from_value(serde_json::json!({
            "seq":4,"time":"2026-10-23T00:00:00Z","type":"discard",
            "discard":{"input":"stable","reason":"discarded by user"}
        }))
        .unwrap(),
    )
    .unwrap();
    ui.paste("!");
    assert_eq!(&*ui.draft, "keep my draf!t");
    assert_eq!(ui.state.queue()[0].id, "newer");
    assert!(ui.queue_edit.is_none());
    // recall the exact command while keeping the newer draft parked.
    ui.key(KeyCode::Up.into()).unwrap();
    assert_eq!(&*ui.draft, "/queue edit stable");
    let draft = ui.draft.to_string();
    ui.send_line(draft, "queue").unwrap();
    assert_eq!(&*ui.draft, "same words");
    assert!(ui.withdrawn_edit.is_none());
    ui.key(KeyCode::Down.into()).unwrap();
    ui.paste("?");
    assert_eq!(&*ui.draft, "keep my draf!?t");
}

#[test]
fn a_recalled_withdrawal_retry_preserves_the_parked_draft_and_caret() {
    use crossterm::event::KeyCode;
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    let (reports, updates) = mpsc::sync_channel(4);
    ui.requests = Requests::new(reports, ui.current_generation.clone());
    let (first, request) = one_command("503 Service Unavailable", "{}", None);
    ui.client = first;
    accepted_input(&mut ui, "original words");
    ui.queued_here.insert("stable".into());
    ui.send_line("/queue edit".into(), "queue").unwrap();
    assert_eq!(request.join().unwrap()["input"], "stable");
    ui.receive(updates.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    ui.paste("newer draft");
    ui.key(KeyCode::Left.into()).unwrap();
    ui.key(KeyCode::Up.into()).unwrap();
    assert_eq!(&*ui.draft, "/queue edit stable");
    let (second, request) = one_command("200 OK", "{}", None);
    ui.client = second;
    let draft = ui.draft.to_string();
    ui.send_line(draft, "queue").unwrap();
    assert_eq!(request.join().unwrap()["input"], "stable");
    ui.receive(updates.recv_timeout(Duration::from_secs(5)).unwrap())
        .unwrap();
    ui.event(
        serde_json::from_value(serde_json::json!({
            "seq":3,"time":"2026-10-23T00:00:00Z","type":"discard",
            "discard":{"input":"stable","reason":"discarded by user"}
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(&*ui.draft, "original words");
    ui.key(KeyCode::Down.into()).unwrap();
    ui.paste("!");
    assert_eq!(&*ui.draft, "newer draf!t");
}

#[test]
fn a_key_read_while_withdrawal_is_pending_cannot_withdraw_the_next_message() {
    use crossterm::event::KeyCode;
    let app = test_app();
    for key in [KeyCode::Enter, KeyCode::Tab] {
        let mut ui = test_ui(&app);
        ui.live = true;
        let (reports, updates) = mpsc::sync_channel(4);
        ui.requests = Requests::new(reports, ui.current_generation.clone());
        let (client, request) = one_command("200 OK", "{}", None);
        ui.client = client;
        accepted_input(&mut ui, "first");
        ui.queued_here.insert("stable".into());
        ui.event(
            serde_json::from_value(serde_json::json!({
                "seq":3,"time":"2026-10-23T00:00:00Z","type":"input",
                "input":{"id":"second","text":"second message","mode":"queue"}
            }))
            .unwrap(),
        )
        .unwrap();
        ui.queued_here.insert("second".into());
        ui.send_line("/queue edit".into(), "queue").unwrap();
        assert_eq!(request.join().unwrap()["input"], "second");
        ui.receive(updates.recv_timeout(Duration::from_secs(5)).unwrap())
            .unwrap();

        ui.paste("/queue edit");
        let pending = ui.paint_prompt();
        ui.event(
            serde_json::from_value(serde_json::json!({
                "seq":4,"time":"2026-10-23T00:00:00Z","type":"discard",
                "discard":{"input":"second","reason":"discarded by user"}
            }))
            .unwrap(),
        )
        .unwrap();
        ui.key_read(key.into(), pending).unwrap();
        assert!(
            ui.queue_edit.is_none(),
            "old key withdrew the older message"
        );
        let visible = ui.paint_prompt();
        ui.key_read(key.into(), pending).unwrap();
        assert!(ui.queue_edit.is_none());
        let (client, request) = one_command("200 OK", "{}", None);
        ui.client = client;
        ui.key_read(key.into(), visible).unwrap();
        assert_eq!(request.join().unwrap()["input"], "stable");
    }
}

#[test]
fn withdrawing_during_navigation_keeps_the_next_session_prompt_empty() {
    let app = test_app();
    let mut ui = test_ui(&app);
    ui.live = true;
    accepted_input(&mut ui, "old session message");
    ui.queued_here.insert("stable".into());
    let (client, request) = one_command("200 OK", "{}", None);
    ui.client = client;
    ui.send_line("/queue edit".into(), "queue").unwrap();
    assert_eq!(request.join().unwrap()["input"], "stable");
    ui.transition = true;
    ui.event(
        serde_json::from_value(serde_json::json!({
            "seq":3,"time":"2026-10-23T00:00:00Z","type":"discard",
            "discard":{"input":"stable","reason":"discarded by user"}
        }))
        .unwrap(),
    )
    .unwrap();
    assert_eq!(&*ui.draft, "");
    assert!(ui.withdrawn_edit.is_some());
    let mut next = ui.session.clone();
    next.id = "next".into();
    ui.switch(next).unwrap();
    assert_eq!(&*ui.draft, "");
    assert!(ui.withdrawn_edit.is_none());
}
