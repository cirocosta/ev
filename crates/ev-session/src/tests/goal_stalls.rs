use super::*;

#[test]
fn goal_continues_past_a_hundred_turns_without_milestones() {
    const TURNS: usize = 105;
    let id = new_id();
    let script = Script::new(
        (1..TURNS)
            .map(|n| Message {
                role: "assistant".into(),
                text: format!("Verified check {n}"),
                ..Message::default()
            })
            .chain([goal_call("get_goal", json!({}))])
            .collect(),
    );
    let script = Script {
        disable: Some(script.release.clone()),
        ..script
    };
    let (root, manager, session) = fixture(&script);
    session
        .goal(
            "client",
            json!({"id":id,"action":"set","objective":"Verify all 105 checks"}),
        )
        .unwrap();
    let revision = session.info()["goal"]["since"].as_u64().unwrap();
    for count in 1..=TURNS {
        wait(|| {
            lock(&script.requests).len() >= count || session.info()["goal"]["status"] != "working"
        });
        assert_eq!(
            session.info()["goal"]["status"],
            "working",
            "before request {count}"
        );
        script.release.store(true, Ordering::Release);
    }
    wait(|| lock(&script.requests).len() == TURNS + 1);
    script.reply(goal_call(
        "update_goal",
        json!({"id":id,"revision":revision,"status":"complete","reason":"Verified all 105 checks"}),
    ));
    script.release.store(true, Ordering::Release);
    wait(|| lock(&script.requests).len() == TURNS + 2);
    script.release.store(true, Ordering::Release);
    done(&session);
    assert_eq!(session.info()["goal"]["status"], "complete");
    let events = session.events();
    assert_eq!(
        events
            .iter()
            .filter(|e| e["turn_end"]["goal"] == id)
            .count(),
        TURNS
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e["input"]["from"] == "goal")
            .count(),
        TURNS - 1
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e["goal"]["action"].as_str(), Some("limit" | "milestone")))
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn goal_set_can_complete_in_its_first_turn() {
    let script = Script::new(vec![goal_call("get_goal", json!({}))]);
    let script = Script {
        disable: Some(script.release.clone()),
        ..script
    };
    let (root, manager, session) = fixture(&script);
    let id = new_id();
    session
        .goal(
            "client",
            json!({"id":id,"action":"set","objective":"Verify the fixture","budget":1}),
        )
        .unwrap();
    let revision = session.info()["goal"]["since"].as_u64().unwrap();
    wait(|| script.requests().len() == 2);
    script.reply(goal_call(
        "update_goal",
        json!({"id":id,"revision":revision,"status":"complete","reason":"Verified the fixture"}),
    ));
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 3);
    script.release.store(true, Ordering::Release);
    wait(|| session.info()["goal"]["used"] == 1);
    let goal = session.info()["goal"].clone();
    let events = session.events();
    let first = script.requests().remove(0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();

    assert!(
        first
            .instructions
            .contains("Goal work is active for this turn")
    );
    assert!(first.instructions.contains("Completion audit:"));
    assert!(first.tools.iter().any(|spec| spec.name == "get_goal"));
    assert_eq!(goal["status"], "complete");
    assert_eq!(goal["used"], 1);
    assert!(!events.iter().any(|e| e["input"]["from"] == "goal"));
    let input = events.iter().find(|e| e["type"] == "input").unwrap();
    assert_eq!(input["input"]["text"], "Verify the fixture");
    assert!(!input["input"]["from"].is_string());
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "follow one goal through admission and the next milestone window"
)]
fn goal_extension_renews_the_raised_limit_after_a_milestone() {
    let script = Script::new(vec![]);
    let script = Script {
        disable: Some(script.release.clone()),
        ..script
    };
    script.release.store(false, Ordering::Release);
    let (root, manager, session) = fixture(&script);
    let id = new_id();
    let objective = "Check the extended fixture";
    let milestone = "Verified the first batch";
    session
        .goal(
            "client",
            json!({"id":id,"action":"set","objective":objective,"token_budget":2000}),
        )
        .unwrap();
    wait(|| script.requests().len() == 1);
    script.reply(goal_call("get_goal", json!({})));
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 2);
    let initial_rev = session
        .goal_extension_preview()
        .unwrap()
        .target
        .unwrap()
        .revision;
    script.reply(goal_call(
        "update_goal",
        json!({"id":id,"revision":initial_rev,"status":"milestone","reason":milestone}),
    ));
    script.release.store(true, Ordering::Release);
    for calls in 3..=10 {
        wait(|| script.requests().len() == calls);
        script.release.store(true, Ordering::Release);
    }
    wait(|| lock(&session.inner).cancel.is_none());
    let prior = session.events();
    let preview = session.goal_extension_preview().unwrap();
    let target = preview.target.unwrap();
    assert_eq!((target.turns_used, target.turn_limit), (8, 8));
    let before = session.info()["goal"].clone();
    assert_eq!(before["status"], "budget_limited");
    assert_eq!(before["milestone"], milestone);
    let request = ev_protocol::command::GoalExtend {
        goal_id: id.clone(),
        operation_id: new_id(),
        revision: target.revision,
        additional_turns: 4,
    };
    let (seq, receipt) = session.extend_goal("client", &request).unwrap();
    assert_eq!(receipt.turn_limit, 12);
    wait(|| script.requests().len() == 11);
    let extended = session.info()["goal"].clone();
    assert_eq!(extended["used"], 8);
    assert_eq!(extended["budget"], 12);
    assert_eq!(extended["status"], "working");
    for key in [
        "id",
        "objective",
        "tokens_used",
        "token_budget",
        "milestones",
        "milestone",
    ] {
        assert_eq!(extended[key], before[key], "{key}");
    }
    let records = session.events();
    assert_eq!(&records[..prior.len()], &prior);
    let extension = records.iter().find(|e| e["seq"] == seq).unwrap();
    assert_eq!(extension["input"]["id"], request.operation_id);
    assert!(
        extension["input"]["text"]
            .as_str()
            .unwrap()
            .contains("8 of 12 turns")
    );
    let mut replay = ev_protocol::AuthoritativeState::default();
    for record in &records {
        replay.apply(record).unwrap();
    }
    assert_eq!(json!(replay.view.goal), extended);
    assert_eq!(replay.goal_revision(), seq);
    script.reply(goal_call("get_goal", json!({})));
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 12);
    script.reply(goal_call(
        "update_goal",
        json!({"id":id,"revision":seq,"status":"milestone","reason":"Verified the second batch"}),
    ));
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 13);
    let next = session.info()["goal"].clone();
    assert_eq!(next["used"], 0);
    assert_eq!(next["budget"], 12);
    assert_eq!(next["tokens_used"], before["tokens_used"]);
    assert_eq!(next["milestones"], 2);
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 14);
    assert!(
        script.requests()[13]
            .messages
            .iter()
            .any(|m| m.text.contains("1 of 12 turns"))
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unfinished_first_turn_spends_a_one_turn_goal_budget() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    session
        .goal(
            "client",
            json!({"id":new_id(),"action":"set","objective":"A check remains","budget":1}),
        )
        .unwrap();
    wait(|| session.info()["goal"]["status"] == "budget_limited");
    assert_eq!(session.info()["goal"]["used"], 1);
    assert_eq!(script.requests().len(), 1);
    assert!(
        !session
            .events()
            .iter()
            .any(|e| e["input"]["from"] == "goal")
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn paused_goal_resumes_and_model_can_record_a_blocker() {
    let script = Script::new(vec![]);
    let script = Script {
        disable: Some(script.release.clone()),
        ..script
    };
    script.release.store(false, Ordering::Release);
    let (root, manager, session) = fixture(&script);
    let id = new_id();
    session
        .goal(
            "client",
            json!({"id":id,"action":"set","objective":"Check the missing fixture"}),
        )
        .unwrap();
    wait(|| script.requests().len() == 1);
    session.goal("client", json!({"action":"pause"})).unwrap();
    assert_eq!(session.info()["goal"]["status"], "paused");
    script.release.store(true, Ordering::Release);
    wait(|| lock(&session.inner).cancel.is_none());
    assert_eq!(session.info()["goal"]["used"], 1);
    assert_eq!(script.requests().len(), 1);

    script.reply(goal_call("get_goal", json!({})));
    session.goal("client", json!({"action":"resume"})).unwrap();
    let revision = session
        .events()
        .iter()
        .find(|e| e["goal"]["action"] == "resume")
        .unwrap()["seq"]
        .clone();
    assert_eq!(session.info()["goal"]["status"], "working");
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 3);
    script.reply(goal_call("update_goal", json!({"id":id,"revision":revision,"status":"blocked","reason":"The fixture is unavailable"})));
    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 4);
    script.release.store(true, Ordering::Release);
    wait(|| lock(&session.inner).cancel.is_none());
    assert_eq!(session.info()["goal"]["used"], 2);
    assert_eq!(session.info()["goal"]["status"], "blocked");
    assert!(
        session
            .events()
            .iter()
            .any(|e| e["goal"]["action"] == "block" && e["goal"]["origin"] == "model")
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn stopping_or_failing_a_turn_does_not_pause_its_replacement_goal() {
    for interrupted in [true, false] {
        let script = Script::new(vec![]);
        let script = Script {
            disable: Some(script.release.clone()),
            ..script
        };
        script.release.store(false, Ordering::Release);
        let (root, manager, session) = fixture(&script);
        let first = new_id();
        let second = new_id();
        session
            .goal(
                "client",
                json!({"id":first,"action":"set","objective":"Original goal"}),
            )
            .unwrap();
        wait(|| script.requests().len() == 1);
        let first_turn = session.info()["turn"].as_str().unwrap().to_owned();
        session
            .goal(
                "client",
                json!({"id":second,"action":"set","objective":"Replacement goal","budget":1}),
            )
            .unwrap();
        if interrupted {
            session.interrupt("client", &first_turn).unwrap();
        } else {
            *lock(&script.failure) = Some(Error::Protocol("fixture failure".into()));
            script.release.store(true, Ordering::Release);
        }
        wait(|| script.requests().len() == 2);
        let before = session.info();
        let request = script.requests().pop().unwrap();
        script.release.store(true, Ordering::Release);
        wait(|| lock(&session.inner).cancel.is_none());
        let after = session.info();
        let ends: Vec<_> = session
            .events()
            .into_iter()
            .filter_map(|event| event.get("turn_end").cloned())
            .collect();
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();

        assert_eq!(before["goal"]["status"], "working");
        assert_eq!(before["goal"]["used"], 0);
        assert!(
            request
                .instructions
                .contains("Goal work is active for this turn")
        );
        assert_eq!(after["goal"]["status"], "budget_limited");
        assert_eq!(after["goal"]["used"], 1);
        assert_eq!(ends.len(), 2);
        assert_eq!(ends[0]["id"], first_turn);
        assert_eq!(
            ends[0]["status"],
            if interrupted { "interrupted" } else { "error" }
        );
        assert!(ends[0].get("goal").is_none());
        assert_eq!(ends[1]["goal"], second);
    }
}

#[test]
fn pause_and_resume_during_a_running_goal_turn() {
    let script = Script::new(vec![]);
    let script = Script {
        disable: Some(script.release.clone()),
        ..script
    };
    script.release.store(false, Ordering::Release);
    let (root, manager, session) = fixture(&script);
    let id = new_id();
    session
        .goal(
            "client",
            json!({"id":id,"action":"set","objective":"Continue work","budget":2}),
        )
        .unwrap();
    wait(|| script.requests().len() == 1);
    let turn = session.info()["turn"].clone();
    session.goal("client", json!({"action":"pause"})).unwrap();
    assert_eq!(session.info()["goal"]["status"], "paused");
    assert_eq!(session.info()["turn"], turn);
    session.goal("client", json!({"action":"resume"})).unwrap();
    assert_eq!(session.info()["goal"]["status"], "working");
    assert_eq!(session.info()["turn"], turn);
    assert_eq!(session.info()["goal"]["used"], 0);
    assert!(
        !session
            .events()
            .iter()
            .any(|e| e["input"]["from"] == "goal")
    );

    script.release.store(true, Ordering::Release);
    wait(|| script.requests().len() == 2);
    assert_eq!(session.info()["goal"]["used"], 1);
    assert_ne!(session.info()["turn"], turn);
    script.release.store(true, Ordering::Release);
    wait(|| lock(&session.inner).cancel.is_none());
    assert_eq!(session.info()["goal"]["status"], "budget_limited");
    assert_eq!(session.info()["goal"]["used"], 2);
    assert_eq!(
        session
            .events()
            .iter()
            .filter(|e| e["input"]["from"] == "goal")
            .count(),
        1
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn goal_blocks_on_three_failed_commands_without_a_successful_tool() {
    let mut replies = Vec::new();
    for _ in 0..3 {
        replies.push(goal_call("shell", json!({"command":"exit 7"})));
        replies.push(Message {
            role: "assistant".into(),
            text: "The check did not pass".into(),
            ..Default::default()
        });
    }
    let script = Script::new(replies);
    let (root, manager, session) = fixture(&script);
    session
        .goal(
            "client",
            json!({"id":new_id(),"action":"set","objective":"Run the check"}),
        )
        .unwrap();
    wait(|| session.info()["goal"]["status"] == "blocked");
    assert_eq!(session.info()["goal"]["used"], 3);
    assert_eq!(
        session.info()["goal"]["reason"],
        "Three consecutive goal turns had a failed command and no successful tool"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
