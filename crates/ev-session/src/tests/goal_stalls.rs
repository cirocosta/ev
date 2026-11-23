use super::*;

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
