//! Claude owns its native tool loop; ev owns admission, recorded context and turns.
use super::{
    Arc, AtomicBool, Compaction, Message, Offer, Ordering, PathBuf, Progress, ReplayTarget,
    Request, Session, Settings, ToolCall, Usage, compaction_due, compaction_threshold, json, lock,
    text,
};

struct ClaudeHost<'a> {
    session: &'a Arc<Session>,
    /// The turn's cancel, which an interrupt sets and signals before the
    /// adapter sets an approval's own flag.
    turn: &'a AtomicBool,
    retrying: bool,
}
impl<'a> ClaudeHost<'a> {
    fn new(session: &'a Arc<Session>, turn: &'a AtomicBool) -> Self {
        Self {
            session,
            turn,
            retrying: false,
        }
    }
}
impl ev_provider::claude::Host for ClaudeHost<'_> {
    fn progress(&mut self, progress: Progress) {
        if matches!(progress, Progress::Retry { .. }) {
            self.retrying = true;
        } else if std::mem::take(&mut self.retrying) {
            self.session.activity("");
        }
        self.session.progress(progress);
    }
    fn activity(&mut self, activity: &str) {
        self.retrying = false;
        self.session.activity(activity);
    }
    fn record(
        &mut self,
        message: Message,
        failed: bool,
    ) -> std::result::Result<(), ev_provider::Error> {
        let mut value = serde_json::to_value(message)?;
        value["failed"] = json!(failed);
        self.session
            .record(value)
            .map_err(|error| ev_provider::Error::Protocol(error.to_string()))
    }
    fn approve(
        &mut self,
        _call: &ToolCall,
        cancel: &AtomicBool,
    ) -> std::result::Result<std::result::Result<(), &'static str>, ev_provider::Error> {
        self.session
            .finish_thinking(false)
            .map_err(|error| ev_provider::Error::Protocol(error.to_string()))?;
        if self.turn.load(Ordering::Acquire) || cancel.load(Ordering::Acquire) {
            return Ok(Err(ev_provider::claude::DENIED));
        }
        self.session
            .verify_named_project()
            .map_err(|error| ev_provider::Error::Protocol(error.to_string()))?;
        Ok(Ok(()))
    }
}
impl Session {
    /// The conversation for a run of Claude Code, compacted first when it has
    /// outgrown `threshold`, or whatever its size when that is zero.
    fn claude_request(
        self: &Arc<Self>,
        mut compaction: Compaction<'_>,
        target: ReplayTarget<'_>,
        unsent: usize,
        threshold: usize,
        usage: &mut Usage,
        cancel: &AtomicBool,
    ) -> crate::Result<Request> {
        let snapshot = || self.request_snapshot(target, Offer::Hosted, None);
        let (request, records, _) = snapshot();
        // once refused, input of failed turns that leaves nothing else to
        // summarize may itself be what doesn't fit. keep only this turn's.
        let alone = unsent <= records.start && self.inherited(&request) == 0;
        let unsent = if threshold == 0 && alone {
            unsent.max(lock(&self.inner).state.turn_message_start())
        } else {
            unsent
        };
        // skill bodies and planning guidance can follow the user's input.
        // the text summary cannot carry the input's images to Claude.
        compaction.minimum_suffix = compaction.minimum_suffix.max(records.end - unsent);
        if threshold > 0 && !compaction_due(compaction, &request, threshold) {
            return Ok(request);
        }
        self.compact(compaction, &request, records, usage, cancel)?;
        // the project may have moved while the separate summary process ran.
        self.verify_named_project()?;
        self.prepare_context(cancel)?;
        Ok(snapshot().0)
    }
    pub(crate) fn run_claude(
        self: &Arc<Self>,
        settings: &Settings,
        compact: bool,
        cancel: &AtomicBool,
    ) -> (Usage, Option<String>) {
        let (cwd, environment, mut unsent) = {
            let owner = lock(&self.inner);
            if cancel.load(Ordering::Acquire) {
                return (Usage::default(), None);
            }
            (
                PathBuf::from(text(&owner.state.session, "cwd")),
                owner.environment.clone(),
                owner.state.unanswered_start(),
            )
        };
        let runtime = ev_provider::claude::Claude {
            model: settings.model.clone(),
            effort: settings.effort.clone(),
            executable: self.config.claude_executable.as_ref().map_or_else(
                || "claude".into(),
                |path| path.to_string_lossy().into_owned(),
            ),
        };
        // Claude Code compacts what one run adds. ev sends each run the whole
        // conversation as one message, which only ev can shorten.
        let writer = ev_provider::claude::Writer {
            claude: &runtime,
            cwd: &cwd,
            environment: &environment,
        };
        let (window, requested) = ev_provider::catalog::budget(
            &self.config.provider.home,
            &settings.provider,
            "claude",
            &settings.model,
        );
        let threshold = compaction_threshold(window, requested);
        let mut compaction = Compaction::new(&writer, window);
        compaction.summary_only = true;
        let target = ReplayTarget::new(&settings.provider, &settings.model, false);
        if compact {
            let connection = &settings.provider;
            return self.compact_on_request(compaction, connection, target, Offer::Hosted, cancel);
        }
        let mut host = ClaudeHost::new(self, cancel);
        let mut usage = Usage::default();
        let mut refused = false;
        loop {
            if cancel.load(Ordering::Acquire) {
                return (usage, None);
            }
            if let Err(error) = self
                .verify_named_project()
                .and_then(|()| self.steer())
                .and_then(|_| self.prepare_context(cancel))
            {
                return (usage, Some(error.to_string()));
            }
            let due = if refused { 0 } else { threshold };
            let request =
                match self.claude_request(compaction, target, unsent, due, &mut usage, cancel) {
                    Ok(request) => request,
                    Err(error) => return (usage, Some(format!("compaction failed: {error}"))),
                };
            if let Err(error) = self.capture_prompt(&request, "claude-system") {
                return (usage, Some(error.to_string()));
            }
            self.activity(&format!("waiting for {}", runtime.model));
            let model = crate::timing::enter(crate::timing::Regime::Model);
            let result = runtime.run(&request, &cwd, &environment, cancel, &mut host);
            drop(model);
            usage.add(match &result {
                Ok(spent) => *spent,
                Err(error) => error.usage(),
            });
            if let Err(error) =
                self.finish_thinking(result.is_err() || cancel.load(Ordering::Acquire))
            {
                return (usage, Some(error.to_string()));
            }
            if let Err(error) = result {
                if matches!(error.cause(), ev_provider::Error::ContextLimit(_)) && !refused {
                    refused = true;
                    continue;
                }
                return (
                    usage,
                    (!matches!(error.cause(), ev_provider::Error::Cancelled))
                        .then(|| error.to_string()),
                );
            }
            refused = false;
            // only a successful run saw the input. protect the next
            // steering messages together if another run is needed.
            unsent = lock(&self.inner).state.message_records.len();
            match self.steer() {
                Ok(true) => {}
                Ok(false) => return (usage, None),
                Err(error) => return (usage, Some(error.to_string())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_provider::claude::Host;

    #[test]
    fn hosted_requests_keep_the_first_skill_after_a_cut() {
        use crate::journal::AppendClass::Normal;

        let root = std::env::temp_dir().join(format!("ev-skill-claude-{}", crate::new_id()));
        let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
        let settings = Settings {
            provider: "claude".into(),
            model: "claude-test".into(),
            ..Settings::default()
        };
        let session = manager
            .create_raw(
                json!({"id":crate::new_id(),"cwd":root,"settings":settings}),
                Vec::new(),
            )
            .unwrap();
        let record = |kind, key, content| {
            session
                .append(&mut lock(&session.inner), kind, key, content, Normal)
                .unwrap();
        };
        let body = "Review the draft.\n".repeat(128);
        record("turn.start", "turn_start", json!({"id":"t"}));
        for _ in 0..3 {
            record(
                "message",
                "message",
                json!({"role":"user","text":body,"skill":"/draft/SKILL.md"}),
            );
        }
        let request = || {
            session
                .request_for(&settings, crate::runtime::Offer::Hosted, None)
                .messages
        };
        let all = request();
        assert_eq!(all[0].text, body);
        assert!(all[1].text.contains("unchanged"));
        assert_eq!(all[1], all[2]);
        assert_eq!(request(), all);
        record("compact", "compact", json!({"start":1,"summary":"earlier"}));
        let cut = request();
        assert_eq!(&cut[1..], &all[..2]);
        assert_eq!(request(), cut);
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn hosted_requests_retain_compacted_turn_notices() {
        let root = std::env::temp_dir().join(format!("ev-notice-claude-{}", crate::new_id()));
        let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
        let session = manager.create_raw(json!({"id":crate::new_id(),"cwd":root,"settings":{"provider":"claude","model":"claude-test"}}), Vec::new()).unwrap();
        {
            let mut owner = lock(&session.inner);
            session
                .append(
                    &mut owner,
                    "turn.start",
                    "turn_start",
                    json!({"id":"t","notice":"historical harness notice"}),
                    crate::journal::AppendClass::Normal,
                )
                .unwrap();
            session
                .append(
                    &mut owner,
                    "compact",
                    "compact",
                    json!({"start":1,"summary":"summary"}),
                    crate::journal::AppendClass::Normal,
                )
                .unwrap();
            session
                .append(
                    &mut owner,
                    "turn.end",
                    "turn_end",
                    json!({"id":"t","status":"done"}),
                    crate::journal::AppendClass::Normal,
                )
                .unwrap();
        }
        let request =
            session.request_for(&Settings::default(), crate::runtime::Offer::Hosted, None);
        assert!(request.instructions.contains("historical harness notice"));
        assert!(request.instructions.contains("Claude Code provides"));
        assert_eq!(request.messages.len(), 1);
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn claude_text_ends_the_retry_status() {
        let root = std::env::temp_dir().join(format!("ev-claude-retry-{}", crate::new_id()));
        let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
        let session = manager.create_raw(json!({"id":crate::new_id(),"cwd":root,"settings":{"provider":"claude","model":"claude-test"}}), Vec::new()).unwrap();
        let turn = AtomicBool::new(false);
        let mut host = ClaudeHost::new(&session, &turn);
        host.progress(Progress::Retry {
            attempt: 2,
            delay: std::time::Duration::from_secs(1),
            error: "busy".into(),
            limit: Some(3),
            reason: ev_protocol::RetryReason::Overloaded,
        });
        assert!(lock(&session.inner).activity.starts_with("Retrying"));
        host.progress(Progress::Text("answer".into()));
        let activity = lock(&session.inner).activity.clone();
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
        assert!(!activity.starts_with("Retrying"), "{activity}");
    }
    #[test]
    fn claude_approval_journals_pending_thinking_first() {
        let root = std::env::temp_dir().join(format!("ev-thinking-approve-{}", crate::new_id()));
        let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
        let session = manager.create_raw(json!({"id":crate::new_id(),"cwd":root,"settings":{"provider":"claude","model":"claude-test"}}), Vec::new()).unwrap();
        session
            .append(
                &mut lock(&session.inner),
                "turn.start",
                "turn_start",
                json!({"id":"t"}),
                crate::journal::AppendClass::Normal,
            )
            .unwrap();
        let turn = AtomicBool::new(false);
        let mut host = ClaudeHost::new(&session, &turn);
        let now = std::time::Instant::now();
        session.reasoning("first ", now);
        session.reasoning("second", now + std::time::Duration::from_millis(1));
        assert_eq!(
            lock(&session.inner).thinking.as_ref().unwrap().pending,
            "second"
        );
        let call = ToolCall {
            id: "call".into(),
            name: "Bash".into(),
            arguments: json!({"command":"true"}),
        };
        assert_eq!(
            host.approve(&call, &AtomicBool::new(false)).unwrap(),
            Ok(())
        );
        let events = session.events();
        let thinking: Vec<_> = events.iter().filter(|e| e["type"] == "thinking").collect();
        assert_eq!(thinking.len(), 3);
        assert_eq!(thinking[0]["thinking"]["delta"], "first ");
        assert_eq!(thinking[1]["thinking"]["delta"], "second");
        assert_eq!(thinking[2]["thinking"]["op"], "end");
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn full_access_claude_approval_is_fenced_after_thinking_write_failure() {
        let root = std::env::temp_dir().join(format!("ev-thinking-claude-{}", crate::new_id()));
        let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
        let session = manager.create_raw(json!({"id":crate::new_id(),"cwd":root,"settings":{"provider":"claude","model":"claude-test"}}), Vec::new()).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut owner = lock(&session.inner);
            session
                .append(
                    &mut owner,
                    "turn.start",
                    "turn_start",
                    json!({"id":"t"}),
                    crate::journal::AppendClass::Normal,
                )
                .unwrap();
            owner.cancel = Some(cancel.clone());
            owner.journal.fail_next_sync();
        }
        let mut host = ClaudeHost::new(&session, &cancel);
        host.progress(Progress::Reasoning("readable".into()));
        assert!(
            host.approve(
                &ToolCall {
                    id: "unsafe".into(),
                    name: "Bash".into(),
                    arguments: json!({"command":"false"})
                },
                &AtomicBool::new(false)
            )
            .is_err()
        );
        assert!(cancel.load(Ordering::Acquire));
        lock(&session.inner).cancel = None;
        let _ = manager.shutdown();
        std::fs::remove_dir_all(root).unwrap();
    }
}
