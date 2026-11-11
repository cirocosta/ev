//! A client that lost a response sends the same command again: it must
//! succeed without a second effect, and reusing an id for other content
//! must be a conflict.
use super::*;

fn kinds(events: &[Value], kind: &str) -> usize {
    events.iter().filter(|e| text(e, "type") == kind).count()
}

/// A session whose goals have an auditor that never finishes them.
fn goal_fixture() -> (PathBuf, Manager, Arc<Session>) {
    let script = Script::new(vec![]);
    let root = std::env::temp_dir().join(format!("ev-retry-test-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let mut config = private_config(root.join("sessions"));
    config.runtime = Some(Arc::new(script));
    config.auditor = Some(Arc::new(Auditor(Mutex::new(0))));
    config.config_directory = root.join("home");
    config.user_home = root.clone();
    let manager = Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "test-model".into(),
                permissions: "full-access".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    (root, manager, session)
}

#[test]
fn a_resubmitted_input_runs_once_and_other_content_conflicts() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let sent = input("hello");
    session.submit("client", sent.clone()).unwrap();
    done(&session);
    session.submit("client", sent.clone()).unwrap();
    assert_eq!(kinds(&session.events(), "input"), 1);
    let changed = Input {
        text: "something else".into(),
        ..sent
    };
    let error = session.submit("client", changed).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(kinds(&session.events(), "input"), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_repeated_answer_succeeds_and_a_different_one_conflicts() {
    let script = Script::new(vec![
        Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: "question-call".into(),
                name: "ask".into(),
                arguments: json!({"questions":[{"question":"Which scope?","options":[{"title":"small"},{"title":"large"}]}]}),
            }],
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "answered".into(),
            ..Default::default()
        },
    ]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("ask a question")).unwrap();
    wait(|| session.info()["status"] == "question");
    let question = session.info()["question"]["id"].clone();
    let answer = json!({"question":question,"answers":[{"text":"small","options":[]}]});
    session.answer_raw("client", answer.clone()).unwrap();
    done(&session);
    session.answer_raw("client", answer).unwrap();
    assert_eq!(kinds(&session.events(), "answer"), 1);
    let other = json!({"question":question,"answers":[{"text":"large","options":[]}]});
    let error = session.answer_raw("client", other).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_repeated_goal_set_starts_one_goal() {
    let (root, manager, session) = goal_fixture();
    let id = new_id();
    let set = json!({"action":"set","id":id,"objective":"Run the check"});
    session.goal("client", set.clone()).unwrap();
    session.goal("client", set).unwrap();
    let events = session.events();
    assert_eq!(kinds(&events, "goal"), 1);
    assert_eq!(session.info()["goal"]["id"], json!(id));
    let other = json!({"action":"set","id":id,"objective":"Something else"});
    let error = session.goal("client", other).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_goal_change_records_who_made_it_and_reloads_with_it() {
    let (root, manager, session) = goal_fixture();
    let id = text(&session.info(), "id").to_owned();
    let set =
        json!({"action":"set","id":new_id(),"objective":"Run the check","author":{"name":"Ann"}});
    session.goal("client", set.clone()).unwrap();
    // a repeat by another person is the same request.
    let mut again = set;
    again["author"] = json!({"name":"Bo"});
    session.goal("client", again).unwrap();
    session.goal("client", json!({"action":"pause"})).unwrap();
    let authors = |session: &Session| {
        session
            .events()
            .iter()
            .filter(|e| text(e, "type") == "goal")
            .map(|e| e["goal"].get("author").cloned())
            .collect::<Vec<_>>()
    };
    let expected = [Some(json!({"name":"Ann"})), None];
    assert_eq!(authors(&session), expected);
    manager.shutdown().unwrap();
    let restarted = Manager::open(private_config(root.join("sessions"))).unwrap();
    assert_eq!(authors(&restarted.get(&id).unwrap()), expected);
    restarted.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_goal_retry_compares_the_original_objective_and_budget() {
    let (root, manager, session) = goal_fixture();
    let set = json!({"action":"set","id":new_id(),"objective":"Run the check","budget":2});
    session.goal("client", set.clone()).unwrap();
    let mut other = set.clone();
    other["budget"] = json!(3);
    assert_eq!(
        session.goal("client", other).unwrap_err().code,
        ErrorCode::Conflict
    );
    session
        .goal(
            "client",
            json!({"action":"edit","objective":"Run the next check","budget":4}),
        )
        .unwrap();
    session.goal("client", set.clone()).unwrap();
    assert_eq!(kinds(&session.events(), "goal"), 2);
    assert_eq!(session.info()["goal"]["objective"], "Run the next check");
    session.goal("client", json!({"action":"clear"})).unwrap();
    session.goal("client", set).unwrap();
    assert_eq!(session.info()["goal"]["status"], "cleared");
    assert_eq!(kinds(&session.events(), "goal"), 3);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn repeated_goal_pauses_and_clears_record_once() {
    let (root, manager, session) = goal_fixture();
    let set = json!({"action":"set","id":new_id(),"objective":"Run the check"});
    session.goal("client", set).unwrap();
    for action in ["pause", "pause", "clear", "clear"] {
        session.goal("client", json!({"action":action})).unwrap();
    }
    let actions: Vec<_> = session
        .events()
        .iter()
        .filter(|e| text(e, "type") == "goal")
        .map(|e| text(&e["goal"], "action").to_owned())
        .collect();
    assert_eq!(actions, ["set", "pause", "clear"]);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_retried_create_must_ask_for_the_same_session() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = text(&session.info(), "id").to_owned();
    let settings = Settings {
        provider: "test".into(),
        model: "test-model".into(),
        permissions: "full-access".into(),
        ..Settings::default()
    };
    let cwd = root.to_str().unwrap();
    let again = manager
        .create(&id, cwd, vec![], settings.clone(), None)
        .unwrap();
    assert!(Arc::ptr_eq(&again, &session));
    let elsewhere = root.join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let error = manager
        .create(&id, elsewhere.to_str().unwrap(), vec![], settings, None)
        .err()
        .unwrap();
    assert_eq!(error.code, ErrorCode::Conflict);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_resume_that_names_its_prompt_queues_it_once() {
    let (root, manager, session) = goal_fixture();
    let set = json!({"action":"set","id":new_id(),"objective":"Run the check"});
    session.goal("client", set).unwrap();
    session.goal("client", json!({"action":"pause"})).unwrap();
    done(&session);
    let input = new_id();
    let resume = json!({"action":"resume","input":input});
    session.goal("client", resume.clone()).unwrap();
    done(&session);
    session.goal("client", resume).unwrap();
    let events = session.events();
    let resumes = events
        .iter()
        .filter(|e| text(e, "type") == "goal" && e["goal"]["action"] == "resume")
        .count();
    assert_eq!(resumes, 1);
    assert_eq!(
        events
            .iter()
            .filter(|e| text(e, "type") == "input" && e["input"]["id"] == json!(input))
            .count(),
        1
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
