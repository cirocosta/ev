//! Children launched and observed on the threads a Manager shares: a
//! child's result reaches its parent when the child records it, and no
//! fence, failed launch, slow parent, or panic holds other children back.
use super::*;
use crate::background::{BackgroundConfig, RolePolicy};
use crate::delegation::faults;

/// What the fake computer tool observed: the posts it landed, whether the
/// interrupt reached it mid-flight, and the cleanup releases it ran. the
/// counters pin the cleanup itself, not merely that the turn ended.
#[derive(Default)]
struct ChordRecorder {
    posts: std::sync::atomic::AtomicUsize,
    blocked: std::sync::atomic::AtomicBool,
    saw_cancel: std::sync::atomic::AtomicBool,
    releases: std::sync::atomic::AtomicUsize,
    /// release kinds in the order the cleanup ran them.
    release_log: Mutex<Vec<&'static str>>,
}

/// The child's computer tool: it posts a chord's held keys, parks mid-flight
/// until the turn's cancel lands, then runs the cleanup releases. the ledger
/// semantics the real `sequence.rs` guarantees are mirrored here so the
/// parent-stop path is observed end to end.
struct ChordTool(Arc<ChordRecorder>);
impl ev_tools::ToolExtension for ChordTool {
    fn specs(&self) -> Vec<ev_protocol::model::ToolSpec> {
        vec![ev_protocol::model::ToolSpec {
            // a distinct name: the runtime registers the real computer tool
            // before config factories, and find_map dispatch would never
            // reach this fake if it shared the name.
            name: "held-input".into(),
            description: "fake held-input tool that mirrors the ledger".into(),
            parameters: json!({"type":"object"}).into(),
        }]
    }
    fn effect(
        &self,
        _call: &ev_protocol::model::ToolCall,
    ) -> Option<ev_tools::Result<Option<String>>> {
        Some(Ok(None))
    }
    fn execute(
        &self,
        call: &ev_protocol::model::ToolCall,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> Option<ev_tools::ToolResult> {
        if call.name != "held-input" {
            return None;
        }
        // the fake mirrors the ledger's held-input semantics for both kinds
        // of held state: a two-key chord and a pointer button pressed without
        // its up. three posts land, the call parks mid-flight until the
        // interrupt arrives, and the cleanup releases everything in reverse
        // order: the button first, then the chord's keys.
        self.0.posts.fetch_add(3, Ordering::AcqRel);
        self.0.blocked.store(true, Ordering::Release);
        let limit = Instant::now() + Duration::from_secs(10);
        while !cancelled.load(Ordering::Acquire) {
            assert!(
                Instant::now() < limit,
                "the held input was never interrupted; the parent's stop did not reach the child"
            );
            thread::sleep(Duration::from_millis(2));
        }
        self.0.saw_cancel.store(true, Ordering::Release);
        for release in ["button_up", "key_up:shift", "key_up:cmd"] {
            lock(&self.0.release_log).push(release);
            self.0.releases.fetch_add(1, Ordering::AcqRel);
        }
        Some(ev_tools::ToolResult::text("held state uncertain"))
    }
    fn close(&self) {}
}

/// Parents named `parent:MODEL:N` ask for N subagents of MODEL, then
/// answer; a child of model `gate:NAME` answers once that gate opens, any
/// other child at once.
#[derive(Clone, Default)]
struct Fanout {
    gates: Arc<Mutex<HashMap<String, bool>>>,
    started: Arc<std::sync::atomic::AtomicUsize>,
    /// present only for the stop test: the recorder the fake chord tool uses.
    chord: Option<Arc<ChordRecorder>>,
}
impl Fanout {
    fn open(&self, gate: &str) {
        lock(&self.gates).insert(gate.into(), true);
    }
}
impl RuntimeFactory for Fanout {
    fn provider(&self, settings: &Settings) -> std::result::Result<Box<dyn Provider>, Error> {
        Ok(Box::new(FanoutTurn {
            model: settings.model.clone(),
            fanout: self.clone(),
        }))
    }
}
struct FanoutTurn {
    model: String,
    fanout: Fanout,
}
impl Provider for FanoutTurn {
    fn model(&self) -> &'static str {
        "fanout"
    }
    #[expect(
        clippy::too_many_lines,
        reason = "the fanout and stopper scenarios share one provider"
    )]
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        _progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<Response, Error> {
        let reply = |text: &str, tool_calls| Response {
            message: Message {
                role: "assistant".into(),
                text: text.into(),
                tool_calls,
                ..Message::default()
            },
            ..Response::default()
        };
        if let Some(rest) = self.model.strip_prefix("parent:") {
            if request.messages.iter().any(|m| !m.tool_calls.is_empty()) {
                if rest == "gate:plan-child:1" {
                    while !lock(&self.fanout.gates)
                        .get("plan-parent")
                        .copied()
                        .unwrap_or(false)
                    {
                        if cancel.load(Ordering::Acquire) {
                            return Ok(reply("cancelled", Vec::new()));
                        }
                        thread::sleep(Duration::from_millis(2));
                    }
                }
                return Ok(reply("parent done", Vec::new()));
            }
            let (model, count) = rest.rsplit_once(':').unwrap();
            let calls = (0..count.parse::<usize>().unwrap())
                .map(|n| ToolCall {
                    id: format!("call_{n}"),
                    name: "subagent".into(),
                    arguments: json!({"task": format!("part {n}"), "provider": "test", "model": model}),
                })
                .collect();
            return Ok(reply("", calls));
        }
        if let Some(rest) = self.model.strip_prefix("stopper:") {
            // the parent launches one child that holds a chord and a pointer
            // button, then stops it once the child's call parks mid-flight:
            // at once, since held input must not wait out a stop's grace.
            let child = request
                .messages
                .iter()
                .rev()
                .find_map(|m| {
                    m.text
                        .strip_prefix("subagent ")
                        .and_then(|rest| rest.split_once(':'))
                        .map(|(child, _)| child.to_string())
                        .or_else(|| {
                            m.text
                                .strip_prefix("Subagent ")
                                .and_then(|rest| rest.split_once(' '))
                                .map(|(child, _)| child.to_string())
                        })
                })
                .unwrap_or_default();
            if !child.is_empty() {
                // the stop already ran once the delegation result reports
                // interrupted; otherwise wait for the child's call to park,
                // then stop it.
                let interrupted = request
                    .messages
                    .iter()
                    .any(|m| m.text.contains("status interrupted"));
                if interrupted {
                    return Ok(reply("parent done", Vec::new()));
                }
                let recorder = self
                    .fanout
                    .chord
                    .as_ref()
                    .expect("stopper parent needs a chord recorder")
                    .clone();
                let limit = Instant::now() + Duration::from_secs(10);
                while !recorder.blocked.load(Ordering::Acquire) {
                    assert!(
                        Instant::now() < limit,
                        "the child's held input never parked mid-flight"
                    );
                    thread::sleep(Duration::from_millis(2));
                }
                return Ok(reply(
                    "",
                    vec![ToolCall {
                        id: "stop".into(),
                        name: "subagent".into(),
                        arguments: json!({"action": "stop", "session": child, "now": true}),
                    }],
                ));
            }
            return Ok(reply(
                "",
                vec![ToolCall {
                    id: "call_0".into(),
                    name: "subagent".into(),
                    arguments: json!({"task": "chord", "provider": "test", "model": rest}),
                }],
            ));
        }
        if self.model == "chord" {
            if request.messages.iter().any(|m| m.role == "tool") {
                return Ok(reply("child done", Vec::new()));
            }
            return Ok(reply(
                "",
                vec![ToolCall {
                    id: "chord".into(),
                    name: "held-input".into(),
                    arguments: json!({"action": "press", "key": "cmd+shift", "hold_button": true}),
                }],
            ));
        }
        self.fanout.started.fetch_add(1, Ordering::AcqRel);
        if let Some(gate) = self.model.strip_prefix("gate:") {
            while !lock(&self.fanout.gates).get(gate).copied().unwrap_or(false) {
                if cancel.load(Ordering::Acquire) {
                    return Err(Error::Cancelled);
                }
                thread::sleep(Duration::from_millis(2));
            }
        }
        Ok(reply("child result", Vec::new()))
    }
}

struct Fixture {
    root: PathBuf,
    manager: Manager,
    fanout: Fanout,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ev-followers-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let fanout = Fanout::default();
        Self {
            manager: Self::open(&root, &fanout),
            root,
            fanout,
        }
    }
    /// A fixture whose manager wires the fake chord tool into its sessions;
    /// returns the recorder the parent and the test share.
    fn new_with_chord() -> (Self, Arc<ChordRecorder>) {
        let root = std::env::temp_dir().join(format!("ev-followers-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let recorder = Arc::new(ChordRecorder::default());
        let fanout = Fanout {
            chord: Some(recorder.clone()),
            ..Fanout::default()
        };
        (
            Self {
                manager: Self::open(&root, &fanout),
                root,
                fanout,
            },
            recorder,
        )
    }
    fn open(root: &Path, fanout: &Fanout) -> Manager {
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(fanout.clone()));
        let chord = fanout.chord.clone();
        config.tool_extensions = Some(Arc::new(move |_| match &chord {
            Some(recorder) => {
                vec![Arc::new(ChordTool(recorder.clone())) as Arc<dyn ev_tools::ToolExtension>]
            }
            None => Vec::new(),
        }));
        Manager::open(config).unwrap()
    }
    /// A parent that delegates `count` children of `model`.
    fn parent(&self, model: &str, count: usize) -> Arc<Session> {
        let session = self.idle_parent(model, count);
        session.submit("client", input("fan out")).unwrap();
        session
    }
    /// A parent that launches one `model` child, then stops it once the
    /// child's call parks mid-flight.
    fn stopper_parent(&self, model: &str) -> Arc<Session> {
        self.manager
            .create(
                &new_id(),
                self.root.to_str().unwrap(),
                vec![],
                Settings {
                    provider: "test".into(),
                    model: format!("stopper:{model}"),
                    ..Settings::default()
                },
                None,
            )
            .unwrap()
    }
    /// A parent that delegates once it gets its input.
    fn idle_parent(&self, model: &str, count: usize) -> Arc<Session> {
        self.manager
            .create(
                &new_id(),
                self.root.to_str().unwrap(),
                vec![],
                Settings {
                    provider: "test".into(),
                    model: format!("parent:{model}:{count}"),
                    ..Settings::default()
                },
                None,
            )
            .unwrap()
    }
    fn close(self) {
        self.manager.shutdown().unwrap();
        fs::remove_dir_all(self.root).unwrap();
    }
}
fn child(parent: &Session, n: usize) -> String {
    ev_protocol::child_id(text(&parent.info(), "id"), &format!("call_{n}"))
}
fn until(limit: Duration, what: &str, mut done: impl FnMut() -> bool) {
    let until = Instant::now() + limit;
    while !done() {
        assert!(Instant::now() < until, "timed out: {what}");
        thread::sleep(Duration::from_millis(2));
    }
}
/// When the parent recorded `child`'s delegation with `status`.
fn recorded(parent: &Session, child: &str, status: &str) -> Option<Instant> {
    parent
        .events()
        .iter()
        .any(|e| {
            text(e, "type") == "delegation"
                && text(&e["delegation"], "child") == child
                && text(&e["delegation"], "status") == status
        })
        .then(Instant::now)
}
fn delivered(parent: &Session) -> usize {
    lock(&parent.inner)
        .state
        .view
        .delegations()
        .iter()
        .filter(|d| d.delivered)
        .count()
}
fn time(record: &Value) -> chrono::DateTime<chrono::FixedOffset> {
    chrono::DateTime::parse_from_rfc3339(text(record, "time")).unwrap()
}
/// How long each child's result took to reach its parent's journal after
/// the child's turn ended.
fn delays(manager: &Manager, parents: &[Arc<Session>]) -> Vec<Duration> {
    let mut delays = Vec::new();
    for parent in parents {
        for event in parent.events() {
            let update = &event["delegation"];
            if text(&event, "type") != "delegation" || text(update, "status") != "done" {
                continue;
            }
            let child = manager.get(text(update, "child")).unwrap();
            let ended = child
                .events()
                .into_iter()
                .rfind(|e| text(e, "type") == "turn.end")
                .unwrap();
            delays.push((time(&event) - time(&ended)).to_std().unwrap_or_default());
        }
    }
    delays.sort();
    delays
}

#[test]
fn pending_plan_applies_to_the_next_child_or_queue_turn() {
    for queued in [false, true] {
        let f = Fixture::new();
        let parent = f.parent("gate:plan-child", 1);
        until(Duration::from_secs(10), "child started", || {
            f.fanout.started.load(Ordering::Acquire) == 1
        });
        if queued {
            let mut next = input("next queued prompt");
            next.mode = "queue".into();
            parent.submit("client", next).unwrap();
        }
        parent.planning("client", true).unwrap();
        assert_eq!(lock(&parent.inner).state.view.planning_pending, Some(true));
        assert!(!lock(&parent.inner).state.view.planning_enabled());
        f.fanout.open("plan-parent");
        if !queued {
            until(Duration::from_secs(10), "parent turned idle", || {
                lock(&parent.inner).state.turn.is_none()
            });
            assert_eq!(
                parent
                    .events()
                    .iter()
                    .filter(|event| event["type"] == "turn.start")
                    .count(),
                1
            );
            f.fanout.open("plan-child");
        }
        until(
            Duration::from_secs(10),
            "next turn received Plan guidance",
            || {
                parent
                    .events()
                    .iter()
                    .any(|event| event["message"]["planning"] == true)
            },
        );
        let events = parent.events();
        let end = events
            .iter()
            .position(|event| event["type"] == "turn.end")
            .unwrap();
        assert!(
            events[..end]
                .iter()
                .all(|event| event["message"]["planning"] != true)
        );
        let next = events[end + 1..]
            .iter()
            .position(|event| event["type"] == "turn.start")
            .unwrap()
            + end
            + 1;
        let selected = events[next..]
            .iter()
            .find(|event| event["message"]["planning"] == true)
            .unwrap();
        assert!(text(&selected["message"], "text").contains("Plan mode"));
        assert!(events[next..].iter().any(|event| if queued {
            event["message"]["text"] == "next queued prompt"
        } else {
            event["message"]["delegation"] == child(&parent, 0)
        }));
        f.fanout.open("plan-child");
        f.close();
    }
}

#[test]
fn many_children_deliver_soon_after_they_finish() {
    let f = Fixture::new();
    let children = 20;
    let parents: Vec<_> = (0..3).map(|_| f.parent("gate:many", children)).collect();
    let total = parents.len() * children;
    until(Duration::from_secs(30), "children start", || {
        f.fanout.started.load(Ordering::Acquire) >= total
    });
    until(Duration::from_secs(10), "children followed", || {
        f.manager.followers.census().2 == total
    });
    f.fanout.open("many");
    until(Duration::from_secs(30), "results delivered", || {
        parents.iter().all(|p| delivered(p) == children)
    });
    let delays = delays(&f.manager, &parents);
    assert_eq!(delays.len(), total);
    // well under the one-second sweep: each child's own record woke it.
    let median = delays[delays.len() / 2];
    assert!(median < Duration::from_millis(300), "{median:?} {delays:?}");
    assert_eq!(f.manager.followers.census().2, 0);
    f.close();
}

#[test]
fn a_child_that_finishes_before_it_is_followed_delivers_without_the_sweep() {
    let f = Fixture::new();
    let parents: Vec<_> = (0..4).map(|_| f.parent("quick", 3)).collect();
    until(Duration::from_secs(10), "results delivered", || {
        parents.iter().all(|p| delivered(p) == 3)
    });
    let delays = delays(&f.manager, &parents);
    assert_eq!(delays.len(), 12);
    assert!(
        delays.last().unwrap() < &Duration::from_millis(600),
        "{delays:?}"
    );
    f.close();
}

#[test]
fn an_idle_parent_delivers_a_recorded_child_result_on_reload() {
    let f = Fixture::new();
    let parent = f.parent("gate:reload", 1);
    let id = text(&parent.info(), "id").to_owned();
    let child = child(&parent, 0);
    until(
        Duration::from_secs(10),
        "parent idle with a running child",
        || {
            recorded(&parent, &child, "running").is_some()
                && text(&parent.info(), "status") == "idle"
        },
    );
    f.fanout.open("reload");
    until(Duration::from_secs(10), "child result recorded", || {
        recorded(&parent, &child, "done").is_some()
    });
    until(Duration::from_secs(10), "live delivery recorded", || {
        delivered(&parent) == 1
    });
    f.manager.shutdown().unwrap();
    drop(parent);

    // keep the journal through the result, but not the ensuing delivery turn.
    let path = f.manager.path(&id);
    let journal = fs::read_to_string(&path).unwrap();
    let mut end = 0;
    for line in journal.split_inclusive('\n') {
        end += line.len();
        let event: Value = serde_json::from_str(line).unwrap();
        if text(&event["delegation"], "child") == child
            && text(&event["delegation"], "status") == "done"
        {
            break;
        }
    }
    assert!(end < journal.len(), "expected a journal suffix to discard");
    fs::write(path, &journal.as_bytes()[..end]).unwrap();

    let manager = Fixture::open(&f.root, &f.fanout);
    let reloaded = manager.get(&id).unwrap();
    let deliveries = || {
        reloaded
            .events()
            .iter()
            .filter(|event| text(&event["message"], "delegation") == child)
            .count()
    };
    assert_eq!(deliveries(), 1, "active load must open the delivery turn");
    manager.shutdown().unwrap();
    assert_eq!(deliveries(), 1);
    f.close();
}

#[test]
fn a_follower_panic_records_an_error_and_the_parent_settles() {
    let f = Fixture::new();
    let parent = f.idle_parent("gate:panic", 1);
    let id = child(&parent, 0);
    // set before the child is followed: an observation already under way
    // could otherwise see the child finish.
    faults::panic_on(&id);
    parent.submit("client", input("fan out")).unwrap();
    until(Duration::from_secs(10), "error recorded", || {
        recorded(&parent, &id, "error").is_some()
    });
    f.fanout.open("panic");
    let error = parent
        .events()
        .into_iter()
        .rfind(|e| text(&e["delegation"], "status") == "error")
        .unwrap();
    assert!(
        text(&error["delegation"], "text").contains("follower panicked"),
        "{error}"
    );
    until(Duration::from_secs(10), "parent settles", || {
        delivered(&parent) == 1 && text(&parent.info(), "status") == "idle"
    });
    assert_eq!(f.manager.followers.census().2, 0);
    f.close();
}

#[test]
fn a_fence_with_launches_queued_does_not_stall_other_results() {
    let f = Fixture::new();
    let waiting = f.parent("gate:fenced-other", 1);
    let id = child(&waiting, 0);
    until(Duration::from_secs(10), "child followed", || {
        recorded(&waiting, &id, "running").is_some()
    });
    // three parents' launches wait behind the fence, more than the threads.
    let blocked: Vec<_> = (0..3).map(|_| f.idle_parent("gate:fenced", 20)).collect();
    let fence = f.manager.operations.fence();
    for parent in &blocked {
        parent.submit("client", input("fan out")).unwrap();
    }
    until(Duration::from_secs(10), "launches queued", || {
        blocked
            .iter()
            .all(|p| lock(&p.inner).state.view.delegations().len() == 20)
    });
    thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    f.fanout.open("fenced-other");
    until(Duration::from_millis(500), "result past the fence", || {
        recorded(&waiting, &id, "done").is_some()
    });
    assert!(start.elapsed() < Duration::from_millis(500));
    drop(fence);
    f.fanout.open("fenced");
    until(Duration::from_secs(30), "fenced results", || {
        blocked.iter().all(|p| delivered(p) == 20)
    });
    f.close();
}

#[test]
fn launches_short_of_a_resource_retry_while_others_are_observed() {
    let f = Fixture::new();
    let observed = f.parent("gate:retry-other", 1);
    let other = child(&observed, 0);
    until(Duration::from_secs(10), "child followed", || {
        recorded(&observed, &other, "running").is_some()
    });
    let retried = f
        .manager
        .create(
            &new_id(),
            f.root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "parent:quick:4".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    for n in 0..4 {
        faults::unavailable(&child(&retried, n), 2);
    }
    retried.submit("client", input("fan out")).unwrap();
    thread::sleep(Duration::from_millis(50));
    // the retries wait on a timer, not on a thread each.
    let start = Instant::now();
    f.fanout.open("retry-other");
    until(Duration::from_millis(500), "other result", || {
        recorded(&observed, &other, "done").is_some()
    });
    assert!(start.elapsed() < Duration::from_millis(500));
    until(Duration::from_secs(10), "retried results", || {
        delivered(&retried) == 4
    });
    assert!(
        !retried
            .events()
            .iter()
            .any(|e| text(&e["delegation"], "status") == "error")
    );
    f.close();
}

#[test]
fn a_burst_after_an_idle_exit_spreads_over_threads() {
    let f = Fixture::new();
    f.manager.followers.set_idle(Duration::from_millis(50));
    let first = f.parent("quick", 2);
    until(Duration::from_secs(10), "first results", || {
        delivered(&first) == 2
    });
    until(Duration::from_secs(5), "threads exit", || {
        f.manager.followers.census().1 == 0
    });
    f.manager.followers.reset_peak();
    // launches held behind a fence each keep a thread.
    let burst = f.idle_parent("quick", 20);
    let fence = f.manager.operations.fence();
    burst.submit("client", input("fan out")).unwrap();
    until(Duration::from_secs(10), "burst spreads", || {
        f.manager.followers.census().0 >= crate::operations::WORKERS
    });
    assert!(f.manager.followers.census().1 <= crate::delegation::FOLLOW_WORKERS);
    drop(fence);
    until(Duration::from_secs(10), "burst results", || {
        delivered(&burst) == 20
    });
    f.close();
}

#[test]
fn a_parent_slow_to_lock_does_not_hold_back_another_parents_results() {
    let f = Fixture::new();
    let slow = f.parent("gate:slow", 1);
    let fast = f.parent("gate:fast", 1);
    let (slow_child, fast_child) = (child(&slow, 0), child(&fast, 0));
    until(Duration::from_secs(10), "children followed", || {
        recorded(&slow, &slow_child, "running").is_some()
            && recorded(&fast, &fast_child, "running").is_some()
    });
    let held = lock(&slow.inner);
    f.fanout.open("slow");
    thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    f.fanout.open("fast");
    until(Duration::from_millis(500), "fast result", || {
        recorded(&fast, &fast_child, "done").is_some()
    });
    assert!(start.elapsed() < Duration::from_millis(500));
    drop(held);
    until(Duration::from_secs(10), "slow result", || {
        recorded(&slow, &slow_child, "done").is_some()
    });
    f.close();
}

#[test]
fn shutdown_stops_every_thread_and_writes_nothing_after() {
    let f = Fixture::new();
    let parent = f.parent("gate:shutdown", 20);
    until(Duration::from_secs(10), "children start", || {
        f.fanout.started.load(Ordering::Acquire) > 0
    });
    f.manager.shutdown().unwrap();
    assert_eq!(f.manager.followers.census().1, 0);
    let sizes = || {
        let mut sizes: Vec<_> = fs::read_dir(f.root.join("sessions"))
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                (e.file_name(), e.metadata().unwrap().len())
            })
            .collect();
        sizes.sort();
        sizes
    };
    let before = sizes();
    f.fanout.open("shutdown");
    thread::sleep(Duration::from_millis(300));
    assert_eq!(sizes(), before);
    // no delegation ended for the shutdown: they resume on the next load.
    assert!(
        !parent
            .events()
            .iter()
            .any(|e| text(e, "type") == "delegation" && text(&e["delegation"], "status") == "error")
    );
    fs::remove_dir_all(&f.root).unwrap();
}

#[test]
fn launches_pending_at_shutdown_finish_after_a_reopen() {
    let f = Fixture::new();
    let parent = f.idle_parent("quick", 5);
    let fence = f.manager.operations.fence();
    parent.submit("client", input("fan out")).unwrap();
    let id = text(&parent.info(), "id").to_owned();
    until(Duration::from_secs(10), "launches queued", || {
        lock(&parent.inner).state.view.delegations().len() == 5
    });
    drop(parent);
    let manager = f.manager.clone();
    let shutdown = thread::spawn(move || manager.shutdown());
    thread::sleep(Duration::from_millis(100));
    drop(fence);
    shutdown.join().unwrap().unwrap();
    let reopened = Fixture::open(&f.root, &f.fanout);
    let parent = reopened.get(&id).unwrap();
    until(Duration::from_secs(10), "results after reopen", || {
        delivered(&parent) == 5
    });
    reopened.shutdown().unwrap();
    fs::remove_dir_all(&f.root).unwrap();
}

#[test]
fn following_again_delivers_each_result_once() {
    let f = Fixture::new();
    let parent = f.parent("gate:again", 1);
    let id = child(&parent, 0);
    until(Duration::from_secs(10), "child followed", || {
        recorded(&parent, &id, "running").is_some()
    });
    parent.resume_delegations();
    parent.resume_delegations();
    thread::sleep(Duration::from_millis(100));
    f.fanout.open("again");
    until(Duration::from_secs(10), "result delivered", || {
        delivered(&parent) == 1
    });
    thread::sleep(Duration::from_millis(1200));
    let events = parent.events();
    let done = events
        .iter()
        .filter(|e| text(e, "type") == "delegation" && text(&e["delegation"], "status") == "done")
        .count();
    let messages = events
        .iter()
        .filter(|e| text(&e["message"], "delegation") == id)
        .count();
    assert_eq!((done, messages), (1, 1));
    f.close();
}

/// A child of `parent` bound to its call `call_0`, as a launch makes it.
/// The session a launch of `parent`'s call `n` would load, bound to
/// `call`.
fn child_of_call(
    manager: &Manager,
    root: &Path,
    parent: &Session,
    n: usize,
    call: &str,
) -> Arc<Session> {
    let parent_id = text(&parent.info(), "id").to_owned();
    manager
        .create(
            &ev_protocol::child_id(&parent_id, &format!("call_{n}")),
            root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                model: "quick".into(),
                ..Settings::default()
            },
            Some(Parent {
                session: parent_id,
                machine: String::new(),
                call: call.into(),
            }),
        )
        .unwrap()
}

#[test]
fn a_relaunch_after_a_restart_does_not_duplicate_the_child() {
    let f = Fixture::new();
    let parent = f.parent("gate:relaunch", 1);
    let (parent_id, id) = (text(&parent.info(), "id").to_owned(), child(&parent, 0));
    // the parent's own turn must be over before the shutdown: one that the
    // shutdown interrupts pauses the delegation, and the result that the
    // child reports after the reopen is then recorded but never delivered.
    until(Duration::from_secs(10), "child followed", || {
        recorded(&parent, &id, "running").is_some() && text(&parent.info(), "status") == "idle"
    });
    drop(parent);
    f.manager.shutdown().unwrap();
    f.fanout.open("relaunch");
    let reopened = Fixture::open(&f.root, &f.fanout);
    let parent = reopened.get(&parent_id).unwrap();
    until(Duration::from_secs(10), "result after reopen", || {
        delivered(&parent) == 1
    });
    let records = reopened.raw_events(&id).unwrap();
    let count = |kind: &str, matches: &dyn Fn(&Value) -> bool| {
        records
            .iter()
            .filter(|e| text(e, "type") == kind && matches(e))
            .count()
    };
    assert_eq!(count("session", &|_| true), 1);
    assert_eq!(
        count("input", &|e| text(&e["input"], "text") == "part 0"),
        1,
        "the task was submitted again"
    );
    reopened.shutdown().unwrap();
    fs::remove_dir_all(&f.root).unwrap();
}

#[test]
fn a_child_bound_to_another_call_is_a_conflict() {
    let f = Fixture::new();
    let parent = f.idle_parent("quick", 2);
    let parent_id = text(&parent.info(), "id").to_owned();
    // one on disk only, one loaded when the parent launches it.
    child_of_call(&f.manager, &f.root, &parent, 0, "call_other");
    drop(parent);
    f.manager.shutdown().unwrap();
    let reopened = Fixture::open(&f.root, &f.fanout);
    let parent = reopened.get(&parent_id).unwrap();
    child_of_call(&reopened, &f.root, &parent, 1, "call_other");
    parent.submit("client", input("fan out")).unwrap();
    for n in 0..2 {
        let id = child(&parent, n);
        until(Duration::from_secs(10), "conflict recorded", || {
            recorded(&parent, &id, "error").is_some()
        });
        let error = parent
            .events()
            .into_iter()
            .rfind(|e| text(&e["delegation"], "child") == id)
            .unwrap();
        assert!(
            text(&error["delegation"], "text").contains("belongs to another parent"),
            "{error}"
        );
    }
    reopened.shutdown().unwrap();
    fs::remove_dir_all(&f.root).unwrap();
}

/// Syncs of `session`'s journal so far.
fn syncs(session: &Session) -> usize {
    lock(&session.inner).journal.syncs
}

#[test]
fn children_observed_together_record_their_results_in_one_write() {
    let f = Fixture::new();
    let parent = f.parent("gate:together", 5);
    let parent_id = text(&parent.info(), "id").to_owned();
    let children: Vec<_> = (0..5).map(|n| child(&parent, n)).collect();
    until(Duration::from_secs(10), "children running", || {
        children
            .iter()
            .all(|id| recorded(&parent, id, "running").is_some())
            && text(&parent.info(), "status") == "idle"
    });
    until(Duration::from_secs(5), "observation held", || {
        f.manager.followers.hold(&parent_id)
    });
    f.fanout.open("together");
    until(Duration::from_secs(10), "children finish", || {
        children.iter().all(|id| {
            let child = f.manager.get(id).unwrap();
            text(&child.info(), "status") == "idle"
        })
    });
    let before = syncs(&parent);
    f.manager.followers.release(&parent_id);
    until(Duration::from_secs(10), "results delivered", || {
        delivered(&parent) == 5 && text(&parent.info(), "status") == "idle"
    });
    // the five results in one write, then the turn that delivers them:
    // its opening, answer, and end, the prompt being unchanged. One write
    // per result made 12.
    assert_eq!(syncs(&parent) - before, 4);
    f.close();
}

#[test]
fn results_whose_write_failed_stay_followed_until_they_are_delivered() {
    let f = Fixture::new();
    let parent = f.parent("gate:failed-write", 3);
    let parent_id = text(&parent.info(), "id").to_owned();
    let children: Vec<_> = (0..3).map(|n| child(&parent, n)).collect();
    until(Duration::from_secs(10), "children running", || {
        children
            .iter()
            .all(|id| recorded(&parent, id, "running").is_some())
            && text(&parent.info(), "status") == "idle"
    });
    until(Duration::from_secs(5), "observation held", || {
        f.manager.followers.hold(&parent_id)
    });
    f.fanout.open("failed-write");
    until(Duration::from_secs(10), "children finish", || {
        children.iter().all(|id| {
            let child = f.manager.get(id).unwrap();
            text(&child.info(), "status") == "idle"
        })
    });
    lock(&parent.inner).journal.fail_next_sync();
    f.manager.followers.release(&parent_id);
    until(Duration::from_secs(10), "the write fails", || {
        lock(&parent.inner).broken.is_some()
    });
    // observed again while broken, and still followed.
    thread::sleep(Duration::from_millis(1200));
    assert_eq!(f.manager.followers.census().2, 3);
    assert_eq!(delivered(&parent), 0);
    {
        let mut owner = lock(&parent.inner);
        parent.repair_storage(&mut owner).unwrap();
    }
    until(Duration::from_secs(10), "results delivered", || {
        delivered(&parent) == 3 && f.manager.followers.census().2 == 0
    });
    let done = parent
        .events()
        .iter()
        .filter(|e| text(e, "type") == "delegation" && text(&e["delegation"], "status") == "done")
        .count();
    assert_eq!(done, 3);
    f.close();
}

/// Leave `parent`'s journal room for two more updates of `status`, not a
/// third, as a nearly full log would.
fn room_for_two(parent: &Session, child: &str, status: &str, body: &str) {
    let mut owner = lock(&parent.inner);
    let update = json!({"action":"update","child":child,"status":status,"text":body});
    let event =
        json!({"seq":owner.state.last_seq+1,"time":now(),"type":"delegation","delegation":update});
    let length = crate::journal::encode(&event).unwrap().len() as u64;
    // two bytes for a longer seq; nothing else fits after the two.
    owner.journal.limit = Some(owner.journal.size + 2 * length + 2);
}
/// How many times `parent` recorded `child`'s delegation with `status`.
fn recorded_times(parent: &Session, child: &str, status: &str) -> usize {
    parent
        .events()
        .iter()
        .filter(|e| {
            text(e, "type") == "delegation"
                && text(&e["delegation"], "child") == child
                && text(&e["delegation"], "status") == status
        })
        .count()
}
/// The one child of `children` whose `status` update was refused, once
/// the other two are recorded.
fn refused_one(parent: &Session, children: &[String], status: &str) -> String {
    until(Duration::from_secs(10), "two updates recorded", || {
        children
            .iter()
            .filter(|id| recorded_times(parent, id, status) == 1)
            .count()
            == 2
    });
    children
        .iter()
        .find(|id| recorded_times(parent, id, status) == 0)
        .unwrap()
        .clone()
}

#[test]
fn updates_refused_for_size_stay_followed_until_they_are_recorded() {
    let f = Fixture::new();
    let parent = f.idle_parent("gate:refused", 3);
    let parent_id = text(&parent.info(), "id").to_owned();
    let children: Vec<_> = (0..3).map(|n| child(&parent, n)).collect();
    // the children launch while their first observation is held.
    assert!(f.manager.followers.hold(&parent_id));
    parent.submit("client", input("fan out")).unwrap();
    until(Duration::from_secs(10), "children at the gate", || {
        f.fanout.started.load(Ordering::Acquire) == 3
            && f.manager.followers.census().2 == 3
            && text(&parent.info(), "status") == "idle"
    });
    room_for_two(&parent, &children[0], "running", "");
    f.manager.followers.release(&parent_id);
    let refused = refused_one(&parent, &children, "running");
    // swept again while still refused, and still followed.
    thread::sleep(Duration::from_millis(1200));
    assert_eq!(recorded_times(&parent, &refused, "running"), 0);
    assert_eq!(f.manager.followers.census().2, 3);
    lock(&parent.inner).journal.limit = None;
    until(Duration::from_secs(5), "the refused child running", || {
        recorded_times(&parent, &refused, "running") == 1
    });
    until(Duration::from_secs(5), "observation held", || {
        f.manager.followers.hold(&parent_id)
    });
    f.fanout.open("refused");
    until(Duration::from_secs(10), "children finish", || {
        children.iter().all(|id| {
            let child = f.manager.get(id).unwrap();
            text(&child.info(), "status") == "idle"
        })
    });
    room_for_two(&parent, &children[0], "done", "child result");
    f.manager.followers.release(&parent_id);
    let refused = refused_one(&parent, &children, "done");
    thread::sleep(Duration::from_millis(1200));
    assert_eq!(recorded_times(&parent, &refused, "done"), 0);
    assert_eq!(f.manager.followers.census().2, 1);
    lock(&parent.inner).journal.limit = None;
    until(Duration::from_secs(10), "results delivered", || {
        delivered(&parent) == 3 && f.manager.followers.census().2 == 0
    });
    for id in &children {
        assert_eq!(recorded_times(&parent, id, "running"), 1, "{id} running");
        assert_eq!(recorded_times(&parent, id, "done"), 1, "{id} done");
    }
    f.close();
}

/// A parent's stop of a child parked mid-call must set the child's turn
/// cancel and drive the cleanup releases, not merely end the turn: the
/// child holds a two-key chord and a pointer button (down without its up),
/// and the fake tool counts the releases the cleanup ran.
#[test]
fn parent_stop_releases_a_childs_held_input_mid_flight() {
    let (f, recorder) = Fixture::new_with_chord();
    let parent = f.stopper_parent("chord");
    parent
        .submit("client", input("stop the chord child"))
        .unwrap();

    until(Duration::from_secs(30), "the child's cleanup ran", || {
        recorder.releases.load(Ordering::Acquire) == 3
    });
    assert_eq!(recorder.posts.load(Ordering::Acquire), 3);
    assert!(recorder.saw_cancel.load(Ordering::Acquire));
    assert_eq!(
        *lock(&recorder.release_log),
        vec!["button_up", "key_up:shift", "key_up:cmd"]
    );

    // the child's turn ended and the parent settled; the recorder's
    // counters, not the turn end, are the evidence the contract asks for.
    let child = parent
        .events()
        .iter()
        .filter(|e| text(e, "type") == "delegation")
        .map(|e| text(&e["delegation"], "child").to_string())
        .next()
        .unwrap();
    let child_session = f.manager.get(&child).unwrap();
    until(Duration::from_secs(30), "the child's turn ended", || {
        child_session
            .events()
            .iter()
            .any(|e| text(e, "type") == "turn.end")
    });
    until(Duration::from_secs(10), "the parent settled", || {
        parent
            .events()
            .iter()
            .any(|e| text(e, "type") == "turn.end")
    });
    f.close();
}

#[test]
fn ending_an_abandoned_turn_starts_none_of_its_subagents() {
    let f = Fixture::new();
    // Keep the parent in its turn even after the tool reply. The fence
    // stops child creation, but does not stop the parent's model.
    let parent = f.idle_parent("gate:plan-child", 1);
    let fence = f.manager.operations.fence();
    parent.submit("client", input("fan out")).unwrap();
    let id = text(&parent.info(), "id").to_owned();
    until(Duration::from_secs(10), "launch queued", || {
        parent
            .events()
            .iter()
            .any(|e| e["message"]["role"] == "tool")
    });
    // The label is current until crash recovery appends turn.end.
    {
        let mut owner = lock(&parent.inner);
        let through = owner.state.view.source_seq();
        parent.append(
            &mut owner,
            "observation",
            "observation",
            json!({"companion":ev_protocol::companion_id(&id),"exchange":"before","base":0,"through":through,
                "label":{"title":"Ready","state":"working"},"milestones":[]}),
            AppendClass::Normal,
        ).unwrap();
    }
    // what a crash leaves: the turn is open and no child exists yet.
    let path = f.manager.path(&id);
    let crashed = fs::read(&path).unwrap();
    drop(parent);
    let manager = f.manager.clone();
    let shutdown = thread::spawn(move || manager.shutdown());
    until(Duration::from_secs(10), "manager stopped", || {
        f.manager.stopped.load(Ordering::Acquire)
    });
    drop(fence);
    shutdown.join().unwrap().unwrap();
    fs::write(&path, crashed).unwrap();
    let reopened = Arc::new(Fixture::open(&f.root, &f.fanout));
    let before = reopened.describe(&id).unwrap();
    assert_eq!(before["status"], "running");
    assert_eq!(before["source_seq"], before["label"]["through"]);
    // Even with no model budget, a due label refresh can load the
    // session and start its queued child before checking the budget.
    let background = Background::with_config(
        reopened.clone(),
        Arc::new(ev_store::routine::Store::new(f.root.join("results"))),
        BackgroundConfig {
            policy: Some(Arc::new(|role| {
                Ok(RolePolicy {
                    enabled: role == "background",
                    budget: 0,
                })
            })),
            ..BackgroundConfig::default()
        },
    );
    for _ in 0..2 {
        background.tick(&AtomicBool::new(false)).unwrap();
        assert!(reopened.loaded(&id).is_none());
    }
    assert_eq!(reopened.describe(&id).unwrap()["status"], "idle");
    assert_eq!(f.fanout.started.load(Ordering::Acquire), 0);
    // The child starts once someone opens it, as after a clean stop.
    reopened.get(&id).unwrap();
    until(Duration::from_secs(10), "launches after opening", || {
        f.fanout.started.load(Ordering::Acquire) == 1
    });
    f.fanout.open("plan-child");
    background.shutdown().unwrap();
    reopened.shutdown().unwrap();
    fs::remove_dir_all(&f.root).unwrap();
}

#[test]
fn a_turn_that_still_runs_is_not_abandoned() {
    let f = Fixture::new();
    let parent = f.parent("gate:live", 1);
    let id = child(&parent, 0);
    until(Duration::from_secs(10), "child runs", || {
        f.fanout.started.load(Ordering::Acquire) == 1
    });
    let path = f.manager.path(&id);
    let running = fs::read(&path).unwrap();
    f.manager.recover_unfinished().unwrap();
    // a second owner of the directory cannot take the journal's writer lock.
    let second = Fixture::open(&f.root, &f.fanout);
    assert_eq!(second.describe(&id).unwrap()["status"], "running");
    second.recover_unfinished().unwrap();
    second.shutdown().unwrap();
    assert_eq!(fs::read(&path).unwrap(), running);
    f.fanout.open("live");
    until(Duration::from_secs(10), "result delivered", || {
        delivered(&parent) == 1
    });
    f.close();
}

#[test]
fn a_failed_local_launch_does_not_strand_a_starting_child() {
    let f = Fixture::new();
    let parent = f.idle_parent("gate:unstarted", 1);
    lock(&parent.inner).journal.fail_sync_for("delegation");
    parent.submit("client", input("fan out")).unwrap();
    until(Duration::from_secs(10), "parent stopped", || {
        let owner = lock(&parent.inner);
        owner.broken.is_some() && owner.cancel.is_none()
    });
    f.manager.settle_stopped_work();
    let id = child(&parent, 0);
    assert!(lock(&parent.inner).state.view.delegations()[0].terminal());
    assert!(!f.manager.path(&id).exists());
    assert_eq!(f.fanout.started.load(Ordering::Acquire), 0);
    f.close();
}

#[test]
fn a_child_that_a_failed_write_stopped_still_reports() {
    let f = Fixture::new();
    let parent = f.parent("gate:full", 1);
    let id = child(&parent, 0);
    until(Duration::from_secs(10), "child followed", || {
        recorded(&parent, &id, "running").is_some() && text(&parent.info(), "status") == "idle"
    });
    let stopped = f.manager.get(&id).unwrap();
    // its answer meets a disk that is full for a moment.
    lock(&stopped.inner).journal.fail_next_sync();
    f.fanout.open("full");
    until(Duration::from_secs(10), "child stopped", || {
        let owner = lock(&stopped.inner);
        owner.broken.is_some() && owner.cancel.is_none()
    });
    assert_eq!(stopped.info()["status"], "running");
    // the disk is still full for the first pass.
    lock(&stopped.inner).journal.fail_next_sync();
    f.manager.settle_stopped_work();
    assert_eq!(stopped.info()["status"], "running");
    f.manager.settle_stopped_work();
    assert_eq!(stopped.info()["status"], "idle");
    until(Duration::from_secs(10), "result delivered", || {
        delivered(&parent) == 1
    });
    assert!(recorded(&parent, &id, "error").is_some());
    f.close();
}

#[test]
fn a_parent_stopped_on_a_full_disk_starts_nothing_afterwards() {
    for interrupt in [false, true] {
        parent_stopped_on_a_full_disk(interrupt);
    }
}

fn parent_stopped_on_a_full_disk(interrupt: bool) {
    let f = Fixture::new();
    let parent = f.parent("gate:plan-child", 1);
    let id = child(&parent, 0);
    until(Duration::from_secs(10), "child followed", || {
        recorded(&parent, &id, "running").is_some() && f.fanout.started.load(Ordering::Acquire) == 1
    });
    // the parent's turn goes on beside its child when a write fails.
    let turn = lock(&parent.inner).state.turn.clone().unwrap();
    lock(&parent.inner).journal.fail_next_sync();
    parent
        .set_meta(
            "client",
            serde_json::from_value(json!({"title":"new"})).unwrap(),
        )
        .unwrap_err();
    until(Duration::from_secs(10), "parent stopped", || {
        lock(&parent.inner).cancel.is_none()
    });
    if interrupt {
        // someone stops it while the disk is still full.
        lock(&parent.inner).journal.fail_next_sync();
        parent.interrupt("client", &turn).unwrap_err();
    }
    f.manager.settle_stopped_work();
    let ended = |session: &Session| {
        session
            .events()
            .iter()
            .filter(|e| text(e, "type") == "turn.end")
            .map(|e| text(&e["turn_end"], "status").to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ended(&parent),
        [if interrupt { "interrupted" } else { "error" }]
    );
    // its child still finishes, and its result waits for the next message.
    f.fanout.open("plan-child");
    until(Duration::from_secs(10), "child done", || {
        recorded(&parent, &id, "done").is_some()
    });
    thread::sleep(Duration::from_millis(100));
    assert_eq!((delivered(&parent), ended(&parent).len()), (0, 1));
    f.close();
}
