//! A stop of a child: the child is asked to end its turn with a report,
//! and is interrupted when the grace passes, when the parent's turn is
//! cancelled, or at once when the stop says `now`.
use super::subagents::{child_of, hold, recorded, release, spawn};
use super::*;
use crate::delegation::STOP_GRACE;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicUsize;

/// A clock a test moves, which counts how often it is read.
struct Clock {
    start: Instant,
    passed: Mutex<Duration>,
    reads: AtomicUsize,
}
impl Clock {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            passed: Mutex::default(),
            reads: AtomicUsize::new(0),
        }
    }
    /// The time, and then one read more: a waiter that sees the read knows
    /// the time it returned was taken before.
    fn now(&self) -> Instant {
        let now = self.start + *lock(&self.passed);
        self.reads.fetch_add(1, Ordering::AcqRel);
        now
    }
    /// Move the clock, and wake the waits of `parent` to read it: under
    /// its lock, so that a wait about to sleep does not miss the wake.
    fn advance(&self, parent: &Session, by: Duration) {
        let _owner = lock(&parent.inner);
        *lock(&self.passed) += by;
        parent.changed.notify_all();
    }
    /// Wait until the clock was read twice more: the first of those reads
    /// did not end the wait that made it.
    fn read_again(&self, parent: &Session) {
        let read = self.reads.load(Ordering::Acquire);
        wait(|| {
            parent.changed.notify_all();
            self.reads.load(Ordering::Acquire) >= read + 2
        });
    }
}
/// What the stop on `handle` returned, once it has. A stop that has not
/// returned in time is cancelled, as the parent's turn would cancel it, so
/// that it returns and the scope can join it, and fails the test.
fn finished<T>(
    handle: thread::ScopedJoinHandle<'_, T>,
    cancel: &AtomicBool,
    parent: &Session,
) -> T {
    let until = Instant::now() + Duration::from_secs(10);
    while !handle.is_finished() {
        if Instant::now() > until {
            cancel.store(true, Ordering::Release);
            {
                let _owner = lock(&parent.inner);
                parent.changed.notify_all();
            }
            let _ = handle.join();
            panic!("the stop did not return within 10 s");
        }
        thread::sleep(Duration::from_millis(5));
    }
    handle.join().unwrap()
}
/// Make the model hold every call until its own release.
fn stepping(fixture: &Fixture, model: &str) {
    let mut scripts = lock(&fixture.router.0);
    let script = scripts.entry(model.into()).or_default();
    script.disable = Some(script.release.clone());
}

/// A parent, idle again, whose child `worker` is held in the first model
/// call of its task.
fn working_child(fixture: &Fixture) -> (Arc<Session>, Arc<Session>) {
    let parent = fixture.session("stopper", &new_id(), None);
    let child = child_of(&parent, "worker");
    hold(&fixture.script("worker"));
    fixture
        .script("stopper")
        .reply(spawn(&fixture.root, &[("worker", "")]));
    parent.submit("client", input("delegate")).unwrap();
    wait(|| fixture.script("worker").requests().len() == 1);
    idle_after_turns(&parent, 1);
    (parent, fixture.manager.get(&child).unwrap())
}
/// The steering input the child was sent, if any: its task is queued.
fn request(child: &Session) -> Option<Value> {
    kinds(child, "input")
        .into_iter()
        .map(|e| e["input"].clone())
        .find(|input| input["mode"] == "steer")
}
fn turn_ends(session: &Session) -> Vec<String> {
    kinds(session, "turn.end")
        .iter()
        .map(|e| text(&e["turn_end"], "status").to_owned())
        .collect()
}
fn status_of(parent: &Session, child: &str) -> String {
    let owner = lock(&parent.inner);
    let delegations = owner.state.view.delegations();
    let delegation = delegations.iter().find(|d| d.child == child).unwrap();
    delegation.status.clone()
}
fn stop(child: &str) -> Value {
    json!({"action":"stop","session":child})
}

#[test]
fn a_stopped_child_ends_its_turn_with_a_report_the_parent_receives() {
    let fixture = Fixture::new();
    let (parent, child) = working_child(&fixture);
    let id = id_of(&child);
    let worker = fixture.script("worker");
    // the call in flight asks for more work; the next one reads the request.
    worker.reply(call("more", "session_self", json!({})));
    let report = "stopped: parsed half the files; the rest are listed in notes.md";
    worker.reply(Message {
        role: "assistant".into(),
        text: report.into(),
        ..Message::default()
    });
    fixture
        .script("stopper")
        .reply(call("stop", "subagent", stop(&id)));
    parent.submit("client", input("stop it")).unwrap();
    wait(|| request(&child).is_some());
    // the stop waits for the child: it has not answered, nor interrupted.
    assert!(recorded(&parent, |e| text(&e["message"], "tool_call_id") == "stop").is_none());
    // it recorded the request first, which a parent that loads again reads,
    // and changed no status with it.
    assert!(recorded(&parent, |e| e["delegation"]["stop"] == true).is_some());
    assert_eq!(status_of(&parent, &id), "running");
    assert_eq!(turn_ends(&child), [""; 0]);
    release(&worker);
    wait(|| recorded(&parent, |e| text(&e["message"], "tool_call_id") == "stop").is_some());
    let result = result_of(&parent, "stop");
    assert_eq!(result["failed"], false, "{result}");
    assert_eq!(
        text(&result, "text"),
        format!(
            "subagent {id}: its turn ended after the stop request; results are delivered automatically at a safe turn boundary; status done"
        )
    );
    assert_eq!(result["facts"]["subagent"]["status"], "done");
    // the child read the request as its last message, and answered it.
    let asked = request(&child).unwrap();
    let requests = worker.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].messages.last().unwrap().text,
        text(&asked, "text")
    );
    assert!(text(&asked, "text").len() < 300, "{asked}");
    // the call it had asked for did not run, and it made no other.
    assert_eq!(result_of(&child, "more")["skipped"], true);
    assert_eq!(turn_ends(&child), ["done"]);
    assert_eq!(kinds(&child, "turn.start").len(), 1);
    // the report reaches the parent as any result does.
    wait(|| recorded(&parent, |e| e["message"]["delegation"] == id).is_some());
    let delivery = recorded(&parent, |e| e["message"]["delegation"] == id).unwrap();
    assert_eq!(
        text(&parent.events()[delivery]["message"], "text"),
        format!("Subagent {id} on this machine (done):\n{report}")
    );
    idle_after_turns(&parent, 2);
}

#[test]
fn a_request_left_unread_by_a_turn_that_failed_starts_no_turn() {
    let fixture = Fixture::new();
    let (parent, child) = working_child(&fixture);
    let id = id_of(&child);
    let worker = fixture.script("worker");
    // the call in flight fails, so the turn ends before it reads the request.
    *lock(&worker.failure) = Some(ev_provider::Error::Transport(
        "provider disconnected".into(),
    ));
    fixture
        .script("stopper")
        .reply(call("stop", "subagent", stop(&id)));
    parent.submit("client", input("stop it")).unwrap();
    wait(|| request(&child).is_some());
    release(&worker);
    wait(|| recorded(&parent, |e| text(&e["message"], "tool_call_id") == "stop").is_some());
    assert_eq!(
        text(&result_of(&parent, "stop"), "text"),
        format!(
            "subagent {id}: its turn ended after the stop request; results are delivered automatically at a safe turn boundary; status error"
        )
    );
    // the request went with the turn it was sent to, before that turn's end.
    let withdrawn = recorded(&child, |e| {
        e["discard"]["input"] == request(&child).unwrap()["id"]
    });
    let ended = recorded(&child, |e| text(e, "type") == "turn.end");
    let types: Vec<_> = child
        .events()
        .iter()
        .map(|e| text(e, "type").to_owned())
        .collect();
    assert!(withdrawn.is_some_and(|at| Some(at) < ended), "{types:?}");
    idle_after_turns(&parent, 2);
    wait(|| text(&child.info(), "status") == "idle");
    // A lost response can be retried after the turn ends. Its input record
    // still wins over the turn precondition, even after it was discarded.
    let retried = serde_json::from_value(request(&child).unwrap()).unwrap();
    let inputs = kinds(&child, "input").len();
    child.submit("parent", retried).unwrap();
    assert_eq!(kinds(&child, "input").len(), inputs);
    assert_eq!(turn_ends(&child), ["error"]);
    assert_eq!(kinds(&child, "turn.start").len(), 1);
    assert_eq!(worker.requests().len(), 1);
}

#[test]
fn a_request_for_a_turn_that_ended_is_refused_and_starts_no_turn() {
    let fixture = Fixture::new();
    let (parent, child) = working_child(&fixture);
    let id = id_of(&child);
    let task = lock(&child.inner).state.turn.clone().unwrap();
    // the task's turn ends before the request lands.
    release(&fixture.script("worker"));
    wait(|| turn_ends(&child) == ["done"] && text(&child.info(), "status") == "idle");
    let late = crate::delegation::stop_request(&id, &task);
    let refused = child.submit("parent", late.clone()).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict, "{refused}");
    assert_eq!(refused.reason, Some("steer_turn_mismatch"));
    assert!(!lock(&child.inner).state.seen(&late.id));
    // nor does a request bound to a turn steer another one, or wait queued.
    let queued = Input {
        mode: "queue".into(),
        ..late
    };
    let invalid = child.submit("parent", queued).unwrap_err();
    assert_eq!(invalid.code, ErrorCode::Invalid, "{invalid}");
    assert_eq!(kinds(&child, "turn.start").len(), 1);
    assert_eq!(lock(&child.inner).state.queue(), []);
    // a stop that finds the task finished returns its recorded outcome.
    wait(|| status_of(&parent, &id) == "done");
    let result = delegate(&parent, "stop", stop(&id));
    assert_eq!(result.text, format!("subagent {id}: done; status done"));
    assert_eq!(kinds(&child, "turn.start").len(), 1);
}

#[test]
fn a_stop_of_a_finished_delegation_leaves_a_later_turn_alone() {
    for now in [false, true] {
        let fixture = Fixture::new();
        let (parent, child) = working_child(&fixture);
        let id = id_of(&child);
        let worker = fixture.script("worker");
        let report = "finished: parsed all the files";
        worker.reply(Message {
            role: "assistant".into(),
            text: report.into(),
            ..Message::default()
        });
        release(&worker);
        wait(|| status_of(&parent, &id) == "done");
        idle_after_turns(&child, 1);
        hold(&worker);
        child.submit("client", input("later work")).unwrap();
        wait(|| worker.requests().len() == 2);
        let cancel = lock(&child.inner).cancel.clone().unwrap();
        let result = delegate(
            &parent,
            "stop",
            json!({"action":"stop","session":id,"now":now}),
        );
        assert!(
            !cancel.load(Ordering::Acquire),
            "stop interrupted a later turn: {}",
            result.text
        );
        assert!(!result.failed, "{}", result.text);
        assert_eq!(json!(result.facts)["subagent"]["status"], "done");
        assert_eq!(result.text, format!("subagent {id}: {report}; status done"));
        assert_eq!(request(&child), None);
        assert_eq!(turn_ends(&child), ["done"]);
        release(&worker);
        idle_after_turns(&child, 2);
        assert_eq!(turn_ends(&child), ["done", "done"]);
    }
}

#[test]
fn a_stop_the_parent_sees_late_leaves_a_later_turn_alone() {
    // the parent's ledger still says running after the task's turn ended
    // and the child began another, whether the stop comes after that or
    // was waiting on the task's turn: that one returns with no grace
    // passed.
    for mode in ["now", "ask", "grace"] {
        let fixture = Fixture::new();
        let (parent, child) = working_child(&fixture);
        let id = id_of(&child);
        let parent_id = id_of(&parent);
        let task = lock(&child.inner).state.turn.clone().unwrap();
        wait(|| status_of(&parent, &id) == "running");
        wait(|| fixture.manager.followers.hold(&parent_id));
        let worker = fixture.script("worker");
        let report = "finished: parsed all the files";
        // a child asked to stop reads the request in one call more.
        for _ in 0..=usize::from(mode == "grace") {
            worker.reply(Message {
                role: "assistant".into(),
                text: report.into(),
                ..Message::default()
            });
        }
        let clock = Clock::new();
        let cancel = AtomicBool::new(false);
        let stop = || parent.stop_child(&id, mode == "now", &cancel, &|| clock.now());
        let (result, later) = thread::scope(|scope| {
            let early = (mode == "grace").then(|| {
                let stopping = scope.spawn(stop);
                wait(|| request(&child).is_some());
                stopping
            });
            release(&worker);
            wait(|| turn_ends(&child) == ["done"] && text(&child.info(), "status") == "idle");
            hold(&worker);
            let calls = worker.requests().len();
            child.submit("client", input("later work")).unwrap();
            wait(|| worker.requests().len() == calls + 1);
            let later = lock(&child.inner).cancel.clone().unwrap();
            let stopping = early.unwrap_or_else(|| scope.spawn(stop));
            (finished(stopping, &cancel, &parent).unwrap(), later)
        });
        assert!(
            !later.load(Ordering::Acquire),
            "{mode}: stop interrupted a later turn: {}",
            result.text
        );
        let when = if mode == "grace" {
            "after the stop request"
        } else {
            "before the stop reached it"
        };
        assert_eq!(
            result.text,
            format!(
                "subagent {id}: its turn ended {when}; results are delivered automatically at a safe turn boundary; status done"
            ),
            "{mode}"
        );
        assert_eq!(json!(result.facts)["subagent"]["status"], "done");
        // only the task's turn was asked to stop, and only after a grace.
        let steered: Vec<_> = kinds(&child, "input")
            .iter()
            .filter(|e| e["input"]["mode"] == "steer")
            .map(|e| text(&e["input"], "turn").to_owned())
            .collect();
        let expected = if mode == "grace" { vec![task] } else { vec![] };
        assert_eq!(steered, expected, "{mode}");
        assert_eq!(status_of(&parent, &id), "running");
        fixture.manager.followers.release(&parent_id);
        wait(|| status_of(&parent, &id) == "done");
        release(&worker);
        wait(|| turn_ends(&child) == ["done", "done"]);
    }
}

#[test]
fn a_stop_withdraws_a_task_still_queued_behind_another_turn() {
    let fixture = Fixture::new();
    let parent = fixture.session("stopper", &new_id(), None);
    let child = fixture.child(&parent, "busy", "busy");
    let id = id_of(&child);
    let busy = fixture.script("busy");
    hold(&busy);
    child.submit("client", input("other work")).unwrap();
    wait(|| busy.requests().len() == 1);
    let task = crate::delegation::derive(&format!("{id}/task"));
    child
        .submit(
            "parent",
            Input {
                id: task.clone(),
                text: "task".into(),
                mode: "queue".into(),
                from: ev_protocol::INPUT_FROM_PARENT.into(),
                ..Default::default()
            },
        )
        .unwrap();
    let other = lock(&child.inner).cancel.clone().unwrap();
    let result = delegate(&parent, "stop", stop(&id));
    assert_eq!(
        result.text,
        format!("subagent {id}: stop requested; status interrupted")
    );
    assert!(
        !other.load(Ordering::Acquire),
        "stop cancelled another turn"
    );
    let discard = recorded(&child, |e| e["discard"]["input"] == task).unwrap();
    assert_eq!(
        child.events()[discard]["discard"]["reason"],
        "stopped by the parent"
    );
    assert_eq!(request(&child), None);
    release(&busy);
    idle_after_turns(&child, 1);
    assert_eq!(turn_ends(&child), ["done"]);
    assert_eq!(kinds(&child, "turn.start").len(), 1);
    assert_eq!(busy.requests().len(), 1);
}

#[test]
fn a_stop_before_a_local_child_launches_starts_nothing() {
    for now in [false, true] {
        let fixture = Fixture::new();
        let parent = fixture.session("stopper", &new_id(), None);
        let child = child_of(&parent, "worker");
        // the first launch fails for lack of a resource; the retry waits.
        crate::delegation::faults::unavailable(&child, 1);
        let task = json!({"task":"work","provider":"test","model":"worker"});
        delegate(&parent, "worker", task);
        let result = delegate(
            &parent,
            "stop",
            json!({"action":"stop","session":child,"now":now}),
        );
        assert_eq!(
            result.text,
            format!("subagent {child}: stopped before it started; status interrupted")
        );
        wait(|| status_of(&parent, &child) == "interrupted");
        assert!(!fixture.manager.path(&child).exists());
        assert!(fixture.script("worker").requests().is_empty());
    }
}

#[test]
fn a_stop_while_local_creation_waits_never_starts_the_task() {
    stop_while_creating(false);
}

#[test]
fn an_immediate_stop_while_local_creation_waits_never_starts_the_task() {
    stop_while_creating(true);
}

fn stop_while_creating(now: bool) {
    let fixture = Fixture::new();
    let parent = fixture.session("stopper", &new_id(), None);
    let id = child_of(&parent, "worker");
    let ops = &fixture.manager.operations;
    let held = ops.reserve(ops.admit(&id), &id);
    let task = json!({"task":"work","provider":"test","model":"worker"});
    let started = delegate(&parent, "worker", task);
    assert!(!started.failed, "{}", started.text);
    assert!(ops.wait_for_admission_waiter(&id));
    let result = delegate(
        &parent,
        "stop",
        json!({"action":"stop","session":id,"now":now}),
    );
    assert!(!result.failed, "{}", result.text);
    assert!(result.text.contains("stopped before it started"));
    drop(held);
    wait(|| delegation_terminal(&parent, &id));
    let child = fixture.manager.get(&id).unwrap();
    assert_eq!(
        kinds(&child, "turn.start"),
        Vec::<Value>::new(),
        "now={now}"
    );
    assert!(fixture.script("worker").requests().is_empty());
    assert_eq!(status_of(&parent, &id), "interrupted");
    assert_eq!(
        parent
            .reconciled_subagent_budget(&AtomicBool::new(false))
            .unwrap()
            .active,
        0
    );
}

#[test]
fn a_stop_that_cannot_be_recorded_cannot_promise_an_idle_task_wont_run() {
    let fixture = Fixture::new();
    let parent = fixture.session("stopper", &new_id(), None);
    let child = fixture.child(&parent, "worker", "worker");
    lock(&parent.inner).journal.fail_next_sync();
    let result = delegate(&parent, "stop", stop(&id_of(&child)));
    assert!(result.failed, "{}", result.text);
    assert!(
        result.text.contains("interruption is not verified"),
        "{}",
        result.text
    );
    assert_eq!(kinds(&child, "input"), Vec::<Value>::new());
}

#[test]
fn a_stop_does_not_confirm_interruption_of_an_uncertain_input() {
    let fixture = Fixture::new();
    let parent = fixture.session("stopper", &new_id(), None);
    let child = fixture.child(&parent, "worker", "worker");
    let id = id_of(&child);
    lock(&child.inner).journal.fail_next_sync();
    let task = Input {
        id: crate::delegation::derive(&format!("{id}/task")),
        text: "task".into(),
        mode: "queue".into(),
        from: ev_protocol::INPUT_FROM_PARENT.into(),
        ..Default::default()
    };
    assert!(child.submit("parent", task).is_err());
    assert!(lock(&child.inner).journal.pending());
    let result = delegate(&parent, "stop", stop(&id));
    assert!(result.failed, "{}", result.text);
    assert!(!delegation_terminal(&parent, &id));
}

#[test]
fn an_immediate_stop_of_an_unaccepted_local_task_is_not_acknowledged_as_interrupted() {
    let fixture = Fixture::new();
    let parent = fixture.session("stopper", &new_id(), None);
    let id = child_of(&parent, "worker");
    let child = fixture.child(&parent, "worker", "worker");
    let result = delegate(
        &parent,
        "stop",
        json!({"action":"stop","session":id,"now":true}),
    );
    assert!(result.failed, "{}", result.text);
    assert!(
        result.text.contains("interruption is not verified"),
        "{}",
        result.text
    );
    assert!(recorded(&parent, |e| e["delegation"]["stop"] == true).is_some());
    let task = crate::delegation::derive(&format!("{id}/task"));
    assert!(!lock(&child.inner).state.seen(&task));
    check_stopped_on_resume(&fixture, &parent, &child);
}

#[test]
fn a_local_task_stopped_before_submission_is_discarded_without_a_turn() {
    let fixture = Fixture::new();
    let parent = fixture.session("stopper", &new_id(), None);
    let id = child_of(&parent, "worker");
    // as when the launch has created it, and not yet submitted its task.
    let child = fixture.child(&parent, "worker", "worker");
    let result = delegate(&parent, "stop", stop(&id));
    assert!(!result.failed, "{}", result.text);
    check_stopped_on_resume(&fixture, &parent, &child);
}

fn check_stopped_on_resume(fixture: &Fixture, parent: &Arc<Session>, child: &Arc<Session>) {
    let id = id_of(child);
    parent.resume_delegations();
    wait(|| status_of(parent, &id) == "interrupted");
    let task = crate::delegation::derive(&format!("{id}/task"));
    assert!(lock(&child.inner).state.seen(&task));
    assert_eq!(kinds(child, "turn.start"), Vec::<Value>::new());
    assert_eq!(kinds(child, "discard").len(), 1);
    assert!(fixture.script("worker").requests().is_empty());
}

#[test]
fn now_interrupts_at_once_and_sends_the_child_nothing() {
    let fixture = Fixture::new();
    let (parent, child) = working_child(&fixture);
    let id = id_of(&child);
    let result = delegate(
        &parent,
        "stop",
        json!({"action":"stop","session":id,"now":true}),
    );
    assert!(!result.failed, "{}", result.text);
    assert_eq!(
        result.text,
        format!("subagent {id}: interrupted at once; status interrupted")
    );
    wait(|| turn_ends(&child) == ["interrupted"]);
    wait(|| status_of(&parent, &id) == "interrupted");
    assert_eq!(request(&child), None);
    assert_eq!(fixture.script("worker").requests().len(), 1);
    for (arguments, error) in [
        (
            json!({"action":"stop","session":id,"now":"yes"}),
            "now must be true or false",
        ),
        (json!({"session":id,"now":true}), "now requires action=stop"),
        (
            json!({"task":"work","now":true}),
            "now requires action=stop",
        ),
    ] {
        let result = delegate(&parent, "bad", arguments.clone());
        assert!(result.failed, "{arguments}");
        assert!(result.text.contains(error), "{arguments}: {}", result.text);
    }
}

#[test]
fn the_tool_offers_now_and_names_the_grace_it_waits() {
    let spec = crate::delegation::subagent_spec();
    assert_eq!(spec.parameters["properties"]["now"]["type"], "boolean");
    // the description, the result and the constant state one grace.
    let grace = format!("waits up to {} seconds", STOP_GRACE.as_secs());
    assert!(spec.description.contains(&grace), "{}", spec.description);
}

#[test]
fn a_stop_of_an_idle_child_interrupts_and_a_finished_child_reports() {
    let fixture = Fixture::new();
    let parent = fixture.session("stopper", &new_id(), None);
    // a child with no turn: a request would start one.
    let idle = fixture.child(&parent, "idle", "idle");
    let finished = child_of(&parent, "finished");
    fixture
        .script("stopper")
        .reply(spawn(&fixture.root, &[("finished", "")]));
    parent.submit("client", input("delegate")).unwrap();
    wait(|| {
        let owner = lock(&parent.inner);
        let delegations = owner.state.view.delegations();
        delegations
            .iter()
            .any(|d| d.child == finished && d.delivered)
    });
    idle_after_turns(&parent, 1);
    let finished = fixture.manager.get(&finished).unwrap();
    let started = Instant::now();
    for (child, outcome) in [
        (&idle, "stop requested; status interrupted"),
        (&finished, "done; status done"),
    ] {
        let id = id_of(child);
        let turns = kinds(child, "turn.start").len();
        let result = delegate(&parent, "stop", stop(&id));
        assert!(!result.failed, "{}", result.text);
        assert_eq!(result.text, format!("subagent {id}: {outcome}"));
        assert_eq!(request(child), None);
        assert_eq!(kinds(child, "turn.start").len(), turns);
    }
    // neither stop waited for a report.
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(status_of(&parent, &id_of(&finished)), "done");
}

#[test]
fn the_parents_cancel_during_the_grace_ends_the_wait_and_interrupts() {
    let fixture = Fixture::new();
    let (parent, child) = working_child(&fixture);
    let id = id_of(&child);
    fixture
        .script("stopper")
        .reply(call("stop", "subagent", stop(&id)));
    parent.submit("client", input("stop it")).unwrap();
    wait(|| request(&child).is_some());
    let started = Instant::now();
    parent.interrupt("client", "").unwrap();
    wait(|| turn_ends(&child) == ["interrupted"]);
    wait(|| turn_ends(&parent) == ["done", "interrupted"]);
    // the grace, which the child never used, would have held the turn.
    assert!(started.elapsed() < STOP_GRACE / 2);
    assert_eq!(
        text(&result_of(&parent, "stop"), "text"),
        format!(
            "subagent {id}: interrupted with this turn, before it reported; status interrupted"
        )
    );
    // the request the child never read went with its turn: it starts none.
    let withdrawn = recorded(&child, |e| {
        e["discard"]["input"] == request(&child).unwrap()["id"]
    });
    let ended = recorded(&child, |e| text(e, "type") == "turn.end");
    assert!(withdrawn.is_some_and(|at| Some(at) < ended));
    assert_eq!(fixture.script("worker").requests().len(), 1);
}

#[test]
fn a_child_that_keeps_working_is_interrupted_when_the_grace_passes() {
    let fixture = Fixture::new();
    stepping(&fixture, "worker");
    let (parent, child) = working_child(&fixture);
    let id = id_of(&child);
    let worker = fixture.script("worker");
    worker.reply(call("first", "session_self", json!({})));
    worker.reply(call("second", "session_self", json!({})));
    let clock = Clock::new();
    let cancel = AtomicBool::new(false);
    let result = thread::scope(|scope| {
        let stopping = scope.spawn(|| parent.stop_child(&id, false, &cancel, &|| clock.now()));
        wait(|| request(&child).is_some());
        // the child reads the request, and goes on working all the same.
        release(&worker);
        wait(|| worker.requests().len() == 2);
        release(&worker);
        wait(|| worker.requests().len() == 3);
        assert_eq!(result_of(&child, "second")["failed"], false);
        // a moment short of the grace, the stop still waits.
        let moment = Duration::from_millis(1);
        clock.advance(&parent, STOP_GRACE.saturating_sub(moment));
        clock.read_again(&parent);
        assert_eq!(turn_ends(&child), [""; 0]);
        clock.advance(&parent, moment);
        finished(stopping, &cancel, &parent).unwrap()
    });
    assert_eq!(
        result.text,
        format!(
            "subagent {id}: sent no report within 30 s of the stop request; interrupted; status interrupted"
        )
    );
    assert_eq!(json!(result.facts)["subagent"]["status"], "interrupted");
    wait(|| turn_ends(&child) == ["interrupted"]);
    wait(|| status_of(&parent, &id) == "interrupted");
    assert_eq!(worker.requests().len(), 3);
}

#[test]
fn a_request_the_child_never_read_is_withdrawn_when_the_grace_passes() {
    let fixture = Fixture::new();
    let (parent, child) = working_child(&fixture);
    let id = id_of(&child);
    let clock = Clock::new();
    let cancel = AtomicBool::new(false);
    let result = thread::scope(|scope| {
        let stopping = scope.spawn(|| parent.stop_child(&id, false, &cancel, &|| clock.now()));
        wait(|| request(&child).is_some());
        clock.advance(&parent, STOP_GRACE);
        finished(stopping, &cancel, &parent).unwrap()
    });
    assert!(result.text.contains("sent no report"), "{}", result.text);
    wait(|| turn_ends(&child) == ["interrupted"]);
    // left queued, the request would have started a turn of its own.
    let withdrawn = recorded(&child, |e| {
        e["discard"]["input"] == request(&child).unwrap()["id"]
    });
    let ended = recorded(&child, |e| text(e, "type") == "turn.end");
    assert!(withdrawn.is_some_and(|at| Some(at) < ended));
    wait(|| status_of(&parent, &id) == "interrupted");
    assert_eq!(kinds(&child, "turn.start").len(), 1);
    assert_eq!(fixture.script("worker").requests().len(), 1);
}

/// Two servers, and a parent on `near`, idle again, whose child `worker`
/// on `far` is held in the first model call of its task.
/// The server `name` of `directory`, which reaches the others through
/// `machines`.
fn open_server(
    directory: &std::path::Path,
    router: &Arc<Router>,
    machines: &Arc<Machines>,
    name: &'static str,
) -> Manager {
    let mut config = config(&directory.join(name), router.clone());
    config.machine = Some(Arc::new(move || name.into()));
    config.remote_children = Some(machines.clone());
    let manager = Manager::open(config).unwrap();
    lock(&machines.0).insert(name.into(), manager.clone());
    manager
}
struct TwoServers {
    directory: PathBuf,
    router: Arc<Router>,
    machines: Arc<Machines>,
    near: Manager,
    far: Manager,
    parent: Arc<Session>,
    child: Arc<Session>,
}
impl TwoServers {
    fn new() -> Self {
        let fixture = Self::launch(Arc::new(Machines::default()));
        wait(|| fixture.worker().requests().len() == 1);
        idle_after_turns(&fixture.parent, 1);
        fixture
    }
    fn launch(machines: Arc<Machines>) -> Self {
        let directory = std::env::temp_dir().join(format!("ev-remote-stop-{}", new_id()));
        fs::create_dir(&directory).unwrap();
        let router = Arc::new(Router::default());
        let open = |name: &'static str| {
            fs::create_dir(directory.join(name)).unwrap();
            open_server(&directory, &router, &machines, name)
        };
        let (near, far) = (open("near"), open("far"));
        let script = |model: &str| lock(&router.0).entry(model.into()).or_default().clone();
        let settings = Settings {
            provider: "test".into(),
            model: "stopper".into(),
            ..Default::default()
        };
        let parent = near
            .create(
                &new_id(),
                directory.to_str().unwrap(),
                vec![],
                settings,
                None,
            )
            .unwrap();
        hold(&script("worker"));
        script("stopper").reply(spawn(&directory, &[("worker", "far")]));
        parent.submit("client", input("delegate")).unwrap();
        let id = child_of(&parent, "worker");
        wait(|| far.path(&id).exists());
        let child = far.get(&id).unwrap();
        Self {
            directory,
            router,
            machines,
            near,
            far,
            parent,
            child,
        }
    }
    /// Stop the parent's server and open it again, as a restart does, with
    /// `offline` run on the child while the server is down.
    fn restart_near(self, offline: impl FnOnce(&Arc<Session>)) -> Self {
        let Self {
            directory,
            router,
            machines,
            near,
            far,
            parent,
            child,
        } = self;
        let id = id_of(&parent);
        near.shutdown().unwrap();
        // the journal has one writer: the first session lets go of it.
        drop((parent, near));
        offline(&child);
        let near = open_server(&directory, &router, &machines, "near");
        let parent = near.get(&id).unwrap();
        Self {
            directory,
            router,
            machines,
            near,
            far,
            parent,
            child,
        }
    }
    fn worker(&self) -> Script {
        lock(&self.router.0)
            .entry("worker".into())
            .or_default()
            .clone()
    }
    fn close(self) {
        lock(&self.machines.0).clear();
        self.far.shutdown().unwrap();
        self.near.shutdown().unwrap();
        fs::remove_dir_all(self.directory).unwrap();
    }
}

#[test]
fn cascade_archive_waits_for_the_owning_server_after_reconnect() {
    let remote = TwoServers::new();
    let child = id_of(&remote.child);
    let parent = id_of(&remote.parent);
    let observed = remote.parent.info();
    let request = serde_json::from_value(json!({
        "expected_turn": observed["turn"],
        "stop_children": {"incarnation": observed["incarnation"], "children": [child]},
    }))
    .unwrap();
    let offline = lock(&remote.machines.0).remove("far").unwrap();
    thread::scope(|scope| {
        let archive = scope.spawn(|| remote.near.archive_with(&parent, "client", request));
        wait(|| remote.machines.5.load(Ordering::Acquire) > 0);
        assert!(!archive.is_finished());
        assert_eq!(remote.child.info()["status"], "running");
        assert_ne!(remote.parent.info()["status"], "closed");
        assert!(
            remote
                .parent
                .submit("client", input("must not start"))
                .is_err()
        );
        lock(&remote.machines.0).insert("far".into(), offline);
        archive.join().unwrap().unwrap();
    });
    assert_eq!(remote.child.info()["ended"]["status"], "interrupted");
    assert_eq!(remote.parent.info()["status"], "closed");
    remote.close();
}

#[test]
fn stop_after_admission_requires_evidence_even_when_the_child_exists() {
    for immediate in [false, true] {
        let machines = Arc::new(Machines::default());
        let (release, waiting) = std::sync::mpsc::channel();
        *lock(&machines.6) = Some(waiting);
        let fixture = TwoServers::launch(machines);
        assert_eq!(kinds(&fixture.child, "input"), Vec::<Value>::new());
        let child = id_of(&fixture.child);
        let error = fixture
            .parent
            .stop_child(&child, immediate, &AtomicBool::new(false), &Instant::now)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert!(!delegation_terminal(&fixture.parent, &child));
        assert_eq!(
            fixture
                .parent
                .reconciled_subagent_budget(&AtomicBool::new(false))
                .unwrap()
                .active,
            1
        );
        release.send(()).unwrap();
        wait(|| fixture.worker().requests().len() == 1);
        fixture.worker().release.store(true, Ordering::Release);
        wait(|| delegation_terminal(&fixture.parent, &child));
        fixture.close();
    }
}

#[test]
fn a_failed_remote_stop_record_still_interrupts_the_running_task() {
    let remote = TwoServers::new();
    let child = id_of(&remote.child);
    wait(|| status_of(&remote.parent, &child) == "running");
    lock(&remote.parent.inner).journal.fail_next_sync();
    let result = remote
        .parent
        .stop_child(&child, false, &AtomicBool::new(false), &Instant::now)
        .unwrap();
    assert!(
        result
            .text
            .contains("unable to record the stop for reconnect")
    );
    assert_eq!(remote.machines.5.load(Ordering::Acquire), 1);
    wait(|| turn_ends(&remote.child) == ["interrupted"]);
    remote.close();
}

fn admitted_remote_fixture(parent: &Session, ready: bool) -> String {
    admitted_remote_fixture_named(parent, ready, "worker")
}

fn admitted_remote_fixture_named(parent: &Session, ready: bool, call: &str) -> String {
    let child = ev_protocol::child_id(&id_of(parent), call);
    {
        let mut owner = lock(&parent.inner);
        let mut intent = json!({"action":"start","child":child,"call":call,"task":"wait","machine":"far","source_machine":"near","tree_budget":true,"status":"starting"});
        if ready {
            intent["remote_launch"] = json!("pending");
        }
        parent
            .append(
                &mut owner,
                "delegation",
                "delegation",
                intent,
                AppendClass::Normal,
            )
            .unwrap();
        if ready {
            parent
                .append(
                    &mut owner,
                    "delegation",
                    "delegation",
                    json!({"action":"update","child":child,"status":"starting","remote_reservation_ready":true}),
                    AppendClass::Normal,
                )
                .unwrap();
        }
    }
    assert!(
        parent
            .reserve_subagent_intent(
                PeerAddress {
                    session: child.clone(),
                    machine: "far".into()
                },
                call,
                &AtomicBool::new(false)
            )
            .unwrap()
            .unwrap()
            .holds_slot()
    );
    child
}

#[cfg(target_os = "linux")]
#[test]
fn blocked_launch_admission_xps() {
    let tasks = || std::fs::read_dir("/proc/self/task").unwrap().count();
    for total in [1usize, 8, 32, 34] {
        let mut stops = Vec::new();
        let mut peak = 0;
        for _ in 0..if total == 34 { 1 } else { 7 } {
            let (entered, entry) = std::sync::mpsc::channel();
            let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
            let held = gate.clone();
            let fixture = Fixture::with(|config| {
                config.machine = Some(Arc::new(|| "near".into()));
                config.remote_children = Some(Arc::new(crate::RemotePool::new(
                    Arc::new(move |route| {
                        entered.send(route.to_owned()).unwrap();
                        let (open, wake) = &*held;
                        let (open, _) = wake
                            .wait_timeout_while(lock(open), Duration::from_secs(10), |open| !*open)
                            .unwrap();
                        assert!(*open);
                        Err(SessionError::unavailable("fixture offline"))
                    }),
                    Arc::new(|_| Ok(json!([]))),
                )));
            });
            let parent = fixture.session("root", &new_id(), None);
            let baseline = tasks();
            let start = |call: &str, machine: &str| {
                delegate(
                    &parent,
                    call,
                    json!({"task":"wait","machine":machine,"max_active_subagents":64}),
                )
            };
            for i in 0..total {
                let result = start(&format!("a-{i}"), "far");
                assert!(!result.failed, "{}", result.text);
            }
            for _ in 0..total.min(2) {
                assert_eq!(entry.recv_timeout(Duration::from_secs(5)).unwrap(), "far");
            }
            let counts = (total.min(2), total.saturating_sub(2));
            wait(|| fixture.manager.launches.counts() == counts);
            peak = peak.max(tasks().saturating_sub(baseline));
            if total == 34 {
                let before = lock(&parent.inner).state.view.delegations().len();
                let busy = start("busy", "far");
                assert!(busy.failed && busy.text.contains("retry"), "{}", busy.text);
                assert_eq!(lock(&parent.inner).state.view.delegations().len(), before);
                let recovered = fixture.session("root", &new_id(), None);
                let child = ev_protocol::child_id(&id_of(&recovered), "recovered-b");
                recovered.append(
                    &mut lock(&recovered.inner), "delegation", "delegation",
                    json!({"action":"start","child":child,"call":"recovered-b","task":"wait","machine":"other","source_machine":"near","remote_launch":"pending","tree_budget":true,"status":"starting"}),
                    AppendClass::Normal,
                ).unwrap();
                recovered.resume_delegations();
                assert_eq!(entry.recv_timeout(Duration::from_secs(5)).unwrap(), "other");
                assert_eq!(fixture.manager.launches.counts(), (3, 32));
                recovered
                    .stop_child(&child, true, &AtomicBool::new(false), &Instant::now)
                    .unwrap();
            }
            assert!(!start("independent", "other").failed);
            assert_eq!(entry.recv_timeout(Duration::from_secs(5)).unwrap(), "other");
            for call in (0..total)
                .map(|i| format!("a-{i}"))
                .chain(["independent".into()])
            {
                let child = ev_protocol::child_id(&id_of(&parent), &call);
                let begin = Instant::now();
                let result = parent
                    .stop_child(&child, true, &AtomicBool::new(false), &Instant::now)
                    .unwrap();
                if call != "independent" {
                    stops.push(begin.elapsed());
                }
                assert!(result.text.contains("cancelled before remote admission"));
            }
            let (open, wake) = &*gate;
            *lock(open) = true;
            wake.notify_all();
            wait(|| fixture.manager.launches.counts() == (0, 0));
            assert!(entry.try_recv().is_err());
            fixture.manager.shutdown().unwrap();
        }
        stops.sort_unstable();
        println!(
            "pending Stop: intents={total} running={} waiting={} peak_extra_tasks={peak} samples={} p95={:?}; independent route entered while A held",
            total.min(2),
            total.saturating_sub(2),
            stops.len(),
            stops[(95 * stops.len()).div_ceil(100) - 1]
        );
    }
}

#[test]
fn recovered_route_progresses_while_promoted_waiter_is_held() {
    let fixture = Fixture::with(|_| {});
    let (a, b) = (new_id(), new_id());
    for (id, route, total) in [(&a, "far", 34), (&b, "other", 1)] {
        let parent = fixture.session("root", id, None);
        for i in 0..total {
            let call = format!("queued-{i}");
            let child = ev_protocol::child_id(id, &call);
            parent.append(&mut lock(&parent.inner), "delegation", "delegation",
                json!({"action":"start","child":child,"call":call,"task":"wait","machine":route,"source_machine":"near","remote_launch":"pending","tree_budget":true,"status":"starting"}), AppendClass::Normal).unwrap();
        }
    }
    fixture.manager.shutdown().unwrap();

    let (entered, entry) = std::sync::mpsc::channel();
    let mut restarted = config(&fixture.root, fixture.router.clone());
    restarted.machine = Some(Arc::new(|| "near".into()));
    restarted.remote_children = Some(Arc::new(crate::RemotePool::new(
        Arc::new(move |route| {
            let (release, gate) = std::sync::mpsc::channel();
            entered.send((route.to_owned(), release)).unwrap();
            gate.recv_timeout(Duration::from_secs(10)).unwrap();
            Err(SessionError::unavailable("fixture offline"))
        }),
        Arc::new(|_| Ok(json!([]))),
    )));
    let manager = Manager::open(restarted).unwrap();
    let a = manager.get(&a).unwrap();
    let next = || entry.recv_timeout(Duration::from_secs(5)).unwrap();
    let (first_route, first) = next();
    let (second_route, second) = next();
    assert_eq!(
        (first_route.as_str(), second_route.as_str()),
        ("far", "far")
    );
    assert_eq!(manager.launches.counts(), (2, 32));

    // stage the recovered owner without a load notification: the only wake
    // after staging it comes from the first A worker returning its claim.
    let recovered = manager.load_locked(&b).unwrap();
    recovered.remote_refill.store(true, Ordering::Release);
    manager.insert_loaded(&b, &recovered);
    first.send(()).unwrap();
    let (route1, release1) = next();
    let (route2, release2) = next();
    assert!(matches!(
        (route1.as_str(), route2.as_str()),
        ("far", "other") | ("other", "far")
    ));
    assert_eq!(manager.launches.counts(), (3, 31));
    assert!(entry.try_recv().is_err());
    assert_eq!(lock(&a.inner).state.view.delegations().len(), 34);
    assert_eq!(lock(&recovered.inner).state.view.delegations().len(), 1);

    manager.shutdown().unwrap();
    for release in [second, release1, release2] {
        release.send(()).unwrap();
    }
    wait(|| manager.launches.counts() == (0, 0));
    assert!(entry.try_recv().is_err());
}

#[test]
fn durable_launch_overflow_refills_after_restart() {
    let fixture = Fixture::with(|_| {});
    let id = new_id();
    let parent = fixture.session("root", &id, None);
    let children: Vec<_> = (0..35).map(|i| {
        let call = format!("overflow-{i}");
        let child = ev_protocol::child_id(&id, &call);
        parent.append(&mut lock(&parent.inner), "delegation", "delegation",
            json!({"action":"start","child":child,"call":call,"task":"wait","machine":"far","source_machine":"near","remote_launch":"pending","tree_budget":true,"status":"starting"}), AppendClass::Normal).unwrap();
        child
    }).collect();
    fixture.manager.shutdown().unwrap();
    drop(parent);
    let (entered, entry) = std::sync::mpsc::channel();
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let held = gate.clone();
    let mut restarted = config(&fixture.root, fixture.router.clone());
    restarted.machine = Some(Arc::new(|| "near".into()));
    restarted.remote_children = Some(Arc::new(crate::RemotePool::new(
        Arc::new(move |_| {
            entered.send(()).unwrap();
            let (open, wake) = &*held;
            let (open, _) = wake
                .wait_timeout_while(lock(open), Duration::from_secs(10), |open| !*open)
                .unwrap();
            assert!(*open);
            Err(SessionError::unavailable("fixture offline"))
        }),
        Arc::new(|_| Ok(json!([]))),
    )));
    crate::delegation::FAIL_REFILL_START.set(true);
    let error = Manager::open(restarted.clone())
        .err()
        .expect("coordinator failure must surface");
    assert!(
        error
            .to_string()
            .contains("injected coordinator startup failure")
    );
    assert!(entry.try_recv().is_err());
    let manager = Manager::open(restarted).unwrap();
    let parent = manager.get(&id).unwrap();
    for _ in 0..2 {
        entry.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    assert_eq!(manager.launches.counts(), (2, 32));
    let (open, wake) = &*gate;
    *lock(open) = true;
    wake.notify_all();
    for _ in 2..children.len() {
        entry.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    wait(|| {
        children
            .iter()
            .all(|child| status_of(&parent, child) == "error")
            && manager.launches.counts() == (0, 0)
    });
    assert!(entry.try_recv().is_err());
    manager.shutdown().unwrap();
}

#[test]
fn parked_observer_survives_parent_repair_without_redispatch() {
    let remote = TwoServers::new();
    let child = id_of(&remote.child);
    wait(|| status_of(&remote.parent, &child) == "running");
    let launches = lock(&remote.machines.2).len();
    assert_eq!(launches, 1);
    let (notify, parked) = std::sync::mpsc::channel();
    lock(&crate::delegation::OBSERVER_PARKED).insert(child.clone(), notify);
    {
        let mut owner = lock(&remote.parent.inner);
        owner.journal.fail_next_sync();
        assert!(remote.parent.append(&mut owner, "delegation", "delegation",
            json!({"action":"update","child":child,"status":"running","text":"repair probe"}), AppendClass::Normal).is_err());
    }
    parked.recv_timeout(Duration::from_secs(5)).unwrap();
    remote
        .parent
        .repair_storage(&mut lock(&remote.parent.inner))
        .unwrap();
    release(&remote.worker());
    wait(|| delegation_terminal(&remote.parent, &child));
    assert_eq!(
        lock(&remote.machines.2).len() - launches,
        0,
        "repair must not reenter the create/submit transport"
    );
    remote.close();
}

#[test]
fn repaired_remote_start_is_refilled_without_resubmission() {
    let (fixture, parent, entry) = failed_remote_start(false);
    parent.repair_storage(&mut lock(&parent.inner)).unwrap();
    assert_eq!(entry.recv_timeout(Duration::from_secs(5)).unwrap(), "far");
    let child = ev_protocol::child_id(&id_of(&parent), "repair");
    wait(|| status_of(&parent, &child) == "error" && fixture.manager.launches.counts() == (0, 0));
    assert!(entry.try_recv().is_err());
    fixture.manager.shutdown().unwrap();
}

#[test]
fn a_stopped_parent_does_not_dispatch_a_failed_remote_start() {
    for interrupt in [false, true] {
        let (fixture, parent, entry) = failed_remote_start(true);
        if interrupt {
            parent.interrupt("client", "stopped").unwrap();
        } else {
            fixture.manager.settle_stopped_work();
        }
        let child = ev_protocol::child_id(&id_of(&parent), "repair");
        assert_eq!(status_of(&parent, &child), "error");
        assert_eq!(fixture.manager.launches.counts(), (0, 0));
        assert!(entry.try_recv().is_err());
        fixture.manager.shutdown().unwrap();
    }
}

fn failed_remote_start(
    in_turn: bool,
) -> (Fixture, Arc<Session>, std::sync::mpsc::Receiver<String>) {
    let (entered, entry) = std::sync::mpsc::channel();
    let fixture = Fixture::with(|config| {
        config.machine = Some(Arc::new(|| "near".into()));
        config.remote_children = Some(Arc::new(crate::RemotePool::new(
            Arc::new(move |route| {
                entered.send(route.to_owned()).unwrap();
                Err(SessionError::unavailable("fixture offline"))
            }),
            Arc::new(|_| Ok(json!([]))),
        )));
    });
    let parent = fixture.session("root", &new_id(), None);
    if in_turn {
        parent
            .append(
                &mut lock(&parent.inner),
                "turn.start",
                "turn_start",
                json!({"id":"stopped"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    lock(&parent.inner).journal.fail_next_sync();
    let result = delegate(&parent, "repair", json!({"task":"wait","machine":"far"}));
    assert!(result.failed);
    assert_eq!(fixture.manager.launches.counts(), (0, 0));
    assert!(entry.try_recv().is_err());
    (fixture, parent, entry)
}

#[test]
fn accepted_launch_retries_after_consecutive_spawn_failures_without_enqueue() {
    let (failed, failure) = std::sync::mpsc::channel();
    let (entered, entry) = std::sync::mpsc::channel();
    let fixture = Fixture::with(|config| {
        config.machine = Some(Arc::new(|| "near".into()));
        config.remote_children = Some(Arc::new(crate::RemotePool::new(
            Arc::new(move |route| {
                entered.send((route.to_owned(), Instant::now())).unwrap();
                Err(SessionError::unavailable("fixture offline"))
            }),
            Arc::new(|_| Ok(json!([]))),
        )));
    });
    let parent = fixture.session("root", &new_id(), None);
    fixture.manager.launches.fail_next_spawn(failed.clone());
    fixture.manager.launches.fail_next_spawn(failed);
    let result = delegate(&parent, "retry", json!({"task":"wait","machine":"far"}));
    assert!(!result.failed, "{}", result.text);
    let first = failure.recv_timeout(Duration::from_secs(5)).unwrap();
    let second = failure.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(second.duration_since(first) >= Duration::from_millis(100));
    let (route, resolved) = entry.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(route, "far");
    assert!(resolved.duration_since(second) >= Duration::from_millis(100));
    wait(|| fixture.manager.launches.counts() == (0, 0));
    fixture.manager.shutdown().unwrap();
}

#[test]
fn held_recovered_launch_remains_charged_after_stop_and_shutdown() {
    for shutdown_before_release in [false, true] {
        stop_held_recovered_launch(shutdown_before_release, true);
    }
}

#[test]
fn manager_shutdown_fences_held_resolver_without_child_stop() {
    stop_held_recovered_launch(true, false);
}

fn stop_held_recovered_launch(shutdown_before_release: bool, stop_child: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (entered, entry) = std::sync::mpsc::channel();
    let (release, gate) = std::sync::mpsc::channel();
    let gate = Mutex::new(gate);
    let fixture = Fixture::with(|config| {
        config.machine = Some(Arc::new(|| "near".into()));
        config.remote_children = Some(Arc::new(crate::RemotePool::new(
            Arc::new(move |route| {
                entered.send(route.to_owned()).unwrap();
                lock(&gate).recv_timeout(Duration::from_secs(10)).unwrap();
                Ok(ev_client::Client::from_url(&url, "fixture").unwrap())
            }),
            Arc::new(|_| Ok(json!([]))),
        )));
    });
    let parent = fixture.session("root", &new_id(), None);
    let child = if stop_child {
        let child = admitted_remote_fixture(&parent, true);
        parent.resume_delegations();
        child
    } else {
        assert!(!delegate(&parent, "shutdown", json!({"task":"wait","machine":"far"})).failed);
        ev_protocol::child_id(&id_of(&parent), "shutdown")
    };
    assert_eq!(entry.recv_timeout(Duration::from_secs(5)).unwrap(), "far");
    if stop_child {
        let result = parent
            .stop_child(&child, true, &AtomicBool::new(false), &Instant::now)
            .unwrap();
        assert!(result.text.contains("cancelled before remote dispatch"));
        assert_eq!(status_of(&parent, &child), "interrupted");
    } else {
        // hold session cancellation behind the manager's launch fence.
        fixture.manager.launches.stop();
        assert!(!parent.observer_cancel.is_set());
        release.send(()).unwrap();
        wait(|| fixture.manager.launches.counts() == (0, 0));
        let owner = lock(&parent.inner);
        assert!(owner.state.view.subagent_budget.reservations.is_empty());
        let delegation = &owner.state.view.delegations()[0];
        assert!(!delegation.remote_reservation_ready);
        assert_eq!(
            delegation.remote_launch,
            Some(ev_protocol::RemoteLaunch::Pending)
        );
        drop(owner);
        fixture.manager.shutdown().unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        return;
    }
    assert_eq!(fixture.manager.launches.counts(), (1, 0));
    if shutdown_before_release {
        fixture.manager.shutdown().unwrap();
        assert_eq!(fixture.manager.launches.counts(), (1, 0));
    }
    release.send(()).unwrap();
    wait(|| fixture.manager.launches.counts() == (0, 0));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    if !shutdown_before_release {
        fixture.manager.shutdown().unwrap();
    }
}

#[test]
fn stop_releases_an_undispatched_reservation_after_restart() {
    for immediate in [false, true] {
        let resolutions = Arc::new(AtomicUsize::new(0));
        let attach = |config: &mut Config| {
            let resolutions = resolutions.clone();
            config.machine = Some(Arc::new(|| "near".into()));
            config.remote_children = Some(Arc::new(crate::RemotePool::new(
                Arc::new(move |_| {
                    resolutions.fetch_add(1, Ordering::AcqRel);
                    Err(SessionError::unavailable("far is offline"))
                }),
                Arc::new(|_| Ok(json!([]))),
            )));
        };
        let fixture = Fixture::with(attach);
        let id = new_id();
        let parent = fixture.session("root", &id, None);
        let child = admitted_remote_fixture(&parent, true);
        let result = parent
            .stop_child(&child, immediate, &AtomicBool::new(false), &Instant::now)
            .unwrap();
        assert!(result.text.contains("cancelled before remote dispatch"));
        assert_eq!(status_of(&parent, &child), "interrupted");

        fixture.manager.shutdown().unwrap();
        drop(parent);
        let mut restarted = config(&fixture.root, fixture.router.clone());
        attach(&mut restarted);
        let manager = Manager::open(restarted).unwrap();
        let parent = manager.get(&id).unwrap();
        assert_eq!(status_of(&parent, &child), "interrupted");
        manager.archive(&id, "client", true).unwrap();
        assert!(parent.subagent_budget_snapshot().unwrap().reservations[&child].is_released());
        assert_eq!(resolutions.load(Ordering::Acquire), 0);
        manager.shutdown().unwrap();
    }
}

fn loopback_remote(
    listener: &TcpListener,
    reachable: bool,
) -> (Arc<AtomicBool>, Arc<crate::RemotePool>) {
    let url = format!("http://{}", listener.local_addr().unwrap());
    let online = Arc::new(AtomicBool::new(reachable));
    let connected = online.clone();
    let remote = Arc::new(crate::RemotePool::new(
        Arc::new(move |_| {
            if !connected.load(Ordering::Acquire) {
                return Err(SessionError::unavailable("far is offline"));
            }
            Ok(ev_client::Client::from_url(&url, "fixture").unwrap())
        }),
        Arc::new(|_| Ok(json!([]))),
    ));
    (online, remote)
}

fn next_remote_request(listener: &TcpListener) -> (TcpStream, String) {
    let mut accepted = None;
    wait(|| match listener.accept() {
        Ok((stream, _)) => {
            accepted = Some(stream);
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => false,
        Err(error) => panic!("accept: {error}"),
    });
    let mut stream = accepted.unwrap();
    // accepted sockets can inherit nonblocking mode on macOS.
    stream.set_nonblocking(false).unwrap();
    let (line, _) = crate::remote_children::tests::request(&mut stream);
    (stream, line)
}

fn reply_to_remote(mut stream: TcpStream, status: &str, body: &str) {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

#[test]
fn live_stop_revokes_recovered_interrupt_before_send() {
    use crate::delegation::{RECOVERED_STOP_GATE, derive};
    use crate::remote_children::tests::{awaiting_events, stream};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let (online, remote) = loopback_remote(&listener, true);
    let fixture = Fixture::with(|config| {
        config.machine = Some(Arc::new(|| "near".into()));
        config.remote_children = Some(remote.clone());
    });
    let id = new_id();
    let parent = fixture.session("root", &id, None);
    let child = admitted_remote_fixture(&parent, false);
    parent
        .append(
            &mut lock(&parent.inner),
            "delegation",
            "delegation",
            json!({"action":"update","child":child,"status":"starting","stop":true}),
            AppendClass::Normal,
        )
        .unwrap();
    let (entered, at_gate) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let (done, finished) = std::sync::mpsc::channel();
    lock(&RECOVERED_STOP_GATE).insert(child.clone(), (entered, released, done));
    parent.capture_recovered_stops();
    parent.resume_delegations();
    let (socket, request) = next_remote_request(&listener);
    assert!(request.contains("events?after=0"), "{request}");
    let binding = json!({"session":id,"call":"worker","machine":"near"});
    let mut events = awaiting_events(&child, &binding, &derive(&format!("{child}/task")));
    for event in &mut events {
        if event["input"]["text"] == "work" {
            event["input"]["text"] = json!("wait");
        }
    }
    reply_to_remote(socket, "200 OK", &stream(events));
    at_gate.recv_timeout(Duration::from_secs(3)).unwrap();
    // The live Stop invalidates owner authority without advancing the cell.
    online.store(false, Ordering::Release);
    assert_eq!(
        parent
            .stop_child(&child, true, &AtomicBool::new(false), &Instant::now)
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    release.send(()).unwrap();
    assert!(!finished.recv_timeout(Duration::from_secs(4)).unwrap());
    let outbound_after_replay = listener
        .incoming()
        .map_while(std::result::Result::ok)
        .count();
    assert_eq!(outbound_after_replay, 0);
    fixture.manager.shutdown().unwrap();
}

#[test]
fn stop_of_sibling_does_not_revoke_held_foreground_stop() {
    use crate::remote_children::tests::{awaiting_events, stream};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (entered, held) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let gate_slot = Arc::new(Mutex::new(None));
    let resolver_gate = gate_slot.clone();
    let remote = Arc::new(crate::RemotePool::new(
        Arc::new(move |_| {
            let gate: Option<std::sync::mpsc::Receiver<()>> = lock(&resolver_gate).take();
            if let Some(gate) = gate {
                entered.send(()).unwrap();
                gate.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            Ok(ev_client::Client::from_url(&url, "fixture").unwrap())
        }),
        Arc::new(|_| Ok(json!([]))),
    ));
    let fixture = Fixture::with(|config| {
        config.machine = Some(Arc::new(|| "near".into()));
        config.remote_children = Some(remote.clone());
    });
    let id = new_id();
    let parent = fixture.session("root", &id, None);
    let a = admitted_remote_fixture(&parent, false);
    let b = admitted_remote_fixture_named(&parent, false, "sibling");
    // Reservation may probe an earlier child; discard those timed-out setup sockets.
    while let Ok((socket, _)) = listener.accept() {
        drop(socket);
    }
    *lock(&gate_slot) = Some(released);
    let serve_stop = |child: &str, call: &str| {
        let binding = json!({"session":id,"call":call,"machine":"near"});
        let mut events = awaiting_events(
            child,
            &binding,
            &crate::delegation::derive(&format!("{child}/task")),
        );
        for event in &mut events {
            if event["input"]["text"] == "work" {
                event["input"]["text"] = json!("wait");
            }
        }
        let (socket, request) = next_remote_request(&listener);
        assert!(
            request.contains(&format!("{child}/events?after=0")),
            "{request}"
        );
        reply_to_remote(socket, "200 OK", &stream(events));
        let (socket, request) = next_remote_request(&listener);
        assert!(
            request.starts_with(&format!("POST /v1/sessions/{child}/commands ")),
            "{request}"
        );
        reply_to_remote(socket, "200 OK", "{}");
    };
    std::thread::scope(|scope| {
        let stop =
            |child: &str| parent.stop_child(child, true, &AtomicBool::new(false), &Instant::now);
        let a_ref = &a;
        let a_stop = scope.spawn(move || stop(a_ref));
        held.recv_timeout(Duration::from_secs(2)).unwrap();
        let b_ref = &b;
        let b_stop = scope.spawn(move || stop(b_ref));
        serve_stop(&b, "sibling");
        assert!(b_stop.join().unwrap().is_ok());
        release.send(()).unwrap();
        serve_stop(&a, "worker");
        assert!(a_stop.join().unwrap().is_ok());
    });
}

#[test]
fn foreground_stop_retries_after_fresh_observer_wins_claim() {
    use crate::RemoteChildren;
    use crate::remote_children::tests::{BEFORE_STOP_CLAIM, awaiting_events, stream};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let (_, remote) = loopback_remote(&listener, true);
    let fixture = Fixture::with(|config| {
        config.machine = Some(Arc::new(|| "near".into()));
        config.remote_children = Some(remote.clone());
    });
    let id = new_id();
    let parent = fixture.session("root", &id, None);
    let child = admitted_remote_fixture(&parent, false);
    let binding = json!({"session":id,"call":"worker","machine":"near"});
    let mut events = awaiting_events(
        &child,
        &binding,
        &crate::delegation::derive(&format!("{child}/task")),
    );
    for event in &mut events {
        if event["input"]["text"] == "work" {
            event["input"]["text"] = json!("wait");
        }
    }
    let body = stream(events);
    std::thread::scope(|scope| {
        let handle = crate::delegation::remote_handle("far", &child);
        let observer = remote.clone();
        let stop = scope.spawn(|| {
            BEFORE_STOP_CLAIM.set(Some(Box::new(move || {
                assert_eq!(
                    observer.observe(&handle, &AtomicBool::new(false)).unwrap()["turn"],
                    "turn"
                );
            })));
            parent.stop_child(&child, true, &AtomicBool::new(false), &Instant::now)
        });
        for _ in 0..3 {
            let (socket, request) = next_remote_request(&listener);
            assert!(request.contains("/events?after="), "{request}");
            reply_to_remote(socket, "200 OK", &body);
        }
        let (socket, request) = next_remote_request(&listener);
        assert!(request.starts_with("POST "), "{request}");
        reply_to_remote(socket, "200 OK", "{}");
        assert!(stop.join().unwrap().is_ok());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    });
}

#[test]
fn cold_stop_rejects_wrong_durable_task_or_parent() {
    use crate::remote_children::tests::{awaiting_events, stream};
    for now in [false, true] {
        for wrong_parent in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let (_, remote) = loopback_remote(&listener, true);
            let fixture = Fixture::with(|config| {
                config.machine = Some(Arc::new(|| "near".into()));
                config.remote_children = Some(remote.clone());
            });
            let id = new_id();
            let parent = fixture.session("root", &id, None);
            let child = admitted_remote_fixture(&parent, false);
            let binding = json!({"session":id,"call":if wrong_parent { "wrong" } else { "worker" },"machine":"near"});
            let mut events = awaiting_events(
                &child,
                &binding,
                &crate::delegation::derive(&format!("{child}/task")),
            );
            if wrong_parent {
                for event in &mut events {
                    if event["input"]["text"] == "work" {
                        event["input"]["text"] = json!("wait");
                    }
                }
            }
            let body = stream(events);
            std::thread::scope(|scope| {
                let stop = scope.spawn(|| {
                    parent.stop_child(&child, now, &AtomicBool::new(false), &Instant::now)
                });
                for _ in 0..if now { 1 } else { 2 } {
                    let (socket, request) = next_remote_request(&listener);
                    assert!(
                        request.contains("events?after=0"),
                        "unexpected mutation: {request}"
                    );
                    reply_to_remote(socket, "200 OK", &body);
                }
                assert_eq!(stop.join().unwrap().unwrap_err().code, ErrorCode::Conflict);
                assert_eq!(
                    listener.accept().unwrap_err().kind(),
                    std::io::ErrorKind::WouldBlock
                );
            });
        }
    }
}

#[test]
fn direct_stop_retires_unbound_replay_after_both_locks_release() {
    use crate::RemoteChildren;
    use crate::delegation::{derive, remote_handle};
    use crate::remote_children::tests::{
        BEFORE_FOLD, awaiting_events, probe_unbound_replay, stream,
    };

    for fail_marker in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let (_, remote) = loopback_remote(&listener, true);
        let fixture = Fixture::with(|config| {
            config.machine = Some(Arc::new(|| "near".into()));
            config.remote_children = Some(remote.clone());
        });
        let id = new_id();
        let parent = fixture.session("root", &id, None);
        let child = admitted_remote_fixture(&parent, false);
        let handle = remote_handle("far", &child);
        let binding = json!({"session":id,"call":"worker","machine":"near"});
        let mut events = awaiting_events(&child, &binding, &derive(&format!("{child}/task")));
        for event in &mut events {
            if event["input"]["text"] == "work" {
                event["input"]["text"] = json!("wait");
            }
        }
        let body = stream(events);
        std::thread::scope(|scope| {
            let seed = scope.spawn(|| remote.observe(&handle, &AtomicBool::new(false)));
            reply_to_remote(next_remote_request(&listener).0, "200 OK", &body);
            assert_eq!(seed.join().unwrap().unwrap()["seq"], 6);
            let weak = Arc::downgrade(&parent);
            let retired = probe_unbound_replay(&remote, &handle, move || {
                weak.upgrade()
                    .is_some_and(|parent| parent.inner.try_lock().is_ok())
            });

            let (folding, started) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel();
            let stale = scope.spawn(|| {
                BEFORE_FOLD.set(Some(Box::new(move || {
                    folding.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(5)).unwrap();
                })));
                remote.observe(&handle, &AtomicBool::new(false))
            });
            let (socket, request) = next_remote_request(&listener);
            assert!(request.contains("events?after=6 "), "{request}");
            reply_to_remote(socket, "200 OK", &stream(vec![]));
            started.recv_timeout(Duration::from_secs(3)).unwrap();
            if fail_marker {
                lock(&parent.inner).journal.fail_next_sync();
            }
            let stop = scope
                .spawn(|| parent.stop_child(&child, true, &AtomicBool::new(false), &Instant::now));
            let (socket, request) = next_remote_request(&listener);
            assert!(request.contains("events?after=0 "), "{request}");
            // the new binding is visible, but the cursor-zero replay cannot publish yet.
            let drop_locks = retired.try_recv().unwrap();
            release.send(()).unwrap();
            assert_eq!(
                stale.join().unwrap().unwrap_err().to_string(),
                "remote child observation was superseded"
            );
            {
                let owner = lock(&parent.inner);
                assert_eq!(owner.remote_stop_generations.get(&child), Some(&1));
                let delegation = owner
                    .state
                    .view
                    .delegations()
                    .iter()
                    .find(|d| d.child == child)
                    .unwrap();
                assert_eq!(delegation.stop_requested, !fail_marker);
            }
            reply_to_remote(socket, "200 OK", &body);
            let mut interrupt = None;
            wait(|| match listener.accept() {
                Ok((socket, _)) => {
                    interrupt = Some(socket);
                    true
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => false,
                Err(error) => panic!("accept: {error}"),
            });
            let mut interrupt = interrupt.unwrap();
            let (_, command) = crate::remote_children::tests::request(&mut interrupt);
            assert_eq!(
                command,
                json!({"type":"turn.interrupt","expect":{"turn":"turn"}})
            );
            reply_to_remote(interrupt, "200 OK", "{}");
            let result = stop.join().unwrap().unwrap();
            assert_eq!(
                result
                    .text
                    .contains("unable to record the stop for reconnect"),
                fail_marker
            );
            assert_eq!(drop_locks, (true, true));
        });
    }
}

fn accept_stop_interrupt(listener: &TcpListener) {
    let mut interrupt = None;
    wait(|| match listener.accept() {
        Ok((socket, _)) => {
            interrupt = Some(socket);
            true
        }
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => false,
        Err(error) => panic!("accept: {error}"),
    });
    let mut interrupt = interrupt.unwrap();
    let (_, command) = crate::remote_children::tests::request(&mut interrupt);
    assert_eq!(
        command,
        json!({"type":"turn.interrupt","expect":{"turn":"turn"}})
    );
    reply_to_remote(interrupt, "200 OK", "{}");
}

#[test]
fn admitted_stop_progresses_during_same_child_cold_read_and_fold() {
    use crate::RemoteChildren;
    use crate::remote_children::tests::{BEFORE_FOLD, awaiting_events, stream};
    for hold_fold in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let (_, remote) = loopback_remote(&listener, true);
        let fixture = Fixture::with(|config| {
            config.machine = Some(Arc::new(|| "near".into()));
            config.remote_children = Some(remote.clone());
        });
        let id = new_id();
        let parent = fixture.session("root", &id, None);
        let child = admitted_remote_fixture(&parent, false);
        let binding = json!({"session":id,"call":"worker","machine":"near"});
        let input = ev_protocol::Input {
            id: crate::delegation::derive(&format!("{child}/task")),
            text: "wait".into(),
            mode: "queue".into(),
            ..Default::default()
        };
        let mut events = awaiting_events(&child, &binding, &input.id);
        for event in &mut events {
            if event["input"]["text"] == "work" {
                event["input"]["text"] = json!("wait");
            }
        }
        let body = stream(events);
        let handle = crate::delegation::remote_handle("far", &child);
        let (folding, fold_started) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let observe = scope.spawn(|| {
                if hold_fold {
                    BEFORE_FOLD.set(Some(Box::new(move || {
                        folding.send(()).unwrap();
                        released.recv_timeout(Duration::from_secs(5)).unwrap();
                    })));
                }
                remote
                    .observe_bound(
                        &handle,
                        &binding,
                        &input,
                        false,
                        &AtomicBool::new(false),
                        &|action| {
                            action();
                            true
                        },
                    )
                    .is_none()
            });
            let (held, request) = next_remote_request(&listener);
            assert!(request.contains("events?after=0"), "{request}");
            let held = if hold_fold {
                reply_to_remote(held, "200 OK", &body);
                fold_started.recv_timeout(Duration::from_secs(3)).unwrap();
                None
            } else {
                Some(held)
            };
            let (done, stopped) = std::sync::mpsc::channel();
            let parent = &parent;
            let child = &child;
            scope.spawn(move || {
                done.send(parent.stop_child(child, true, &AtomicBool::new(false), &Instant::now))
                    .unwrap();
            });
            let (fresh, request) = next_remote_request(&listener);
            assert!(request.contains("events?after=0"), "{request}");
            reply_to_remote(fresh, "200 OK", &body);
            accept_stop_interrupt(&listener);
            assert!(
                stopped
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap()
                    .is_ok()
            );
            if let Some(held) = held {
                reply_to_remote(held, "200 OK", &body);
            }
            if hold_fold {
                release.send(()).unwrap();
            }
            assert!(
                observe.join().unwrap(),
                "superseded cold replay must return no evidence"
            );
        });
    }
}

#[test]
fn an_offline_stop_only_observes_when_the_target_returns() {
    for (immediate, restart) in [(false, false), (true, false), (false, true), (true, true)] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let (online, remote) = loopback_remote(&listener, !restart);
        let attach = |config: &mut Config| {
            config.machine = Some(Arc::new(|| "near".into()));
            config.remote_children = Some(remote.clone());
        };
        let fixture = Fixture::with(attach);
        let id = new_id();
        let parent = fixture.session("root", &id, None);
        let child = if restart {
            admitted_remote_fixture(&parent, false)
        } else {
            let result = delegate(&parent, "worker", json!({"task":"wait","machine":"far"}));
            assert!(!result.failed, "{}", result.text);
            ev_protocol::child_id(&id, "worker")
        };
        let cancel = AtomicBool::new(false);
        let creating = if restart {
            None
        } else {
            let (stream, line) = next_remote_request(&listener);
            assert!(line.starts_with("POST /v1/sessions "), "{line}");
            {
                let owner = lock(&parent.inner);
                let delegation = &owner.state.view.delegations()[0];
                assert_eq!(
                    delegation.remote_launch,
                    Some(ev_protocol::RemoteLaunch::Admitting)
                );
                assert!(!delegation.remote_reservation_ready);
            }
            online.store(false, Ordering::Release);
            Some(stream)
        };
        let error = parent
            .stop_child(&child, immediate, &cancel, &Instant::now)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable);
        if let Some(stream) = creating {
            // this refusal must not replace the Stop already in the journal.
            reply_to_remote(
                stream,
                "409 Conflict",
                r#"{"code":"conflict","error":"create refused"}"#,
            );
        }
        let manager = if restart {
            fixture.manager.shutdown().unwrap();
            drop(parent);
            let mut restarted = config(&fixture.root, fixture.router.clone());
            attach(&mut restarted);
            Manager::open(restarted).unwrap()
        } else {
            fixture.manager.clone()
        };
        online.store(true, Ordering::Release);
        let parent = manager.get(&id).unwrap();
        for _ in 0..2 {
            let (stream, line) = next_remote_request(&listener);
            assert!(
                line.starts_with(&format!("GET /v1/sessions/{child}/events?after=0 ")),
                "Stop (now={immediate}, restart={restart}) used {line}"
            );
            reply_to_remote(
                stream,
                "404 Not Found",
                r#"{"code":"not_found","error":"child journal is absent"}"#,
            );
        }
        assert!(!delegation_terminal(&parent, &child));
        assert!(parent.subagent_budget_snapshot().unwrap().reservations[&child].holds_slot());
        manager.shutdown().unwrap();
    }
}

#[test]
fn a_recovered_dispatch_marker_keeps_the_stopped_slot_without_sending() {
    for fail_sync in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let (online, remote) = loopback_remote(&listener, true);
        let attach = |config: &mut Config| {
            config.machine = Some(Arc::new(|| "near".into()));
            config.remote_children = Some(remote.clone());
        };
        let fixture = Fixture::with(attach);
        let id = new_id();
        let parent = fixture.session("root", &id, None);
        let child = admitted_remote_fixture(&parent, true);
        if fail_sync {
            lock(&parent.inner).journal.fail_next_sync();
            parent.resume_delegations();
            wait(|| lock(&parent.inner).broken.is_some());
            assert!(lock(&parent.inner).state.view.delegations()[0].remote_reservation_ready);
        } else {
            // recreate a committed claim immediately before a crash, with no worker to send it.
            parent.append(
                &mut lock(&parent.inner),
                "delegation",
                "delegation",
                json!({"action":"update","child":child,"status":"starting","remote_launch":"admitting"}),
                AppendClass::Normal,
            ).unwrap();
        }
        online.store(false, Ordering::Release);
        fixture.manager.shutdown().unwrap();
        drop(parent);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );

        let mut restarted = config(&fixture.root, fixture.router.clone());
        attach(&mut restarted);
        let manager = Manager::open(restarted).unwrap();
        let parent = manager.get(&id).unwrap();
        {
            let owner = lock(&parent.inner);
            assert_eq!(
                owner.state.view.delegations()[0].remote_launch,
                Some(ev_protocol::RemoteLaunch::Admitting)
            );
            assert!(!owner.state.view.delegations()[0].remote_reservation_ready);
        }
        let error = parent
            .stop_child(&child, true, &AtomicBool::new(false), &Instant::now)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable);
        online.store(true, Ordering::Release);
        let (stream, line) = next_remote_request(&listener);
        assert!(
            line.starts_with(&format!("GET /v1/sessions/{child}/events?after=0 ")),
            "{line}"
        );
        reply_to_remote(
            stream,
            "404 Not Found",
            r#"{"code":"not_found","error":"child journal is absent"}"#,
        );
        wait(|| {
            lock(&parent.inner).state.view.delegations()[0]
                .text
                .contains("child journal is absent")
        });
        assert!(!delegation_terminal(&parent, &child));
        assert!(parent.subagent_budget_snapshot().unwrap().reservations[&child].holds_slot());
        manager.shutdown().unwrap();
    }
}

#[test]
fn a_lost_launch_reply_can_resume_from_admitting_without_relaunching_the_task() {
    let machines = Arc::new(Machines::default());
    machines.1.store(true, Ordering::Release);
    let fixture = TwoServers::launch(machines.clone());
    wait(|| fixture.worker().requests().len() == 1);
    let child = id_of(&fixture.child);
    wait(|| lock(&fixture.parent.inner).state.view.delegations()[0].status == "unreachable");
    let input = kinds(&fixture.child, "input");
    assert_eq!(input.len(), 1);
    let fixture = fixture.restart_near(|_| {});
    assert_eq!(
        lock(&fixture.parent.inner).state.view.delegations()[0].remote_launch,
        Some(ev_protocol::RemoteLaunch::Admitting)
    );
    assert_eq!(
        fixture
            .parent
            .reconciled_subagent_budget(&AtomicBool::new(false))
            .unwrap()
            .active,
        1
    );
    wait(|| lock(&fixture.parent.inner).state.view.delegations()[0].status == "running");
    assert_eq!(kinds(&fixture.child, "input"), input);
    assert_eq!(lock(&machines.2).as_slice(), std::slice::from_ref(&child));
    fixture.worker().release.store(true, Ordering::Release);
    wait(|| delegation_terminal(&fixture.parent, &child));
    fixture.close();
}

#[test]
fn a_remote_child_that_takes_the_request_reports() {
    let remote = TwoServers::new();
    let (parent, child) = (&remote.parent, &remote.child);
    let id = id_of(child);
    let worker = remote.worker();
    worker.reply(call("more", "session_self", json!({})));
    worker.reply(Message {
        role: "assistant".into(),
        text: "stopped: built the first target only".into(),
        ..Message::default()
    });
    // the clock stands still: only the report ends the wait.
    let clock = Clock::new();
    let cancel = AtomicBool::new(false);
    let result = thread::scope(|scope| {
        let stopping = scope.spawn(|| parent.stop_child(&id, false, &cancel, &|| clock.now()));
        wait(|| request(child).is_some());
        release(&worker);
        finished(stopping, &cancel, parent).unwrap()
    });
    assert_eq!(
        result.text,
        format!(
            "subagent {id}: its turn ended after the stop request; results are delivered automatically at a safe turn boundary; status done"
        )
    );
    assert_eq!(result_of(child, "more")["skipped"], true);
    assert_eq!(turn_ends(child), ["done"]);
    wait(|| recorded(parent, |e| e["message"]["delegation"] == id).is_some());
    let delivery = recorded(parent, |e| e["message"]["delegation"] == id).unwrap();
    assert_eq!(
        text(&parent.events()[delivery]["message"], "text"),
        format!("Subagent {id} on far (done):\nstopped: built the first target only")
    );
    idle_after_turns(parent, 2);
    remote.close();
}

#[test]
fn a_remote_child_whose_server_refuses_the_request_is_interrupted() {
    let remote = TwoServers::new();
    let (parent, child) = (&remote.parent, &remote.child);
    let id = id_of(child);
    remote.machines.3.store(true, Ordering::Release);
    let started = Instant::now();
    let result = delegate(parent, "stop", stop(&id));
    assert!(!result.failed, "{}", result.text);
    assert_eq!(
        result.text,
        format!("subagent {id}: interrupted at once; status interrupted")
    );
    // the stop did not wait for a report that was never asked for.
    assert!(started.elapsed() < STOP_GRACE / 2);
    assert_eq!(request(child), None);
    wait(|| turn_ends(child) == ["interrupted"]);
    wait(|| status_of(parent, &id) == "interrupted");
    assert_eq!(remote.worker().requests().len(), 1);
    remote.close();
}

#[test]
fn a_cancel_while_the_request_fails_still_interrupts_a_remote_child() {
    let remote = TwoServers::new();
    let (parent, child) = (&remote.parent, &remote.child);
    let id = id_of(child);
    remote.machines.4.store(true, Ordering::Release);
    let clock = Clock::new();
    let cancel = AtomicBool::new(false);
    let result = parent
        .stop_child(&id, false, &cancel, &|| clock.now())
        .unwrap();
    assert!(cancel.load(Ordering::Acquire));
    assert_eq!(
        result.text,
        format!(
            "subagent {id}: interrupted with this turn, before it reported; status interrupted"
        )
    );
    wait(|| turn_ends(child) == ["interrupted"]);
    wait(|| status_of(parent, &id) == "interrupted");
    remote.close();
}

#[test]
fn now_interrupts_a_remote_child_whatever_the_turn_flag_says() {
    let remote = TwoServers::new();
    let (parent, child) = (&remote.parent, &remote.child);
    let id = id_of(child);
    let clock = Clock::new();
    // the parent's turn was cancelled as the stop began.
    let cancel = AtomicBool::new(true);
    let result = parent
        .stop_child(&id, true, &cancel, &|| clock.now())
        .unwrap();
    assert_eq!(
        result.text,
        format!("subagent {id}: interrupted at once; status interrupted")
    );
    wait(|| turn_ends(child) == ["interrupted"]);
    remote.close();
}

/// `remote` after its parent recorded a stop and sent the request, and its
/// server restarted, which ended the stop call with the parent's turn.
fn restarted_while_stopping(remote: TwoServers) -> TwoServers {
    let id = id_of(&remote.child);
    let status = status_of(&remote.parent, &id);
    remote
        .parent
        .append(
            &mut lock(&remote.parent.inner),
            "delegation",
            "delegation",
            json!({"action":"update","child":id,"status":status,"text":"","stop":true}),
            AppendClass::Normal,
        )
        .unwrap();
    let turn = lock(&remote.child.inner).state.turn.clone().unwrap();
    let asked = crate::delegation::stop_request(&id, &turn);
    remote.child.submit("parent", asked).unwrap();
    remote.restart_near(|_| {})
}

#[test]
fn a_parent_that_restarts_while_stopping_interrupts_the_child_once() {
    let remote = restarted_while_stopping(TwoServers::new());
    let id = id_of(&remote.child);
    let (parent, child) = (&remote.parent, &remote.child);
    wait(|| turn_ends(child) == ["interrupted"]);
    wait(|| status_of(parent, &id) == "interrupted");
    assert_eq!(remote.machines.5.load(Ordering::Acquire), 1);
    assert_eq!(remote.worker().requests().len(), 1);
    // the request went with the turn, and starts no other.
    let withdrawn = recorded(child, |e| {
        e["discard"]["input"] == request(child).unwrap()["id"]
    });
    let ended = recorded(child, |e| text(e, "type") == "turn.end");
    assert!(withdrawn.is_some_and(|at| Some(at) < ended));
    assert_eq!(kinds(child, "turn.start").len(), 1);
    remote.close();
}

#[test]
fn a_parent_that_restarts_interrupts_no_child_it_did_not_stop() {
    let remote = TwoServers::new().restart_near(|_| {});
    let id = id_of(&remote.child);
    // the follower observes the child again, and leaves it running.
    let worker = remote.worker();
    release(&worker);
    wait(|| turn_ends(&remote.child) == ["done"]);
    wait(|| status_of(&remote.parent, &id) == "done");
    assert_eq!(remote.machines.5.load(Ordering::Acquire), 0);
    remote.close();
}

#[test]
fn a_parent_that_restarts_leaves_a_later_turn_of_its_child_alone() {
    let remote = TwoServers::new();
    let id = id_of(&remote.child);
    let worker = remote.worker();
    // the stop is recorded, and the server goes down before it asks.
    let status = status_of(&remote.parent, &id);
    remote
        .parent
        .append(
            &mut lock(&remote.parent.inner),
            "delegation",
            "delegation",
            json!({"action":"update","child":id,"status":status,"text":"","stop":true}),
            AppendClass::Normal,
        )
        .unwrap();
    let remote = remote.restart_near(|child| {
        // the task ends while the parent is down, and a later turn starts.
        release(&worker);
        wait(|| turn_ends(child) == ["done"] && text(&child.info(), "status") == "idle");
        hold(&worker);
        let asked = worker.requests().len();
        child.submit("parent", input("later work")).unwrap();
        wait(|| worker.requests().len() == asked + 1);
    });
    let (parent, child) = (&remote.parent, &remote.child);
    // the follower saw the task was done and left the later turn alone.
    wait(|| status_of(parent, &id) == "done");
    assert_eq!(remote.machines.5.load(Ordering::Acquire), 0);
    assert!(lock(&child.inner).state.turn.is_some());
    assert_eq!(turn_ends(child), ["done"]);
    release(&worker);
    wait(|| turn_ends(child) == ["done", "done"]);
    remote.close();
}

#[test]
fn a_remote_result_lost_to_a_full_disk_still_reaches_the_idle_parent() {
    let remote = TwoServers::new();
    let child = id_of(&remote.child);
    wait(|| status_of(&remote.parent, &child) == "running");
    lock(&remote.parent.inner)
        .journal
        .fail_sync_for("delegation");
    release(&remote.worker());
    wait(|| lock(&remote.parent.inner).broken.is_some());
    remote.near.settle_stopped_work();
    assert!(delegation_terminal(&remote.parent, &child));
    idle_after_turns(&remote.parent, 2);
    assert!(lock(&remote.parent.inner).state.view.delegations()[0].delivered);
    remote.close();
}

#[test]
fn a_remote_child_that_a_failed_write_stopped_still_reports() {
    let remote = TwoServers::new();
    let id = id_of(&remote.child);
    lock(&remote.child.inner).journal.fail_next_sync();
    remote
        .child
        .set_meta(
            "parent",
            serde_json::from_value(json!({"title":"new"})).unwrap(),
        )
        .unwrap_err();
    wait(|| lock(&remote.child.inner).cancel.is_none());
    // its parent's server has nothing to end and leaves it running.
    remote.near.settle_stopped_work();
    assert_eq!(status_of(&remote.parent, &id), "running");
    remote.far.settle_stopped_work();
    assert_eq!(turn_ends(&remote.child), ["error"]);
    wait(|| status_of(&remote.parent, &id) == "error");
    idle_after_turns(&remote.parent, 2);
    assert_eq!(remote.worker().requests().len(), 1);
    remote.close();
}
