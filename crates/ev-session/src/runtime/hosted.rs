//! Claude owns its native tool loop; ev owns admission, recorded context and turns.
use super::{
    Arc, AtomicBool, Message, Ordering, PathBuf, Progress, Session, Settings, ToolCall, Usage,
    json, lock, text,
};

/// The Claude Code tools a read-only session lets run. Claude Code asks
/// before every tool, its reads included, so read-only cannot deny them
/// all; these three only read files and change nothing. Every other tool
/// is denied, among them the ones that write, run commands, fetch from
/// the network, or keep state of their own.
const READS: &[&str] = &["Read", "Glob", "Grep"];

struct ClaudeHost<'a> {
    session: &'a Arc<Session>,
    settings: &'a Settings,
    /// The turn's cancel, which an interrupt sets and signals before the
    /// adapter sets an approval's own flag.
    turn: &'a AtomicBool,
}
impl ev_provider::claude::Host for ClaudeHost<'_> {
    fn progress(&mut self, progress: Progress) {
        self.session.progress(progress);
    }
    fn activity(&mut self, activity: &str) {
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
        call: &ToolCall,
        cancel: &AtomicBool,
    ) -> std::result::Result<std::result::Result<(), &'static str>, ev_provider::Error> {
        self.session
            .finish_thinking(false)
            .map_err(|error| ev_provider::Error::Protocol(error.to_string()))?;
        if self.turn.load(Ordering::Acquire) || cancel.load(Ordering::Acquire) {
            return Ok(Err(ev_provider::claude::DENIED));
        }
        // a read needs no decision in a read-only session; in ask a person
        // still approves each one.
        if self.settings.permissions == "full-access"
            || super::refuses(self.settings).is_some() && READS.contains(&call.name.as_str())
        {
            return Ok(Ok(()));
        }
        self.session
            .permit(
                call,
                Some(&format!("run Claude tool {}", call.name)),
                self.settings,
                &[cancel, self.turn],
            )
            // a person's refusal is worded for ev's own tools; the mode's
            // is the one Claude should read.
            .map(|permitted| {
                permitted.map_err(|reason| match reason {
                    super::READ_ONLY => reason,
                    _ => ev_provider::claude::DENIED,
                })
            })
            .map_err(|error| ev_provider::Error::Protocol(error.to_string()))
    }
}
impl Session {
    pub(crate) fn run_claude(
        self: &Arc<Self>,
        settings: &Settings,
        cancel: &AtomicBool,
    ) -> (Usage, Option<String>) {
        let (cwd, environment) = {
            let mut owner = lock(&self.inner);
            if cancel.load(Ordering::Acquire) {
                return (Usage::default(), None);
            }
            owner.reasoning_pin = None;
            (
                PathBuf::from(text(&owner.state.session, "cwd")),
                owner.environment.clone(),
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
        let mut host = ClaudeHost {
            session: self,
            settings,
            turn: cancel,
        };
        let mut usage = Usage::default();
        loop {
            if cancel.load(Ordering::Acquire) {
                return (usage, None);
            }
            if let Err(error) = self.steer().and_then(|_| self.prepare_context(cancel)) {
                return (usage, Some(error.to_string()));
            }
            let query = self.recall_query();
            if let Err(error) = self.recall(&settings.provider, &settings.model, &query, false) {
                return (usage, Some(error.to_string()));
            }
            let request = self.request_for(settings, super::Offer::Hosted, None);
            if let Err(error) = self.capture_prompt(&request, "claude-system") {
                return (usage, Some(error.to_string()));
            }
            let model = crate::timing::enter(crate::timing::Regime::Model);
            let result = runtime.run(&request, &cwd, &environment, cancel, &mut host);
            drop(model);
            if let Err(error) =
                self.finish_thinking(result.is_err() || cancel.load(Ordering::Acquire))
            {
                usage.add(match &result {
                    Ok(spent) => *spent,
                    Err(error) => error.usage(),
                });
                return (usage, Some(error.to_string()));
            }
            match result {
                Ok(spent) => usage.add(spent),
                Err(error) => {
                    usage.add(error.usage());
                    return (
                        usage,
                        (!matches!(error.cause(), ev_provider::Error::Cancelled))
                            .then(|| error.to_string()),
                    );
                }
            }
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
            permissions: "full-access".into(),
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
        let session = manager.create_raw(json!({"id":crate::new_id(),"cwd":root,"settings":{"provider":"claude","model":"claude-test","permissions":"full-access"}}), Vec::new()).unwrap();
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
    fn claude_approval_journals_pending_thinking_first() {
        let root = std::env::temp_dir().join(format!("ev-thinking-approve-{}", crate::new_id()));
        let manager = crate::Manager::open(crate::Config::new(root.join("sessions"))).unwrap();
        let session = manager.create_raw(json!({"id":crate::new_id(),"cwd":root,"settings":{"provider":"claude","model":"claude-test","permissions":"full-access"}}), Vec::new()).unwrap();
        session
            .append(
                &mut lock(&session.inner),
                "turn.start",
                "turn_start",
                json!({"id":"t"}),
                crate::journal::AppendClass::Normal,
            )
            .unwrap();
        let settings = Settings {
            permissions: "full-access".into(),
            ..Default::default()
        };
        let turn = AtomicBool::new(false);
        let mut host = ClaudeHost {
            session: &session,
            settings: &settings,
            turn: &turn,
        };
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
        let session = manager.create_raw(json!({"id":crate::new_id(),"cwd":root,"settings":{"provider":"claude","model":"claude-test","permissions":"full-access"}}), Vec::new()).unwrap();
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
        let settings = Settings {
            permissions: "full-access".into(),
            ..Default::default()
        };
        let mut host = ClaudeHost {
            session: &session,
            settings: &settings,
            turn: &cancel,
        };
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
