use super::*;
use crate::{Settings, new_id};
use ev_protocol::model::{ToolCall, ToolSpec};

struct Unavailable;
impl Provider for Unavailable {
    fn model(&self) -> &'static str {
        "unavailable"
    }
    fn complete(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        Err(ev_provider::Error::Protocol("fixture unavailable".into()))
    }
}

#[test]
fn context_estimate_keeps_rounding_at_compaction_boundaries() {
    let mut messages = ["user", "assistant", "tool", "assistant", "user"].map(|role| Message {
        role: role.into(),
        ..Message::default()
    });
    messages[1].text = "界".into();
    messages[1].tool_calls = [json!({}), json!(""), json!("界")]
        .into_iter()
        .map(|arguments| ToolCall {
            arguments,
            ..ToolCall::default()
        })
        .collect();
    let request = Request {
        instructions: "界!".into(),
        tools: [("", json!({})), ("xy", json!([]))]
            .into_iter()
            .map(|(description, parameters)| ToolSpec {
                description: description.into(),
                parameters: parameters.into(),
                ..ToolSpec::default()
            })
            .collect(),
        messages: messages.into_iter().map(Arc::new).collect(),
        ..Request::default()
    };

    // Schema bytes are rounded together; each call's arguments round alone.
    assert_eq!(estimate(&Unavailable, &request), 85);
    // The first three messages contribute 74, exactly 749 / 10.
    let compaction = Compaction::new(&Unavailable, 128_000);
    assert!(compaction_frees(compaction, &request, 749));
    assert!(!compaction_frees(compaction, &request, 750));
}

#[test]
fn failed_compaction_persists_attempt_and_pause_identity_across_restart() {
    let root = std::env::temp_dir().join(format!("ev-compaction-{}", new_id()));
    std::fs::create_dir(&root).unwrap();
    let mut config = crate::Config::new(root.join("sessions"));
    config.config_directory = root.join("home");
    config.user_home = root.clone();
    let manager = crate::Manager::open(config.clone()).unwrap();
    let id = new_id();
    let session = manager
        .create(
            &id,
            root.to_str().unwrap(),
            vec![],
            Settings {
                ..Default::default()
            },
            None,
        )
        .unwrap();
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"compact-turn"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    let messages: Vec<_> = (0..6)
        .map(|index| {
            Arc::new(Message {
                role: if index % 2 == 0 { "user" } else { "assistant" }.into(),
                text: format!("message{index}"),
                ..Default::default()
            })
        })
        .collect();
    for message in &messages {
        session.record(json!(**message)).unwrap();
    }
    let request = Request {
        messages,
        ..Default::default()
    };
    let mut usage = Usage::default();
    let error = session
        .compact(
            Compaction::new(&Unavailable, 128_000),
            &request,
            0..request.messages.len(),
            &mut usage,
            &AtomicBool::new(false),
        )
        .unwrap_err();
    {
        let mut owner = lock(&session.inner);
        session
            .end_turn(&mut owner, usage, Some(&error.to_string()), false)
            .unwrap();
        assert_eq!(
            owner.state.view.compaction_paused.as_deref(),
            Some("compact-turn")
        );
    }
    let events = session.events();
    let attempts: Vec<_> = events
        .iter()
        .filter(|event| event["type"] == "compact.attempt")
        .collect();
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0]["compact_attempt"]["phase"], "started");
    assert_eq!(attempts[1]["compact_attempt"]["phase"], "finished");
    assert!(text(&attempts[1]["compact_attempt"], "error").contains("fixture unavailable"));
    manager.shutdown().unwrap();
    let reopened = crate::Manager::open(config).unwrap();
    let loaded = reopened.get(&id).unwrap();
    assert_eq!(
        lock(&loaded.inner).state.view.compaction_paused.as_deref(),
        Some("compact-turn")
    );
    reopened.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}
fn with_compaction_session(check: impl FnOnce(&Arc<Session>, &Request)) {
    let root = std::env::temp_dir().join(format!("ev-compaction-{}", new_id()));
    std::fs::create_dir(&root).unwrap();
    let mut config = crate::Config::new(root.join("sessions"));
    config.config_directory = root.join("home");
    config.user_home = root.clone();
    let manager = crate::Manager::open(config).unwrap();
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            Settings {
                ..Default::default()
            },
            None,
        )
        .unwrap();
    session
        .append(
            &mut lock(&session.inner),
            "turn.start",
            "turn_start",
            json!({"id":"compact-turn"}),
            AppendClass::Normal,
        )
        .unwrap();
    let request = Request {
        messages: (0..6)
            .map(|index| {
                Arc::new(Message {
                    role: if index % 2 == 0 { "user" } else { "assistant" }.into(),
                    text: format!("message{index}"),
                    ..Default::default()
                })
            })
            .collect(),
        ..Default::default()
    };
    for message in &request.messages {
        session.record(json!(**message)).unwrap();
    }
    check(&session, &request);
    manager.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}
struct RetriesThenFails {
    native: bool,
    output: bool,
}
impl Provider for RetriesThenFails {
    fn model(&self) -> &'static str {
        "fixture"
    }
    fn compact(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        if !self.native {
            return Err(ev_provider::Error::CompactionUnsupported);
        }
        self.complete(request, cancel, progress)
    }
    fn complete(
        &self,
        _: &Request,
        _: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        progress(Progress::Retry {
            attempt: 2,
            delay: Duration::from_secs(1),
            error: "503".into(),
            limit: Some(5),
            reason: ev_protocol::RetryReason::Http(503),
        });
        if self.output {
            progress(Progress::Text("part of the summary".into()));
        }
        Err(ev_provider::Error::Protocol("fixture unavailable".into()))
    }
}
#[test]
fn input_sent_during_a_failed_compaction_is_not_held_by_a_pause() {
    with_compaction_session(|session, request| {
        let mut sent = crate::tests::input("try something else");
        sent.mode = "queue".into();
        let mut usage = Usage::default();
        let error = session
            .compact(
                Compaction::new(&Unavailable, 128_000),
                request,
                0..request.messages.len(),
                &mut usage,
                &AtomicBool::new(false),
            )
            .unwrap_err();
        session.submit("client", sent).unwrap();
        let mut owner = lock(&session.inner);
        session
            .end_turn(&mut owner, usage, Some(&error.to_string()), false)
            .unwrap();
        assert_eq!(owner.state.view.compaction_paused, None);
        assert_eq!(owner.state.queue().len(), 1);
    });
}
#[test]
fn a_compaction_shows_a_retry_until_the_next_attempt_answers_and_not_its_text() {
    with_compaction_session(|session, request| {
        for native in [false, true] {
            for (output, activity) in [(false, "Retrying"), (true, "compacting")] {
                session
                    .compact(
                        Compaction::new(&RetriesThenFails { native, output }, 128_000),
                        request,
                        0..request.messages.len(),
                        &mut Usage::default(),
                        &AtomicBool::new(false),
                    )
                    .unwrap_err();
                let owner = lock(&session.inner);
                assert!(owner.activity.starts_with(activity), "{}", owner.activity);
                assert_eq!(owner.partial, "");
            }
        }
    });
}
struct NativeFailure(bool);
impl Provider for NativeFailure {
    fn model(&self) -> &'static str {
        "fixture"
    }
    fn compact(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        Err(if self.0 {
            ev_provider::Error::Transport("compaction stream timed out".into())
        } else {
            ev_provider::Error::Protocol("malformed checkpoint".into())
        })
    }
    fn complete(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        panic!("native failures must not fall back to a lossy summary")
    }
}
#[test]
fn native_failures_preserve_history_without_fallback_or_checkpoint() {
    for transport in [true, false] {
        with_compaction_session(|session, request| {
            let before = lock(&session.inner).state.messages();
            let error = session
                .compact(
                    Compaction::new(&NativeFailure(transport), 128_000),
                    request,
                    0..request.messages.len(),
                    &mut Usage::default(),
                    &AtomicBool::new(false),
                )
                .unwrap_err();
            assert!(error.to_string().contains(if transport {
                "timed out"
            } else {
                "malformed checkpoint"
            }));
            assert_eq!(lock(&session.inner).state.messages(), before);
            assert!(
                !session
                    .events()
                    .iter()
                    .any(|event| event["type"] == "compact")
            );
            assert!(lock(&session.inner).compaction_failed);
            let events = session.events();
            let attempt = &events.last().unwrap()["compact_attempt"];
            assert_eq!(attempt["timeout_ms"], 1_800_000);
            assert_eq!(attempt["error"], error.to_string());
        });
    }
}
struct SaveDuringCompact(Arc<Session>);
impl Provider for SaveDuringCompact {
    fn model(&self) -> &'static str {
        "save-during-compact"
    }
    fn compact(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        let cwd = text(&lock(&self.0.inner).state.session, "cwd").to_owned();
        let mut save = crate::files::read_file(&cwd, "editable").unwrap();
        save["content"] = json!("human during compaction");
        self.0.save_file("editor", save).unwrap();
        Ok(ev_provider::Response {
            message: Message {
                role: "assistant".into(),
                text: "checkpoint".into(),
                ..Default::default()
            },
            ..Default::default()
        })
    }
    fn complete(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        unreachable!()
    }
}
#[test]
fn human_save_during_compaction_does_not_shift_the_retained_suffix() {
    let _saves = lock(&crate::tests::HUMAN_SAVES);
    with_compaction_session(|session, request| {
        let cwd = text(&lock(&session.inner).state.session, "cwd").to_owned();
        std::fs::write(std::path::Path::new(&cwd).join("editable"), "before").unwrap();
        let boundary = lock(&session.inner).state.message_records.len();
        session
            .compact(
                Compaction::new(&SaveDuringCompact(session.clone()), 128_000),
                request,
                0..boundary,
                &mut Usage::default(),
                &AtomicBool::new(false),
            )
            .unwrap();
        let owner = lock(&session.inner);
        assert_eq!(owner.state.compact["start"], 4);
        let messages = owner
            .state
            .conversation_records(ReplayTarget::Native {
                provider: "codex",
                model: "m",
            })
            .decode();
        assert!(messages.iter().any(|message| message.text == "message4"));
        assert!(messages.iter().any(|message| message.text == "message5"));
        assert!(messages.last().unwrap().text.contains("native file editor"));
    });
}

struct SummaryOnly;
impl Provider for SummaryOnly {
    fn model(&self) -> &'static str {
        "summary-only"
    }
    fn complete(
        &self,
        request: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        // a transient error may retry; the overall deadline still bounds it.
        assert!(!request.single_attempt);
        // The window captured for this turn is smaller than the catalogue default.
        assert_eq!(request.max_output_tokens, Some(1550));
        Ok(ev_provider::Response {
            message: Message {
                role: "assistant".into(),
                text: "summary".into(),
                ..Default::default()
            },
            ..Default::default()
        })
    }
}
#[test]
fn unsupported_native_compaction_still_uses_summary() {
    with_compaction_session(|session, request| {
        session
            .compact(
                Compaction::new(&SummaryOnly, 6200),
                request,
                0..request.messages.len(),
                &mut Usage::default(),
                &AtomicBool::new(false),
            )
            .unwrap();
        let events = session.events();
        let compact = events
            .iter()
            .find(|event| event["type"] == "compact")
            .unwrap();
        assert_eq!(compact["compact"]["summary"], "summary");
        assert_eq!(compact["compact"]["start"], 4);
    });
}
struct Billed;
impl Provider for Billed {
    fn model(&self) -> &'static str {
        "billed"
    }
    fn complete(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        panic!("compaction is native")
    }
    fn compact(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        Ok(ev_provider::Response {
            message: Message {
                role: "assistant".into(),
                text: "checkpoint".into(),
                ..Default::default()
            },
            usage: Usage {
                input_tokens: 7,
                output_tokens: 2,
                ..Default::default()
            },
            stats: ev_provider::Stats {
                retries: 2,
                retry_wait: std::time::Duration::from_millis(600),
                ..Default::default()
            },
        })
    }
}
#[test]
fn each_compaction_attempt_records_what_it_spent_alone() {
    with_compaction_session(|session, request| {
        let mut usage = Usage {
            input_tokens: 100,
            ..Default::default()
        };
        let cancel = AtomicBool::new(false);
        for _ in 0..2 {
            session
                .compact(
                    Compaction::new(&Billed, 128_000),
                    request,
                    0..request.messages.len(),
                    &mut usage,
                    &cancel,
                )
                .unwrap();
        }
        assert_eq!(usage.input_tokens, 114);
        let events = session.events();
        let finished: Vec<_> = events
            .iter()
            .filter(|event| event["compact_attempt"]["phase"] == "finished")
            .collect();
        assert_eq!(finished.len(), 2);
        for attempt in finished {
            let call = &attempt["compact_attempt"]["call"];
            assert_eq!(call["usage"]["input_tokens"], 7);
            assert_eq!(
                (&call["retries"], &call["retry_wait_ms"]),
                (&json!(2), &json!(600))
            );
        }
    });
}
struct CancelBeforeCheckpoint<'a>(&'a AtomicBool);
impl Provider for CancelBeforeCheckpoint<'_> {
    fn model(&self) -> &'static str {
        "cancelling"
    }
    fn compact(
        &self,
        _: &Request,
        proxy: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        assert!(!proxy.load(Ordering::Acquire));
        self.0.store(true, Ordering::Release);
        Ok(ev_provider::Response {
            message: Message {
                role: "assistant".into(),
                text: "checkpoint".into(),
                ..Default::default()
            },
            ..Default::default()
        })
    }
    fn complete(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        unreachable!()
    }
}
#[test]
fn original_cancellation_prevents_checkpoint_before_watchdog_propagates() {
    with_compaction_session(|session, request| {
        let original = AtomicBool::new(false);
        let proxy = AtomicBool::new(false);
        let error = session
            .compact_prefix(
                Compaction::new(&CancelBeforeCheckpoint(&original), 128_000),
                request,
                0..request.messages.len(),
                &mut Usage::default(),
                &proxy,
                &original,
            )
            .unwrap_err();
        assert!(error.to_string().contains("compaction cancelled"));
        assert!(
            !session
                .events()
                .iter()
                .any(|event| event["type"] == "compact")
        );
    });
}
struct WaitForCancel;
impl Provider for WaitForCancel {
    fn model(&self) -> &'static str {
        "waiting"
    }
    fn compact(
        &self,
        _: &Request,
        cancel: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        while !cancel.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(1));
        }
        // even a late successful response must not install a checkpoint.
        Ok(ev_provider::Response {
            message: Message {
                role: "assistant".into(),
                text: "late checkpoint".into(),
                ..Default::default()
            },
            ..Default::default()
        })
    }
    fn complete(
        &self,
        _: &Request,
        _: &AtomicBool,
        _: &mut dyn FnMut(Progress),
    ) -> std::result::Result<ev_provider::Response, ev_provider::Error> {
        panic!("cancelled compaction must not summarize")
    }
}
#[test]
fn overall_deadline_is_distinct_from_cancellation_and_rejects_late_checkpoint() {
    for cancelled in [false, true] {
        with_compaction_session(|session, request| {
            let error = session
                .compact(
                    Compaction {
                        deadline: Duration::from_millis(10),
                        ..Compaction::new(&WaitForCancel, 128_000)
                    },
                    request,
                    0..request.messages.len(),
                    &mut Usage::default(),
                    &AtomicBool::new(cancelled),
                )
                .unwrap_err();
            assert!(
                error.to_string().contains(if cancelled {
                    "compaction cancelled"
                } else {
                    "overall deadline of 10 ms"
                }),
                "{error}"
            );
            assert_eq!(lock(&session.inner).compaction_failed, !cancelled);
            assert!(
                !session
                    .events()
                    .iter()
                    .any(|event| event["type"] == "compact")
            );
            let events = session.events();
            let attempt = &events.last().unwrap()["compact_attempt"];
            assert_eq!(attempt["timeout_ms"], 10);
            assert_eq!(attempt["error"], error.to_string());
        });
    }
}
#[test]
fn suffix_keeps_the_assistant_that_issued_each_tool_call() {
    let messages = vec![
        Arc::new(Message {
            role: "user".into(),
            text: "old".into(),
            ..Default::default()
        }),
        Arc::new(Message {
            role: "assistant".into(),
            text: "old answer".into(),
            ..Default::default()
        }),
        Arc::new(Message {
            role: "assistant".into(),
            tool_calls: vec![
                ToolCall {
                    id: "one".into(),
                    ..Default::default()
                },
                ToolCall {
                    id: "two".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        }),
        Arc::new(Message {
            role: "tool".into(),
            tool_call_id: "one".into(),
            text: "first".into(),
            ..Default::default()
        }),
        Arc::new(Message {
            role: "tool".into(),
            tool_call_id: "two".into(),
            text: "second".into(),
            ..Default::default()
        }),
    ];
    assert_eq!(keep_boundary(&messages, 2), 2);
}
