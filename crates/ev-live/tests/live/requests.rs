//! Commands from the UI: queued per session in order, outcomes published
//! apart from the transcript, a failure that blocks nothing, and a
//! closed follow that fails fast.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ev_live::{
    Batch, BoxFuture, Command, Config, DirectoryUpdate, Fate, Hub, Outcome, RequestError,
    SessionKey, Signal, Source, SubmitMode, Wakes,
};
use parking_lot::Mutex;
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

/// What the source saw of a command, in the order it saw it.
#[derive(Clone, Debug, PartialEq)]
enum Seen {
    Started(String, String),
    Finished(String, String),
}

/// A source that follows nothing and answers commands as their text
/// says: `slow` takes a while, `fail` is refused, `hang` never ends.
#[derive(Default)]
struct Scripted {
    log: Arc<Mutex<Vec<Seen>>>,
    in_flight: Arc<AtomicUsize>,
    most_in_flight: Arc<AtomicUsize>,
    /// Every command, as the source received it.
    commands: Arc<Mutex<Vec<Command>>>,
    bound: Arc<Mutex<Vec<Command>>>,
    /// Opens `gated` commands: one `notify_one` frees one.
    gate: Arc<tokio::sync::Notify>,
}

fn text_of(command: &Command) -> String {
    match command {
        Command::Submit { text, .. } => text.clone(),
        Command::ImplementPlan { id, .. } => id.clone(),
        other => format!("{other:?}"),
    }
}

impl Source for Scripted {
    fn follow(
        &self,
        _session: SessionKey,
        _after: u64,
        cancel: CancellationToken,
        out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _ = out.send(Batch::now(vec![Signal::Connected])).await;
            cancel.cancelled().await;
        })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _out = out;
            cancel.cancelled().await;
        })
    }

    fn request(
        &self,
        session: SessionKey,
        command: Command,
    ) -> BoxFuture<'static, Result<(), RequestError>> {
        let log = Arc::clone(&self.log);
        let gate = Arc::clone(&self.gate);
        self.commands.lock().push(command.clone());
        let (in_flight, most) = (
            Arc::clone(&self.in_flight),
            Arc::clone(&self.most_in_flight),
        );
        Box::pin(async move {
            let (id, text) = (session.id.to_string(), text_of(&command));
            log.lock().push(Seen::Started(id.clone(), text.clone()));
            let now = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(now, Ordering::SeqCst);
            let outcome = if text.starts_with("slow") {
                tokio::time::sleep(Duration::from_millis(40)).await;
                Ok(())
            } else if text.contains("failstop") {
                Err(RequestError::new("the stop was refused"))
            } else if text.starts_with("fail") {
                Err(RequestError::new("the server refused it"))
            } else if text.starts_with("gated") {
                gate.notified().await;
                Ok(())
            } else if text.starts_with("hang") {
                std::future::pending().await
            } else {
                Ok(())
            };
            in_flight.fetch_sub(1, Ordering::SeqCst);
            log.lock().push(Seen::Finished(id, text));
            outcome
        })
    }

    fn request_submit(
        &self,
        session: SessionKey,
        command: Command,
        _binding: ev_live::SubmitBinding,
    ) -> BoxFuture<'static, Result<Option<ev_protocol::command::Accepted>, RequestError>> {
        self.bound.lock().push(command.clone());
        if matches!(&command, Command::Goal(ev_live::GoalCommand::Edit { objective, .. }) if objective == "uncertain")
        {
            return Box::pin(async { Err(RequestError::Uncertain("lost goal response".into())) });
        }
        let answer = self.request(session, command);
        Box::pin(async move { answer.await.map(|()| None) })
    }
}

#[test]
fn uncertain_goal_is_reported_without_an_automatic_retry() {
    let source = Scripted::default();
    let bound = Arc::clone(&source.bound);
    let (hub, _, _) = hub(source);
    let session = key("a");
    let _slot = hub.open(session.clone());
    let request = hub.request(
        &session,
        Command::Goal(ev_live::GoalCommand::Edit {
            objective: "uncertain".into(),
            expect: ev_protocol::command::ExpectGoal::Absent {},
        }),
    );
    wait_for(
        "uncertain goal",
        || matches!(hub.requests().load().outcome(&session, request), Some(Outcome::Failed(error)) if error.is_uncertain()),
    );
    assert_eq!(bound.lock().len(), 1);
    hub.shutdown();
}

fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn hub(source: Scripted) -> (Hub, Arc<Mutex<Vec<Seen>>>, Arc<AtomicUsize>) {
    let log = Arc::clone(&source.log);
    let most = Arc::clone(&source.most_in_flight);
    let config = Config {
        workers: 2,
        ..Config::default()
    };
    (
        Hub::new(Arc::new(source), Wakes::new(|| {}), config),
        log,
        most,
    )
}

fn key(id: &str) -> SessionKey {
    SessionKey::new("m", id)
}

fn submit(text: &str) -> Command {
    Command::Submit {
        text: text.into(),
        id: format!("id-{text}"),
        mode: ev_live::SubmitMode::Queue,
        attachments: Vec::new(),
        take_control: false,
    }
}

fn started(log: &Mutex<Vec<Seen>>, session: &str) -> Vec<String> {
    log.lock()
        .iter()
        .filter_map(|seen| match seen {
            Seen::Started(id, text) if id == session => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn inputs_and_all_goal_changes_use_the_bound_source_path() {
    use ev_live::GoalCommand;

    let source = Scripted::default();
    let bound = Arc::clone(&source.bound);
    let (hub, log, _) = hub(source);
    let session = key("a");
    let _slot = hub.open(session.clone());
    let commands = vec![
        submit("ordinary"),
        Command::Steer {
            id: "steer".into(),
            text: "x".into(),
            turn: "t".into(),
            attachments: vec![],
            take_control: false,
        },
        Command::PlanQueue {
            id: "queue".into(),
            text: "x".into(),
            lineage: "l".into(),
            expected_planning: true,
            attachments: vec![],
            take_control: false,
        },
        Command::ImplementPlan {
            id: "plan".into(),
            plan: Arc::new(ev_protocol::FileContent {
                path: "plan.md".into(),
                content: "x".into(),
                version: "v".into(),
                git_head: None,
            }),
        },
        Command::Goal(GoalCommand::set(
            "goal",
            ev_protocol::command::ExpectGoal::Absent {},
            false,
        )),
        Command::Goal(GoalCommand::Edit {
            objective: "changed".into(),
            expect: ev_protocol::command::ExpectGoal::Absent {},
        }),
        Command::Goal(GoalCommand::Pause(
            ev_protocol::command::ExpectGoal::Absent {},
        )),
        Command::Goal(GoalCommand::Resume(
            ev_protocol::command::ExpectGoal::Absent {},
        )),
        Command::Goal(GoalCommand::Clear(
            ev_protocol::command::ExpectGoal::Absent {},
        )),
    ];
    for command in &commands {
        hub.request(&session, command.clone());
    }
    hub.request(&session, Command::Claim);
    wait_for("bound commands", || {
        log.lock().len() == (commands.len() + 1) * 2
    });
    assert_eq!(*bound.lock(), commands);
    hub.shutdown();
}

#[test]
fn default_bound_request_refuses_instead_of_delegating() {
    struct Unbound(Scripted);
    impl Source for Unbound {
        fn watch(
            &self,
            cancel: CancellationToken,
            out: Sender<DirectoryUpdate>,
        ) -> BoxFuture<'static, ()> {
            self.0.watch(cancel, out)
        }

        fn follow(
            &self,
            session: SessionKey,
            after: u64,
            cancel: CancellationToken,
            out: Sender<Batch>,
        ) -> BoxFuture<'static, ()> {
            self.0.follow(session, after, cancel, out)
        }
        fn request(
            &self,
            session: SessionKey,
            command: Command,
        ) -> BoxFuture<'static, Result<(), RequestError>> {
            self.0.request(session, command)
        }
    }
    let source = Scripted::default();
    let commands = Arc::clone(&source.commands);
    let hub = Hub::new(
        Arc::new(Unbound(source)),
        Wakes::new(|| {}),
        Config::default(),
    );
    let session = key("a");
    let _slot = hub.open(session.clone());
    for command in [
        submit("draft"),
        Command::Goal(ev_live::GoalCommand::Pause(
            ev_protocol::command::ExpectGoal::Absent {},
        )),
    ] {
        let request = hub.request(&session, command);
        wait_for("bound refusal", || {
            hub.requests()
                .load()
                .outcome(&session, request)
                .is_some_and(|outcome| matches!(outcome, Outcome::Failed(_)))
        });
    }
    assert!(commands.lock().is_empty());
    let claim = hub.request(&session, Command::Claim);
    wait_for("ordinary command", || {
        hub.requests().load().outcome(&session, claim) == Some(&Outcome::Accepted)
    });
    assert_eq!(*commands.lock(), [Command::Claim]);
    hub.shutdown();
}

#[test]
fn one_sessions_commands_are_sent_in_order_one_at_a_time() {
    let (hub, log, most) = hub(Scripted::default());
    let _slot = hub.open(key("a"));
    let requests = hub.requests();
    // the first is slow, so the rest queue behind it.
    let ids: Vec<_> = ["slow-1", "2", "3", "4", "5"]
        .iter()
        .map(|text| hub.request(&key("a"), submit(text)))
        .collect();
    assert!(ids.windows(2).all(|pair| pair[0] < pair[1]), "ids rise");
    wait_for("every command to finish", || {
        let seen = requests.load();
        seen.pending(&key("a")) == 0 && log.lock().len() == 10
    });
    assert_eq!(started(&log, "a"), ["slow-1", "2", "3", "4", "5"]);
    let finished: Vec<String> = log
        .lock()
        .iter()
        .filter_map(|seen| match seen {
            Seen::Finished(_, text) => Some(text.clone()),
            Seen::Started(..) => None,
        })
        .collect();
    assert_eq!(finished, ["slow-1", "2", "3", "4", "5"], "in order");
    assert_eq!(most.load(Ordering::SeqCst), 1, "never two at once");
    assert!(requests.load().last_error(&key("a")).is_none());
    hub.shutdown();
}

#[test]
fn a_submit_reaches_the_source_with_the_mode_it_was_made_with() {
    let source = Scripted::default();
    let commands = Arc::clone(&source.commands);
    let (hub, log, _) = hub(source);
    let _slot = hub.open(key("a"));
    for (text, mode) in [
        ("steered", SubmitMode::Steer),
        ("queued", SubmitMode::Queue),
    ] {
        hub.request(
            &key("a"),
            Command::Submit {
                text: text.into(),
                id: format!("id-{text}"),
                mode,
                attachments: Vec::new(),
                take_control: false,
            },
        );
    }
    wait_for("both are sent", || started(&log, "a").len() == 2);
    let modes: Vec<(String, SubmitMode)> = commands
        .lock()
        .iter()
        .filter_map(|command| match command {
            Command::Submit { text, mode, .. } => Some((text.clone(), *mode)),
            _ => None,
        })
        .collect();
    assert_eq!(
        modes,
        [
            ("steered".to_owned(), SubmitMode::Steer),
            ("queued".to_owned(), SubmitMode::Queue)
        ]
    );
    assert_eq!(SubmitMode::default(), SubmitMode::Queue);
    hub.shutdown();
}

fn stop(turn: &str) -> Command {
    Command::Interrupt {
        turn: turn.into(),
        take_control: false,
    }
}

#[test]
fn two_failures_before_the_reader_looks_keep_their_own_outcomes() {
    let (hub, _log, _) = hub(Scripted::default());
    let requests = hub.requests();
    let _slot = hub.open(key("a"));
    // a submit fails, and a stop fails after it, before anyone reads.
    let draft = hub.request(&key("a"), submit("fail draft"));
    let halt = hub.request(&key("a"), stop("failstop"));
    wait_for("both commands settle", || {
        let seen = requests.load();
        seen.pending(&key("a")) == 0 && seen.last_error(&key("a")).map(|f| f.id) == Some(halt)
    });
    let seen = requests.load();
    // the session's last error is the stop's: deciding from it would
    // take the submit for accepted.
    assert_eq!(seen.last_error(&key("a")).map(|f| f.id), Some(halt));
    // each command has its own outcome, with its own error.
    assert_eq!(
        seen.outcome(&key("a"), draft),
        Some(&Outcome::Failed(RequestError::new("the server refused it")))
    );
    assert_eq!(
        seen.outcome(&key("a"), halt),
        Some(&Outcome::Failed(RequestError::new("the stop was refused")))
    );
    hub.shutdown();
}

#[test]
fn an_accepted_submit_is_not_held_by_unrelated_pending_commands() {
    let (hub, log, _) = hub(Scripted::default());
    let requests = hub.requests();
    let (_a, _b) = (hub.open(key("a")), hub.open(key("b")));
    let other = hub.request(&key("b"), submit("hang elsewhere"));
    let sent = hub.request(&key("a"), submit("fine"));
    let behind = hub.request(&key("a"), submit("hang behind it"));
    // the others' pending notes are published on their own schedule: wait
    // for the whole state, not only the submit.
    wait_for("the submit accepted and the others pending", || {
        let seen = requests.load();
        seen.outcome(&key("a"), sent) == Some(&Outcome::Accepted)
            && seen.outcome(&key("b"), other) == Some(&Outcome::Pending)
            && seen.outcome(&key("a"), behind) == Some(&Outcome::Pending)
            && started(&log, "a").len() == 2
    });
    let seen = requests.load();
    // the others still wait, and say so by their own ids.
    assert_eq!(seen.outcome(&key("b"), other), Some(&Outcome::Pending));
    assert_eq!(seen.outcome(&key("a"), behind), Some(&Outcome::Pending));
    assert_eq!((seen.pending(&key("a")), seen.pending(&key("b"))), (1, 1));
    assert_eq!(started(&log, "a"), ["fine", "hang behind it"]);
    // an id of another session, or one never sent, has no outcome.
    assert_eq!(seen.outcome(&key("b"), sent), None);
    hub.shutdown();
}

#[test]
fn an_acknowledged_outcome_goes_and_a_pending_one_stays() {
    let (hub, _log, _) = hub(Scripted::default());
    let requests = hub.requests();
    let _slot = hub.open(key("a"));
    let failed = hub.request(&key("a"), submit("fail once"));
    let done = hub.request(&key("a"), submit("fine"));
    let waiting = hub.request(&key("a"), submit("hang on"));
    wait_for("the first two settle", || {
        let seen = requests.load();
        seen.outcome(&key("a"), done) == Some(&Outcome::Accepted)
            && matches!(seen.outcome(&key("a"), failed), Some(Outcome::Failed(_)))
    });
    for id in [failed, done, waiting] {
        hub.acknowledge(&key("a"), id);
    }
    wait_for("the settled outcomes go", || {
        let seen = requests.load();
        seen.outcome(&key("a"), failed).is_none() && seen.outcome(&key("a"), done).is_none()
    });
    let seen = requests.load();
    assert_eq!(seen.outcome(&key("a"), waiting), Some(&Outcome::Pending));
    // the session's last error is not an outcome, and is left as it was.
    assert_eq!(seen.last_error(&key("a")).map(|f| f.id), Some(failed));
    hub.shutdown();
}

#[test]
fn the_outcomes_kept_are_bounded_and_the_loss_is_counted() {
    let (hub, _log, _) = hub(Scripted::default());
    let requests = hub.requests();
    let _slot = hub.open(key("a"));
    let mut last = None;
    for n in 0..1_000 {
        last = Some(hub.request(&key("a"), submit(&format!("fine {n}"))));
    }
    wait_for("every command settles", || {
        let seen = requests.load();
        // the complete state: a wait that holds midway sees notes that are
        // all settled while later commands are not published yet.
        seen.pending(&key("a")) == 0
            && seen
                .session(&key("a"))
                .is_some_and(|s| s.outcomes.len() as u64 + s.dropped == 1_000)
    });
    let seen = requests.load();
    let session = seen.session(&key("a")).expect("the session");
    assert!(
        session.outcomes.len() <= ev_live::OUTCOMES,
        "{}",
        session.outcomes.len()
    );
    // each of the 1,000 is kept or counted as dropped.
    assert_eq!(session.outcomes.len() as u64 + session.dropped, 1_000);
    // the newest is kept or, when the commands that waited settled
    // after it and pushed it out, reported as evicted; never silent.
    let last = last.expect("a request");
    assert!(
        matches!(
            session.outcome(last),
            Some(Outcome::Accepted | Outcome::Failed(_))
        ) || seen.evicted(&key("a"), last)
    );
    assert!(session.outcomes.windows(2).all(|w| w[0].0 < w[1].0));
    hub.shutdown();
}

#[test]
fn a_failure_is_reported_with_its_id_and_blocks_nothing() {
    let (hub, log, _) = hub(Scripted::default());
    let _slot = hub.open(key("a"));
    let requests = hub.requests();
    let first = hub.request(&key("a"), submit("one"));
    let failing = hub.request(&key("a"), submit("fail-two"));
    let third = hub.request(&key("a"), submit("three"));
    // the failure's outcome is published after the last send finishes: the
    // wait names it, since no pending count says it is there.
    wait_for("all three to be sent and the failure shown", || {
        let seen = requests.load();
        seen.pending(&key("a")) == 0
            && started(&log, "a").len() == 3
            && seen.last_error(&key("a")).is_some()
    });
    let seen = requests.load();
    let error = seen.last_error(&key("a")).expect("the failure");
    assert_eq!(error.id, failing);
    assert_eq!(&*error.error.to_string(), "the server refused it");
    assert!(first < failing && failing < third);
    assert_eq!(started(&log, "a"), ["one", "fail-two", "three"]);
    // a later failure replaces it.
    let later = hub.request(&key("a"), submit("fail-four"));
    wait_for("the later failure", || {
        requests
            .load()
            .last_error(&key("a"))
            .is_some_and(|e| e.id == later)
    });
    hub.shutdown();
}

#[test]
fn a_command_for_a_closed_follow_fails_at_once_without_reaching_the_source() {
    let (hub, log, _) = hub(Scripted::default());
    let requests = hub.requests();
    // never opened.
    let unknown = hub.request(&key("ghost"), submit("hello"));
    // opened, then closed.
    let _slot = hub.open(key("a"));
    hub.close(&key("a"));
    let closed = hub.request(&key("a"), submit("hello"));
    wait_for("both to fail", || {
        let seen = requests.load();
        seen.last_error(&key("ghost")).is_some() && seen.last_error(&key("a")).is_some()
    });
    let seen = requests.load();
    assert_eq!(seen.last_error(&key("ghost")).map(|e| e.id), Some(unknown));
    assert_eq!(seen.last_error(&key("a")).map(|e| e.id), Some(closed));
    assert_eq!(
        seen.last_error(&key("a")).expect("error").error.to_string(),
        "the session is not open"
    );
    assert_eq!(seen.pending(&key("a")), 0, "it was never counted");
    assert!(log.lock().is_empty(), "the source never heard of them");
    // open again: commands go through.
    let _again = hub.open(key("a"));
    hub.request(&key("a"), submit("hello"));
    wait_for("it to be sent", || started(&log, "a") == ["hello"]);
    hub.shutdown();
}

#[test]
fn a_command_that_never_ends_blocks_neither_the_caller_nor_other_sessions() {
    let (hub, log, _) = hub(Scripted::default());
    let (_a, _b) = (hub.open(key("a")), hub.open(key("b")));
    let requests = hub.requests();
    // 80 commands to a session whose first never ends: the caller is not
    // held up, the queue is bounded, and the rest are refused.
    hub.request(&key("a"), submit("hang"));
    wait_for("the first to be in flight", || {
        started(&log, "a") == ["hang"]
    });
    for _ in 1..80 {
        hub.request(&key("a"), submit("later"));
    }
    hub.request(&key("b"), submit("fine"));
    wait_for("the other session to be served", || {
        started(&log, "b") == ["fine"] && requests.load().pending(&key("b")) == 0
    });
    wait_for("the queue to refuse the overflow", || {
        requests.load().last_error(&key("a")).is_some()
    });
    let seen = requests.load();
    assert!(
        seen.last_error(&key("a"))
            .expect("error")
            .error
            .to_string()
            .contains("too many"),
        "{:?}",
        seen.last_error(&key("a"))
    );
    // one in flight and a full queue of 64 wait.
    assert_eq!(seen.pending(&key("a")), 65);
    assert_eq!(started(&log, "a"), ["hang"], "nothing passes the hung one");
    // closing the follow for good fails what waits.
    hub.shutdown();
}

#[test]
fn the_outcomes_are_a_slot_the_ui_can_watch() {
    let (hub, _log, _) = hub(Scripted::default());
    let _slot = hub.open(key("a"));
    let requests = hub.requests();
    requests.watch(true);
    let before = requests.generation();
    hub.request(&key("a"), submit("one"));
    wait_for("a publish", || requests.generation() > before);
    assert!(hub.wakes().take(), "a watched slot woke the UI");
    hub.shutdown();
}

#[test]
fn a_command_that_waits_keeps_its_outcome_past_the_bound() {
    let source = Scripted::default();
    let gate = Arc::clone(&source.gate);
    let (hub, log, _) = hub(source);
    let _slot = hub.open(key("a"));
    let requests = hub.requests();
    let held = hub.request(&key("a"), submit("gated-a"));
    // the worker takes the held command off the queue before the others
    // come: otherwise it can free a slot late and the last one is queued.
    wait_for("the source to start the held command", || {
        started(&log, "a").iter().any(|text| text == "gated-a")
    });
    // the queue holds 64 behind it; the rest are refused at once, and
    // their outcomes push the list past the bound
    let later: Vec<_> = (0..72)
        .map(|n| hub.request(&key("a"), submit(&format!("gated-{n}"))))
        .collect();
    wait_for("the overflow to be refused", || {
        let seen = requests.load();
        // the last refusal is the newest outcome, so it is kept
        matches!(
            seen.outcome(&key("a"), *later.last().unwrap()),
            Some(Outcome::Failed(_))
        )
    });
    let seen = requests.load();
    assert_eq!(seen.outcome(&key("a"), held), Some(&Outcome::Pending));
    assert!(!seen.evicted(&key("a"), held), "a waiting command is kept");
    // the commands behind it are gated too, so only it settles now
    gate.notify_one();
    wait_for("its outcome", || {
        requests.load().outcome(&key("a"), held) == Some(&Outcome::Accepted)
    });
    // a permit does not stack, so free the rest as they come
    wait_for("everything to finish", || {
        gate.notify_one();
        requests.load().pending(&key("a")) == 0
    });
    assert!(later.windows(2).all(|pair| pair[0] < pair[1]));
    hub.shutdown();
}

#[test]
fn an_outcome_dropped_for_the_bound_is_evicted_and_a_new_id_is_not() {
    let (hub, _log, _) = hub(Scripted::default());
    let _slot = hub.open(key("a"));
    let requests = hub.requests();
    let ids: Vec<_> = (0..ev_live::OUTCOMES + 6)
        .map(|n| {
            let id = hub.request(&key("a"), submit(&format!("{n}")));
            wait_for("it to finish", || {
                requests.load().outcome(&key("a"), id) == Some(&Outcome::Accepted)
            });
            id
        })
        .collect();
    let seen = requests.load();
    assert_eq!(seen.outcome(&key("a"), ids[0]), None);
    assert!(seen.evicted(&key("a"), ids[0]), "the oldest was dropped");
    let newest = *ids.last().unwrap();
    assert!(!seen.evicted(&key("a"), newest), "a kept outcome is not");
    let unpublished = ev_live::RequestId(newest.0 + 1);
    assert_eq!(seen.outcome(&key("a"), unpublished), None);
    assert!(!seen.evicted(&key("a"), unpublished), "not published yet");
    assert!(!seen.evicted(&key("zzz"), ids[0]), "another session");
    hub.shutdown();
}

#[test]
fn fate_folds_outcome_and_eviction_into_four_answers() {
    let (hub, _log, _) = hub(Scripted::default());
    let _slot = hub.open(key("a"));
    let requests = hub.requests();
    let failed = hub.request(&key("a"), submit("fail once"));
    let accepted = hub.request(&key("a"), submit("fine"));
    // a hung command blocks its own session's queue: it waits in another
    let _other = hub.open(key("b"));
    let held = hub.request(&key("b"), submit("hang on"));
    wait_for("the first two settle", || {
        let seen = requests.load();
        matches!(seen.fate(&key("a"), failed), Fate::Failed(_))
            && seen.fate(&key("a"), accepted) == Fate::Accepted
    });
    let seen = requests.load();
    assert!(
        matches!(seen.fate(&key("a"), failed), Fate::Failed(RequestError::Failed(m)) if &**m == "the server refused it")
    );
    assert_eq!(seen.fate(&key("b"), held), Fate::Waiting, "pending");
    let unpublished = ev_live::RequestId(held.0 + 1000);
    assert_eq!(seen.fate(&key("a"), unpublished), Fate::Waiting);
    assert_eq!(
        seen.fate(&key("zzz"), accepted),
        Fate::Waiting,
        "no session"
    );

    // push the first settled outcomes out of the bound
    let mut last = accepted;
    for n in 0..ev_live::OUTCOMES + 6 {
        last = hub.request(&key("a"), submit(&format!("{n}")));
        wait_for("it to finish", || {
            requests.load().outcome(&key("a"), last) == Some(&Outcome::Accepted)
        });
    }
    let seen = requests.load();
    assert_eq!(seen.fate(&key("a"), accepted), Fate::Unknown, "evicted");
    assert_eq!(seen.fate(&key("a"), last), Fate::Accepted);
    assert_eq!(seen.fate(&key("b"), held), Fate::Waiting, "still kept");
    hub.shutdown();
}

#[test]
fn a_handoff_cut_off_in_flight_is_uncertain_and_one_that_never_left_is_not() {
    let source = Scripted::default();
    let log = Arc::clone(&source.log);
    let hub = Hub::new(
        Arc::new(source),
        Wakes::new(|| {}),
        Config {
            workers: 2,
            retain_closed: 0,
            ..Config::default()
        },
    );
    let requests = hub.requests();
    let _slot = hub.open(key("a"));
    let handoff = |id: &str| Command::ImplementPlan {
        id: id.into(),
        plan: Arc::new(ev_protocol::FileContent {
            path: "plan.md".into(),
            version: "v1".into(),
            content: "# Plan".into(),
            git_head: None,
        }),
    };
    let sent = hub.request(&key("a"), handoff("hang-1"));
    wait_for("the handoff to be in flight", || {
        started(&log, "a") == ["hang-1"]
    });
    let queued = hub.request(&key("a"), handoff("hang-2"));
    // the follow is cancelled for good
    hub.close(&key("a"));
    wait_for("both to end", || {
        let seen = requests.load();
        [sent, queued].iter().all(|id| {
            seen.outcome(&key("a"), *id)
                .is_some_and(|o| *o != Outcome::Pending)
        })
    });
    let seen = requests.load();
    let Some(Outcome::Failed(error)) = seen.outcome(&key("a"), sent) else {
        panic!("{:?}", seen.outcome(&key("a"), sent));
    };
    assert!(
        error.is_uncertain(),
        "it left, so it may have been accepted: {error}"
    );
    let Some(Outcome::Failed(error)) = seen.outcome(&key("a"), queued) else {
        panic!("{:?}", seen.outcome(&key("a"), queued));
    };
    assert!(!error.is_uncertain(), "it never left: {error}");
    hub.shutdown();
}

#[test]
fn a_submit_cancelled_in_flight_is_uncertain_but_queued_input_is_not() {
    let source = Scripted::default();
    let log = Arc::clone(&source.log);
    let hub = Hub::new(
        Arc::new(source),
        Wakes::new(|| {}),
        Config {
            workers: 2,
            retain_closed: 0,
            ..Config::default()
        },
    );
    let requests = hub.requests();
    let _slot = hub.open(key("a"));
    let sent = hub.request(&key("a"), submit("hang-1"));
    wait_for("the submit is in flight", || {
        started(&log, "a") == ["hang-1"]
    });
    let queued = hub.request(&key("a"), submit("hang-2"));
    hub.close(&key("a"));
    wait_for("both submissions settle", || {
        let seen = requests.load();
        [sent, queued].iter().all(|id| {
            seen.outcome(&key("a"), *id)
                .is_some_and(|o| *o != Outcome::Pending)
        })
    });
    let seen = requests.load();
    let Some(Outcome::Failed(in_flight)) = seen.outcome(&key("a"), sent) else {
        panic!("in-flight outcome")
    };
    let Some(Outcome::Failed(never_sent)) = seen.outcome(&key("a"), queued) else {
        panic!("queued outcome")
    };
    assert!(in_flight.is_uncertain());
    assert!(!never_sent.is_uncertain());
    hub.shutdown();
}
