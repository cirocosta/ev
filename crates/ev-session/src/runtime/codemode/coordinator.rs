//! Turn-owned scheduling for deferred reads. Workers never journal.

use crate::read_budget::{Permit, ReadBudget, Reservation};
use ev_protocol::model::ToolCall;
use ev_protocol::{DeferredExecution, DeferredRead, Run, Time};
use ev_tools::ToolResult;
use ev_tools::codemode::{Data, DeferredCall, GraphDriver, GraphNode, Reply, ResolvedReply};
use ev_tools::files::coordination::Seen;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Instant;

type Work = Box<dyn FnOnce(&AtomicBool) -> (ToolResult, Data, Option<Seen>) + Send>;
type Task = Box<dyn FnOnce() -> Observation + Send>;

pub(super) struct Request {
    pub recipe: u32,
    pub call: ToolCall,
    pub work: Work,
}

impl Request {
    fn kind(&self) -> usize {
        budget_kind(&self.call.name)
    }
}

pub(super) struct Admission {
    pub recipe: u32,
    pub call: ToolCall,
    pub deferred: DeferredRead,
}

pub(super) struct Observation {
    pub result: ToolResult,
    pub data: Data,
    pub run: Option<Run>,
    pub execution: Option<DeferredExecution>,
    pub interrupted: bool,
    finished: Option<Instant>,
    pub(super) seen: Option<Seen>,
}

impl Observation {
    fn not_started(error: impl std::fmt::Display) -> Self {
        Self {
            result: ToolResult::failure(error),
            data: Data::FromText,
            run: None,
            execution: Some(DeferredExecution::NotStarted {}),
            interrupted: false,
            finished: None,
            seen: None,
        }
    }

    fn unknown() -> Self {
        Self {
            result: ToolResult::failure(
                "read worker ended without an observed outcome; outcome unknown",
            ),
            data: Data::FromText,
            run: None,
            execution: None,
            interrupted: true,
            finished: None,
            seen: None,
        }
    }

    fn joined(&mut self) {
        if let Some(DeferredExecution::Finished {
            joined_at,
            cleanup_ms,
            ..
        }) = &mut self.execution
        {
            *joined_at = chrono::Utc::now().into();
            *cleanup_ms = millis(self.finished.expect("finished worker clock").elapsed());
        }
    }
}

pub(super) trait Owner {
    fn check(&mut self) -> Result<(), String>;
    fn admit(&mut self, admission: &Admission) -> Result<(), String>;
    fn complete(
        &mut self,
        admission: &Admission,
        observation: &mut Observation,
    ) -> Result<(), String>;
}

struct Completion {
    index: usize,
    notify: mpsc::Sender<usize>,
    wake: Arc<ReadBudget>,
    also_wake: Option<Arc<ReadBudget>>,
}
impl Drop for Completion {
    fn drop(&mut self) {
        let _ = self.notify.send(self.index);
        self.wake.notify();
        if let Some(budget) = &self.also_wake {
            budget.notify();
        }
    }
}

struct Job {
    handle: JoinHandle<Observation>,
    permit: Permit,
}

/// Drop runs before any borrowed caller state can leave the coordinator.
/// It requests sibling cancellation before blocking in joins, including unwind.
struct Jobs {
    cancel: Arc<AtomicBool>,
    jobs: Vec<Option<Job>>,
}

impl Jobs {
    fn cancel(&self) {
        if !self.cancel.swap(true, Ordering::AcqRel) {
            ev_provider::wake_cancelled();
        }
    }

    fn join(&mut self, index: usize) -> Observation {
        let Job { handle, permit } = self.jobs[index].take().expect("one completion per job");
        let mut observation = handle.join().unwrap_or_else(|_| Observation::unknown());
        observation.joined();
        drop(permit);
        observation
    }
}

impl Drop for Jobs {
    fn drop(&mut self) {
        if self.jobs.iter().any(Option::is_some) {
            self.cancel();
        }
        for job in &mut self.jobs {
            if let Some(Job { handle, permit }) = job.take() {
                let _ = handle.join();
                drop(permit);
            }
        }
    }
}

fn millis(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn execute(work: Work, cancel: &AtomicBool, ready_at: Instant) -> Observation {
    let start = chrono::Utc::now().into();
    let clock = Instant::now();
    let queue_ms = millis(clock.saturating_duration_since(ready_at));
    let (result, data, seen) =
        catch_unwind(AssertUnwindSafe(|| work(cancel))).unwrap_or_else(|_| {
            (
                ToolResult::failure("internal read worker panic"),
                Data::FromText,
                None,
            )
        });
    let finished = Instant::now();
    let finished_at = chrono::Utc::now().into();
    Observation {
        // A joined worker reported an outcome, even if cancelled.
        interrupted: false,
        result,
        data,
        run: Some(Run {
            start,
            duration_ms: i64::try_from(finished.duration_since(clock).as_millis())
                .unwrap_or(i64::MAX),
        }),
        execution: Some(DeferredExecution::Finished {
            queue_ms,
            finished_at,
            // replaced only after the coordinator's real join.
            joined_at: finished_at,
            cleanup_ms: 0,
        }),
        finished: Some(finished),
        seen,
    }
}

#[derive(Clone, Copy)]
pub(super) struct Demand {
    stage: u32,
    max_reply_bytes: usize,
    from_calls: bool,
    clock: Instant,
    at: Time,
}
impl Demand {
    pub(super) fn new(stage: u32, max_reply_bytes: usize) -> Self {
        Self {
            stage,
            max_reply_bytes,
            from_calls: false,
            clock: Instant::now(),
            at: chrono::Utc::now().into(),
        }
    }

    pub(super) fn with_call_origin(mut self, from_calls: bool) -> Self {
        self.from_calls = from_calls;
        self
    }
}

fn budget_kind(name: &str) -> usize {
    usize::from(!ev_protocol::deferred_local_read(name))
}

pub(super) struct Graph<'a> {
    pub blocked: Vec<GraphNode>,
    pub driver: &'a mut dyn GraphDriver,
    pub prepare: &'a mut dyn FnMut(DeferredCall) -> Result<Request, String>,
}

impl Graph<'_> {
    fn promote(
        &mut self,
        completed: u32,
        pending: &mut Vec<(Request, Instant)>,
    ) -> Result<(), String> {
        self.blocked
            .extract_if(.., |node| {
                node.dependencies
                    .iter()
                    .all(|id| completed & (1 << id) != 0)
            })
            .try_for_each(|node| {
                let ready_at = Instant::now();
                let call = self.driver.materialize(node.recipe)?;
                pending.push(((self.prepare)(call)?, ready_at));
                Ok::<_, String>(())
            })?;
        pending.sort_by_key(|(request, _)| request.recipe);
        Ok(())
    }
}

pub(super) struct Schedule<'a> {
    pub ready: Vec<Request>,
    pub graph: Option<Graph<'a>>,
}

impl From<Vec<Request>> for Schedule<'_> {
    fn from(ready: Vec<Request>) -> Self {
        Self { ready, graph: None }
    }
}

pub(super) fn run(
    owner: &mut impl Owner,
    budgets: [&Arc<ReadBudget>; 2],
    schedule: Schedule<'_>,
    demand: Demand,
) -> Result<Vec<ResolvedReply>, String> {
    run_with(owner, budgets, schedule, demand, 8, |task| {
        thread::Builder::new().name("ev-read".into()).spawn(task)
    })
}

fn run_with<'a>(
    owner: &mut impl Owner,
    budgets: [&Arc<ReadBudget>; 2],
    schedule: impl Into<Schedule<'a>>,
    demand: Demand,
    per_program: usize,
    mut spawn: impl FnMut(Task) -> std::io::Result<JoinHandle<Observation>>,
) -> Result<Vec<ResolvedReply>, String> {
    let Some(mut batch) = Batch::new(owner, budgets, schedule.into(), demand, per_program)? else {
        return Ok(Vec::new());
    };
    batch.run(&mut spawn);
    match batch.failure.map(|(_, error)| error).or(batch.stop) {
        Some(error) => Err(error),
        None => Ok(batch.replies),
    }
}

/// The reads one program demanded together, run until all have ended.
struct Batch<'a, 'graph, O> {
    // first, so that dropping a batch joins its workers before anything else.
    jobs: Jobs,
    owner: &'a mut O,
    /// The budgets of local and remote reads, by `budget_kind`.
    budgets: [&'a Arc<ReadBudget>; 2],
    reservations: [Option<Reservation>; 2],
    /// The budget to wait on while no read is pending.
    primary: usize,
    /// Whether it needs both budgets, so that either can unblock it.
    mixed: bool,
    demand: Demand,
    per_program: usize,
    graph: Option<Graph<'graph>>,
    /// Reads that may start, and since when.
    pending: Vec<(Request, Instant)>,
    /// Every read that started, with its budget kind.
    admissions: Vec<(Admission, usize)>,
    send: mpsc::Sender<usize>,
    receive: mpsc::Receiver<usize>,
    active: usize,
    /// A bit for each graph recipe whose reply was accepted.
    completed: u32,
    replies: Vec<ResolvedReply>,
    captured: usize,
    /// Why the batch itself can't go on.
    stop: Option<String>,
    /// The failed read that comes first in the program.
    failure: Option<(u32, String)>,
}

impl<'a, 'graph, O: Owner> Batch<'a, 'graph, O> {
    /// `None` when there is nothing to read.
    fn new(
        owner: &'a mut O,
        budgets: [&'a Arc<ReadBudget>; 2],
        Schedule { ready, graph }: Schedule<'graph>,
        mut demand: Demand,
        per_program: usize,
    ) -> Result<Option<Self>, String> {
        let mut counts = [0; 2];
        for request in &ready {
            counts[request.kind()] += 1;
        }
        for node in graph.iter().flat_map(|graph| &graph.blocked) {
            counts[budget_kind(&node.name)] += 1;
        }
        // A blocked GitHub read still makes this a mixed or remote batch.
        let per_program = if counts[1] == 0 {
            per_program
        } else {
            per_program.min(4)
        };
        let total = counts.iter().sum();
        if total > 32 || demand.stage >= 32 || per_program == 0 {
            return Err("invalid deferred read batch bounds".into());
        }
        if total == 0 {
            return Ok(None);
        }
        let mut reservations = [None, None];
        if !demand.from_calls {
            for (kind, count) in counts
                .into_iter()
                .enumerate()
                .filter(|(_, count)| *count != 0)
            {
                reservations[kind] = Some(budgets[kind].reserve(count)?);
            }
            demand.max_reply_bytes = demand
                .max_reply_bytes
                .min(ev_tools::codemode::MAX_RESOLVED_BYTES);
        }
        let (send, receive) = mpsc::channel();
        Ok(Some(Self {
            jobs: Jobs {
                cancel: Arc::new(AtomicBool::new(false)),
                jobs: Vec::with_capacity(total),
            },
            owner,
            budgets,
            reservations,
            primary: usize::from(counts[0] == 0),
            mixed: counts[0] != 0 && counts[1] != 0,
            demand,
            per_program,
            graph,
            replies: Vec::with_capacity(ready.len()),
            pending: ready
                .into_iter()
                .map(|request| (request, demand.clock))
                .collect(),
            admissions: Vec::with_capacity(total),
            send,
            receive,
            active: 0,
            completed: 0,
            captured: 0,
            stop: None,
            failure: None,
        }))
    }

    fn run(&mut self, spawn: &mut impl FnMut(Task) -> std::io::Result<JoinHandle<Observation>>) {
        loop {
            // Wait on pending capacity, or on a completion if all reads are admitted.
            let first = self.pending.first();
            let budget = self.budgets[first.map_or(self.primary, |(request, _)| request.kind())];
            let generation = budget.generation();
            while let Ok(index) = self.receive.try_recv() {
                self.settle(index);
            }
            if !self.ending()
                && let Err(error) = self.owner.check()
            {
                self.stop(error);
            }
            if !self.ending()
                && let Some(graph) = &mut self.graph
                && let Err(error) = graph.promote(self.completed, &mut self.pending)
            {
                self.stop(error);
            }
            if self.ending() {
                self.replies.clear();
                if self.active == 0 {
                    return;
                }
            } else if self.start_next(spawn) {
                // Recheck completions before replenishing another slot.
                continue;
            } else if self.pending.is_empty() && self.active == 0 {
                if self
                    .graph
                    .as_ref()
                    .is_some_and(|graph| !graph.blocked.is_empty())
                {
                    self.stop = Some("deferred graph has unresolved dependencies".into());
                }
                return;
            }
            // The existing timed wait also rechecks the other pool for mixed demands.
            budget.wait(generation);
        }
    }

    fn ending(&self) -> bool {
        self.stop.is_some() || self.failure.is_some()
    }

    fn stop(&mut self, error: String) {
        self.stop.get_or_insert(error);
        self.jobs.cancel();
    }

    fn fail(&mut self, index: usize, observation: &Observation) {
        let admission = &self.admissions[index].0;
        if self
            .failure
            .as_ref()
            .is_none_or(|(recipe, _)| admission.recipe < *recipe)
        {
            let message = format!(
                "{} failed: {}",
                admission.call.name,
                ev_tools::cap_at(&observation.result.text, 2048)
            );
            self.failure = Some((admission.recipe, message));
        }
        self.jobs.cancel();
    }

    fn release(&mut self, kind: usize) {
        if let Some(reservation) = &mut self.reservations[kind] {
            reservation.complete();
        }
    }

    /// Record the end of a read whose worker reported it.
    fn settle(&mut self, index: usize) {
        let mut observation = self.jobs.join(index);
        self.active -= 1;
        self.release(self.admissions[index].1);
        if observation.result.failed && !observation.result.cancelled {
            self.fail(index, &observation);
        }
        self.complete(index, &mut observation);
        if !self.ending()
            && let Err(error) = self.accept(index, observation)
        {
            self.stop(error);
        }
    }

    fn complete(&mut self, index: usize, observation: &mut Observation) {
        if let Err(error) = self.owner.complete(&self.admissions[index].0, observation) {
            self.stop(error);
        }
    }

    /// Hand a read's reply to the program, within its byte limit.
    fn accept(&mut self, index: usize, observation: Observation) -> Result<(), String> {
        let recipe = self.admissions[index].0.recipe;
        let reply = Reply {
            text: observation.result.text,
            data: observation.data,
        };
        let room = self.demand.max_reply_bytes.saturating_sub(self.captured);
        self.captured += if self.demand.from_calls {
            reply.call_payload_bytes(room)?
        } else {
            reply.retained_bytes(room)?
        };
        let reply = ResolvedReply { recipe, reply };
        let Some(graph) = &mut self.graph else {
            self.replies.push(reply);
            return Ok(());
        };
        if observation.result.cancelled {
            return Err("deferred graph read cancelled".into());
        }
        graph.driver.accept(reply)?;
        self.completed |= 1 << recipe;
        Ok(())
    }

    /// Start the first pending read that has capacity; whether one left the
    /// queue, started or not.
    fn start_next(
        &mut self,
        spawn: &mut impl FnMut(Task) -> std::io::Result<JoinHandle<Observation>>,
    ) -> bool {
        if self.active >= self.per_program {
            return false;
        }
        let Some((position, kind, permit)) =
            self.pending
                .iter()
                .enumerate()
                .find_map(|(i, (request, _))| {
                    let kind = request.kind();
                    self.budgets[kind]
                        .try_start()
                        .map(|permit| (i, kind, permit))
                })
        else {
            return false;
        };
        let (Request { recipe, call, work }, ready_at) = self.pending.remove(position);
        let admission = Admission {
            recipe,
            call,
            deferred: DeferredRead {
                recipe,
                stage: self.demand.stage,
                demanded_at: self.demand.at,
            },
        };
        if let Err(error) = self.owner.admit(&admission) {
            self.stop(error);
            return true;
        }
        let index = self.admissions.len();
        self.admissions.push((admission, kind));
        let cancel = self.jobs.cancel.clone();
        let notify = self.send.clone();
        let wake = self.budgets[kind].clone();
        let also_wake = self.mixed.then(|| self.budgets[1 - kind].clone());
        let task: Task = Box::new(move || {
            // notify even if unexpected observation code panics, but not for
            // a task that never ran.
            let _completion = Completion {
                index,
                notify,
                wake,
                also_wake,
            };
            execute(work, &cancel, ready_at)
        });
        match spawn(task) {
            Ok(handle) => {
                self.jobs.jobs.push(Some(Job { handle, permit }));
                self.active += 1;
            }
            Err(error) => {
                self.jobs.jobs.push(None);
                drop(permit);
                self.release(kind);
                let mut observation =
                    Observation::not_started(format!("could not start read worker: {error}"));
                self.fail(index, &observation);
                self.complete(index, &mut observation);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    const WATCHDOG: Duration = Duration::from_secs(5);

    #[derive(Debug, PartialEq, Eq)]
    enum Event {
        Admitted(u32),
        Entered(u32),
        Completed(u32, bool),
        Cancelled(u32),
    }

    struct FakeOwner {
        events: mpsc::Sender<Event>,
        stop: Arc<AtomicBool>,
        admission_failure: Option<u32>,
        result_failure: Option<u32>,
        exits: Vec<Arc<AtomicBool>>,
        outcomes: Arc<Mutex<Vec<(u32, bool)>>>,
    }

    impl Owner for FakeOwner {
        fn check(&mut self) -> Result<(), String> {
            if self.stop.load(Ordering::Acquire) {
                Err("cancelled".into())
            } else {
                Ok(())
            }
        }
        fn admit(&mut self, a: &Admission) -> Result<(), String> {
            if self.admission_failure == Some(a.recipe) {
                return Err("admission append failed".into());
            }
            self.events.send(Event::Admitted(a.recipe)).unwrap();
            Ok(())
        }
        fn complete(&mut self, a: &Admission, o: &mut Observation) -> Result<(), String> {
            if let Some(exit) = self.exits.get(a.recipe as usize) {
                assert!(
                    exit.load(Ordering::Acquire),
                    "worker must be joined before result publication"
                );
            }
            self.outcomes
                .lock()
                .unwrap()
                .push((a.recipe, o.result.failed));
            self.events
                .send(Event::Completed(a.recipe, o.result.failed))
                .unwrap();
            if self.result_failure == Some(a.recipe) {
                Err("result append failed".into())
            } else {
                Ok(())
            }
        }
    }

    fn owner(events: &mpsc::Sender<Event>) -> FakeOwner {
        FakeOwner {
            events: events.clone(),
            stop: Arc::new(AtomicBool::new(false)),
            admission_failure: None,
            result_failure: None,
            exits: Vec::new(),
            outcomes: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn request(
        recipe: u32,
        events: &mpsc::Sender<Event>,
        failed: bool,
        bytes: usize,
    ) -> (Request, mpsc::Sender<()>) {
        let (release, gate) = mpsc::channel();
        let events = events.clone();
        (
            Request {
                recipe,
                call: ToolCall {
                    id: format!("read-{recipe}"),
                    name: "read_file".into(),
                    arguments: serde_json::json!({"path":"fixture"}),
                },
                work: Box::new(move |cancel| {
                    events.send(Event::Entered(recipe)).unwrap();
                    let deadline = Instant::now() + WATCHDOG;
                    let mut observed_cancel = false;
                    loop {
                        if cancel.load(Ordering::Acquire) && !observed_cancel {
                            observed_cancel = true;
                            events.send(Event::Cancelled(recipe)).unwrap();
                        }
                        assert!(Instant::now() < deadline, "fixture release watchdog");
                        match gate.recv_timeout(Duration::from_millis(1)) {
                            Ok(()) => break,
                            Err(mpsc::RecvTimeoutError::Timeout) => (),
                            Err(error) => panic!("fixture gate: {error}"),
                        }
                    }
                    (
                        ToolResult {
                            text: if failed {
                                format!("failure-{recipe}")
                            } else {
                                "x".repeat(bytes)
                            },
                            failed,
                            ..Default::default()
                        },
                        Data::FromText,
                        None,
                    )
                }),
            },
            release,
        )
    }

    fn entered(events: &mpsc::Receiver<Event>, count: usize) {
        let mut admissions = std::collections::BTreeSet::new();
        let mut entries = 0;
        while entries < count {
            match events.recv_timeout(WATCHDOG).unwrap() {
                Event::Admitted(recipe) => {
                    admissions.insert(recipe);
                }
                Event::Entered(recipe) => {
                    assert!(
                        admissions.contains(&recipe),
                        "admission must precede execution"
                    );
                    entries += 1;
                }
                event => panic!("unexpected {event:?}"),
            }
        }
    }

    #[test]
    fn local_resolve_width_eval() {
        for (label, width) in [("baseline", 4), ("candidate", 8)] {
            let (send, events) = mpsc::channel();
            let mut owner = owner(&send);
            let budget = Arc::new(ReadBudget::new(16, 64));
            let (requests, gates): (Vec<_>, Vec<_>) = (0..8)
                .map(|recipe| request(recipe, &send, false, 1))
                .unzip();
            let worker = thread::spawn(move || {
                let demand = Demand::new(0, 1024);
                if label == "candidate" {
                    run(&mut owner, [&budget, &budget], requests.into(), demand)
                } else {
                    run_with(
                        &mut owner,
                        [&budget, &budget],
                        requests,
                        demand,
                        4,
                        |task| thread::Builder::new().spawn(task),
                    )
                }
            });
            let mut waves = 0;
            for batch in gates.chunks(width) {
                let mut started = 0;
                while started < batch.len() {
                    match events.recv_timeout(WATCHDOG).unwrap() {
                        Event::Entered(_) => started += 1,
                        Event::Admitted(_) | Event::Completed(_, false) => (),
                        event => panic!("unexpected {event:?}"),
                    }
                }
                for release in batch.iter().rev() {
                    release.send(()).unwrap();
                }
                waves += 1;
            }
            let replies = worker.join().unwrap().unwrap();
            // the coordinator returns completion order; Lisp resolves by recipe.
            let mut recipes: Vec<_> = replies.iter().map(|r| r.recipe).collect();
            recipes.sort_unstable();
            assert_eq!(recipes, (0..8).collect::<Vec<_>>());
            println!(
                "local resolve {label}: reads={} configured_width={width} gated_waves={waves}",
                replies.len()
            );
        }
    }

    #[test]
    fn independent_reads_overlap_reverse_completion_and_join_before_publication() {
        let (send, events) = mpsc::channel();
        let mut owner = owner(&send);
        let exits: Vec<_> = (0..2).map(|_| Arc::new(AtomicBool::new(false))).collect();
        owner.exits = exits.clone();
        let budget = Arc::new(ReadBudget::new(2, 4));
        let (a, release_a) = request(0, &send, false, 1);
        let (b, release_b) = request(1, &send, false, 1);
        let handle = thread::spawn(move || {
            let mut index = 0;
            run_with(
                &mut owner,
                [&budget, &budget],
                vec![a, b],
                Demand::new(0, 1024),
                2,
                |task| {
                    let exited = exits[index].clone();
                    index += 1;
                    thread::Builder::new().spawn(move || {
                        let result = task();
                        exited.store(true, Ordering::Release);
                        result
                    })
                },
            )
        });
        entered(&events, 2);
        release_b.send(()).unwrap();
        assert_eq!(
            events.recv_timeout(WATCHDOG).unwrap(),
            Event::Completed(1, false)
        );
        release_a.send(()).unwrap();
        assert_eq!(
            events.recv_timeout(WATCHDOG).unwrap(),
            Event::Completed(0, false)
        );
        let replies = handle.join().unwrap().unwrap();
        assert_eq!(replies.iter().map(|r| r.recipe).collect::<Vec<_>>(), [1, 0]);
    }

    #[test]
    fn graph_queue_time_starts_at_promotion_for_blocked_reads() {
        struct Driver;
        impl GraphDriver for Driver {
            fn materialize(&mut self, recipe: u32) -> Result<DeferredCall, String> {
                Ok(DeferredCall {
                    recipe,
                    name: "read_file".into(),
                    arguments: "{}".into(),
                    from_call: false,
                })
            }
            fn accept(&mut self, _: ResolvedReply) -> Result<(), String> {
                Ok(())
            }
        }

        let (send, _events) = mpsc::channel();
        let ready = |recipe| {
            let (request, release) = request(recipe, &send, false, 1);
            release.send(()).unwrap();
            request
        };
        let budget = Arc::new(ReadBudget::new(1, 2));
        let mut demand = Demand::new(0, 1024);
        demand.clock -= Duration::from_secs(1);
        let mut queue_origins = Vec::new();
        run_with(
            &mut owner(&send),
            [&budget, &budget],
            Schedule {
                ready: vec![ready(0)],
                graph: Some(Graph {
                    blocked: vec![GraphNode {
                        recipe: 1,
                        name: "read_file".into(),
                        dependencies: vec![0],
                    }],
                    driver: &mut Driver,
                    prepare: &mut |call| Ok(ready(call.recipe)),
                }),
            },
            demand,
            1,
            |task| {
                // Recover the queue origin relative to demand from the same
                // monotonic clock, independent of worker or scheduler delays.
                let observation = task();
                let Some(DeferredExecution::Finished { queue_ms, .. }) = observation.execution
                else {
                    panic!("expected a finished read");
                };
                let elapsed = millis(observation.finished.unwrap().duration_since(demand.clock));
                let run_ms = u64::try_from(observation.run.as_ref().unwrap().duration_ms).unwrap();
                queue_origins.push(elapsed - queue_ms - run_ms);
                Ok(thread::spawn(move || observation))
            },
        )
        .unwrap();
        assert_eq!(queue_origins.len(), 2);
        assert!(queue_origins[0] <= 1, "{queue_origins:?}");
        assert!(queue_origins[1] >= 1000, "{queue_origins:?}");
    }

    fn track(
        request: &mut Request,
        shared: Arc<std::sync::atomic::AtomicUsize>,
        peak: Arc<std::sync::atomic::AtomicUsize>,
    ) {
        let work = std::mem::replace(&mut request.work, Box::new(|_| unreachable!()));
        request.work = Box::new(move |cancel| {
            struct Active(Arc<std::sync::atomic::AtomicUsize>);
            impl Drop for Active {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::AcqRel);
                }
            }
            let active = shared.fetch_add(1, Ordering::AcqRel) + 1;
            peak.fetch_max(active, Ordering::AcqRel);
            let _active = Active(shared);
            work(cancel)
        });
    }

    #[test]
    fn two_programs_share_active_bound_and_each_obeys_its_own_bound() {
        use std::sync::atomic::AtomicUsize;
        let (send, events) = mpsc::channel();
        let budget = Arc::new(ReadBudget::new(3, 6));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut releases = Vec::new();
        let mut batches = [Vec::new(), Vec::new()];
        for recipe in 0..6 {
            let (mut read, release) = request(recipe, &send, false, 1);
            track(&mut read, active.clone(), peak.clone());
            batches[(recipe / 3) as usize].push(read);
            releases.push(release);
        }
        let handles: Vec<_> = batches
            .into_iter()
            .map(|batch| {
                let mut owner = owner(&send);
                let budget = budget.clone();
                thread::spawn(move || {
                    run_with(
                        &mut owner,
                        [&budget, &budget],
                        batch,
                        Demand::new(0, 4096),
                        2,
                        |task| thread::Builder::new().spawn(task),
                    )
                })
            })
            .collect();
        let mut admitted = std::collections::BTreeSet::new();
        let mut entries = std::collections::BTreeSet::new();
        while entries.len() < 3 {
            match events.recv_timeout(WATCHDOG).unwrap() {
                Event::Admitted(recipe) => {
                    admitted.insert(recipe);
                }
                Event::Entered(recipe) => {
                    assert!(admitted.contains(&recipe));
                    entries.insert(recipe);
                }
                event => panic!("unexpected {event:?}"),
            }
        }
        assert_eq!(active.load(Ordering::Acquire), 3);
        assert!(entries.iter().filter(|&&r| r < 3).count() <= 2);
        assert!(entries.iter().filter(|&&r| r >= 3).count() <= 2);
        // Both programs are blocked in real work; only a released slot can
        // permit another entry. Notifications replenish without a fixed wave.
        let first_entry = *entries.first().unwrap();
        releases[first_entry as usize].send(()).unwrap();
        loop {
            if let Event::Entered(recipe) = events.recv_timeout(WATCHDOG).unwrap() {
                assert!(!entries.contains(&recipe));
                break;
            }
        }
        for (recipe, release) in releases.iter().enumerate() {
            if recipe != first_entry as usize {
                let _ = release.send(());
            }
        }
        for handle in handles {
            assert!(handle.join().unwrap().is_ok());
        }
        assert_eq!(peak.load(Ordering::Acquire), 3);
        assert_eq!(active.load(Ordering::Acquire), 0);
        assert!(budget.reserve(6).is_ok());
        assert!(budget.reserve(7).is_err());
    }

    #[test]
    fn failure_stops_queued_admission_drains_and_selects_construction_order() {
        let (send, events) = mpsc::channel();
        let mut owner = owner(&send);
        let budget = Arc::new(ReadBudget::new(2, 3));
        let (a, release_a) = request(0, &send, true, 1);
        let (b, release_b) = request(1, &send, true, 1);
        let (c, _release_c) = request(2, &send, false, 1);
        let handle = thread::spawn(move || {
            run_with(
                &mut owner,
                [&budget, &budget],
                vec![a, b, c],
                Demand::new(0, 1024),
                2,
                |task| thread::Builder::new().spawn(task),
            )
        });
        entered(&events, 2);
        release_b.send(()).unwrap();
        assert_eq!(
            events.recv_timeout(WATCHDOG).unwrap(),
            Event::Completed(1, true)
        );
        assert_eq!(events.recv_timeout(WATCHDOG).unwrap(), Event::Cancelled(0));
        assert!(!handle.is_finished(), "owner must drain blocked sibling");
        release_a.send(()).unwrap();
        assert_eq!(
            events.recv_timeout(WATCHDOG).unwrap(),
            Event::Completed(0, true)
        );
        assert!(handle.join().unwrap().unwrap_err().contains("failure-0"));
        assert!(
            events.try_recv().is_err(),
            "queued read must not be admitted"
        );
    }

    #[test]
    fn aggregate_exhaustion_retains_truthful_success_and_drains() {
        let (send, events) = mpsc::channel();
        let mut owner = owner(&send);
        let outcomes = owner.outcomes.clone();
        let budget = Arc::new(ReadBudget::new(2, 3));
        let (a, release_a) = request(0, &send, false, 1024);
        let (b, release_b) = request(1, &send, false, 1);
        let (c, _release_c) = request(2, &send, false, 1);
        let handle = thread::spawn(move || {
            run_with(
                &mut owner,
                [&budget, &budget],
                vec![a, b, c],
                Demand::new(0, 100),
                2,
                |task| thread::Builder::new().spawn(task),
            )
        });
        entered(&events, 2);
        release_a.send(()).unwrap();
        assert_eq!(
            events.recv_timeout(WATCHDOG).unwrap(),
            Event::Completed(0, false)
        );
        assert_eq!(events.recv_timeout(WATCHDOG).unwrap(), Event::Cancelled(1));
        assert!(!handle.is_finished());
        release_b.send(()).unwrap();
        assert_eq!(
            events.recv_timeout(WATCHDOG).unwrap(),
            Event::Completed(1, false)
        );
        assert!(handle.join().unwrap().is_err());
        assert_eq!(*outcomes.lock().unwrap(), [(0, false), (1, false)]);
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn result_append_failure_cancels_owned_siblings_without_turn_cancel() {
        let (send, events) = mpsc::channel();
        let mut owner = owner(&send);
        owner.result_failure = Some(0);
        let turn_cancel = owner.stop.clone();
        let budget = Arc::new(ReadBudget::new(2, 3));
        let (a, release_a) = request(0, &send, false, 1);
        let (b, release_b) = request(1, &send, false, 1);
        let handle = thread::spawn(move || {
            run_with(
                &mut owner,
                [&budget, &budget],
                vec![a, b],
                Demand::new(0, 1024),
                2,
                |task| thread::Builder::new().spawn(task),
            )
        });
        entered(&events, 2);
        release_a.send(()).unwrap();
        assert_eq!(
            events.recv_timeout(WATCHDOG).unwrap(),
            Event::Completed(0, false)
        );
        assert_eq!(events.recv_timeout(WATCHDOG).unwrap(), Event::Cancelled(1));
        assert!(!turn_cancel.load(Ordering::Acquire));
        release_b.send(()).unwrap();
        assert_eq!(
            events.recv_timeout(WATCHDOG).unwrap(),
            Event::Completed(1, false)
        );
        assert!(
            handle
                .join()
                .unwrap()
                .unwrap_err()
                .contains("result append failed")
        );
    }

    #[test]
    fn admission_failure_and_spawn_failure_have_no_execution() {
        for failed_spawn in [false, true] {
            let (send, events) = mpsc::channel();
            let mut owner = owner(&send);
            owner.admission_failure = (!failed_spawn).then_some(0);
            let budget = Arc::new(ReadBudget::new(1, 1));
            let (read, _release) = request(0, &send, false, 1);
            let result = run_with(
                &mut owner,
                [&budget, &budget],
                vec![read],
                Demand::new(0, 1024),
                1,
                |_task| Err(std::io::Error::other("fixture spawn failure")),
            );
            assert!(result.is_err());
            let observed: Vec<_> = events.try_iter().collect();
            if failed_spawn {
                assert_eq!(observed, [Event::Admitted(0), Event::Completed(0, true)]);
            } else {
                assert_eq!(observed.len(), 0);
            }
            assert!(budget.reserve(1).is_ok());
            assert!(budget.try_start().is_some());
        }
    }

    #[test]
    fn external_cancel_while_capacity_waiting_starts_nothing() {
        let (send, events) = mpsc::channel();
        let mut owner = owner(&send);
        let cancel = owner.stop.clone();
        let budget = Arc::new(ReadBudget::new(1, 2));
        let _hold = budget.try_start().unwrap();
        let (read, _release) = request(0, &send, false, 1);
        // Set external cancel after the whole outstanding reservation is held.
        let (ready, waiting) = mpsc::channel();
        let wrapped_budget = budget.clone();
        let handle = thread::spawn(move || {
            ready.send(()).unwrap();
            run_with(
                &mut owner,
                [&wrapped_budget, &wrapped_budget],
                vec![read],
                Demand::new(0, 1024),
                1,
                |task| thread::Builder::new().spawn(task),
            )
        });
        waiting.recv_timeout(WATCHDOG).unwrap();
        cancel.store(true, Ordering::Release);
        budget.notify();
        assert!(handle.join().unwrap().unwrap_err().contains("cancelled"));
        assert!(events.try_recv().is_err());
        assert!(budget.reserve(2).is_ok());
    }

    #[test]
    fn dropping_joined_jobs_does_not_cancel() {
        let cancel = Arc::new(AtomicBool::new(false));
        let budget = Arc::new(ReadBudget::new(1, 1));
        let mut jobs = Jobs {
            cancel: cancel.clone(),
            jobs: vec![Some(Job {
                handle: thread::spawn(Observation::unknown),
                permit: budget.try_start().unwrap(),
            })],
        };
        jobs.join(0);
        drop(jobs);
        assert!(!cancel.load(Ordering::Acquire));
    }

    #[test]
    fn dropping_jobs_wakes_a_registered_read() {
        use std::future::Future as _;
        use std::task::{Context, Wake, Waker};

        struct Signal(AtomicBool);
        impl Wake for Signal {
            fn wake(self: Arc<Self>) {
                self.0.store(true, Ordering::Release);
            }
        }

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let _entered = runtime.enter();
        let budget = Arc::new(ReadBudget::new(1, 1));
        let jobs = Jobs {
            cancel: Arc::new(AtomicBool::new(false)),
            jobs: vec![Some(Job {
                handle: thread::spawn(Observation::unknown),
                permit: budget.try_start().unwrap(),
            })],
        };
        let cancel = jobs.cancel.clone();
        let mut read = std::pin::pin!(ev_provider::cancelled(&cancel));
        let signal = Arc::new(Signal(AtomicBool::new(false)));
        let waker = Waker::from(signal.clone());
        let mut context = Context::from_waker(&waker);
        assert!(read.as_mut().poll(&mut context).is_pending());
        drop(jobs);
        assert!(
            signal.0.load(Ordering::Acquire),
            "registered read was not woken"
        );
        assert!(read.as_mut().poll(&mut context).is_ready());
    }

    #[test]
    fn job_owner_cancels_before_join_on_unwind() {
        let budget = Arc::new(ReadBudget::new(1, 1));
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (started, entry) = mpsc::channel();
        let (stopped, observed) = mpsc::channel();
        let handle = thread::spawn(move || {
            started.send(()).unwrap();
            let deadline = Instant::now() + WATCHDOG;
            while !worker_cancel.load(Ordering::Acquire) {
                assert!(Instant::now() < deadline, "cancel-before-join watchdog");
                thread::yield_now();
            }
            stopped.send(()).unwrap();
            Observation::unknown()
        });
        entry.recv_timeout(WATCHDOG).unwrap();
        let permit = budget.try_start().unwrap();
        let unwind = catch_unwind(AssertUnwindSafe(|| {
            let _jobs = Jobs {
                cancel,
                jobs: vec![Some(Job { handle, permit })],
            };
            panic!("fixture owner panic");
        }));
        assert!(unwind.is_err());
        observed.recv_timeout(WATCHDOG).unwrap();
        assert!(budget.try_start().is_some());
    }
}

#[cfg(test)]
mod call_reply_tests {
    use super::*;

    struct Sink;
    impl Owner for Sink {
        fn check(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn admit(&mut self, _: &Admission) -> Result<(), String> {
            Ok(())
        }
        fn complete(&mut self, _: &Admission, _: &mut Observation) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn automatic_replies_spend_the_supplied_data_budget() {
        for (limit, succeeds) in [(10 << 20, true), (8 << 20, false)] {
            let requests: Vec<_> = (0..32)
                .map(|recipe| Request {
                    recipe,
                    call: ToolCall {
                        id: format!("read-{recipe}"),
                        name: "read_file".into(),
                        arguments: serde_json::json!({}),
                    },
                    work: Box::new(|_| {
                        (
                            ToolResult {
                                text: "x".repeat(300 << 10),
                                ..Default::default()
                            },
                            Data::FromText,
                            None,
                        )
                    }),
                })
                .collect();
            let budget = Arc::new(ReadBudget::new(4, 4));
            let result = run(
                &mut Sink,
                [&budget, &budget],
                requests.into(),
                Demand::new(0, limit).with_call_origin(true),
            );
            assert_eq!(result.is_ok(), succeeds, "{result:?}");
        }
    }
}
