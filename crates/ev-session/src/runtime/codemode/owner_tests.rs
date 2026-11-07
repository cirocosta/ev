//! Real session owner/journal callbacks with deterministically held local reads.

use super::*;
use crate::{Config, Input, Manager};
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const WATCHDOG: Duration = Duration::from_secs(5);

struct Fixture {
    root: PathBuf,
    manager: Manager,
    session: Arc<Session>,
    cancel: Arc<AtomicBool>,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ev-read-owner-{}", new_id()));
        std::fs::create_dir(&root).unwrap();
        for index in 0..3 {
            std::fs::write(
                root.join(format!("read-{index}")),
                format!("observed-{index}"),
            )
            .unwrap();
        }
        let mut config = Config::new(root.join("sessions"));
        config.config_directory = root.join("home");
        config.user_home = root.clone();
        config.provider = Arc::new(ev_provider::Factory {
            home: root.join("home"),
            codex_home: root.join("codex"),
            version: "test".into(),
            environment: std::collections::BTreeMap::default(),
        });
        config.read_budget = Arc::new(crate::ReadBudget::new(2, 3));
        let manager = Manager::open(config).unwrap();
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                Vec::new(),
                Settings {
                    permissions: "ask".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut owner = lock(&session.inner);
            for (kind, key, payload) in [
                ("turn.start", "turn_start", json!({"id":"read-owner-turn"})),
                (
                    "message",
                    "message",
                    json!({"role":"user","text":"inspect owned reads"}),
                ),
                (
                    "message",
                    "message",
                    json!({"role":"assistant","tool_calls":[{"id":"outer","name":"codemode","arguments":{"source":"1"}}]}),
                ),
            ] {
                session
                    .append(&mut owner, kind, key, payload, AppendClass::Normal)
                    .unwrap();
            }
            owner.cancel = Some(cancel.clone());
        }
        Self {
            root,
            manager,
            session,
            cancel,
        }
    }

    fn finish(self) {
        {
            let mut owner = lock(&self.session.inner);
            owner.cancel = None;
            if owner.state.turn.is_some() {
                self.session
                    .end_turn(
                        &mut owner,
                        ev_protocol::model::Usage::default(),
                        Some("fixture stopped"),
                        true,
                    )
                    .unwrap();
            }
        }
        self.manager.shutdown().unwrap();
        std::fs::remove_dir_all(self.root).unwrap();
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Observed(u32),
    Cancelled(u32),
}

type Outcome = (
    std::result::Result<Vec<ResolvedReply>, String>,
    Option<SessionError>,
    Vec<Attachment>,
);

struct Running {
    events: mpsc::Receiver<Event>,
    release: Vec<mpsc::Sender<()>>,
    handle: thread::JoinHandle<Outcome>,
}

fn run_reads(fixture: &Fixture) -> Running {
    let session = fixture.session.clone();
    let cancel = fixture.cancel.clone();
    let root = fixture.root.clone();
    let (send, events) = mpsc::channel();
    let mut release = Vec::new();
    let mut requests = Vec::new();
    let tools = ToolSet::new(root, std::collections::BTreeMap::default());
    for recipe in 0..3 {
        let (release_read, gate) = mpsc::channel();
        release.push(release_read);
        let call = ToolCall {
            id: format!("owned-{recipe}"),
            name: "read_file".into(),
            arguments: json!({"path":format!("read-{recipe}")}),
        };
        let prepared = tools.prepare_read(&call).unwrap();
        let session = session.clone();
        let send = send.clone();
        let id = call.id.clone();
        requests.push(coordinator::Request {
            recipe,
            call,
            work: Box::new(move |local_cancel| {
                // this assertion runs before the actual local builtin read.
                assert!(
                    session.events().iter().any(|event| {
                        event["type"] == "codemode.call"
                            && event["codemode_call"]["call"]["id"] == id
                    }),
                    "execution must follow durable admission"
                );
                let mut observation = prepared.execute(local_cancel);
                // synthetic descriptors exercise forwarding after durable owner callbacks.
                observation.0.attachments.push(Attachment {
                    r#ref: id.clone(),
                    size: 1,
                    ..Attachment::default()
                });
                assert!(!observation.0.failed);
                send.send(Event::Observed(recipe)).unwrap();
                // hold owned cleanup after a genuine successful filesystem
                // observation; a stop cannot erase the captured outcome.
                let deadline = Instant::now() + WATCHDOG;
                let mut notified = false;
                loop {
                    if local_cancel.load(Ordering::Acquire) && !notified {
                        notified = true;
                        send.send(Event::Cancelled(recipe)).unwrap();
                    }
                    assert!(Instant::now() < deadline, "owned cleanup release watchdog");
                    match gate.recv_timeout(Duration::from_millis(1)) {
                        Ok(()) => break,
                        Err(mpsc::RecvTimeoutError::Timeout) => (),
                        Err(error) => panic!("read release channel: {error}"),
                    }
                }
                observation
            }),
        });
    }
    let handle = thread::spawn(move || {
        let offered = tools.specs();
        let settings = Settings {
            permissions: "ask".into(),
            ..Settings::default()
        };
        let mut host = Host {
            session: &session,
            tools: &tools,
            parent: "outer",
            offered: &offered,
            settings: &settings,
            cancel: &cancel,
            started: 0,
            completed: 0,
            effects: false,
            stopped: None,
            ledger: Vec::new(),
            fatal: None,
            attachments: Attachments {
                policy: codemode::AttachmentPolicy::Last,
                ..Attachments::default()
            },
            stage: 0,
        };
        let result = host.resolve_prepared(requests, coordinator::Demand::new(0, 8 << 20));
        (result, host.fatal, host.attachments.items)
    });
    Running {
        events,
        release,
        handle,
    }
}

fn observed_two(running: &Running) {
    let mut observed = std::collections::BTreeSet::new();
    while observed.len() < 2 {
        let Event::Observed(recipe) = running.events.recv_timeout(WATCHDOG).unwrap() else {
            panic!("unexpected early cancellation")
        };
        observed.insert(recipe);
    }
    assert_eq!(observed, [0, 1].into_iter().collect());
}

fn assert_no_outer_or_third(session: &Session) {
    let events = session.events();
    assert!(
        !events
            .iter()
            .any(|event| event["codemode_call"]["call"]["id"] == "owned-2")
    );
    assert!(!events.iter().any(|event| event["message"]["tool_call_id"] == "outer" || event["type"] == "turn.end"));
}

#[test]
fn real_host_steering_and_cancellation_drain_successful_observations_before_return() {
    for steering in [false, true] {
        let fixture = Fixture::new();
        let running = run_reads(&fixture);
        observed_two(&running);
        assert_eq!(
            lock(&fixture.session.inner).state.open_nested_calls().len(),
            2
        );
        if steering {
            let mut owner = lock(&fixture.session.inner);
            fixture
                .session
                .append(
                    &mut owner,
                    "input",
                    "input",
                    json!(Input {
                        id: new_id(),
                        text: "stop and read this".into(),
                        mode: "steer".into(),
                        ..Input::default()
                    }),
                    AppendClass::Normal,
                )
                .unwrap();
        } else {
            fixture.cancel.store(true, Ordering::Release);
        }
        let mut cancelled = std::collections::BTreeSet::new();
        while cancelled.len() < 2 {
            let Event::Cancelled(recipe) = running.events.recv_timeout(WATCHDOG).unwrap() else {
                panic!("unexpected read admission")
            };
            cancelled.insert(recipe);
        }
        assert_eq!(cancelled, [0, 1].into_iter().collect());
        assert_eq!(
            fixture.cancel.load(Ordering::Acquire),
            !steering,
            "steering propagation must not set the whole-turn flag"
        );
        assert!(
            !running.handle.is_finished(),
            "owner must wait for held cleanup"
        );
        assert_no_outer_or_third(&fixture.session);
        assert!(
            !fixture
                .session
                .events()
                .iter()
                .any(|event| event["type"] == "codemode.result")
        );
        running.release[0].send(()).unwrap();
        running.release[1].send(()).unwrap();
        let (result, fatal, attachments) = running.handle.join().unwrap();
        assert!(result.is_err());
        assert!(fatal.is_none());
        assert_eq!(attachments.len(), 1);
        let events = fixture.session.events();
        let results: Vec<_> = events
            .iter()
            .filter(|event| event["type"] == "codemode.result")
            .collect();
        assert_eq!(results.len(), 2);
        assert_eq!(
            attachments[0].r#ref,
            results.last().unwrap()["codemode_result"]["attachments"][0]["ref"]
        );
        for result in results {
            assert_eq!(result["codemode_result"]["failed"], false);
            assert_eq!(result["codemode_result"]["execution"]["state"], "finished");
            assert_eq!(
                result["codemode_result"]["attachments"][0]["ref"],
                result["codemode_result"]["call"]
            );
            assert!(
                result["codemode_result"]["text"]
                    .as_str()
                    .unwrap()
                    .contains("observed-")
            );
        }
        assert_eq!(
            lock(&fixture.session.inner).state.open_nested_calls().len(),
            0
        );
        assert_no_outer_or_third(&fixture.session);
        fixture.finish();
    }
}

#[test]
fn real_host_result_append_failure_drains_then_retains_explicit_recovery_work() {
    let fixture = Fixture::new();
    let running = run_reads(&fixture);
    observed_two(&running);
    lock(&fixture.session.inner)
        .journal
        .fail_next_write_after(0);
    running.release[0].send(()).unwrap();
    assert_eq!(
        running.events.recv_timeout(WATCHDOG).unwrap(),
        Event::Cancelled(1)
    );
    assert!(
        !running.handle.is_finished(),
        "append failure must still drain held sibling"
    );
    assert_no_outer_or_third(&fixture.session);
    {
        let owner = lock(&fixture.session.inner);
        assert!(owner.broken.is_some());
        assert!(owner.journal.pending());
        assert_eq!(owner.state.open_nested_calls().len(), 2);
    }
    running.release[1].send(()).unwrap();
    let (result, fatal, attachments) = running.handle.join().unwrap();
    assert!(result.is_err());
    assert_eq!(
        attachments,
        Vec::<Attachment>::new(),
        "undurable results must not select attachments"
    );
    assert!(
        fatal
            .unwrap()
            .to_string()
            .contains("injected write failure")
    );
    assert!(
        !fixture
            .session
            .events()
            .iter()
            .any(|event| event["type"] == "codemode.result"),
        "failed append and blocked finalization cannot manufacture durable observations"
    );
    assert_no_outer_or_third(&fixture.session);
    {
        let mut owner = lock(&fixture.session.inner);
        assert_eq!(owner.state.open_nested_calls().len(), 2);
        owner.cancel = None;
        fixture.session.repair_storage(&mut owner).unwrap();
        assert_eq!(owner.state.open_nested_calls().len(), 0);
        assert!(owner.state.turn.is_none());
    }
    let events = fixture.session.events();
    let first = events
        .iter()
        .find(|event| event["codemode_result"]["call"] == "owned-0")
        .unwrap();
    assert_eq!(
        first["codemode_result"]["failed"], false,
        "repair preserves the exact successful observation from the uncertain write"
    );
    assert_eq!(first["codemode_result"]["execution"]["state"], "finished");
    let sibling = events
        .iter()
        .find(|event| event["codemode_result"]["call"] == "owned-1")
        .unwrap();
    assert_eq!(sibling["codemode_result"]["interrupted"], true);
    assert!(sibling["codemode_result"].get("execution").is_none());
    assert_eq!(
        events
            .iter()
            .filter(|event| event["type"] == "codemode.call")
            .count(),
        2,
        "recovery must not replay reads or start the queued recipe"
    );
    fixture.finish();
}

#[test]
fn mixed_deferred_results_do_not_claim_all_calls_succeeded() {
    let fixture = Fixture::new();
    let tools = ToolSet::new(fixture.root.clone(), std::collections::BTreeMap::default());
    let offered = tools.specs();
    let settings = Settings::default();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let requests = ["missing", "read-0"]
        .into_iter()
        .enumerate()
        .map(|(recipe, path)| {
            let call = ToolCall {
                id: format!("mixed-{recipe}"),
                name: "read_file".into(),
                arguments: json!({"path":path}),
            };
            let prepared = tools.prepare_read(&call).unwrap();
            let barrier = barrier.clone();
            coordinator::Request {
                recipe: u32::try_from(recipe).unwrap(),
                call,
                work: Box::new(move |cancel| {
                    // both reads must start before either outcome can stop admission.
                    let observation = prepared.execute(cancel);
                    barrier.wait();
                    observation
                }),
            }
        })
        .collect();
    let mut host = Host {
        session: &fixture.session,
        tools: &tools,
        parent: "outer",
        offered: &offered,
        settings: &settings,
        cancel: &fixture.cancel,
        started: 0,
        completed: 0,
        effects: false,
        stopped: None,
        ledger: Vec::new(),
        fatal: None,
        attachments: Attachments::default(),
        stage: 0,
    };
    assert!(
        host.resolve_prepared(requests, coordinator::Demand::new(1, usize::MAX))
            .is_err()
    );
    assert_eq!((host.started, host.completed), (2, 1));
    assert!(host.stopped.is_none());
    assert!(
        !host
            .status()
            .contains("all started nested tool calls have recorded successful results")
    );
    let results: Vec<_> = fixture
        .session
        .events()
        .into_iter()
        .filter(|event| event["type"] == "codemode.result")
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(
        results
            .iter()
            .filter(|event| event["codemode_result"]["failed"] == true)
            .count(),
        1
    );
    drop(host);
    fixture.finish();
}

#[test]
fn status_requires_all_started_results_and_no_stopped_tool() {
    let fixture = Fixture::new();
    let tools = ToolSet::new(fixture.root.clone(), std::collections::BTreeMap::default());
    let offered = tools.specs();
    let settings = Settings::default();
    let mut host = Host {
        session: &fixture.session,
        tools: &tools,
        parent: "outer",
        offered: &offered,
        settings: &settings,
        cancel: &fixture.cancel,
        started: 0,
        completed: 0,
        effects: false,
        stopped: None,
        ledger: Vec::new(),
        fatal: None,
        attachments: Attachments::default(),
        stage: 0,
    };
    for (started, completed, stopped, success, effects) in [
        (0, 0, None, false, false),
        (1, 0, Some("read_file"), false, false),
        (2, 1, None, false, false), // deferred completion can clear stopped after a failed observation.
        (1, 1, Some("session_list"), false, true),
        (2, 2, None, true, true),
    ] {
        host.started = started;
        host.completed = completed;
        host.stopped = stopped.map(str::to_owned);
        host.effects = effects;
        let status = host.status();
        assert!(status.contains(&format!("started={started} completed={completed}")));
        assert_eq!(
            status.contains("all started nested tool calls have recorded successful results"),
            success,
            "{status}"
        );
        assert_eq!(status.contains("earlier effects may remain"), effects);
        assert_eq!(status.contains("no started call"), started > 0 && !effects);
    }
    host.started = 0;
    host.completed = 0;
    host.stopped = None;
    host.effects = false;
    let limits = Limits {
        output: 1,
        ..Limits::default()
    };
    let program = Program::compile(
        r#"(do (call "read_file" {"path":"read-0"}) "too large")"#,
        &limits,
    )
    .unwrap();
    let failure = program.run(&mut host, &fixture.cancel).unwrap_err();
    assert!(failure.message.contains("smaller summary"), "{failure}");
    assert_eq!((host.started, host.completed), (1, 1));
    assert!(
        host.status()
            .contains("all started nested tool calls have recorded successful results")
    );
    drop(host);
    fixture.finish();
}

#[test]
fn try_call_stops_when_cancellation_fails_the_tool() {
    let fixture = Fixture::new();
    std::fs::write(fixture.root.join("edit"), "old").unwrap();
    let handle = {
        let (session, cancel, root) = (
            fixture.session.clone(),
            fixture.cancel.clone(),
            fixture.root.clone(),
        );
        thread::spawn(move || {
            let tools = ToolSet::new(root, std::collections::BTreeMap::default());
            let offered = tools.specs();
            let settings = Settings {
                permissions: "ask".into(),
                ..Settings::default()
            };
            let mut host = Host {
                session: &session,
                tools: &tools,
                parent: "outer",
                offered: &offered,
                settings: &settings,
                cancel: &cancel,
                started: 0,
                completed: 0,
                effects: false,
                stopped: None,
                ledger: Vec::new(),
                fatal: None,
                attachments: Attachments::default(),
                stage: 0,
            };
            codemode::Host::try_call(
                &mut host,
                "edit_file",
                r#"{"path":"edit","old_string":"old","new_string":"new"}"#,
            )
        })
    };
    let deadline = Instant::now() + WATCHDOG;
    while !fixture
        .session
        .events()
        .iter()
        .any(|event| event["type"] == "approval")
    {
        assert!(Instant::now() < deadline, "approval watchdog");
        thread::sleep(Duration::from_millis(1));
    }
    // approved, then interrupted: the tool itself reports the failure.
    {
        let mut owner = lock(&fixture.session.inner);
        owner.decision = Some(true);
        fixture.cancel.store(true, Ordering::Release);
    }
    let error = handle.join().unwrap().expect_err("cancellation must stop");
    assert!(error.contains("interrupted before the tool ran"), "{error}");
    assert_eq!(
        std::fs::read_to_string(fixture.root.join("edit")).unwrap(),
        "old"
    );
    fixture.finish();
}

#[test]
fn ledger_lines_are_bounded_single_lines_keeping_the_path_tail() {
    let call = ToolCall {
        id: "bounded".into(),
        name: "t".repeat(4096),
        arguments: json!({"path":format!("{}/line\nbreak/é-end.rs", "d".repeat(4096))}),
    };
    let reason = format!("error: {}\nsecond line", "r".repeat(4096));
    let line = ledger_line(&call, Some(&reason));
    assert!(line.len() <= 220, "{}", line.len());
    assert!(!line.contains('\n'), "{line}");
    assert!(line.starts_with("failed "), "{line}");
    assert!(line.contains("line?break/é-end.rs: "), "{line}");
    assert!(!line.contains("error: "), "{line}");
    assert!(!line.contains("second line"), "{line}");
    let call = ToolCall {
        id: "plain".into(),
        name: "mcp_tool".into(),
        arguments: json!({"other":"not a target"}),
    };
    assert_eq!(ledger_line(&call, None), "completed mcp_tool");
}
