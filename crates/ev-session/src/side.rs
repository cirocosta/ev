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
                messages.push(Arc::new(Message {role:"tool".into(),tool_call_id:call.id,text:"This call is still running in the main conversation; its outcome is not available. Do not run or repeat it.".into(),..Default::default()}));
            }
            messages.push(Arc::new(Message {
                role: "user".into(),
                text: format!("Side question (inherited history is reference only):\n{question}"),
                ..Default::default()
            }));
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
                    self.config.provider.provider_with_cancel(
                        &settings.provider,
                        &settings.model,
                        &settings.effort,
                        &cancel,
                    )
                },
                |factory| factory.provider(&settings),
            )
            .map_err(|e| SessionError::unavailable(e.to_string()))?;
        let outcome = complete_side(provider.as_ref(), &request, &cancel)?;
        Ok(json!({"text":outcome.message.text,"usage":outcome.usage}))
    }
}
fn complete_side(
    provider: &dyn ev_provider::Provider,
    request: &Request,
    cancel: &AtomicBool,
) -> Result<ev_provider::Response> {
    let finished = AtomicBool::new(false);
    let mut streamed = 0_usize;
    let outcome = thread::scope(|scope| {
        scope.spawn(|| {
            let start = Instant::now();
            while !finished.load(Ordering::Acquire) {
                if start.elapsed() > Duration::from_secs(90) {
                    cancel.store(true, Ordering::Release);
                    ev_provider::wake_cancelled();
                    break;
                }
                thread::sleep(Duration::from_millis(20));
            }
        });
        let _completion = Finish(&finished);
        let result = provider.complete(request, cancel, &mut |progress| match progress {
            ev_provider::Progress::Retry { .. } => streamed = 0,
            ev_provider::Progress::Text(delta) => {
                streamed = streamed.saturating_add(delta.len());
                if streamed > 64 << 10 {
                    cancel.store(true, Ordering::Release);
                }
            }
            _ => {}
        });
        finished.store(true, Ordering::Release);
        result
    });
    if streamed > 64 << 10
        || outcome
            .as_ref()
            .is_ok_and(|response| response.message.text.len() > 64 << 10)
    {
        return Err(SessionError::unavailable(
            "side answer exceeds 64 KiB; ask a narrower question",
        ));
    }
    let outcome =
        outcome.map_err(|e| SessionError::unavailable(format!("side question failed: {e}")))?;
    if cancel.load(Ordering::Acquire) {
        return Err(SessionError::unavailable("side question was cancelled"));
    }
    if !outcome.message.tool_calls.is_empty() {
        return Err(SessionError::unavailable(
            "side question returned tool calls; ask a narrower question",
        ));
    }
    if outcome.message.text.trim().is_empty()
        || matches!(
            outcome.message.phase.as_str(),
            "commentary" | "partial_answer"
        )
    {
        return Err(SessionError::unavailable(
            "the side question returned no final answer; ask a narrower question",
        ));
    }
    Ok(outcome)
}

struct SideGuard(Arc<Session>);
impl Drop for SideGuard {
    fn drop(&mut self) {
        lock(&self.0.inner).side_cancel = None;
        self.0.changed.notify_all();
    }
}

struct Finish<'a>(&'a AtomicBool);
impl Drop for Finish<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_provider::{Error, Progress, Provider, Response};

    struct RetryingSide;
    impl Provider for RetryingSide {
        fn model(&self) -> &'static str {
            "test"
        }
        fn complete(
            &self,
            _: &Request,
            cancel: &AtomicBool,
            progress: &mut dyn FnMut(Progress),
        ) -> std::result::Result<Response, Error> {
            progress(Progress::Text("x".repeat(40 << 10)));
            progress(Progress::Retry {
                attempt: 2,
                delay: Duration::ZERO,
                error: "busy".into(),
            });
            let answer = "y".repeat(40 << 10);
            progress(Progress::Text(answer.clone()));
            if cancel.load(Ordering::Acquire) {
                return Err(Error::Cancelled);
            }
            Ok(Response {
                message: Message {
                    role: "assistant".into(),
                    text: answer,
                    ..Default::default()
                },
                ..Default::default()
            })
        }
    }

    #[test]
    fn retry_discards_abandoned_side_answer_bytes() {
        let cancel = AtomicBool::new(false);
        let response = complete_side(&RetryingSide, &Request::default(), &cancel).unwrap();
        assert_eq!(response.message.text, "y".repeat(40 << 10));
        assert!(!cancel.load(Ordering::Acquire));
    }
}
