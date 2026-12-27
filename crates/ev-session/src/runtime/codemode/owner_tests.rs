//! Real session owner/journal callbacks with deterministically held local reads.

use super::*;
use crate::{Config, Input, Manager, Settings};
use serde_json::Value;
use std::collections::BTreeMap;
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
        Self::with_calls(&json!([{"id":"outer","name":"codemode","arguments":{"source":"1"}}]))
    }

    fn with_calls(calls: &Value) -> Self {
        Self::with_budget(calls, crate::ReadBudget::new(2, 3))
    }

    fn with_budget(calls: &Value, budget: crate::ReadBudget) -> Self {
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
        config.read_budget = Arc::new(budget);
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
                    json!({"role":"assistant","tool_calls":calls}),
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
        let mut host = Host::new(&session, &tools, "outer", &offered, &cancel);
        host.attachments.policy = codemode::AttachmentPolicy::Last;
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
fn a_failed_deferred_read_counts_as_started_not_completed() {
    let fixture = Fixture::new();
    let tools = ToolSet::new(fixture.root.clone(), std::collections::BTreeMap::default());
    let offered = tools.specs();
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
    let mut host = Host::new(&fixture.session, &tools, "outer", &offered, &fixture.cancel);
    assert!(
        host.resolve_prepared(requests, coordinator::Demand::new(1, usize::MAX))
            .is_err()
    );
    assert_eq!((host.started, host.completed), (2, 1));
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
fn status_reports_progress_and_warns_only_after_effects() {
    let fixture = Fixture::new();
    let tools = ToolSet::new(fixture.root.clone(), std::collections::BTreeMap::default());
    let offered = tools.specs();
    let mut host = Host::new(&fixture.session, &tools, "outer", &offered, &fixture.cancel);
    for (started, completed, effects) in [(0, 0, false), (2, 1, false), (2, 2, true)] {
        host.started = started;
        host.completed = completed;
        host.effects = effects;
        let status = host.status();
        assert!(status.contains(&format!("started={started} completed={completed}")));
        assert_eq!(status.contains("earlier effects may remain"), effects);
        assert_eq!(status.contains("no started call"), started > 0 && !effects);
    }
    host.started = 0;
    host.completed = 0;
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
    drop(host);
    fixture.finish();
}

#[test]
fn ledger_lines_are_bounded_single_lines_keeping_the_path_tail() {
    let call = ToolCall {
        id: "bounded".into(),
        name: "t".repeat(4096),
        arguments: json!({"path":format!("{}/line\nbreak/é-end.rs", "d".repeat(4096))}),
    };
    let failure = ToolResult::failure(format!("{}\nsecond line", "r".repeat(4096)));
    let line = ledger_line(&call, &failure);
    assert!(line.len() <= 256, "{}", line.len());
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
    assert_eq!(
        ledger_line(&call, &ToolResult::default()),
        "completed mcp_tool"
    );
}

const READ: &str = "mcp__ev_github__get_issue";
const WRITE: &str = "mcp__ev_github__add_comment";
const WATCH: &str = "mcp__ev_github__watch_pull_request";

type OpenCall = (String, mpsc::Sender<bool>);
struct GithubGate {
    open: mpsc::Sender<OpenCall>,
    finished: std::sync::Mutex<Vec<String>>,
}

impl ev_mcp::Builtin for GithubGate {
    fn name(&self) -> &'static str {
        "ev_github"
    }

    fn tools(&self) -> std::collections::BTreeMap<String, ev_mcp::ToolDefinition> {
        ["get_issue", "add_comment", "watch_pull_request"]
            .into_iter()
            .map(|name| {
                (
                    name.into(),
                    ev_mcp::ToolDefinition {
                        name: ev_mcp::tool_name(self.name(), name),
                        description: "fixture".into(),
                        parameters: json!({"type":"object"}),
                    },
                )
            })
            .collect()
    }

    fn independent_read(&self, name: &str) -> bool {
        ev_protocol::independent_github_read(name)
    }

    fn effect(&self, name: &str, args: &Value) -> ev_mcp::Result<Option<String>> {
        if args.get("invalid").is_some() {
            return Err(ev_mcp::Error::Message(format!(
                "unknown field invalid: {}",
                "x".repeat(2100)
            )));
        }
        Ok((name == "add_comment").then(|| "fixture write".into()))
    }

    fn call(
        &self,
        _: &str,
        args: &Value,
        cancel: &AtomicBool,
    ) -> ev_mcp::Result<ev_mcp::ToolResult> {
        let id = args["id"].as_str().unwrap();
        let (release, gate) = mpsc::channel();
        {
            let finished = lock(&self.finished);
            let done = |id| finished.iter().any(|name| name == id);
            match id {
                "write" => assert!(
                    done("a") && done("b"),
                    "write entered before both reads finished"
                ),
                "after" => assert!(done("write"), "read entered before the write finished"),
                _ => (),
            }
        }
        self.open.send((id.into(), release)).unwrap();
        let deadline = Instant::now() + WATCHDOG;
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(ev_mcp::Error::Cancelled("GitHub read cancelled"));
            }
            match gate.recv_timeout(Duration::from_millis(2)) {
                Ok(false) => {
                    lock(&self.finished).push(id.into());
                    return Ok(ev_mcp::ToolResult {
                        text: id.into(),
                        data: Some(json!({"id":id})),
                        failed: false,
                    });
                }
                Ok(true) => return Err(ev_mcp::Error::Message(format!("fixture failure {id}"))),
                Err(mpsc::RecvTimeoutError::Disconnected) => panic!("gate dropped for {id}"),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    assert!(Instant::now() < deadline, "gate held for {id}");
                }
            }
        }
    }
}

fn github_tools(root: &std::path::Path) -> (Arc<ToolSet>, mpsc::Receiver<OpenCall>) {
    let (send, open) = mpsc::channel();
    let mcp = ev_tools::integrations::McpTools::new(
        ev_mcp::Config {
            profile_dir: root.join("home"),
            workspace: root.into(),
        },
        BTreeMap::new(),
    )
    .with_builtin(Arc::new(GithubGate {
        open: send,
        finished: std::sync::Mutex::default(),
    }));
    let tools = ToolSet::new(root.into(), BTreeMap::new()).with_extension(Arc::new(mcp));
    let selected = tools.execute(&ToolCall {
        id: "select".into(), name: "mcp_select_tool".into(),
        arguments: json!({"server":"ev_github","tools":["get_issue","add_comment","watch_pull_request"]}),
    }, &AtomicBool::new(false));
    assert!(!selected.failed, "{}", selected.text);
    assert!(tools.specs().iter().any(|spec| spec.name == READ));
    (Arc::new(tools), open)
}

fn github_call(name: &str, id: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments: json!({"id":id}),
    }
}

fn two_open(open: &mpsc::Receiver<OpenCall>) -> [mpsc::Sender<bool>; 2] {
    let mut calls = [
        open.recv_timeout(WATCHDOG).unwrap(),
        open.recv_timeout(WATCHDOG).unwrap(),
    ];
    calls.sort_by(|a, b| a.0.cmp(&b.0));
    let [(a, first), (b, second)] = calls;
    assert_eq!((a.as_str(), b.as_str()), ("a", "b"));
    [first, second]
}

fn start_top(
    fixture: &Fixture,
    tools: Arc<ToolSet>,
    calls: Vec<ToolCall>,
) -> thread::JoinHandle<()> {
    let session = fixture.session.clone();
    let cancel = fixture.cancel.clone();
    thread::spawn(move || {
        let settings = Settings {
            permissions: "full".into(),
            ..Settings::default()
        };
        session
            .calls(&tools, &calls, (&tools.specs(), 0), &settings, &cancel)
            .unwrap();
    })
}

#[test]
fn github_top_level_reads_overlap_in_order_without_overtaking_write() {
    let calls = [
        github_call(READ, "a"),
        github_call(READ, "b"),
        github_call(WRITE, "write"),
        github_call(READ, "after"),
    ]
    .to_vec();
    let fixture = Fixture::with_calls(&json!(calls));
    let (tools, open) = github_tools(&fixture.root);
    let handle = start_top(&fixture, tools, calls);
    let [a, b] = two_open(&open);
    b.send(false).unwrap();
    a.send(false).unwrap();
    for expected in ["write", "after"] {
        let (id, release) = open.recv_timeout(WATCHDOG).unwrap();
        assert_eq!(id, expected);
        release.send(false).unwrap();
    }
    handle.join().unwrap();
    let events = fixture.session.events();
    let results: Vec<_> = events
        .iter()
        .filter(|e| e["message"]["role"] == "tool")
        .map(|e| e["message"]["tool_call_id"].as_str().unwrap())
        .collect();
    assert_eq!(results, ["a", "b", "write", "after"]);
    fixture.finish();
}

#[test]
fn github_watch_does_not_hold_the_manager_during_another_sessions_read() {
    let watch = vec![github_call(WATCH, "watch")];
    let read = vec![github_call(READ, "read")];
    let watcher = Fixture::with_calls(&json!(watch));
    let reader = Fixture::with_calls(&json!(read));
    let (tools, open) = github_tools(&watcher.root);
    let first = start_top(&watcher, tools.clone(), watch);
    let (id, release_watch) = open.recv_timeout(WATCHDOG).unwrap();
    assert_eq!(id, "watch");
    let second = start_top(&reader, tools, read);
    let (id, release_read) = open.recv_timeout(WATCHDOG).unwrap();
    assert_eq!(id, "read");
    release_read.send(false).unwrap();
    second.join().unwrap();
    release_watch.send(false).unwrap();
    first.join().unwrap();
    reader.finish();
    watcher.finish();
}

fn start_program(
    fixture: &Fixture,
    tools: Arc<ToolSet>,
    source: &str,
) -> thread::JoinHandle<std::result::Result<String, codemode::Error>> {
    let session = fixture.session.clone();
    let cancel = fixture.cancel.clone();
    let program = codemode::Program::compile(source, &codemode::Limits::default()).unwrap();
    thread::spawn(move || {
        let offered = tools.specs();
        let mut host = Host::new(&session, &tools, "outer", &offered, &cancel);
        program.run(&mut host, &cancel)
    })
}

const DEFER_PAIR: &str = r#"(map reply (resolve [(defer "mcp__ev_github__get_issue" {"id":"a"}) (defer "mcp__ev_github__get_issue" {"id":"b"})]) (get reply "data" "id"))"#;

const AUTO_PAIR: &str = r#"(map x ["a" "b"]
  (get (call "mcp__ev_github__get_issue" {"id":x}) "data" "id"))"#;

#[test]
fn github_automatic_map_preserves_call_errors() {
    let fixture = Fixture::new();
    let (tools, _open) = github_tools(&fixture.root);
    let mut mismatches = Vec::new();
    for (args, offered, selected, expected) in [
        ("{}", false, true, "not offered"),
        ("{}", true, false, "unknown tool"),
        ("[]", true, true, "call needs an argument object"),
        (
            r#"{"invalid":(reduce s "x" i (split ",,,,,,,,,,,,,,,," ",") (concat s s))}"#,
            true,
            true,
            "unknown field invalid",
        ),
    ] {
        let offered = if offered { tools.specs() } else { Vec::new() };
        let unselected = ToolSet::new(fixture.root.clone(), BTreeMap::new());
        let tools = if selected { &*tools } else { &unselected };
        let run = |tool: &str| {
            let source = format!(r#"(let t "{READ}" (map x [1] (call {tool} {args})))"#);
            let mut host = Host::new(&fixture.session, tools, "outer", &offered, &fixture.cancel);
            Program::compile(&source, &Limits::default())
                .unwrap()
                .run(&mut host, &fixture.cancel)
                .unwrap_err()
                .message
        };
        let serial = run("t");
        assert!(serial.contains(expected), "{serial}");
        let rewritten = run(&format!("\"{READ}\""));
        if rewritten != serial {
            mismatches.push((expected, serial, rewritten));
        }
    }
    fixture.finish();
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

#[test]
fn github_automatic_map_overlaps_and_matches_serial_results() {
    let fixture = Fixture::new();
    let (tools, open) = github_tools(&fixture.root);
    let source = r#"(let prefix "item-" rows [{"n":"1"} {"n":"2"} {"n":"3"} {"n":"4"} {"n":"5"} {"n":"6"}]
      (map x rows (let local "unused" reply (call "mcp__ev_github__get_issue" {"id":(concat prefix (get x "n"))})
        [x (get reply "data" "id")])))"#;
    let serial_source = format!(
        r#"(let tool "{READ}" {})"#,
        source.replace(&format!("\"{READ}\""), "tool")
    );
    let serial = start_program(&fixture, tools, &serial_source);
    for n in 1..=6 {
        let (id, release) = open.recv_timeout(WATCHDOG).unwrap();
        assert_eq!(id, format!("item-{n}"));
        release.send(false).unwrap();
    }
    let expected = serial.join().unwrap().unwrap();
    fixture.finish();

    let fixture = Fixture::with_budget(
        &json!([{"id":"outer","name":"codemode","arguments":{"source":source}}]),
        crate::ReadBudget::new(4, 6),
    );
    let (tools, open) = github_tools(&fixture.root);
    let parallel = start_program(&fixture, tools, source);
    // None of the first four reads can complete until all four have entered.
    let mut held = Vec::new();
    for _ in 0..4 {
        match open.recv_timeout(WATCHDOG) {
            Ok(call) => held.push(call),
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("{:?}", parallel.join()),
            Err(error) => panic!("waiting for overlap: {error}"),
        }
    }
    for (_, release) in held.into_iter().rev() {
        release.send(false).unwrap();
    }
    for _ in 0..2 {
        let (_, release) = open.recv_timeout(WATCHDOG).unwrap();
        release.send(false).unwrap();
    }
    assert_eq!(parallel.join().unwrap().unwrap(), expected);
    fixture.finish();
}

#[test]
fn github_defer_overlaps_and_orders_structured_replies() {
    let fixture = Fixture::new();
    let (tools, open) = github_tools(&fixture.root);
    let handle = start_program(&fixture, tools, DEFER_PAIR);
    let [a, b] = two_open(&open);
    b.send(false).unwrap();
    a.send(false).unwrap();
    assert_eq!(handle.join().unwrap().unwrap(), r#"["a","b"]"#);
    fixture.finish();
}

#[test]
fn github_defer_failure_matches_serial() {
    for (source, index, failed, at) in [
        (DEFER_PAIR, 0, "a", (1, 12)),
        (DEFER_PAIR, 1, "b", (1, 12)),
        (AUTO_PAIR, 0, "a", (2, 8)),
        (AUTO_PAIR, 1, "b", (2, 8)),
    ] {
        let fixture = Fixture::new();
        let (tools, open) = github_tools(&fixture.root);
        let serial = start_program(
            &fixture,
            tools.clone(),
            &format!(r#"(call "mcp__ev_github__get_issue" {{"id":"{failed}"}})"#),
        );
        let (id, release) = open.recv_timeout(WATCHDOG).unwrap();
        assert_eq!(id, failed);
        release.send(true).unwrap();
        let serial = serial.join().unwrap().unwrap_err();
        let parallel = start_program(&fixture, tools, source);
        let held = two_open(&open);
        held[index].send(true).unwrap();
        let error = parallel.join().unwrap().unwrap_err();
        assert_eq!(error.message, serial.message);
        assert_eq!(error.at, Some(at));
        fixture.finish();
    }
}

#[test]
fn github_defer_cancellation_drains_both_open_calls() {
    assert_github_cancellation(DEFER_PAIR);
    assert_github_cancellation(AUTO_PAIR);
}

fn assert_github_cancellation(source: &str) {
    let fixture = Fixture::new();
    let (tools, open) = github_tools(&fixture.root);
    let handle = start_program(&fixture, tools, source);
    let _held = two_open(&open);
    fixture.cancel.store(true, Ordering::Release);
    assert!(
        handle
            .join()
            .unwrap()
            .unwrap_err()
            .message
            .contains("cancelled")
    );
    let owner = lock(&fixture.session.inner);
    let open = owner.state.open_nested_calls();
    assert!(open.is_empty(), "cancelled reads left open: {open:?}");
    drop(owner);
    fixture.finish();
}
