//! The synthetic source as a consumer sees it.

use std::time::Duration;

use ev_live::{DirectoryUpdate, Firehose, Params, Signal, Source, SummaryChange};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

fn per_sec(count: u64, over: Duration) -> f64 {
    f64::from(u32::try_from(count).unwrap_or(u32::MAX)) / over.as_secs_f64()
}

fn params() -> Params {
    Params {
        seed: 42,
        sessions: 1000,
        summary_changes_per_sec: 2000.0,
        replay_events: 2000,
        events_per_sec: 1000.0,
        ..Params::default()
    }
}

#[test]
fn summaries_are_deterministic_and_a_third_are_children() {
    let (a, b) = (Firehose::new(params()), Firehose::new(params()));
    let (sa, sb) = (a.summaries(), b.summaries());
    assert_eq!(sa, sb);
    assert_eq!(sa.len(), 1000);
    let children = sa.iter().filter(|s| s.parent.is_some()).count();
    assert!((200..=400).contains(&children), "{children} children");
    let keys: std::collections::HashSet<_> = sa.iter().map(|s| &s.key).collect();
    assert_eq!(keys.len(), 1000, "keys are unique");
    let other = Firehose::new(Params {
        seed: 43,
        ..params()
    });
    assert_ne!(other.summaries(), sa);
}

#[tokio::test(start_paused = true)]
async fn a_followed_session_replays_then_goes_live_at_its_rate() {
    let firehose = Firehose::new(params());
    let key = firehose.key(3).expect("key").clone();
    let (tx, mut rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let task = tokio::spawn(firehose.follow(key.clone(), 0, cancel.clone(), tx));

    let greeting = rx.recv().await.expect("connection");
    assert!(matches!(
        greeting.signals.as_slice(),
        [Signal::Connected, Signal::FollowOrigin(origin), Signal::Lineage(lineage)]
            if origin.is_current() && lineage == &key.id
    ));
    let mut last_seq = 0;
    let mut live_at = None;
    let started = Instant::now();
    let (mut persisted_live, mut frames) = (0u64, 0u64);
    while started.elapsed() < Duration::from_millis(700) {
        let Some(batch) = rx.recv().await else { break };
        for signal in batch.signals {
            let Signal::Event(event) = signal else {
                panic!("only events follow");
            };
            if event.persisted() {
                assert_eq!(event.seq, last_seq + 1);
                last_seq = event.seq;
                persisted_live += u64::from(live_at.is_some());
            } else if event.kind == "live" {
                assert_eq!(last_seq, 2000, "the replay ended at replay_events");
                live_at = Some(Instant::now());
            } else {
                frames += 1;
            }
        }
    }
    let live = live_at.expect("a live frame");
    let rate = per_sec(persisted_live, live.elapsed());
    assert!((400.0..=1500.0).contains(&rate), "{rate} events/s live");
    assert!(frames > 0, "streamed text frames came with the events");
    assert!(firehose.delivered(&key) >= last_seq);

    // pausing stops the events; cancelling ends the task.
    firehose.pause_live();
    tokio::time::sleep(Duration::from_millis(20)).await;
    while rx.try_recv().is_ok() {}
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(rx.try_recv().is_err(), "nothing while paused");
    cancel.cancel();
    tokio::time::timeout(Duration::from_millis(200), task)
        .await
        .expect("cancel is prompt")
        .expect("task");
}

#[tokio::test(start_paused = true)]
async fn the_directory_lists_everything_then_changes_at_its_rate() {
    let firehose = Firehose::new(params());
    let (tx, mut rx) = mpsc::channel(8);
    let cancel = CancellationToken::new();
    let task = tokio::spawn(firehose.watch(cancel.clone(), tx));
    // one listing per machine, together every session once.
    let mut listed = std::collections::HashSet::new();
    let mut machines = Vec::new();
    for _ in 0..3 {
        let Some(DirectoryUpdate::Listing { machine, sessions }) = rx.recv().await else {
            panic!("a listing per machine first");
        };
        assert!(sessions.iter().all(|s| s.key.machine == machine));
        listed.extend(sessions.into_iter().map(|s| s.key));
        machines.push(machine);
    }
    assert_eq!(listed.len(), 1000);
    assert_eq!(machines.len(), 3);
    let started = Instant::now();
    let mut changes = 0u64;
    while started.elapsed() < Duration::from_millis(500) {
        let Some(DirectoryUpdate::Changes(batch)) = rx.recv().await else {
            panic!("changes follow");
        };
        assert!(batch.iter().all(|c| matches!(c, SummaryChange::Upsert(_))));
        changes += u64::try_from(batch.len()).unwrap_or(0);
    }
    let rate = per_sec(changes, started.elapsed());
    assert!((1000.0..=3000.0).contains(&rate), "{rate} changes/s");
    cancel.cancel();
    tokio::time::timeout(Duration::from_millis(200), task)
        .await
        .expect("cancel is prompt")
        .expect("task");
}

mod commands {
    use std::sync::Arc;
    use std::time::Duration;

    use ev_live::{Batch, Command, Firehose, Params, SessionKey, Signal, Source};
    use ev_protocol::{Event, Reply};
    use tokio::sync::mpsc;
    use tokio::task::JoinHandle;
    use tokio_util::sync::CancellationToken;

    /// A followed firehose session, read through its channel.
    struct Follow {
        firehose: Arc<Firehose>,
        key: SessionKey,
        rx: mpsc::Receiver<Batch>,
        cancel: CancellationToken,
        task: JoinHandle<()>,
        /// Every event received so far, in order.
        seen: Vec<Event>,
    }

    fn follow(params: Params) -> Follow {
        let firehose = Arc::new(Firehose::new(params));
        let key = firehose.key(0).expect("key").clone();
        let (tx, rx) = mpsc::channel(8);
        let cancel = CancellationToken::new();
        let task = tokio::spawn(firehose.follow(key.clone(), 0, cancel.clone(), tx));
        Follow {
            firehose,
            key,
            rx,
            cancel,
            task,
            seen: Vec::new(),
        }
    }

    impl Follow {
        /// Reads until the stream is quiet for 100 ms of virtual time.
        async fn until_quiet(&mut self) {
            while let Ok(Some(batch)) =
                tokio::time::timeout(Duration::from_millis(100), self.rx.recv()).await
            {
                for signal in batch.signals {
                    if let Signal::Event(event) = signal {
                        self.seen.push(*event);
                    }
                }
            }
        }

        /// Reads until the live frame that ends the replay.
        async fn until_live(&mut self) {
            while !self.seen.iter().any(|e| e.kind == "live") {
                let batch = self.rx.recv().await.expect("the stream goes on");
                for signal in batch.signals {
                    if let Signal::Event(event) = signal {
                        self.seen.push(*event);
                    }
                }
            }
        }

        async fn request(&self, command: Command) -> Result<(), ev_live::RequestError> {
            self.firehose.request(self.key.clone(), command).await
        }

        fn last(&self, kind: &str) -> Option<&Event> {
            self.seen.iter().rev().find(|e| e.kind == kind)
        }

        async fn stop(self) {
            self.cancel.cancel();
            self.task.await.expect("task");
        }
    }

    fn params() -> Params {
        Params {
            seed: 11,
            sessions: 1,
            replay_events: 60,
            events_per_sec: 1000.0,
            ..Params::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_that_asks_waits_until_decided() {
        let mut f = follow(Params {
            approval_every: 1,
            ..params()
        });
        f.until_quiet().await;
        let approval = f.last("approval").expect("an approval").approval.clone();
        let approval = approval.expect("payload");
        assert!(f.seen.last().is_some_and(|e| e.kind == "approval"));
        let before = f.seen.len();
        f.until_quiet().await;
        assert_eq!(f.seen.len(), before, "nothing flows while it waits");

        // a wrong id is refused and changes nothing.
        let wrong = f
            .request(Command::Decide {
                approval: "nope".into(),
                approved: true,
                reason: String::new(),
            })
            .await;
        assert!(wrong.is_err(), "{wrong:?}");

        f.request(Command::Decide {
            approval: approval.id.clone(),
            approved: false,
            reason: "not now".into(),
        })
        .await
        .expect("the decision");
        f.until_quiet().await;
        let decision = f
            .seen
            .iter()
            .filter_map(|e| e.decision.as_deref())
            .find(|d| d.approval == approval.id)
            .expect("a decision event for it");
        assert_eq!(
            (decision.approval.as_str(), decision.approved),
            (approval.id.as_str(), false)
        );
        assert_eq!(decision.reason, "not now");
        // the session goes on to its next wait.
        assert!(
            f.last("approval")
                .expect("approval")
                .approval
                .as_ref()
                .is_some_and(|a| a.id != approval.id)
        );
        f.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_question_waits_for_its_answer() {
        let mut f = follow(Params {
            question_every: 1,
            ..params()
        });
        f.until_quiet().await;
        let question = f
            .last("question")
            .and_then(|e| e.question.clone())
            .expect("a question");
        f.request(Command::Answer {
            question: question.id.clone(),
            answers: vec![Reply {
                options: vec![0],
                text: String::new(),
            }],
        })
        .await
        .expect("the answer");
        f.until_quiet().await;
        let answer = f
            .last("answer")
            .and_then(|e| e.answer.clone())
            .expect("an answer event");
        assert_eq!(answer.question, question.id);
        f.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_submit_starts_a_turn_with_the_clients_input() {
        let mut f = follow(params());
        f.until_live().await;
        f.request(Command::Submit {
            text: "hello from the viewer".into(),
            id: "in-1".into(),
            mode: ev_live::SubmitMode::Queue,
            attachments: Vec::new(),
            take_control: false,
        })
        .await
        .expect("accepted");
        // the live generator reaches the next turn within a few turns.
        for _ in 0..20 {
            f.firehose.resume_live();
            tokio::time::sleep(Duration::from_millis(50)).await;
            while let Ok(batch) = f.rx.try_recv() {
                for signal in batch.signals {
                    if let Signal::Event(event) = signal {
                        f.seen.push(*event);
                    }
                }
            }
            if f.seen
                .iter()
                .any(|e| e.input.as_ref().is_some_and(|i| i.id == "in-1"))
            {
                break;
            }
        }
        let input = f
            .seen
            .iter()
            .find_map(|e| e.input.as_ref().filter(|i| i.id == "in-1"))
            .expect("the submitted input became an event");
        assert_eq!(input.text, "hello from the viewer");
        assert_eq!(input.mode, "queue", "the mode it was sent with");
        f.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_steer_reaches_the_open_turn_and_a_queued_input_waits() {
        let mut f = follow(Params {
            approval_every: 1,
            ..params()
        });
        // a turn is open, blocked on its approval.
        f.until_quiet().await;
        f.request(Command::Submit {
            text: "steer now".into(),
            id: "in-steer".into(),
            mode: ev_live::SubmitMode::Steer,
            attachments: Vec::new(),
            take_control: false,
        })
        .await
        .expect("accepted");
        f.request(Command::Submit {
            text: "after the turn".into(),
            id: "in-queued".into(),
            mode: ev_live::SubmitMode::Queue,
            attachments: Vec::new(),
            take_control: false,
        })
        .await
        .expect("accepted");
        f.until_quiet().await;
        let input = f
            .seen
            .iter()
            .find_map(|e| e.input.as_ref().filter(|i| i.id == "in-steer"))
            .expect("the steer is recorded at once");
        assert_eq!(
            (input.mode.as_str(), input.text.as_str()),
            ("steer", "steer now")
        );
        // the turn reads it: a user message in the turn that is open.
        let at = f
            .seen
            .iter()
            .position(|e| {
                e.message
                    .as_ref()
                    .is_some_and(|m| m.role == "user" && m.input == "in-steer")
            })
            .expect("the turn reads the steered input");
        assert!(
            !f.seen[at..].iter().any(|e| e.kind == "turn.end"),
            "the same turn is still open"
        );
        // the queued one is recorded at once, as the server does, and
        // waits for a turn: its input record is not followed by a user
        // message that delivers it while the turn runs.
        let queued = f
            .seen
            .iter()
            .position(|e| e.input.as_ref().is_some_and(|i| i.id == "in-queued"))
            .expect("the queued input is recorded");
        assert_eq!(f.seen[queued].input.as_ref().unwrap().mode, "queue");
        assert!(!f.seen.iter().any(|e| {
            e.message
                .as_ref()
                .is_some_and(|m| m.role == "user" && m.input == "in-queued")
        }));
        f.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_discard_removes_a_queued_input_and_a_kept_one_runs_once() {
        let mut f = follow(Params {
            approval_every: 1,
            ..params()
        });
        f.until_quiet().await;
        for id in ["drop", "keep"] {
            f.request(Command::Submit {
                text: format!("text of {id}"),
                id: id.into(),
                mode: ev_live::SubmitMode::Queue,
                attachments: Vec::new(),
                take_control: false,
            })
            .await
            .expect("accepted");
        }
        f.request(Command::Discard {
            input: "drop".into(),
        })
        .await
        .expect("discarded");
        // a second discard of the same input changes nothing.
        f.request(Command::Discard {
            input: "drop".into(),
        })
        .await
        .expect("the server succeeds for an input already gone");
        f.until_quiet().await;
        let discards: Vec<_> = f
            .seen
            .iter()
            .filter_map(|e| e.discard.as_ref().map(|d| d.input.as_str()))
            .collect();
        assert_eq!(discards, ["drop"]);
        // the turn ends; the kept input starts the next one.
        f.request(Command::Decide {
            approval: f
                .last("approval")
                .and_then(|e| e.approval.as_ref().map(|a| a.id.clone()))
                .expect("an approval waits"),
            approved: true,
            reason: String::new(),
        })
        .await
        .expect("decided");
        for _ in 0..40 {
            f.firehose.resume_live();
            tokio::time::sleep(Duration::from_millis(50)).await;
            while let Ok(batch) = f.rx.try_recv() {
                for signal in batch.signals {
                    if let Signal::Event(event) = signal {
                        f.seen.push(*event);
                    }
                }
            }
            if f.seen.iter().any(|e| {
                e.message
                    .as_ref()
                    .is_some_and(|m| m.role == "user" && m.input == "keep")
            }) {
                break;
            }
        }
        let records = |id: &str| {
            f.seen
                .iter()
                .filter(|e| e.input.as_ref().is_some_and(|i| i.id == id))
                .count()
        };
        assert_eq!(records("keep"), 1, "recorded once, not again at its turn");
        assert!(f.seen.iter().any(|e| {
            e.message
                .as_ref()
                .is_some_and(|m| m.role == "user" && m.input == "keep" && m.text == "text of keep")
        }));
        assert!(!f.seen.iter().any(|e| {
            e.message
                .as_ref()
                .is_some_and(|m| m.role == "user" && m.input == "drop")
        }));
        f.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_interrupt_ends_the_turn_and_a_claim_names_the_client() {
        let mut f = follow(Params {
            approval_every: 1,
            client: "viewer-1".into(),
            ..params()
        });
        f.until_quiet().await;
        f.request(Command::Interrupt {
            turn: String::new(),
            take_control: false,
        })
        .await
        .expect("a turn runs");
        f.request(Command::Claim).await.expect("claim");
        f.until_quiet().await;
        let end = f
            .last("turn.end")
            .and_then(|e| e.turn_end.as_deref())
            .expect("a turn end");
        assert_eq!(end.status, "interrupted");
        let control = f
            .last("control")
            .and_then(|e| e.control.as_ref())
            .expect("a control frame");
        assert_eq!(control.client, "viewer-1");
        f.stop().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_session_that_is_not_followed_refuses_commands() {
        let firehose = Firehose::new(params());
        let key = firehose.key(0).expect("key").clone();
        let outcome = firehose.request(key, Command::Claim).await;
        assert!(outcome.is_err());
    }
}
