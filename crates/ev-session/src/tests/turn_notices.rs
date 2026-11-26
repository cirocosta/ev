use super::*;
use crate::lifecycle::validate_history;

fn change(session: &Session) {
    session
        .configure(
            "client",
            Change {
                model: "changed".into(),
                effort: "high".into(),
                ..Default::default()
            },
        )
        .unwrap();
}

#[test]
fn settings_changed_during_a_call_are_announced_only_on_the_next_turn() {
    let script = Script::new(vec![Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: "read".into(),
            name: "read_file".into(),
            arguments: json!({"path":"absent"}),
        }],
        ..Default::default()
    }]);
    script.release.store(false, Ordering::Release);
    let (root, manager, session) = fixture(&script);
    let first = input("first");
    let first_id = first.id.clone();
    session.submit("client", first).unwrap();
    wait(|| script.requests().len() == 1);
    change(&session);
    script.release.store(true, Ordering::Release);
    let first_end = wait_for_input_turn(&session, &first_id);
    assert_eq!(first_end["turn_end"]["status"], "done");
    let requests = script.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests.iter().all(|request| {
        request
            .messages
            .iter()
            .all(|m| !m.text.contains("[harness turn boundary]"))
    }));
    script.reply(Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: "read-again".into(),
            name: "read_file".into(),
            arguments: json!({"path":"absent"}),
        }],
        ..Default::default()
    });
    // recreate the idle state while the previous worker still owns its slot.
    wait(|| lock(&session.inner).cancel.is_none());
    lock(&session.inner).cancel = Some(Arc::new(AtomicBool::new(false)));
    let next = input("next");
    let next_id = next.id.clone();
    session.submit("client", next).unwrap();
    let queued_events = session.events();
    let queued_requests = script.requests();
    lock(&session.inner).cancel = None;
    session.start_turn();
    assert_eq!(queued_requests.len(), 2);
    assert!(input_turn_end(&queued_events, &next_id).is_none());
    let next_end = wait_for_input_turn(&session, &next_id);
    let end = &next_end["turn_end"];
    assert_eq!(end["status"], "done", "{end}");
    let requests = script.requests();
    assert_eq!(requests.len(), 4, "final turn: {end}");
    for request in &requests[2..] {
        assert_eq!(
            request
                .messages
                .iter()
                .filter(|m| m.text.contains("[harness turn boundary]"))
                .count(),
            1,
        );
    }
    let notices: Vec<_> = requests
        .last()
        .unwrap()
        .messages
        .iter()
        .filter(|m| m.text.contains("[harness turn boundary]"))
        .collect();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].text.contains("changed"));
    assert!(notices[0].text.contains("high"));
    let events = session.events();
    let opening = events
        .iter()
        .find(|event| event["type"] == "turn.start" && event["turn_start"]["id"] == end["id"])
        .unwrap();
    assert_eq!(opening["turn_start"]["notice"], notices[0].text);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_fork_announces_its_origin_after_inherited_history() {
    let script = Script::new(vec![]);
    let (root, manager, source) = fixture(&script);
    change(&source);
    source.submit("client", input("inherited")).unwrap();
    done(&source);
    source
        .set_meta(
            "client",
            MetaChange {
                title: Some("Source title".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let source_id = text(&source.info(), "id").to_owned();
    let boundary = source
        .events()
        .iter()
        .rev()
        .find(|e| e["type"] == "message")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let fork = manager.fork(&source_id, &new_id(), boundary).unwrap();
    let inherited = lock(&fork.inner).state.messages();
    assert_eq!(
        inherited
            .iter()
            .filter(|m| m.text.contains("[harness turn boundary]"))
            .count(),
        1
    );
    assert!(inherited[0].text.contains(&source_id));
    assert!(!inherited[0].text.contains("fork from"));
    fork.claim("client").unwrap();
    fork.submit("client", input("new work")).unwrap();
    done(&fork);
    let requests = script.requests();
    let notices: Vec<_> = requests
        .last()
        .unwrap()
        .messages
        .iter()
        .filter(|m| m.text.contains("[harness turn boundary]"))
        .collect();
    assert_eq!(notices.len(), 2);
    assert!(notices[1].text.contains(&format!("fork from {source_id}")));
    assert!(notices[1].text.contains("Source title"));
    assert!(notices[1].text.contains(text(&fork.info(), "id")));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn pending_notices_survive_reload_and_a_repaired_opening_sync() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    change(&session);
    let id = text(&session.info(), "id").to_owned();
    let expected = lock(&session.inner).state.turn_notice();
    drop(session);
    assert_eq!(manager.unload_idle(Duration::ZERO).len(), 1);
    let session = manager.get(&id).unwrap();
    assert_eq!(lock(&session.inner).state.turn_notice(), expected);
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "input",
                "input",
                json!(input("first")),
                AppendClass::Normal,
            )
            .unwrap();
        owner.journal.fail_next_sync();
    }
    session.start_turn();
    {
        let mut owner = lock(&session.inner);
        assert!(owner.broken.is_some());
        assert_eq!(owner.state.turn_notice(), expected);
        assert_eq!(owner.state.messages(), [] as [Message; 0]);
        session.repair_storage(&mut owner).unwrap();
    }
    done(&session);
    assert_eq!(script.requests().len(), 1);
    assert_eq!(script.requests()[0].messages[0].text, expected);
    let replay = validate_history(&session.events()).unwrap();
    assert_eq!(replay.messages()[0].text, expected);
    assert_eq!(replay.turn_notice(), "");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_refused_opening_suffix_cannot_separate_its_notice_from_turn_start() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    change(&session);
    {
        let mut owner = lock(&session.inner);
        let notice = owner.state.turn_notice();
        let error = session
            .append_group(
                &mut owner,
                vec![
                    (
                        "turn.start",
                        "turn_start",
                        json!({"id":"first","notice":notice}),
                    ),
                    ("turn.start", "turn_start", json!({"id":"refused"})),
                ],
                AppendClass::Normal,
            )
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Invalid);
        assert_eq!(owner.state.messages()[0].text, notice);
        assert_eq!(owner.state.turn_notice(), "");
        session
            .append(
                &mut owner,
                "turn.end",
                "turn_end",
                json!({"id":"first","status":"interrupted"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    let replay = validate_history(&session.events()).unwrap();
    assert_eq!(replay.messages().len(), 1);
    assert_eq!(replay.turn_notice(), "");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compaction_restores_delivered_notice_in_instructions_without_extra_messages() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    session
        .configure(
            "client",
            Change {
                provider: "codex".into(),
                ..Default::default()
            },
        )
        .unwrap();
    change(&session);
    session.submit("client", input("work")).unwrap();
    done(&session);
    let (notice, settings, records) = {
        let owner = lock(&session.inner);
        (
            owner.state.messages()[0].text.clone(),
            owner.state.view.session.settings.clone(),
            owner.state.message_records.len(),
        )
    };
    for checkpoint in [
        json!({"start":records,"summary":"summary omitting the notice"}),
        json!({"start":records,"replay":{"provider":"codex","model":settings.model,"items":[{"type":"compaction","encrypted_content":"opaque"}]}}),
    ] {
        append_event(&session, "compact", "compact", checkpoint);
        let request = session.request(&settings, &session.toolset());
        assert!(request.instructions.contains(&notice));
        assert!(request.instructions.contains("historical context"));
        assert_eq!(request.messages.len(), 1);
        assert_eq!(lock(&session.inner).state.message_records.len(), records);
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
