//! Children launched and observed on the threads a Manager shares: a
//! child's result reaches its parent when the child records it, and no
//! fence, failed launch, slow parent, or panic holds other children back.
use super::*;
use crate::delegation::faults;

/// Parents named `parent:MODEL:N` ask for N subagents of MODEL, then
/// answer; a child of model `gate:NAME` answers once that gate opens, any
/// other child at once.
#[derive(Clone, Default)]
struct Fanout {
    gates: Arc<Mutex<HashMap<String, bool>>>,
    started: Arc<std::sync::atomic::AtomicUsize>,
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
    fn open(root: &Path, fanout: &Fanout) -> Manager {
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(fanout.clone()));
        Manager::open(config).unwrap()
    }
    /// A parent that delegates `count` children of `model`.
    fn parent(&self, model: &str, count: usize) -> Arc<Session> {
        let session = self.idle_parent(model, count);
        session.submit("client", input("fan out")).unwrap();
        session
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
                    permissions: "full-access".into(),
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
        .delegations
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
fn many_children_deliver_soon_after_they_finish() {
    let f = Fixture::new();
    let children = crate::delegation::MAX_ACTIVE_CHILDREN;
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
    let blocked: Vec<_> = (0..3)
        .map(|_| f.idle_parent("gate:fenced", crate::delegation::MAX_ACTIVE_CHILDREN))
        .collect();
    let fence = f.manager.operations.fence();
    for parent in &blocked {
        parent.submit("client", input("fan out")).unwrap();
    }
    until(Duration::from_secs(10), "launches queued", || {
        blocked.iter().all(|p| {
            lock(&p.inner).state.view.delegations.len() == crate::delegation::MAX_ACTIVE_CHILDREN
        })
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
        blocked
            .iter()
            .all(|p| delivered(p) == crate::delegation::MAX_ACTIVE_CHILDREN)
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
                permissions: "full-access".into(),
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
    let burst = f.idle_parent("quick", crate::delegation::MAX_ACTIVE_CHILDREN);
    let fence = f.manager.operations.fence();
    burst.submit("client", input("fan out")).unwrap();
    until(Duration::from_secs(10), "burst spreads", || {
        f.manager.followers.census().0 >= crate::operations::WORKERS
    });
    assert!(f.manager.followers.census().1 <= crate::delegation::FOLLOW_WORKERS);
    drop(fence);
    until(Duration::from_secs(10), "burst results", || {
        delivered(&burst) == crate::delegation::MAX_ACTIVE_CHILDREN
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
    let parent = f.parent("gate:shutdown", crate::delegation::MAX_ACTIVE_CHILDREN);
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
        lock(&parent.inner).state.view.delegations.len() == 5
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
fn bound_child(f: &Fixture, parent: &Session) -> Arc<Session> {
    child_of_call(&f.manager, &f.root, parent, 0, "call_0")
}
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
                permissions: "full-access".into(),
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
fn wait_for_approval(child: &Session, approval: Option<&str>) {
    lock(&child.inner).state.approval =
        approval.map(|id| json!({"id": id, "tool": "write_file", "arguments": {}}));
}

#[test]
fn a_child_approval_is_forwarded_then_withdrawn() {
    let f = Fixture::new();
    let parent = f.idle_parent("quick", 0);
    let child = bound_child(&f, &parent);
    let id = text(&child.info(), "id").to_owned();
    // an approval of another turn than the task's is the child's own.
    wait_for_approval(&child, Some("approve-1"));
    parent.reconcile_child_approval(&child, &id, Some("later"));
    assert!(lock(&parent.inner).state.approval.is_none());
    parent.reconcile_child_approval(&child, &id, None);
    let forwarded = lock(&parent.inner).state.approval.clone().unwrap();
    assert_eq!(
        (text(&forwarded, "id"), text(&forwarded, "delegation")),
        ("approve-1", id.as_str())
    );
    wait_for_approval(&child, None);
    parent.reconcile_child_approval(&child, &id, None);
    assert!(lock(&parent.inner).state.approval.is_none());
    let decision = parent
        .events()
        .into_iter()
        .rfind(|e| text(e, "type") == "decision")
        .unwrap();
    assert_eq!(text(&decision["decision"], "approval"), "approve-1");
    assert_eq!(decision["decision"]["approved"], false);
    f.close();
}

#[test]
fn a_parent_appends_while_a_child_holds_its_lock() {
    let f = Fixture::new();
    let parent = f.idle_parent("quick", 0);
    let child = bound_child(&f, &parent);
    let id = text(&child.info(), "id").to_owned();
    wait_for_approval(&child, Some("approve-1"));
    // the child holds its lock, as it does while it syncs a record.
    let held = lock(&child.inner);
    let observer = thread::spawn({
        let (parent, child, id) = (parent.clone(), child.clone(), id.clone());
        move || parent.reconcile_child_approval(&child, &id, None)
    });
    thread::sleep(Duration::from_millis(50));
    let (sender, appended) = std::sync::mpsc::channel();
    let writer = thread::spawn({
        let parent = parent.clone();
        move || {
            let title = MetaChange {
                title: Some("still writable".into()),
                ..MetaChange::default()
            };
            sender.send(parent.set_meta("client", title)).unwrap();
        }
    });
    let result = appended.recv_timeout(Duration::from_secs(2));
    drop(held);
    observer.join().unwrap();
    writer.join().unwrap();
    result
        .expect("the parent's append waited for the child's lock")
        .unwrap();
    assert_eq!(
        text(lock(&parent.inner).state.approval.as_ref().unwrap(), "id"),
        "approve-1"
    );
    f.close();
}

#[test]
fn a_relaunch_after_a_restart_does_not_duplicate_the_child() {
    let f = Fixture::new();
    let parent = f.parent("gate:relaunch", 1);
    let (parent_id, id) = (text(&parent.info(), "id").to_owned(), child(&parent, 0));
    until(Duration::from_secs(10), "child followed", || {
        recorded(&parent, &id, "running").is_some()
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
    // its opening, prompt, answer, and end. One write per result made 13.
    assert_eq!(syncs(&parent) - before, 5);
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
