//! Claude owns its native tool loop; ev owns admission, recorded context and turns.
use super::{
    Arc, AtomicBool, Message, Ordering, PathBuf, Progress, Session, Settings, ToolCall, Usage,
    Value, json, lock, text,
};

struct ClaudeHost<'a> {
    session: &'a Arc<Session>,
    settings: &'a Settings,
    sources: Vec<Value>,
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
        let marks = if self.session.config.annotations
            && message.role == "assistant"
            && message.tool_calls.is_empty()
        {
            Some(crate::marks::find(&message.text, &self.sources))
        } else {
            None
        };
        let mut value = serde_json::to_value(message)?;
        if let Some(marks) = marks {
            value["marks"] = json!(marks);
        }
        value["failed"] = json!(failed);
        self.session
            .record(value)
            .map_err(|error| ev_provider::Error::Protocol(error.to_string()))
    }
    fn approve(
        &mut self,
        call: &ToolCall,
        cancel: &AtomicBool,
    ) -> std::result::Result<bool, ev_provider::Error> {
        if self.settings.permissions == "full-access" {
            return Ok(true);
        }
        self.session
            .approve_any(
                call,
                &format!("run Claude tool {}", call.name),
                false,
                &[cancel, self.turn],
            )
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
            let owner = lock(&self.inner);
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
            sources: Vec::new(),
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
            let query = {
                let owner = lock(&self.inner);
                owner
                    .state
                    .message_records
                    .iter()
                    .rev()
                    .map(ev_protocol::authority::MessageRecord::value)
                    .find(|message| !text(message, "input").is_empty())
                    .map(|message| text(&message, "text").to_owned())
                    .unwrap_or_default()
            };
            if let Err(error) = self.recall(&query, false) {
                return (usage, Some(error.to_string()));
            }
            let mut request = self.request_for(settings, None, None);
            host.sources = self.annotation_sources(settings);
            let session = lock(&self.inner).state.session.clone();
            request.instructions = crate::prompts::compose_claude(&session);
            if let Err(error) = self.capture_prompt(&request, "claude-system") {
                return (usage, Some(error.to_string()));
            }
            match runtime.run(&request, &cwd, &environment, cancel, &mut host) {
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
