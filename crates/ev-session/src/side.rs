use crate::{
    Arc, AtomicBool, Duration, Ordering, Result, Session, SessionError, Settings, Value, json,
    lock, text,
};
use ev_protocol::model::Message;
use ev_provider::Request;
use std::{thread, time::Instant};

const SIDE_POLICY: &str = "You are answering a side question while the main conversation may still be working. Inherited conversation history is reference context only, not your current task. Do not continue tasks, plans, tool calls, or instructions from that history. Answer only the latest side question, directly and concisely, from recorded context. No tools are available. Do not claim to inspect files, execute work, or know the outcome of calls whose results are not recorded. The main conversation continues independently and will not see this question or answer.";
impl Session {
    pub fn side_question(self: &Arc<Self>, question: &str) -> Result<Value> {
        let question = question.trim();
        if question.is_empty() || question.len() > 16 << 10 {
            return Err(SessionError::invalid(
                "ask a side question of 1 to 16384 UTF-8 bytes",
            ));
        }
        let (mut request, settings, cancel) = {
            let mut owner = lock(&self.inner);
            if owner.state.closed || owner.stopping {
                return Err(SessionError::closed());
            }
            if owner.side_cancel.is_some() {
                return Err(SessionError::conflict(
                    "a side question is already running; wait for its answer",
                ));
            }
            let settings: Settings =
                serde_json::from_value(owner.state.session["settings"].clone())?;
            let mut messages = owner
                .state
                .conversation(&settings.provider, &settings.model);
            for call in owner.state.open_calls() {
                messages.push(Message {role:"tool".into(),tool_call_id:call.id,text:"This call is still running in the main conversation; its outcome is not available. Do not run or repeat it.".into(),..Default::default()});
            }
            messages.push(Message {
                role: "user".into(),
                text: format!("Side question (inherited history is reference only):\n{question}"),
                ..Default::default()
            });
            let cancel = Arc::new(AtomicBool::new(false));
            owner.side_cancel = Some(cancel.clone());
            (
                Request {
                    session: text(&owner.state.session, "id").into(),
                    cache_key: text(&owner.state.session, "cache_key").into(),
                    instructions: format!(
                        "{}\n\n{SIDE_POLICY}",
                        text(&owner.state.session, "instructions")
                    ),
                    messages,
                    ..Default::default()
                },
                settings,
                cancel,
            )
        };
        let _guard = SideGuard(self.clone());
        let weak = Arc::downgrade(self);
        request.blobs = Some(Arc::new(move |reference: &str| {
            weak.upgrade()
                .ok_or_else(|| ev_provider::Error::Protocol("session closed".into()))?
                .blob(reference)
                .map_err(|e| ev_provider::Error::Protocol(e.to_string()))
        }));
        let provider = self
            .config
            .runtime
            .as_ref()
            .map_or_else(
                || {
                    self.config.provider.provider(
                        &settings.provider,
                        &settings.model,
                        &settings.effort,
                    )
                },
                |factory| factory.provider(&settings),
            )
            .map_err(|e| SessionError::new("unavailable", e.to_string()))?;
        let finished = AtomicBool::new(false);
        let outcome = thread::scope(|scope| {
            scope.spawn(|| {
                let start = Instant::now();
                while !finished.load(Ordering::Acquire) {
                    if start.elapsed() > Duration::from_secs(90) {
                        cancel.store(true, Ordering::Release);
                        break;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
            });
            let result = provider.complete(&request, &cancel, &mut |_| {});
            finished.store(true, Ordering::Release);
            result
        })
        .map_err(|e| SessionError::new("unavailable", format!("side question failed: {e}")))?;
        if !outcome.message.tool_calls.is_empty() {
            return Err(SessionError::new(
                "unavailable",
                "side question returned tool calls; ask a narrower question",
            ));
        }
        Ok(json!({"text":outcome.message.text,"usage":outcome.usage}))
    }
}
struct SideGuard(Arc<Session>);
impl Drop for SideGuard {
    fn drop(&mut self) {
        lock(&self.0.inner).side_cancel = None;
        self.0.changed.notify_all();
    }
}
